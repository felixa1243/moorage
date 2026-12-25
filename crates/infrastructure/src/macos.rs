pub mod colima_cli;
pub mod terminal;

use std::sync::Arc;

use crate::{Platform, docker::BollardConnector};

pub fn platform() -> Platform {
    Platform {
        engines: Arc::new(colima_cli::ColimaCli::from_env()),
        docker: Arc::new(BollardConnector),
        terminal: Arc::new(terminal::MacTerminal::from_env()),
    }
}
