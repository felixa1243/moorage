use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use domain::{DomainError, Endpoint, Result, Terminal, TerminalLauncher};

use crate::paths;
use crate::terminal::{SHELL, check_container_id, save, saved, utf8};

/// Each with its program and the option that ends its own options.
const TERMINALS: [(Terminal, &str, Option<&str>); 7] = [
    (Terminal::GnomeTerminal, "gnome-terminal", Some("--")),
    (Terminal::Konsole, "konsole", Some("-e")),
    (Terminal::XfceTerminal, "xfce4-terminal", Some("-x")),
    (Terminal::Kitty, "kitty", None),
    (Terminal::Alacritty, "alacritty", Some("-e")),
    (Terminal::Ghostty, "ghostty", Some("-e")),
    (Terminal::XTerminal, "x-terminal-emulator", Some("-e")),
];

pub struct LinuxTerminal {
    /// Holds the name of the chosen terminal.
    settings: PathBuf,
    /// Where `docker` and the terminals are looked up.
    dirs: Vec<PathBuf>,
}

impl LinuxTerminal {
    pub fn from_env() -> Self {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        // The XDG spec says to ignore a relative path.
        let config = config.filter(|dir| dir.is_absolute());
        let config =
            config.unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".config"));
        Self {
            settings: config.join("moorage/terminal"),
            dirs: paths::search_dirs(std::env::var("PATH").ok().as_deref()),
        }
    }
}

impl TerminalLauncher for LinuxTerminal {
    fn available(&self) -> Vec<Terminal> {
        let installed = |program| paths::find_binary(program, &self.dirs).is_some();
        let terminals = TERMINALS
            .iter()
            .filter(|(_, program, _)| installed(program));
        terminals.map(|(terminal, ..)| *terminal).collect()
    }

    fn chosen(&self) -> Terminal {
        let available = self.available();
        let chosen = saved(&self.settings, &available).or(available.first().copied());
        chosen.unwrap_or(Terminal::XTerminal)
    }

    fn choose(&self, terminal: Terminal) -> Result<()> {
        save(&self.settings, terminal)
    }

