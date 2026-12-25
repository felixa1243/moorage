use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use domain::{ColimaProfile, ColimaRepository, DomainError, Result, VmAction, VmStatus};
use serde::Deserialize;

use crate::paths;

pub struct ColimaCli {
    binary: Option<PathBuf>,
    home: PathBuf,
    dirs: Vec<PathBuf>,
}

impl ColimaCli {
    pub fn from_env() -> Self {
        let var = |name| std::env::var(name).ok();
        let dirs = paths::search_dirs(var("PATH").as_deref());
        let home = paths::colima_home(
            var("COLIMA_HOME").as_deref(),
            var("XDG_CONFIG_HOME").as_deref(),
            &std::env::home_dir().unwrap_or_default(),
        );
        Self::new(paths::find_binary("colima", &dirs), home, dirs)
    }

    pub fn new(binary: Option<PathBuf>, home: PathBuf, dirs: Vec<PathBuf>) -> Self {
        Self { binary, home, dirs }
    }

    fn exec(&self, args: &[&str]) -> Result<Output> {
        let binary = self.binary.as_ref().ok_or(DomainError::ColimaNotFound)?;
        // `colima start` shells out to limactl and docker, so the child needs the same dirs.
        let path =
            std::env::join_paths(&self.dirs).map_err(|e| DomainError::Command(e.to_string()))?;
        let output = Command::new(binary)
            .args(args)
            .env("PATH", path)
            .output()
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => DomainError::ColimaNotFound,
                _ => DomainError::Command(e.to_string()),
            })?;
        if output.status.success() {
            return Ok(output);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.lines().rfind(|line| !line.trim().is_empty());
        Err(DomainError::Command(match message {
            Some(line) => line.to_string(),
            None => format!("colima failed: {}", output.status),
        }))
    }
}

impl ColimaRepository for ColimaCli {
    fn list_profiles(&self) -> Result<Vec<ColimaProfile>> {
        let output = self.exec(&["list", "--json"])?;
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
        self.exec(&[verb, profile]).map(drop)
    }
}

#[derive(Deserialize)]
struct ListLine {
    name: String,
    status: String,
    #[serde(default)]
    runtime: String,
}

pub fn parse_profiles(json_lines: &str, home: &Path) -> Vec<ColimaProfile> {
    json_lines
        .lines()
        .filter_map(|line| serde_json::from_str::<ListLine>(line).ok())
        .filter(|line| matches!(line.runtime.as_str(), "docker" | ""))
        .map(|line| ColimaProfile {
            status: match line.status.as_str() {
                "Running" => VmStatus::Running,
                _ => VmStatus::Stopped,
            },
            socket_path: paths::socket_path(home, &line.name),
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
        assert_eq!(cli.list_profiles(), Err(DomainError::ColimaNotFound));
        assert_eq!(
            cli.run("default", VmAction::Start),
            Err(DomainError::ColimaNotFound)
        );
        let gone = temp_dir("missing_binary_is_not_found").join("colima");
        let cli = ColimaCli::new(Some(gone), PathBuf::from("/h"), Vec::new());
        assert_eq!(cli.list_profiles(), Err(DomainError::ColimaNotFound));
    }

    #[test]
    fn parses_profiles_and_skips_noise() {
        let input = format!("time=\"2026-12-25T10:00:00Z\" level=warn msg=\"noise\"\n{SAMPLE}\n");
        assert_eq!(
            parse_profiles(&input, Path::new("/h")),
            vec![ColimaProfile {
                name: "default".into(),
                status: VmStatus::Stopped,
                socket_path: "/h/default/docker.sock".into(),
            }]
        );
    }

    #[test]
    fn filters_runtime_and_maps_status() {
        let input = r#"{"name":"up","status":"Running","runtime":"docker"}
{"name":"odd","status":"Broken","runtime":""}
{"name":"bare","status":"Running"}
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
        let profiles = cli.list_profiles().unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].socket_path, dir.join("default/docker.sock"));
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
