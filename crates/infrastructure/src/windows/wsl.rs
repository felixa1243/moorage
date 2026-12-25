//! What `wsl.exe` prints and the arguments it gets. Distro names are always arguments of their
//! own; the scripts are constants.

use domain::{DomainError, Endpoint, Result, VmAction};

use crate::terminal::{SHELL, check_container_id};

pub const LIST: [&str; 2] = ["-l", "-v"];

/// Keeps the distro up while `dockerd` runs: WSL shuts down a distro without a client, whatever
/// runs in it. It outlives Moorage, so containers do too, and ends by itself within about 30 s of
/// `dockerd`, however that was stopped. The slack is for a restart.
const KEEP_ALIVE: &str = "n=0; while [ $n -lt 6 ]; do sleep 5; \
     if pidof dockerd >/dev/null; then n=0; else n=$((n+1)); fi; done";

/// Docker Engine of the distro itself. Without it, `docker` follows the context or `DOCKER_HOST`
/// of the user, which may lead to another computer.
const HOST: &str = "unix:///var/run/docker.sock";

/// Without `pidof`, systemd's docker.socket would start a stopped `dockerd` again.
const DIAL: &str = "pidof dockerd >/dev/null && \
     exec docker -H unix:///var/run/docker.sock system dial-stdio";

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

/// Succeeds if Docker Engine runs in the distro.
pub fn status_args(distro: &str) -> [&str; 5] {
    ["-d", distro, "--exec", "pidof", "dockerd"]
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

/// The arguments of `wsl.exe`, or of `docker.exe` for a pipe, that open a shell of the container.
pub fn shell_args(endpoint: &Endpoint, container_id: &str) -> Result<Vec<String>> {
    check_container_id(container_id)?;
    let host;
    let engine: &[&str] = match endpoint {
        Endpoint::Wsl(distro) => &["-d", distro, "--exec", "docker", "-H", HOST],
        Endpoint::Pipe(name) => {
            host = format!("npipe://{}", name.replace('\\', "/"));
            &["-H", &host]
        }
        Endpoint::Unix(_) => {
            let message = format!("No shell for {endpoint:?} on Windows.");
            return Err(DomainError::Command(message));
        }
    };
    let exec = ["exec", "-it", container_id, "/bin/sh", "-c", SHELL];
    Ok(engine.iter().chain(&exec).map(|s| s.to_string()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let args = |endpoint, id| shell_args(&endpoint, id).map(|args| args.join("|"));
        let exec = format!("exec|-it|0a1b|/bin/sh|-c|{SHELL}");
        assert_eq!(
            args(Endpoint::Wsl("My Distro".into()), "0a1b"),
            Ok(format!(
                "-d|My Distro|--exec|docker|-H|unix:///var/run/docker.sock|{exec}"
            ))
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
    fn dials_the_engine_of_the_distro() {
        assert!(DIAL.ends_with(&format!(" docker -H {HOST} system dial-stdio")));
    }

    #[test]
    fn distro_names_stay_out_of_the_scripts() {
        let name = "a'; reboot; '";
        for args in [keep_alive_args(name), dial_args(name)] {
            assert_eq!(args[..5], ["-d", name, "--exec", "sh", "-c"]);
            assert!(!args[5].contains("reboot"));
            // Windows would need them escaped.
            assert!(!args[5].contains(['"', '\\']));
        }
    }
}
