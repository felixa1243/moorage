//! What `wsl.exe` prints and the arguments it gets. Distro names are always arguments of their
//! own; the scripts are constants.

use domain::{DomainError, Endpoint, Result, TerminalJob, VmAction};

use crate::terminal::{HOLD, docker_args};

pub const LIST: [&str; 2] = ["-l", "-v"];

/// Keeps the distro up while `dockerd` runs: WSL shuts down a distro without a client, whatever
/// runs in it. It outlives Moorage, so containers do too, and ends by itself within about 30 s of
/// `dockerd`, however that was stopped. The slack is for a restart.
const KEEP_ALIVE: &str = "n=0; while [ $n -lt 6 ]; do sleep 5; \
     if pidof dockerd >/dev/null; then n=0; else n=$((n+1)); fi; done";

/// Succeeds if the distro's own Docker Engine runs and has the socket. With the WSL integration of
/// Docker Desktop, the socket leads to Desktop's engine instead: its proxy in the distro creates it,
/// and some setups link to it. Without the check for `dockerd`, systemd's docker.socket would start
/// a stopped one again.
macro_rules! own_engine {
    () => {
        "[ ! -L /var/run/docker.sock ] && pidof dockerd >/dev/null && \
         ! pidof docker-desktop-user-distro >/dev/null"
    };
}
const STATUS: &str = own_engine!();

/// Without `-H`, `docker` follows the context or `DOCKER_HOST` of the user, which may lead to
/// another computer.
const DIAL: &str = concat!(
    own_engine!(),
    " && exec docker -H unix:///var/run/docker.sock system dial-stdio"
);

/// Passes its arguments on to `docker`. They stay whole without quotes, which Windows would need
/// escaped, because nothing is split or expanded.
const EXEC: &str = concat!(
    own_engine!(),
    " && set -f && IFS= && exec docker -H unix:///var/run/docker.sock $@"
);

#[derive(Debug, PartialEq)]
pub struct Distro {
    pub name: String,
    pub running: bool,
}

