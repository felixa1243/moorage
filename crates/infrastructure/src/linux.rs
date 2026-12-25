pub mod engines;
pub mod terminal;

use std::sync::Arc;

use crate::{Platform, docker::BollardConnector};

pub fn platform() -> Platform {
    let engines = Arc::new(engines::LinuxEngines::from_env());
    let guard = engines.clone();
    Platform {
        engines,
        docker: Arc::new(BollardConnector {
            guard: Some(Arc::new(move |socket| guard.check_not_stopped(socket))),
        }),
        terminal: Arc::new(terminal::LinuxTerminal::from_env()),
    }
}
