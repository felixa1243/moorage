use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use domain::{DomainError, Endpoint, Result, Terminal, TerminalLauncher};

use super::{host::wsl_exe, wsl};
use crate::{paths, terminal::settle};

/// From `winbase.h`.
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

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

    fn open_shell(&self, _: Terminal, endpoint: &Endpoint, container_id: &str) -> Result<()> {
        let args = wsl::shell_args(endpoint, container_id)?;
        let failed = |why: String| DomainError::Command(format!("Could not open a shell: {why}"));
        let child = Command::new(program(endpoint)?)
            .args(args)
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
