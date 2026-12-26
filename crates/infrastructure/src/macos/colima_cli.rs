use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use domain::{DomainError, Endpoint, Engine, EngineRepository, Result, VmAction, VmStatus};
use serde::Deserialize;

use crate::paths;

pub struct ColimaCli {
    binary: Option<PathBuf>,
    home: PathBuf,
    dirs: Vec<PathBuf>,
    /// `colima` itself must be told a home that this process did not inherit.
    export_home: bool,
}

impl ColimaCli {
    pub fn from_env() -> Self {
        let var = |name| std::env::var(name).ok();
        let dirs = paths::search_dirs(var("PATH").as_deref());
        let (colima, xdg) = (var("COLIMA_HOME"), var("XDG_CONFIG_HOME"));
        let user = std::env::home_dir().unwrap_or_default();
        let home = paths::colima_home(colima.as_deref(), xdg.as_deref(), &user);
        // A Finder launch has neither variable, but Colima records its socket in a Docker context.
        if colima.is_none()
            && xdg.is_none()
            && let Some(recorded) =
                paths::colima_home_in_contexts(&user.join(".docker/contexts/meta"))
            && recorded != home
        {
            return Self {
                export_home: true,
                ..Self::new(None, recorded, dirs)
            };
        }
        Self::new(None, home, dirs)
    }

    /// Without a `binary`, `colima` is looked up in `dirs` on every call.
    pub fn new(binary: Option<PathBuf>, home: PathBuf, dirs: Vec<PathBuf>) -> Self {
        Self {
            binary,
            home,
            dirs,
            export_home: false,
        }
    }

    /// The `default` profile before its first start.
    pub fn new_default(&self) -> Engine {
        Engine {
            name: "default".into(),
            status: VmStatus::Stopped,
            endpoint: Endpoint::Unix(paths::socket_path(&self.home, "default")),
            controllable: true,
        }
    }

    fn command(&self, args: &[&str]) -> Result<Command> {
        // Looked up per call, so colima installed after launch is found without a restart.
        let binary = self
            .binary
            .clone()
            .or_else(|| paths::find_binary("colima", &self.dirs))
            .ok_or(DomainError::EngineNotFound)?;
        // `colima start` shells out to limactl and docker, so the child needs the same dirs.
        let path =
            std::env::join_paths(&self.dirs).map_err(|e| DomainError::Command(e.to_string()))?;
        let mut command = Command::new(binary);
        command.args(args).env("PATH", path);
        if self.export_home {
            command.env("COLIMA_HOME", &self.home);
        }
        Ok(command)
    }
}

fn spawn_error(error: io::Error) -> DomainError {
    match error.kind() {
        ErrorKind::NotFound => DomainError::EngineNotFound,
        _ => DomainError::Command(error.to_string()),
    }
}

fn failure(status: ExitStatus, stderr: &[u8]) -> DomainError {
    let stderr = String::from_utf8_lossy(stderr);
    let message = stderr.lines().rfind(|line| !line.trim().is_empty());
    DomainError::Command(match message {
        Some(line) => log_message(line),
        None => format!("colima failed: {status}"),
    })
}

/// The `msg` of a logrus line (`time="…" level=fatal msg="…"`), else the line as it is.
fn log_message(line: &str) -> String {
    let quoted = line
        .starts_with("time=")
        .then(|| line.split_once(" msg=\""))
        .flatten();
    if let Some((_, rest)) = quoted {
        let mut message = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return message,
                '\\' => message.extend(chars.next().map(|c| match c {
                    'n' => '\n',
                    't' => '\t',
                    other => other,
                })),
                c => message.push(c),
            }
        }
    }
    line.to_string()
}

