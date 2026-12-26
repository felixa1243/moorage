use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub enum ContainerStatus {
    Created,
    Running,
    Paused,
    Restarting,
    Removing,
    Exited,
    Dead,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortMapping {
    pub host_ip: String,
    pub host_port: Option<u16>,
    pub container_port: u16,
    pub protocol: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContainerSummary {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: ContainerStatus,
    pub status_text: String,
    pub ports: Vec<PortMapping>,
    /// Unix seconds.
    pub created: i64,
    pub compose_project: Option<String>,
    /// Made by `docker compose run`, not a service of the project.
    pub compose_oneoff: bool,
    pub compose_service: Option<String>,
    pub compose_depends_on: Vec<Dependency>,
}

/// What to run in a terminal.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalJob {
    /// A shell in the container with this id.
    Shell(String),
    /// Builds the service's image again and replaces its container.
    Rebuild(ComposeService),
}

/// Where Compose made a service from, as it recorded on the container.
#[derive(Debug, Clone, PartialEq)]
pub struct ComposeService {
    pub project: String,
    pub service: String,
    pub directory: String,
    pub files: Vec<String>,
    pub env_files: Vec<String>,
}

/// A service of the same Compose project that must be up first.
#[derive(Debug, Clone, PartialEq)]
pub struct Dependency {
    pub service: String,
    pub condition: DependencyCondition,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DependencyCondition {
    Started,
    Healthy,
    /// Ran to the end without an error.
    Completed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub source: String,
    pub destination: String,
    pub kind: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub name: String,
    pub ip: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContainerDetail {
    pub id: String,
    pub name: String,
    pub env: Vec<(String, String)>,
    pub mounts: Vec<Mount>,
    pub networks: Vec<Network>,
    pub command: Vec<String>,
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageSummary {
    pub id: String,
    pub tags: Vec<String>,
    pub size: u64,
    pub created: i64,
    pub dangling: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VolumeSummary {
    pub name: String,
    pub driver: String,
    pub size: Option<u64>,
    pub in_use: bool,
}

/// Sizes in bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskUsage {
    pub images: u64,
    pub containers: u64,
    pub volumes: u64,
    /// May overlap `images` (containerd image store), so `total` leaves it out.
    pub build_cache: u64,
}

impl DiskUsage {
    pub fn total(&self) -> u64 {
        self.images + self.containers + self.volumes
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum VmStatus {
    NotFound,
    Stopped,
    Starting,
    Stopping,
    Running,
}

/// How to reach the Docker API of an engine.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Endpoint {
    Unix(PathBuf),
    /// A Windows named pipe.
    Pipe(String),
    /// Docker inside this WSL distro.
    Wsl(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Engine {
    /// Unique.
    pub name: String,
    pub status: VmStatus,
    pub endpoint: Endpoint,
    /// False for an engine of another app: it can be used, but not started or stopped.
    pub controllable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LogSource {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    pub source: LogSource,
    /// RFC3339.
    pub timestamp: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VmAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
    Remove { force: bool },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PruneKind {
    Containers,
    Images,
    Volumes,
    BuildCache,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Terminal {
    TerminalApp,
    ITerm2,
    Ghostty,
    GnomeTerminal,
    Konsole,
    XfceTerminal,
    Kitty,
    Alacritty,
    /// Debian's `x-terminal-emulator`.
    XTerminal,
    /// A Windows console window.
    Console,
}

impl Terminal {
    pub fn name(self) -> &'static str {
        match self {
            Self::TerminalApp => "Terminal",
            Self::ITerm2 => "iTerm2",
            Self::Ghostty => "Ghostty",
            Self::GnomeTerminal => "GNOME Terminal",
            Self::Konsole => "Konsole",
            Self::XfceTerminal => "Xfce Terminal",
            Self::Kitty => "kitty",
            Self::Alacritty => "Alacritty",
            Self::XTerminal => "Default Terminal",
            Self::Console => "Console",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_usage_total() {
        let usage = DiskUsage {
            build_cache: 100,
            images: 1,
            containers: 2,
            volumes: 3,
        };
        assert_eq!(usage.total(), 6);
    }
}