/// `wsl.exe` prints UTF-16LE unless it knows `WSL_UTF8`; programs in a distro print UTF-8.
pub fn decode(bytes: &[u8]) -> String {
    let text = if bytes.contains(&0) {
        let (units, _) = bytes.as_chunks::<2>();
        String::from_utf16_lossy(
            &units
                .iter()
                .map(|u| u16::from_le_bytes(*u))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.trim_start_matches('\u{feff}').into()
}

/// Reads `wsl -l -v`. Leaves out WSL 1, which cannot run Docker Engine, and the distros of
/// Docker Desktop.
pub fn parse_list(output: &str) -> Vec<Distro> {
    let distro = |line: &str| {
        // From the right, as the name may hold spaces.
        let (rest, version) = line.trim_end().rsplit_once(char::is_whitespace)?;
        let (name, state) = rest.trim_end().rsplit_once(char::is_whitespace)?;
        let name = name.trim_start();
        let name = name.strip_prefix("* ").unwrap_or(name).trim();
        // The header has no number.
        (version == "2" && !name.is_empty() && !name.starts_with("docker-desktop")).then(|| {
            Distro {
                name: name.into(),
                running: state == "Running",
            }
        })
    };
    output.lines().filter_map(distro).collect()
}

/// Succeeds if the distro's own Docker Engine runs.
pub fn status_args(distro: &str) -> [&str; 6] {
    ["-d", distro, "--exec", "sh", "-c", STATUS]
}

pub fn service_args<'a>(distro: &'a str, action: &VmAction) -> [&'a str; 8] {
    let action = match action {
        VmAction::Start => "start",
        VmAction::Stop => "stop",
        VmAction::Restart => "restart",
    };
    [
        "-d", distro, "-u", "root", "--exec", "service", "docker", action,
    ]
}

pub fn keep_alive_args(distro: &str) -> [&str; 6] {
    ["-d", distro, "--exec", "sh", "-c", KEEP_ALIVE]
}

/// Connects standard input and output to the Docker API.
pub fn dial_args(distro: &str) -> [&str; 6] {
    ["-d", distro, "--exec", "sh", "-c", DIAL]
}

/// The arguments of `wsl.exe`, or of `docker.exe` for a pipe, that do `job`.
pub fn job_args(endpoint: &Endpoint, job: &TerminalJob) -> Result<Vec<String>> {
    let host;
    let engine: Vec<&str> = match endpoint {
        Endpoint::Wsl(distro) => {
            let mut words = vec!["-d", distro, "--exec"];
            if matches!(job, TerminalJob::Rebuild(_)) {
                words.extend(["sh", "-c", HOLD, "sh"]);
            }
            words.extend(["sh", "-c", EXEC, "sh"]);
            words
        }
        Endpoint::Pipe(name) => {
            host = format!("npipe://{}", name.replace('\\', "/"));
            vec!["-H", &host]
        }
        Endpoint::Unix(_) => {
            let message = format!("No terminal for {endpoint:?} on Windows.");
            return Err(DomainError::Command(message));
        }
    };
    let engine = engine.into_iter().map(String::from);
    Ok(engine.chain(docker_args(job)?).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::SHELL;

    const LISTING: &str = "  NAME                   STATE           VERSION\r\n\
        * Ubuntu                 Running         2\r\n\
        \x20 My Distro 2            Stopped         2\r\n\
        \x20 Débian-日本            Running         2\r\n\
        \x20 Moving                 Converting      2\r\n\
        \x20 Old                    Running         1\r\n\
        \x20 docker-desktop         Running         2\r\n\
        \x20 docker-desktop-data    Stopped         2\r\n";

    #[test]
    fn parses_wsl_list() {
        let distro = |name: &str, running| Distro {
            name: name.into(),
            running,
        };
        let expected = [
            distro("Ubuntu", true),
            distro("My Distro 2", false),
            distro("Débian-日本", true),
            distro("Moving", false),
        ];
        let utf16: Vec<u8> = LISTING.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let with_bom = [&[0xff, 0xfe], &*utf16].concat();
        for bytes in [LISTING.as_bytes(), &utf16, &with_bom] {
            assert_eq!(parse_list(&decode(bytes)), expected);
        }
        let none = "Windows Subsystem for Linux has no installed distributions.\r\n\
             You can resolve this by installing a distribution:\r\n\r\n";
        assert_eq!(parse_list(none), []);
        assert_eq!(parse_list(""), []);
    }

    #[test]
    fn service_argv() {
        let args = |action| service_args("My Distro", &action);
        let start = "-d|My Distro|-u|root|--exec|service|docker|start";
        assert_eq!(args(VmAction::Start).join("|"), start);
        assert_eq!(args(VmAction::Stop)[5..], ["service", "docker", "stop"]);
        assert_eq!(args(VmAction::Restart)[7], "restart");
    }

    #[test]
    fn shell_argv() {
        let args = |endpoint, id: &str| {
            job_args(&endpoint, &TerminalJob::Shell(id.into())).map(|args| args.join("|"))
        };
        let exec = format!("exec|-it|0a1b|/bin/sh|-c|{SHELL}");
        assert_eq!(
            args(Endpoint::Wsl("My Distro".into()), "0a1b"),
            Ok(format!("-d|My Distro|--exec|sh|-c|{EXEC}|sh|{exec}"))
        );
        let desktop = || Endpoint::Pipe(crate::windows::DESKTOP_PIPE.into());
        assert_eq!(
            args(desktop(), "0a1b"),
            Ok(format!("-H|npipe:////./pipe/docker_engine|{exec}"))
        );
        assert!(args(desktop(), "--privileged").is_err());
        assert!(args(Endpoint::Unix("/s".into()), "0a1b").is_err());
    }

    #[test]
    fn scripts_check_the_engine_first() {
        let first = format!("{STATUS} && ");
        assert_eq!(
            DIAL.strip_prefix(&first),
            Some("exec docker -H unix:///var/run/docker.sock system dial-stdio")
        );
        assert!(EXEC.starts_with(&first));
        assert_eq!(status_args("My Distro")[5], STATUS);
    }

    #[cfg(unix)]
    #[test]
    fn engine_of_docker_desktop_is_not_the_distros() {
        let dir = crate::testing::temp_dir("engine_of_docker_desktop");
        let socket = dir.join("docker.sock");
        let runs = |processes: &str| {
            let pidof =
                format!("pidof() {{ case ' {processes} ' in *\" $1 \"*) ;; *) false;; esac; }}");
            let script = STATUS.replace("/var/run/docker.sock", socket.to_str().unwrap());
            let mut sh = std::process::Command::new("sh");
            let status = sh.args(["-c", &format!("{pidof}; {script}")]).status();
            status.unwrap().success()
        };
        assert!(!runs(""));
        assert!(runs("dockerd"));
        assert!(!runs("dockerd docker-desktop-user-distro"));
        std::os::unix::fs::symlink("/mnt/wsl/docker.sock", &socket).unwrap();
        assert!(!runs("dockerd"));
    }

    /// Each argument must arrive as it is, without quotes in the script.
    #[cfg(unix)]
    #[test]
    fn shell_script_keeps_the_arguments() {
        let (_, exec) = EXEC.split_once("&& set").unwrap();
        let script = format!("set{exec}").replace("exec docker", "printf [%s]");
        let mut sh = std::process::Command::new("sh");
        let sh = sh.args(["-c", &script, "sh", "exec", "a  b * c", SHELL]);
        let printed = String::from_utf8(sh.output().unwrap().stdout).unwrap();
        assert_eq!(
            printed,
            format!("[-H][unix:///var/run/docker.sock][exec][a  b * c][{SHELL}]")
        );
    }

    #[test]
    fn distro_names_stay_out_of_the_scripts() {
        let name = "a'; reboot; '";
        for args in [keep_alive_args(name), dial_args(name), status_args(name)] {
            assert_eq!(args[..5], ["-d", name, "--exec", "sh", "-c"]);
            assert!(!args[5].contains("reboot"));
            // Windows would need them escaped.
            assert!(!args[5].contains(['"', '\\']));
        }
    }
}