/// A new, private, empty file in the temp dir.
fn stderr_file() -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = std::env::temp_dir().join(format!(
        "moorage-{}-{nanos}-{}.stderr",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok((path, file))
}

impl EngineRepository for ColimaCli {
    fn list_engines(&self) -> Result<Vec<Engine>> {
        let output = self
            .command(&["list", "--json"])?
            .output()
            .map_err(spawn_error)?;
        if !output.status.success() {
            return Err(failure(output.status, &output.stderr));
        }
        Ok(parse_profiles(
            &String::from_utf8_lossy(&output.stdout),
            &self.home,
        ))
    }

    fn run(&self, profile: &str, action: VmAction) -> Result<()> {
        // A leading '-' would be read by colima as a flag.
        let valid = !profile.is_empty()
            && !profile.starts_with('-')
            && profile
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        if !valid {
            return Err(DomainError::Command(format!(
                "Invalid profile name: {profile:?}"
            )));
        }
        let verb = match action {
            VmAction::Start => "start",
            VmAction::Stop => "stop",
            VmAction::Restart => "restart",
        };
        let mut command = self.command(&[verb, profile])?;
        // Daemons spawned by colima inherit these handles; waiting for a pipe to close would hang.
        let (log, file) = stderr_file().map_err(|e| DomainError::Command(e.to_string()))?;
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(file)
            .status();
        let stderr = fs::read(&log).unwrap_or_default();
        let _ = fs::remove_file(&log);
        let status = status.map_err(spawn_error)?;
        if status.success() {
            Ok(())
        } else {
            Err(failure(status, &stderr))
        }
    }
}

#[derive(Deserialize)]
struct ListLine {
    name: String,
    status: String,
    #[serde(default)]
    runtime: String,
}

pub fn parse_profiles(json_lines: &str, home: &Path) -> Vec<Engine> {
    json_lines
        .lines()
        .filter_map(|line| serde_json::from_str::<ListLine>(line).ok())
        // "docker+k3s" is a docker profile with Kubernetes enabled.
        .filter(|line| line.runtime.is_empty() || line.runtime.starts_with("docker"))
        .map(|line| Engine {
            status: match line.status.as_str() {
                "Running" => VmStatus::Running,
                _ => VmStatus::Stopped,
            },
            endpoint: Endpoint::Unix(paths::socket_path(home, &line.name)),
            controllable: true,
            name: line.name,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{temp_dir, write_file};

    const SAMPLE: &str = r#"{"name":"default","status":"Stopped","arch":"x86_64","cpus":8,"memory":12884901888,"disk":161061273600,"runtime":"docker"}"#;

    /// A `ColimaCli` whose binary is a shell script in `dir`; never the real colima.
    fn fake(dir: &Path, script: &str) -> ColimaCli {
        let binary = dir.join("colima");
        write_file(&binary, &format!("#!/bin/sh\n{script}\n"), 0o755);
        ColimaCli::new(
            Some(binary),
            dir.to_path_buf(),
            vec![dir.to_path_buf(), PathBuf::from("/bin")],
        )
    }

    #[test]
    fn missing_binary_is_not_found() {
        let cli = ColimaCli::new(None, PathBuf::from("/h"), Vec::new());
        assert_eq!(cli.list_engines(), Err(DomainError::EngineNotFound));
        assert_eq!(
            cli.run("default", VmAction::Start),
            Err(DomainError::EngineNotFound)
        );
        let gone = temp_dir("missing_binary_is_not_found").join("colima");
        let cli = ColimaCli::new(Some(gone), PathBuf::from("/h"), Vec::new());
        assert_eq!(cli.list_engines(), Err(DomainError::EngineNotFound));
    }

    #[test]
    fn binary_installed_after_launch_is_found() {
        let dir = temp_dir("binary_installed_after_launch_is_found");
        let cli = ColimaCli::new(None, dir.clone(), vec![dir.clone()]);
        assert_eq!(cli.list_engines(), Err(DomainError::EngineNotFound));
        write_file(&dir.join("colima"), "#!/bin/sh\n", 0o755);
        assert_eq!(cli.list_engines(), Ok(Vec::new()));
    }

    #[test]
    fn run_does_not_wait_for_daemons() {
        let dir = temp_dir("run_does_not_wait_for_daemons");
        // The backgrounded sleep inherits stdout and stderr, like a daemon from `colima start`.
        let pid = dir.join("pid");
        let script = format!(
            "sleep 60 &\necho $! > '{}'\necho 'boom' >&2\nexit 1",
            pid.display()
        );
        let cli = fake(&dir, &script);
        assert_eq!(
            cli.run("default", VmAction::Start),
            Err(DomainError::Command("boom".into()))
        );
        // Not timed: a loaded machine can take long to run a script. `kill` fails if it is gone.
        let pid = fs::read_to_string(pid).unwrap();
        let killed = Command::new("kill").arg(pid.trim()).status().unwrap();
        assert!(killed.success(), "waited for the daemon to end");
    }

    #[test]
    fn parses_profiles_and_skips_noise() {
        let input = format!("time=\"2026-12-25T10:00:00Z\" level=warn msg=\"noise\"\n{SAMPLE}\n");
        assert_eq!(
            parse_profiles(&input, Path::new("/h")),
            vec![Engine {
                name: "default".into(),
                status: VmStatus::Stopped,
                endpoint: Endpoint::Unix("/h/default/docker.sock".into()),
                controllable: true,
            }]
        );
    }

    #[test]
    fn filters_runtime_and_maps_status() {
        let input = r#"{"name":"up","status":"Running","runtime":"docker"}
{"name":"odd","status":"Broken","runtime":""}
{"name":"bare","status":"Running"}
{"name":"k3s","status":"Running","runtime":"docker+k3s"}
{"name":"ctr","status":"Running","runtime":"containerd"}"#;
        let got: Vec<_> = parse_profiles(input, Path::new("/h"))
            .into_iter()
            .map(|p| (p.name, p.status))
            .collect();
        assert_eq!(
            got,
            [
                ("up".to_string(), VmStatus::Running),
                ("odd".to_string(), VmStatus::Stopped),
                ("bare".to_string(), VmStatus::Running),
                ("k3s".to_string(), VmStatus::Running),
            ]
        );
    }

    #[test]
    fn lists_profiles_from_cli() {
        let dir = temp_dir("lists_profiles_from_cli");
        let cli = fake(
            &dir,
            &format!("[ \"$*\" = 'list --json' ] || exit 2\necho '{SAMPLE}'"),
        );
        let profiles = cli.list_engines().unwrap();
        assert_eq!(profiles.len(), 1);
        let socket = dir.join("default/docker.sock");
        assert_eq!(profiles[0].endpoint, Endpoint::Unix(socket));
    }

    #[test]
    fn run_passes_action_profile_and_path() {
        let dir = temp_dir("run_passes_action_profile_and_path");
        let out = dir.join("out");
        let cli = fake(&dir, &format!("echo \"$* $PATH\" >> '{}'", out.display()));
        for action in [VmAction::Start, VmAction::Stop, VmAction::Restart] {
            cli.run("my_vm.2-x", action).unwrap();
        }
        let path = format!("{}:/bin", dir.display());
        assert_eq!(
            std::fs::read_to_string(out).unwrap(),
            format!("start my_vm.2-x {path}\nstop my_vm.2-x {path}\nrestart my_vm.2-x {path}\n")
        );
    }

    #[test]
    fn run_reports_stderr() {
        let dir = temp_dir("run_reports_stderr");
        let cli = fake(
            &dir,
            "echo first >&2\necho 'boom: no disk' >&2\necho >&2\nexit 1",
        );
        assert_eq!(
            cli.run("default", VmAction::Start),
            Err(DomainError::Command("boom: no disk".into()))
        );
    }

    #[test]
    fn logrus_lines_show_only_the_message() {
        let line = r#"time="2026-12-25T10:00:00+07:00" level=fatal msg="colima is not running""#;
        assert_eq!(log_message(line), "colima is not running");
        let escaped = r#"time="t" level=fatal msg="disk \"a b\" at C:\\x" error="y""#;
        assert_eq!(log_message(escaped), r#"disk "a b" at C:\x"#);
        for other in [
            "boom: no disk",
            r#"error: msg="kept""#,
            r#"time="t" level=fatal msg="unterminated"#,
        ] {
            assert_eq!(log_message(other), other);
        }
    }

    #[test]
    fn run_reports_exit_status_when_stderr_is_empty() {
        let dir = temp_dir("run_reports_exit_status_when_stderr_is_empty");
        let cli = fake(&dir, "exit 3");
        assert_eq!(
            cli.run("default", VmAction::Stop),
            Err(DomainError::Command("colima failed: exit status: 3".into()))
        );
    }

    #[test]
    fn rejects_flag_like_profile() {
        let dir = temp_dir("rejects_flag_like_profile");
        let marker = dir.join("ran");
        let cli = fake(&dir, &format!(": > '{}'", marker.display()));
        for profile in ["--force", "-f", "", "a b", "a;rm", "../x", "é"] {
            assert!(
                matches!(
                    cli.run(profile, VmAction::Start),
                    Err(DomainError::Command(_))
                ),
                "{profile:?} was accepted"
            );
        }
        assert!(!marker.exists());
    }
}
