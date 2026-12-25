//! Docker Engine inside WSL 2 distributions, and Docker Desktop.
//! What does not need Windows also compiles for the tests of the other OSes.

mod bridge;
mod engines;
mod wsl;

#[cfg(windows)]
mod host;
#[cfg(windows)]
pub(crate) mod pipe;
#[cfg(windows)]
mod terminal;

/// Docker Desktop's API.
const DESKTOP_PIPE: &str = r"\\.\pipe\docker_engine";

#[cfg(windows)]
pub fn platform() -> crate::Platform {
    use std::sync::Arc;
    crate::Platform {
        engines: Arc::new(engines::WindowsEngines {
            host: host::WindowsHost::default(),
        }),
        docker: Arc::new(crate::docker::BollardConnector::default()),
        terminal: Arc::new(terminal::ConsoleLauncher),
    }
}
