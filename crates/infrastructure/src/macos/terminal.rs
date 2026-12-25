use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use domain::{DomainError, Endpoint, Result, Terminal, TerminalLauncher};

use crate::paths;

/// Prefers bash inside the container.
const SHELL: &str = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";

const TERMINAL_APP_SCRIPT: &str = r#"on run argv
    set shellCommand to item 1 of argv
    tell application "Terminal"
        do script shellCommand
        activate
    end tell
end run"#;

const ITERM2_SCRIPT: &str = r#"on run argv
    set shellCommand to item 1 of argv
    tell application "iTerm"
        activate
        set newWindow to (create window with default profile)
        tell current session of newWindow to write text shellCommand
    end tell
end run"#;

pub struct MacTerminal {
    applications: PathBuf,
    /// Holds the name of the chosen terminal.
    settings: PathBuf,
    /// Where `docker` is looked up.
    dirs: Vec<PathBuf>,
}

impl MacTerminal {
    pub fn from_env() -> Self {
        let home = std::env::home_dir().unwrap_or_default();
        Self {
            applications: "/Applications".into(),
            settings: home.join("Library/Application Support/moorage/terminal"),
            dirs: paths::search_dirs(std::env::var("PATH").ok().as_deref()),
        }
    }
}

impl TerminalLauncher for MacTerminal {
    fn available(&self) -> Vec<Terminal> {
        let installed = |app: &str| self.applications.join(app).is_dir();
        let mut terminals = vec![Terminal::TerminalApp];
        if installed("iTerm.app") {
            terminals.push(Terminal::ITerm2);
        }
        if installed("Ghostty.app") {
            terminals.push(Terminal::Ghostty);
        }
        terminals
    }

    fn chosen(&self) -> Terminal {
        let name = fs::read_to_string(&self.settings).unwrap_or_default();
        let mut terminals = self.available().into_iter();
        let chosen = terminals.find(|t| t.name() == name.trim());
        chosen.unwrap_or(Terminal::TerminalApp)
    }

    fn choose(&self, terminal: Terminal) -> Result<()> {
        let dir = self.settings.parent().map_or(Ok(()), fs::create_dir_all);
        dir.and_then(|()| fs::write(&self.settings, terminal.name()))
            .map_err(|e| DomainError::Command(format!("Could not save the terminal choice: {e}")))
    }

    fn open_shell(
        &self,
        terminal: Terminal,
        endpoint: &Endpoint,
        container_id: &str,
    ) -> Result<()> {
        let Endpoint::Unix(socket) = endpoint else {
            return Err(DomainError::Command(format!(
                "No shell for {endpoint:?} on macOS."
            )));
        };
        let docker = paths::find_binary("docker", &self.dirs)
            .ok_or_else(|| DomainError::Command("The docker command was not found.".into()))?;
        let command = shell_command(&docker, socket, container_id)?;
        let (program, args) = launch(terminal, &command);
        let failed = |why: &str| {
            DomainError::Command(format!(
                "Could not open {}: {}",
                terminal.name(),
                why.trim()
            ))
        };
        let output = Command::new(program).args(args).output();
        let output = output.map_err(|e| failed(&e.to_string()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(failed(&String::from_utf8_lossy(&output.stderr)))
        }
    }
}

/// The program and arguments that run `command` in a new window.
fn launch(terminal: Terminal, command: &str) -> (&'static str, Vec<&str>) {
    let osascript = |script| ("/usr/bin/osascript", vec!["-e", script, command]);
    match terminal {
        Terminal::ITerm2 => osascript(ITERM2_SCRIPT),
        // shortcut: needs Ghostty 1.2+, as 1.1 joins the words after `-e` and so breaks the
        // quoting; pass one joined string if 1.1 must work.
        Terminal::Ghostty => (
            "/usr/bin/open",
            vec!["-na", "Ghostty", "--args", "-e", "/bin/sh", "-c", command],
        ),
        // `TerminalApp`; the rest are not offered on macOS.
        _ => osascript(TERMINAL_APP_SCRIPT),
    }
}

pub fn shell_command(docker: &Path, socket: &Path, container_id: &str) -> Result<String> {
    let valid = container_id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && container_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if !valid {
        return Err(DomainError::Command(format!(
            "Invalid container id: {container_id:?}"
        )));
    }
    let text = |path: &Path| {
        let not_utf8 = || DomainError::Command(format!("Path is not UTF-8: {path:?}"));
        path.to_str().map(String::from).ok_or_else(not_utf8)
    };
    Ok(format!(
        "{} -H {} exec -it {container_id} /bin/sh -c {}",
        quote(&text(docker)?),
        quote(&format!("unix://{}", text(socket)?)),
        quote(SHELL)
    ))
}

/// As one word for a POSIX shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{temp_dir, write_file};

