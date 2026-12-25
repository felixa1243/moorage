//! What the terminal launchers of all OSes share.

#[cfg(unix)]
use std::{fs, path::Path};

#[cfg(unix)]
use domain::Terminal;
use domain::{DomainError, Result};

/// Prefers bash inside the container.
pub const SHELL: &str = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";

/// Rejects what docker or a shell could read as anything but an id.
pub fn check_container_id(id: &str) -> Result<()> {
    let valid = id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if valid {
        Ok(())
    } else {
        Err(DomainError::Command(format!(
            "Invalid container id: {id:?}"
        )))
    }
}

#[cfg(unix)]
pub fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| DomainError::Command(format!("Path is not UTF-8: {path:?}")))
}

/// The choice saved in `settings`, if it is one of `available`.
#[cfg(unix)]
pub fn saved(settings: &Path, available: &[Terminal]) -> Option<Terminal> {
    let name = fs::read_to_string(settings).unwrap_or_default();
    let mut terminals = available.iter().copied();
    terminals.find(|t| t.name() == name.trim())
}

#[cfg(unix)]
pub fn save(settings: &Path, terminal: Terminal) -> Result<()> {
    let dir = settings.parent().map_or(Ok(()), fs::create_dir_all);
    dir.and_then(|()| fs::write(settings, terminal.name()))
        .map_err(|e| DomainError::Command(format!("Could not save the terminal choice: {e}")))
}

/// Reports a terminal that fails at once. One that does not may run until its window closes, so
/// it is left alone.
#[cfg(not(target_os = "macos"))]
pub fn settle(mut child: std::process::Child) -> std::result::Result<(), String> {
    for _ in 0..10 {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(status.to_string()),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(error) => return Err(error.to_string()),
        }
    }
    std::thread::spawn(move || child.wait());
    Ok(())
}