    fn open_shell(
        &self,
        terminal: Terminal,
        endpoint: &Endpoint,
        container_id: &str,
    ) -> Result<()> {
        let Endpoint::Unix(socket) = endpoint else {
            return Err(DomainError::Command(format!(
                "No shell for {endpoint:?} on Linux."
            )));
        };
        let failed =
            |why: &str| DomainError::Command(format!("Could not open {}: {why}", terminal.name()));
        let docker = paths::find_binary("docker", &self.dirs)
            .ok_or_else(|| DomainError::Command("The docker command was not found.".into()))?;
        let (program, args) = launch(terminal, &docker, socket, container_id)?;
        let program = paths::find_binary(program, &self.dirs)
            .ok_or_else(|| failed("no terminal was found."))?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            // Ctrl+C where Moorage was started must not close the window.
            .process_group(0)
            .spawn()
            .map_err(|e| failed(&e.to_string()))?;
        // Some terminals run until their window closes, so only wait for an early failure.
        for _ in 0..10 {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => return Err(failed(&status.to_string())),
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(error) => return Err(failed(&error.to_string())),
            }
        }
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// The program and arguments that open a shell of the container in a new window.
fn launch(
    terminal: Terminal,
    docker: &Path,
    socket: &Path,
    container_id: &str,
) -> Result<(&'static str, Vec<String>)> {
    check_container_id(container_id)?;
    let known = TERMINALS.iter().find(|(known, ..)| *known == terminal);
    let (_, program, option) = known.ok_or_else(|| {
        DomainError::Command(format!("{} does not run on Linux.", terminal.name()))
    })?;
    let host = format!("unix://{}", utf8(socket)?);
    let command = [
        utf8(docker)?,
        "-H",
        &host,
        "exec",
        "-it",
        container_id,
        "/bin/sh",
        "-c",
        SHELL,
    ];
    let args = option.iter().copied().chain(command);
    Ok((program, args.map(String::from).collect()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::{EXEC, temp_dir, write_file};

    fn terminal(test: &str, programs: &[&str]) -> LinuxTerminal {
        let dir = temp_dir(test);
        for program in programs {
            write_file(&dir.join(program), "#!/bin/sh\n", 0o755);
        }
        LinuxTerminal {
            settings: dir.join("config/moorage/terminal"),
            dirs: vec![dir],
        }
    }

    #[test]
    fn launch_argv() {
        let docker = Path::new("/opt/my docker");
        let socket = Path::new("/home/o'neil/$x/docker.sock");
        let command = [
            "/opt/my docker",
            "-H",
            "unix:///home/o'neil/$x/docker.sock",
            "exec",
            "-it",
            "3f2a",
            "/bin/sh",
            "-c",
            SHELL,
        ];
        for (terminal, program, option) in [
            (Terminal::GnomeTerminal, "gnome-terminal", &["--"][..]),
            (Terminal::Konsole, "konsole", &["-e"]),
            (Terminal::XfceTerminal, "xfce4-terminal", &["-x"]),
            (Terminal::Kitty, "kitty", &[]),
            (Terminal::Alacritty, "alacritty", &["-e"]),
            (Terminal::Ghostty, "ghostty", &["-e"]),
            (Terminal::XTerminal, "x-terminal-emulator", &["-e"]),
        ] {
            let (got, args) = launch(terminal, docker, socket, "3f2a").unwrap();
            assert_eq!(got, program);
            assert_eq!(args, [option, &command].concat(), "{program}");
        }
        assert!(launch(Terminal::ITerm2, docker, socket, "3f2a").is_err());
        assert!(launch(Terminal::Kitty, docker, socket, "--privileged").is_err());
    }

    #[test]
    fn offers_installed_terminals_and_keeps_the_choice() {
        let none = terminal("linux_terminals_none", &[]);
        assert_eq!(none.available(), []);
        assert_eq!(none.chosen(), Terminal::XTerminal);

        let some = terminal("linux_terminals", &["kitty", "x-terminal-emulator"]);
        assert_eq!(some.available(), [Terminal::Kitty, Terminal::XTerminal]);
        assert_eq!(some.chosen(), Terminal::Kitty);
        some.choose(Terminal::XTerminal).unwrap();
        assert_eq!(some.chosen(), Terminal::XTerminal);
        // Not installed.
        some.choose(Terminal::Konsole).unwrap();
        assert_eq!(some.chosen(), Terminal::Kitty);
    }

    #[test]
    fn open_shell_runs_the_terminal_and_reports_failure() {
        let _exec = EXEC.lock().unwrap_or_else(|e| e.into_inner());
        let linux = terminal("linux_open_shell", &["docker"]);
        let dir = linux.dirs[0].clone();
        let endpoint = Endpoint::Unix("/s".into());
        let open = || linux.open_shell(Terminal::Kitty, &endpoint, "abc");
        assert!(open().is_err(), "kitty is not installed");

        let out = dir.join("out");
        let script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", out.display());
        write_file(&dir.join("kitty"), &script, 0o755);
        assert_eq!(open(), Ok(()));
        let docker = dir.join("docker").display().to_string();
        let expected = [
            &docker,
            "-H",
            "unix:///s",
            "exec",
            "-it",
            "abc",
            "/bin/sh",
            "-c",
            SHELL,
        ];
        let args = fs::read_to_string(out).unwrap();
        assert_eq!(args.lines().collect::<Vec<_>>(), expected);

        write_file(&dir.join("kitty"), "#!/bin/sh\nexit 1\n", 0o755);
        assert_eq!(
            open(),
            Err(DomainError::Command(
                "Could not open kitty: exit status: 1".into()
            ))
        );
    }
}
