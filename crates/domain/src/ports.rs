use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures_core::Stream;

use crate::{
    ContainerAction, ContainerDetail, ContainerSummary, DiskUsage, Endpoint, Engine, ImageSummary,
    LogEntry, PruneKind, Result, Terminal, TerminalJob, VmAction, VolumeSummary,
};

pub type LogStream = Pin<Box<dyn Stream<Item = Result<LogEntry>> + Send>>;

#[async_trait]
pub trait DockerRepository: Send + Sync {
    async fn ping(&self) -> Result<()>;
    async fn list_containers(&self) -> Result<Vec<ContainerSummary>>;
    async fn inspect_container(&self, id: &str) -> Result<ContainerDetail>;
    async fn container_action(&self, id: &str, action: ContainerAction) -> Result<()>;
    /// Follows the log; timestamps are always populated.
    fn logs(&self, id: &str, tail: usize) -> LogStream;
    async fn list_images(&self) -> Result<Vec<ImageSummary>>;
    async fn list_volumes(&self) -> Result<Vec<VolumeSummary>>;
    async fn disk_usage(&self) -> Result<DiskUsage>;
    /// Returns bytes reclaimed.
    async fn prune(&self, kind: PruneKind) -> Result<u64>;
}

pub trait DockerConnector: Send + Sync {
    fn connect(&self, endpoint: &Endpoint) -> Result<Arc<dyn DockerRepository>>;
}

/// Blocking; callers use `spawn_blocking`.
pub trait EngineRepository: Send + Sync {
    /// `EngineNotFound` when there is none and none can be started.
    fn list_engines(&self) -> Result<Vec<Engine>>;
    fn run(&self, name: &str, action: VmAction) -> Result<()>;
    /// Whether starting `default` creates it when it is not listed.
    fn creates_default(&self) -> bool {
        false
    }
}

/// Blocking.
pub trait TerminalLauncher: Send + Sync {
    fn available(&self) -> Vec<Terminal>;
    /// The saved choice, or a default without a usable one.
    fn chosen(&self) -> Terminal;
    fn choose(&self, terminal: Terminal) -> Result<()>;
    fn open(&self, terminal: Terminal, endpoint: &Endpoint, job: &TerminalJob) -> Result<()>;
    /// Runs `job` without a terminal: the lines it prints, then an error if it failed. Dropping
    /// the stream stops it.
    fn stream(&self, endpoint: &Endpoint, job: &TerminalJob) -> LogStream;
}
