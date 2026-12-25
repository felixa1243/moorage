use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};

use domain::{DomainError, Result};

use super::engines::Host;
use super::{DESKTOP_PIPE, wsl};

/// From `winbase.h`.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// WSL's own list of the user's distros.
const DISTROS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";

fn system_root() -> PathBuf {
    let root = std::env::var_os("SystemRoot");
    root.unwrap_or_else(|| r"C:\Windows".into()).into()
}

/// The full path, so that no other `wsl.exe` is found first.
pub fn wsl_exe() -> PathBuf {
    system_root().join(r"System32\wsl.exe")
}

/// `wsl.exe` without a window and with its output in UTF-8.
pub fn hidden_wsl(args: &[&str]) -> Command {
    let mut command = Command::new(wsl_exe());
    command
        .args(args)
        // The keep-alive outlives Moorage and would lock the folder it was started in.
        .current_dir(system_root())
        .env("WSL_UTF8", "1")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    command
}

#[derive(Default)]
pub struct WindowsHost {
    /// By distro. They outlive Moorage and then end with `dockerd`.
    keep_alive: Mutex<HashMap<String, Child>>,
}

fn failed(error: std::io::Error) -> DomainError {
    DomainError::Command(format!("Could not run wsl.exe: {error}"))
}

impl Host for WindowsHost {
    fn wsl(&self, args: &[&str]) -> Result<(bool, String)> {
        let output = hidden_wsl(args).output().map_err(failed)?;
        // Its own errors go to standard output, those of Linux programs to standard error.
        let text = [output.stdout, output.stderr].map(|bytes| wsl::decode(&bytes));
        Ok((output.status.success(), text.join("\n")))
    }

    fn has_distros(&self) -> bool {
        windows_registry::CURRENT_USER.open(DISTROS_KEY).is_ok() && wsl_exe().exists()
    }

    fn has_desktop(&self) -> bool {
        // Listed instead of opened, which would take a connection.
        let mut pipes = std::fs::read_dir(r"\\.\pipe\")
            .into_iter()
            .flatten()
            .flatten();
        let name = DESKTOP_PIPE.trim_start_matches(r"\\.\pipe\");
        pipes.any(|pipe| pipe.file_name().eq_ignore_ascii_case(name))
    }

    fn keep_alive(&self, distro: &str) -> Result<()> {
        let child = hidden_wsl(&wsl::keep_alive_args(distro))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failed)?;
        self.end_keep_alive(distro);
        let mut children = self
            .keep_alive
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        children.insert(distro.into(), child);
        Ok(())
    }

    fn end_keep_alive(&self, distro: &str) {
        let mut children = self
            .keep_alive
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(mut child) = children.remove(distro) {
            let _ = child.kill();
        }
    }
}
