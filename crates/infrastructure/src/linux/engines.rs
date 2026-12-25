use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use domain::{DomainError, Endpoint, Engine, EngineRepository, Result, VmAction, VmStatus};

use crate::{mapping, paths};

/// The Docker engines that systemd runs, and those that only have a socket.
pub struct LinuxEngines {
    /// Where `systemctl` is looked up.
    dirs: Vec<PathBuf>,
    sources: Vec<Source>,
}

struct Source {
    name: &'static str,
    socket: PathBuf,
    /// A unit of the user's own service manager.
    user: bool,
    unit: &'static str,
}

impl LinuxEngines {
    pub fn from_env() -> Self {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty());
        Self::new(
            paths::search_dirs(std::env::var("PATH").ok().as_deref()),
            "/var/run/docker.sock".into(),
            runtime.map(PathBuf::from),
            &std::env::home_dir().unwrap_or_default(),
        )
    }

    fn new(
        dirs: Vec<PathBuf>,
        system_socket: PathBuf,
        runtime_dir: Option<PathBuf>,
        user_home: &Path,
    ) -> Self {
        let mut sources = vec![Source {
            name: "system",
            socket: system_socket,
            user: false,
            unit: "docker.service",
        }];
        sources.extend(runtime_dir.map(|dir| Source {
            name: "rootless",
            socket: dir.join("docker.sock"),
            user: true,
            unit: "docker.service",
        }));
        sources.push(Source {
            name: "docker-desktop",
            socket: user_home.join(".docker/desktop/docker.sock"),
            user: true,
            unit: "docker-desktop.service",
        });
        Self { dirs, sources }
    }

    fn systemctl(&self, args: &[&str]) -> Result<Output> {
        let binary = paths::find_binary("systemctl", &self.dirs)
            .ok_or_else(|| DomainError::Command("systemctl was not found.".into()))?;
        let output = Command::new(binary)
            .args(args)
            .stdin(Stdio::null())
            .output();
        output.map_err(|e| DomainError::Command(format!("Could not run systemctl: {e}")))
    }

    /// `None` when systemd does not run here or does not know the unit. Never connects to the
    /// socket: that would make systemd start a stopped `dockerd`.
    fn unit_status(&self, source: &Source) -> Option<VmStatus> {
        // Not `is-active`, which says "inactive" for a unit that does not exist too.
        let mut args = vec!["show", "--property=LoadState,ActiveState", source.unit];
        if source.user {
            args.insert(0, "--user");
        }
        let output = self.systemctl(&args).ok()?;
        parse_unit(&String::from_utf8_lossy(&output.stdout))
    }

    /// Fails for a socket whose unit is stopped, because connecting would start it again.
    pub fn check_not_stopped(&self, socket: &Path) -> Result<()> {
        let source = self.sources.iter().find(|s| s.socket == socket);
        match source.and_then(|source| self.unit_status(source)) {
            Some(VmStatus::Stopped | VmStatus::Stopping) => {
                Err(DomainError::VmUnreachable("the service is stopped".into()))
            }
            _ => Ok(()),
        }
    }
}

impl EngineRepository for LinuxEngines {
    fn list_engines(&self) -> Result<Vec<Engine>> {
        let engine = |source: &Source| {
            let unit = self.unit_status(source);
            let controllable = unit.is_some();
            let status = unit.or_else(|| source.socket.exists().then_some(VmStatus::Running))?;
            Some(Engine {
                name: source.name.into(),
                status,
                endpoint: Endpoint::Unix(source.socket.clone()),
                controllable,
            })
        };
        let engines: Vec<_> = self.sources.iter().filter_map(engine).collect();
        if engines.is_empty() {
            return Err(DomainError::EngineNotFound);
        }
        Ok(engines)
    }

    fn run(&self, name: &str, action: VmAction) -> Result<()> {
        let source = self.sources.iter().find(|s| s.name == name);
        let source =
            source.ok_or_else(|| DomainError::Command(format!("Unknown engine: {name:?}")))?;
        let stop = action == VmAction::Stop;
        let output = self.systemctl(&action_args(source, action))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let message = stderr.lines().rfind(|line| !line.trim().is_empty());
            return Err(DomainError::Command(match message {
                Some(line) => line.trim().into(),
                None => format!("systemctl failed: {}", output.status),
            }));
        }
        if stop {
            return Ok(());
        }
        // Said now, or the caller would wait in vain for Docker to answer.
        match UnixStream::connect(&source.socket) {
            Err(e) if e.kind() == ErrorKind::PermissionDenied => Err(mapping::permission_denied()),
            _ => Ok(()),
        }
    }
}

fn action_args(source: &Source, action: VmAction) -> Vec<&'static str> {
    let mut args = Vec::new();
    if source.user {
        args.push("--user");
    }
    args.push(match action {
        VmAction::Start => "start",
        VmAction::Stop => "stop",
        VmAction::Restart => "restart",
    });
    if action == VmAction::Stop && !source.user {
        // Left running, the socket would start the service at the next connection.
        args.push("docker.socket");
    }
    args.push(source.unit);
    args
}

