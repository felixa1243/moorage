// The Windows adapter adds its transports to this module and drops the `cfg`.
#[cfg(unix)]
pub mod docker;
pub mod mapping;
pub mod paths;

// One adapter per OS, each with its own `platform()`.
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub use macos::platform;

use std::sync::Arc;

use domain::{DockerConnector, EngineRepository, TerminalLauncher};

/// The ports for the OS the app runs on.
pub struct Platform {
    pub engines: Arc<dyn EngineRepository>,
    pub docker: Arc<dyn DockerConnector>,
    pub terminal: Arc<dyn TerminalLauncher>,
}

#[cfg(test)]
mod testing {
    use std::fs;
    use std::path::PathBuf;

    /// Fresh empty directory, unique per test name and process.
    pub fn temp_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("moorage-{}-{test}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    pub fn write_file(path: &std::path::Path, body: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}
