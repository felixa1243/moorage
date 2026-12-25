//! What the terminal launchers of all OSes share.

use std::fs;
use std::path::Path;

use domain::{DomainError, Result, Terminal};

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

pub fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| DomainError::Command(format!("Path is not UTF-8: {path:?}")))
}

/// The choice saved in `settings`, if it is one of `available`.
pub fn saved(settings: &Path, available: &[Terminal]) -> Option<Terminal> {
    let name = fs::read_to_string(settings).unwrap_or_default();
    let mut terminals = available.iter().copied();
    terminals.find(|t| t.name() == name.trim())
}

pub fn save(settings: &Path, terminal: Terminal) -> Result<()> {
    let dir = settings.parent().map_or(Ok(()), fs::create_dir_all);
    dir.and_then(|()| fs::write(settings, terminal.name()))
        .map_err(|e| DomainError::Command(format!("Could not save the terminal choice: {e}")))
}
