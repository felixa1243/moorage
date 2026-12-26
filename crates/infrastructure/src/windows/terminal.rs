use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use domain::{DomainError, Endpoint, Result, Terminal, TerminalJob, TerminalLauncher};

use super::{host::wsl_exe, wsl};
use crate::{paths, terminal::settle};

/// From `winbase.h`.
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

const HELD: &str = "$a = ConvertFrom-Json $env:MOORAGE_ARGS; & $env:MOORAGE_DOCKER $a";

/// Opens the console that Windows is set to use, so there is nothing to choose.
pub struct ConsoleLauncher;

impl TerminalLauncher for ConsoleLauncher {
    fn available(&self) -> Vec<Terminal> {
        vec![Terminal::Console]
    }

    fn chosen(&self) -> Terminal {
        Terminal::Console
    }

    fn choose(&self, _: Terminal) -> Result<()> {
        Ok(())
    }

    fn open(&self, _: Terminal, endpoint: &Endpoint, job: &TerminalJob) -> Result<()> {
        let args = wsl::job_args(endpoint, job)?;
        let failed = |why: String| DomainError::Command(format!("Could not open a console: {why}"));
        let mut command = match (endpoint, job) {
            // Docker Desktop's `docker.exe` runs without a shell that could keep the window open.
            (Endpoint::Pipe(_), TerminalJob::Rebuild(_)) => {
                let args = serde_json::to_string(&args).map_err(|e| failed(e.to_string()))?;
                let mut command = Command::new("powershell.exe");
                // The values travel in the environment, so none of them is read as script.
                command
                    .args(["-NoProfile", "-NoExit", "-Command", HELD])
                    .env("MOORAGE_DOCKER", program(endpoint)?)
                    .env("MOORAGE_ARGS", args);
                command
            }
            _ => {
                let mut command = Command::new(program(endpoint)?);
                command.args(args);
                command
            }
        };
        let child = command
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|e| failed(e.to_string()))?;
        settle(child).map_err(failed)
    }
}

fn program(endpoint: &Endpoint) -> Result<PathBuf> {
    if !matches!(endpoint, Endpoint::Pipe(_)) {
        return Ok(wsl_exe());
    }
    let dirs = paths::search_dirs(std::env::var("PATH").ok().as_deref());
    paths::find_binary("docker", &dirs)
        .ok_or_else(|| DomainError::Command("The docker command was not found.".into()))
}