    #[test]
    fn shell_command_quotes_socket_path() {
        let docker = Path::new("/opt/local/bin/docker");
        let socket = Path::new("/Users/o'neil/my colima/docker.sock");
        let command = shell_command(docker, socket, "3f2a_b.c-d").unwrap();
        assert_eq!(
            command,
            r"'/opt/local/bin/docker' -H 'unix:///Users/o'\''neil/my colima/docker.sock' exec -it 3f2a_b.c-d /bin/sh -c 'if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi'"
        );
    }

    #[test]
    fn quoted_command_reaches_docker_intact() {
        // A stand-in for docker that prints its arguments.
        let dir = temp_dir("quoted command's dir $HOME `x`");
        let docker = dir.join("docker");
        write_file(&docker, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n", 0o755);
        let socket = dir.join("docker.sock");
        let command = shell_command(&docker, &socket, "abc").unwrap();
        let output = Command::new("/bin/sh").arg("-c").arg(command).output();
        let output = String::from_utf8(output.unwrap().stdout).unwrap();
        let host = format!("unix://{}", socket.display());
        let script = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";
        let expected = ["-H", &host, "exec", "-it", "abc", "/bin/sh", "-c", script];
        assert_eq!(output.lines().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn shell_command_rejects_injection() {
        let command = |id| shell_command(Path::new("/docker"), Path::new("/sock"), id);
        for id in ["abc; rm -rf /", "-x", "", "$(id)", "a\nb", "é"] {
            assert!(command(id).is_err(), "{id:?}");
        }
        assert!(command("0a").is_ok());
    }

    #[test]
    fn launch_passes_the_command_as_one_argument() {
        let command = "docker' \" & do shell script";
        for terminal in [Terminal::TerminalApp, Terminal::ITerm2] {
            let (program, args) = launch(terminal, command);
            assert_eq!(program, "/usr/bin/osascript");
            let [flag, script, last] = args[..] else {
                panic!("{args:?}")
            };
            assert_eq!((flag, last), ("-e", command));
            assert!(script.starts_with("on run argv") && !script.contains("docker"));
        }
        let (program, args) = launch(Terminal::Ghostty, command);
        assert_eq!(program, "/usr/bin/open");
        let expected = ["-na", "Ghostty", "--args", "-e", "/bin/sh", "-c", command];
        assert_eq!(args, expected);
    }

    fn terminal(test: &str, apps: &[&str]) -> MacTerminal {
        let dir = temp_dir(test);
        for app in apps {
            fs::create_dir_all(dir.join("Applications").join(app)).unwrap();
        }
        MacTerminal {
            applications: dir.join("Applications"),
            settings: dir.join("Application Support/moorage/terminal"),
            dirs: vec![dir],
        }
    }

    #[test]
    fn only_installed_terminals_are_available() {
        let none = terminal("terminals_none", &[]);
        assert_eq!(none.available(), [Terminal::TerminalApp]);
        let all = terminal("terminals_all", &["iTerm.app", "Ghostty.app"]);
        let expected = [Terminal::TerminalApp, Terminal::ITerm2, Terminal::Ghostty];
        assert_eq!(all.available(), expected);
    }

    #[test]
    fn choice_persists_and_falls_back_to_terminal_app() {
        let mac = terminal("terminal_choice", &["Ghostty.app"]);
        assert_eq!(mac.chosen(), Terminal::TerminalApp);
        mac.choose(Terminal::Ghostty).unwrap();
        assert_eq!(mac.chosen(), Terminal::Ghostty);
        // Not installed.
        mac.choose(Terminal::ITerm2).unwrap();
        assert_eq!(mac.chosen(), Terminal::TerminalApp);
        fs::write(&mac.settings, b"\xff nonsense").unwrap();
        assert_eq!(mac.chosen(), Terminal::TerminalApp);
    }

    #[test]
    fn missing_docker_is_an_error() {
        let mac = terminal("terminal_no_docker", &[]);
        let result = mac.open_shell(
            Terminal::TerminalApp,
            &Endpoint::Unix("/sock".into()),
            "abc",
        );
        assert!(matches!(result, Err(DomainError::Command(_))));
    }
}
