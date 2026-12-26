use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum DomainError {
    EngineNotFound,
    VmUnreachable(String),
    PortConflict {
        port: u16,
    },
    NotFound(String),
    Docker(String),
    Command(String),
    /// The action was done, but not quite as asked.
    Warning(String),
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EngineNotFound => f.write_str("No Docker engine was found."),
            Self::VmUnreachable(why) => write!(f, "Docker is unreachable: {why}"),
            Self::PortConflict { port } => write!(f, "Host port {port} is already in use."),
            Self::NotFound(what) => write!(f, "Not found: {what}"),
            Self::Docker(message) | Self::Command(message) | Self::Warning(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for DomainError {}

pub type Result<T> = std::result::Result<T, DomainError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_conflict_message() {
        assert_eq!(
            DomainError::PortConflict { port: 8080 }.to_string(),
            "Host port 8080 is already in use."
        );
    }
}