/// Reads `systemctl show --property=LoadState,ActiveState`.
fn parse_unit(output: &str) -> Option<VmStatus> {
    let value = |key: &str| {
        let mut lines = output.lines();
        lines.find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
    };
    if value("LoadState")? != "loaded" {
        return None;
    }
    Some(match value("ActiveState")? {
        "active" | "reloading" | "refreshing" => VmStatus::Running,
        "activating" => VmStatus::Starting,
        "deactivating" => VmStatus::Stopping,
        _ => VmStatus::Stopped,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::net::UnixListener;

    use super::*;
    use crate::testing::{EXEC, temp_dir, write_file};

    fn unit(load: &str, active: &str) -> Option<VmStatus> {
        parse_unit(&format!("LoadState={load}\nActiveState={active}\n"))
    }

    #[test]
    fn parses_unit_states() {
        for (active, status) in [
            ("active", VmStatus::Running),
            ("reloading", VmStatus::Running),
            ("activating", VmStatus::Starting),
            ("deactivating", VmStatus::Stopping),
            ("inactive", VmStatus::Stopped),
            ("failed", VmStatus::Stopped),
        ] {
            assert_eq!(unit("loaded", active), Some(status), "{active}");
        }
        assert_eq!(unit("not-found", "inactive"), None);
        assert_eq!(unit("masked", "inactive"), None);
        assert_eq!(parse_unit(""), None);
        // The order is systemd's.
        assert_eq!(
            parse_unit("ActiveState=active\nLoadState=loaded"),
            Some(VmStatus::Running)
        );
    }

    #[test]
    fn action_argv() {
        let engines =
            LinuxEngines::new(vec![], "/s".into(), Some("/run/u".into()), Path::new("/h"));
        let args = |name: &str, action| {
            let source = engines.sources.iter().find(|s| s.name == name).unwrap();
            action_args(source, action).join(" ")
        };
        use VmAction::*;
        assert_eq!(args("system", Start), "start docker.service");
        assert_eq!(args("system", Stop), "stop docker.socket docker.service");
        assert_eq!(args("system", Restart), "restart docker.service");
        assert_eq!(args("rootless", Stop), "--user stop docker.service");
        assert_eq!(
            args("docker-desktop", Start),
            "--user start docker-desktop.service"
        );
    }

    /// Engines in `dir`, with `script` as `systemctl` if there is one.
    fn engines(dir: &Path, script: Option<&str>) -> LinuxEngines {
        if let Some(script) = script {
            let script = format!("#!/bin/sh\n{script}\n");
            write_file(&dir.join("systemctl"), &script, 0o755);
        }
        LinuxEngines::new(
            vec![dir.to_path_buf()],
            dir.join("docker.sock"),
            Some(dir.join("run")),
            dir,
        )
    }

    #[test]
    fn without_systemd_a_socket_means_running_and_connect_only() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("without_systemd");
        let offline = "echo 'System has not been booted with systemd' >&2; exit 1";
        for script in [None, Some(offline)] {
            let engines = engines(&dir, script);
            let _ = fs::remove_file(dir.join("docker.sock"));
            assert_eq!(engines.list_engines(), Err(DomainError::EngineNotFound));
            write_file(&dir.join("docker.sock"), "", 0o600);
            let system = Engine {
                name: "system".into(),
                status: VmStatus::Running,
                endpoint: Endpoint::Unix(dir.join("docker.sock")),
                controllable: false,
            };
            assert_eq!(engines.list_engines(), Ok(vec![system]));
            assert_eq!(engines.check_not_stopped(&dir.join("docker.sock")), Ok(()));
        }
    }

    #[test]
    fn lists_units_without_connecting() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("lists_units_without_connecting");
        // docker.service is stopped, the user's docker.service is unknown, Docker Desktop runs.
        let script = r#"case "$*" in
            "show --property=LoadState,ActiveState docker.service") echo LoadState=loaded; echo ActiveState=inactive;;
            "--user show --property=LoadState,ActiveState docker-desktop.service") echo LoadState=loaded; echo ActiveState=active;;
            *) echo LoadState=not-found; echo ActiveState=inactive;;
        esac"#;
        let engines = engines(&dir, Some(script));
        let socket = dir.join("docker.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();

        let listed = engines.list_engines().unwrap();
        let got: Vec<_> = listed
            .iter()
            .map(|e| (&*e.name, e.status.clone(), e.controllable))
            .collect();
        let expected = [
            ("system", VmStatus::Stopped, true),
            ("docker-desktop", VmStatus::Running, true),
        ];
        assert_eq!(got, expected);
        assert!(matches!(
            engines.check_not_stopped(&socket),
            Err(DomainError::VmUnreachable(_))
        ));
        let desktop = dir.join(".docker/desktop/docker.sock");
        assert_eq!(engines.check_not_stopped(&desktop), Ok(()));
        let accepted = listener.accept().map(drop).map_err(|e| e.kind());
        assert_eq!(accepted, Err(ErrorKind::WouldBlock));
    }

    #[test]
    fn run_reports_what_systemctl_says() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("run_reports_what_systemctl_says");
        let log = dir.join("log");
        let run = |script: &str, name: &str, action| engines(&dir, Some(script)).run(name, action);
        let record = format!("echo \"$*\" >> '{}'", log.display());
        let listener = UnixListener::bind(dir.join("docker.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(run(&record, "system", VmAction::Stop), Ok(()));
        // Connecting would start it again.
        let accepted = listener.accept().map(drop).map_err(|e| e.kind());
        assert_eq!(accepted, Err(ErrorKind::WouldBlock));
        assert_eq!(run(&record, "rootless", VmAction::Start), Ok(()));
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "stop docker.socket docker.service\n--user start docker.service\n"
        );
        let denied = "echo 'Failed to start docker.service: Access denied' >&2; echo >&2; exit 4";
        assert_eq!(
            run(denied, "system", VmAction::Start),
            Err(DomainError::Command(
                "Failed to start docker.service: Access denied".into()
            ))
        );
        assert_eq!(
            run("exit 3", "system", VmAction::Start),
            Err(DomainError::Command(
                "systemctl failed: exit status: 3".into()
            ))
        );
        assert!(run(&record, "default", VmAction::Start).is_err());
    }
}
