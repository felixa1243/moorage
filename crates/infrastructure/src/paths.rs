use std::path::{Path, PathBuf};

#[cfg(windows)]
const FALLBACK_DIRS: [&str; 0] = [];
// A Finder launch gets a minimal PATH, so also look where Homebrew and MacPorts install.
#[cfg(unix)]
const FALLBACK_DIRS: [&str; 5] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/usr/bin",
    "/bin",
];

pub fn search_dirs(path_env: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let from_path = std::env::split_paths(path_env.unwrap_or_default());
    for dir in from_path.chain(FALLBACK_DIRS.map(PathBuf::from)) {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub fn find_binary(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    dirs.iter()
        .map(|dir| dir.join(&file))
        .find(|path| path.metadata().is_ok_and(|m| m.is_file() && executable(&m)))
}

#[cfg(unix)]
fn executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn executable(_: &std::fs::Metadata) -> bool {
    true
}

pub fn colima_home(
    colima_home_env: Option<&str>,
    xdg_env: Option<&str>,
    user_home: &Path,
) -> PathBuf {
    let set = |value: Option<&str>| value.filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(home) = set(colima_home_env) {
        return home;
    }
    let dot = user_home.join(".colima");
    match set(xdg_env) {
        Some(xdg) if !dot.is_dir() => xdg.join("colima"),
        _ => dot,
    }
}

/// The Colima home that a Docker context named `colima…` points into.
pub fn colima_home_in_contexts(contexts: &Path) -> Option<PathBuf> {
    let mut found = None;
    for entry in std::fs::read_dir(contexts).ok()?.flatten() {
        let meta = std::fs::read(entry.path().join("meta.json"));
        let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&meta.unwrap_or_default())
        else {
            continue;
        };
        let name = meta["Name"].as_str().unwrap_or_default();
        if name != "colima" && !name.starts_with("colima-") {
            continue;
        }
        let host = meta["Endpoints"]["docker"]["Host"].as_str();
        // `<home>/<profile>/docker.sock`
        let home = host
            .and_then(|host| host.strip_prefix("unix://"))
            .and_then(|socket| Path::new(socket).parent()?.parent())
            .filter(|home| home.is_dir());
        if let Some(home) = home {
            if name == "colima" {
                return Some(home.into());
            }
            found = Some(home.into());
        }
    }
    found
}

pub fn socket_path(colima_home: &Path, profile: &str) -> PathBuf {
    colima_home.join(profile).join("docker.sock")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::{temp_dir, write_file};

    const FALLBACKS: [&str; 5] = [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/usr/bin",
        "/bin",
    ];

    #[test]
    fn search_dirs_keeps_path_first_and_dedups() {
        let dirs = search_dirs(Some("/x:/usr/bin::/x"));
        let expected = [
            "/x",
            "/usr/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/opt/local/bin",
            "/bin",
        ];
        assert_eq!(dirs, expected.map(PathBuf::from));
        assert_eq!(search_dirs(None), FALLBACKS.map(PathBuf::from));
    }

    #[test]
    fn finds_binary_outside_path() {
        // A Finder launch has a minimal PATH: the fallback dirs must still be searched.
        assert_eq!(search_dirs(Some("")), FALLBACKS.map(PathBuf::from));
        let dir = temp_dir("finds_binary_outside_path");
        write_file(&dir.join("colima"), "#!/bin/sh\n", 0o755);
        let dirs = [dir.join("nope"), dir.clone()];
        assert_eq!(find_binary("colima", &dirs), Some(dir.join("colima")));
    }

    #[test]
    fn non_executable_is_ignored() {
        let dir = temp_dir("non_executable_is_ignored");
        write_file(&dir.join("colima"), "#!/bin/sh\n", 0o644);
        std::fs::create_dir(dir.join("docker")).unwrap();
        assert_eq!(find_binary("colima", std::slice::from_ref(&dir)), None);
        assert_eq!(find_binary("docker", std::slice::from_ref(&dir)), None);
    }

    #[test]
    fn colima_home_precedence() {
        let user = temp_dir("colima_home_precedence");
        assert_eq!(colima_home(None, None, &user), user.join(".colima"));
        assert_eq!(colima_home(Some(""), Some(""), &user), user.join(".colima"));
        assert_eq!(
            colima_home(None, Some("/xdg"), &user),
            PathBuf::from("/xdg/colima")
        );
        std::fs::create_dir(user.join(".colima")).unwrap();
        assert_eq!(colima_home(None, Some("/xdg"), &user), user.join(".colima"));
        assert_eq!(
            colima_home(Some("/custom"), Some("/xdg"), &user),
            PathBuf::from("/custom")
        );
    }

    #[test]
    fn colima_home_is_read_from_the_docker_context() {
        let dir = temp_dir("colima_home_context");
        let (custom, other, contexts) = (dir.join("custom"), dir.join("other"), dir.join("meta"));
        for folder in [&custom, &other, &contexts.join("a"), &contexts.join("b")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        assert_eq!(colima_home_in_contexts(&contexts), None);
        let context = |file: &str, name: &str, home: &Path| {
            let socket = home.join("default/docker.sock");
            let json = format!(
                r#"{{"Name":"{name}","Endpoints":{{"docker":{{"Host":"unix://{}"}}}}}}"#,
                socket.display()
            );
            write_file(&contexts.join(file).join("meta.json"), &json, 0o644);
        };
        context("a", "orbstack", &other);
        assert_eq!(colima_home_in_contexts(&contexts), None);
        context("a", "colima-work", &other);
        assert_eq!(colima_home_in_contexts(&contexts), Some(other.clone()));
        context("b", "colima", &custom);
        assert_eq!(colima_home_in_contexts(&contexts), Some(custom.clone()));
        context("b", "colima", &dir.join("deleted"));
        assert_eq!(colima_home_in_contexts(&contexts), Some(other));
    }
}
