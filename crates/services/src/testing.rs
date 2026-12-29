//! In-memory ports. Set the public fields to script behaviour, read them to see what was called.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use domain::*;

pub fn container(id: &str) -> ContainerSummary {
    ContainerSummary {
        id: id.into(),
        name: id.into(),
        image: "image".into(),
        status: ContainerStatus::Running,
        status_text: "Up".into(),
        ports: Vec::new(),
        created: 0,
        compose_project: None,
        compose_oneoff: false,
        compose_service: None,
        compose_depends_on: Vec::new(),
    }
}

/// Its endpoint is the engine name.
pub fn profile(name: &str, status: VmStatus) -> Engine {
    Engine {
        name: name.into(),
        status,
        endpoint: Endpoint::Unix(name.into()),
        controllable: true,
    }
}

pub struct MockDocker {
    pub ping: Mutex<Result<()>>,
    pub containers: Mutex<Result<Vec<ContainerSummary>>>,
    pub list_delay: Mutex<Duration>,
    pub action_result: Mutex<Result<()>>,
    pub action_delay: Mutex<Duration>,
    /// When set, a container started is then listed as running with this status text.
    pub after_start: Mutex<Option<String>>,
    pub actions: Mutex<Vec<(String, ContainerAction)>>,
    /// By container id; opening a log takes it. Others stay open and silent.
    pub logs: Mutex<HashMap<String, LogStream>>,
    pub images: Mutex<Vec<ImageSummary>>,
    pub volumes: Mutex<Result<Vec<VolumeSummary>>>,
    pub volumes_delay: Mutex<Duration>,
    /// How often the volumes were listed.
    pub volume_lists: Mutex<usize>,
    pub usage: Mutex<Result<DiskUsage>>,
    pub prunes: Mutex<Vec<PruneKind>>,
    pub prune_result: Mutex<Result<u64>>,
    pub prune_delay: Mutex<Duration>,
    /// By container id; others are not found.
    pub details: Mutex<HashMap<String, ContainerDetail>>,
}

impl MockDocker {
    pub fn new(ids: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            ping: Mutex::new(Ok(())),
            containers: Mutex::new(Ok(ids.iter().map(|id| container(id)).collect())),
            list_delay: Mutex::default(),
            action_result: Mutex::new(Ok(())),
            action_delay: Mutex::default(),
            after_start: Mutex::default(),
            actions: Mutex::default(),
            logs: Mutex::default(),
            images: Mutex::default(),
            volumes: Mutex::new(Ok(Vec::new())),
            volumes_delay: Mutex::default(),
            volume_lists: Mutex::default(),
            usage: Mutex::new(Ok(DiskUsage {
                build_cache: 0,
                images: 0,
                containers: 0,
                volumes: 0,
            })),
            prunes: Mutex::default(),
            prune_result: Mutex::new(Ok(0)),
            prune_delay: Mutex::default(),
            details: Mutex::default(),
        })
    }

    pub fn started_text(&self, text: &str) {
        *self.after_start.lock().unwrap() = Some(text.into());
    }
}

#[async_trait]
impl DockerRepository for MockDocker {
    async fn ping(&self) -> Result<()> {
        self.ping.lock().unwrap().clone()
    }

    async fn list_containers(&self) -> Result<Vec<ContainerSummary>> {
        let result = self.containers.lock().unwrap().clone();
        let delay = *self.list_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        result
    }

    async fn inspect_container(&self, id: &str) -> Result<ContainerDetail> {
        let detail = self.details.lock().unwrap().get(id).cloned();
        detail.ok_or_else(|| DomainError::NotFound(id.into()))
    }

    async fn container_action(&self, id: &str, action: ContainerAction) -> Result<()> {
        self.actions
            .lock()
            .unwrap()
            .push((id.into(), action.clone()));
        let delay = *self.action_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        let result = self.action_result.lock().unwrap().clone();
        let text = self.after_start.lock().unwrap().clone();
        if action == ContainerAction::Start
            && matches!(result, Ok(()) | Err(DomainError::Warning(_)))
            && let Some(text) = text
            && let Ok(containers) = self.containers.lock().unwrap().as_mut()
        {
            for container in containers.iter_mut().filter(|c| c.id == id) {
                container.status = ContainerStatus::Running;
                container.status_text = text.clone();
            }
        }
        result
    }

    fn logs(&self, id: &str, _tail: usize) -> LogStream {
        let log = self.logs.lock().unwrap().remove(id);
        log.unwrap_or_else(|| Box::pin(futures_util::stream::pending()))
    }

    async fn list_images(&self) -> Result<Vec<ImageSummary>> {
        Ok(self.images.lock().unwrap().clone())
    }

    async fn list_volumes(&self) -> Result<Vec<VolumeSummary>> {
        *self.volume_lists.lock().unwrap() += 1;
        let result = self.volumes.lock().unwrap().clone();
        let delay = *self.volumes_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        result
    }

    async fn disk_usage(&self) -> Result<DiskUsage> {
        self.usage.lock().unwrap().clone()
    }

    async fn prune(&self, kind: PruneKind) -> Result<u64> {
        self.prunes.lock().unwrap().push(kind);
        let delay = *self.prune_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        self.prune_result.lock().unwrap().clone()
    }
}

/// Unknown endpoints are unreachable.
#[derive(Default)]
pub struct MockConnector {
    pub dockers: Mutex<HashMap<Endpoint, Arc<MockDocker>>>,
}

impl DockerConnector for MockConnector {
    fn connect(&self, endpoint: &Endpoint) -> Result<Arc<dyn DockerRepository>> {
        match self.dockers.lock().unwrap().get(endpoint) {
            Some(docker) => Ok(docker.clone()),
            None => Err(DomainError::VmUnreachable("no socket".into())),
        }
    }
}

/// A successful `run` updates the status of the engine.
pub struct MockEngines {
    pub profiles: Mutex<Result<Vec<Engine>>>,
    pub creates_default: Mutex<bool>,
    pub run_result: Mutex<Result<()>>,
    pub run_delay: Mutex<Duration>,
    pub runs: Mutex<Vec<(String, VmAction)>>,
}

impl MockEngines {
    pub fn new(profiles: Result<Vec<Engine>>) -> Arc<Self> {
        Arc::new(Self {
            profiles: Mutex::new(profiles),
            creates_default: Mutex::new(true),
            run_result: Mutex::new(Ok(())),
            run_delay: Mutex::default(),
            runs: Mutex::default(),
        })
    }
}

impl EngineRepository for MockEngines {
    fn list_engines(&self) -> Result<Vec<Engine>> {
        self.profiles.lock().unwrap().clone()
    }

    fn creates_default(&self) -> bool {
        *self.creates_default.lock().unwrap()
    }

    fn run(&self, name: &str, action: VmAction) -> Result<()> {
        self.runs
            .lock()
            .unwrap()
            .push((name.into(), action.clone()));
        let delay = *self.run_delay.lock().unwrap();
        std::thread::sleep(delay);
        self.run_result.lock().unwrap().clone()?;
        let status = match action {
            VmAction::Stop => VmStatus::Stopped,
            VmAction::Start | VmAction::Restart => VmStatus::Running,
        };
        if let Ok(profiles) = self.profiles.lock().unwrap().as_mut() {
            profiles.retain(|p| p.name != name);
            profiles.push(profile(name, status));
        }
        Ok(())
    }
}

pub struct MockTerminal {
    pub chosen: Mutex<Terminal>,
    pub open_result: Mutex<Result<()>>,
    pub opened: Mutex<Vec<(Terminal, Endpoint, TerminalJob)>>,
    /// The next stream takes it. Without one it stays open and silent.
    pub output: Mutex<Option<LogStream>>,
    pub streamed: Mutex<Vec<(Endpoint, TerminalJob)>>,
}

impl Default for MockTerminal {
    fn default() -> Self {
        Self {
            chosen: Mutex::new(Terminal::TerminalApp),
            open_result: Mutex::new(Ok(())),
            opened: Mutex::default(),
            output: Mutex::default(),
            streamed: Mutex::default(),
        }
    }
}

impl TerminalLauncher for MockTerminal {
    fn available(&self) -> Vec<Terminal> {
        vec![Terminal::TerminalApp, Terminal::Ghostty]
    }

    fn chosen(&self) -> Terminal {
        *self.chosen.lock().unwrap()
    }

    fn choose(&self, terminal: Terminal) -> Result<()> {
        *self.chosen.lock().unwrap() = terminal;
        Ok(())
    }

    fn open(&self, terminal: Terminal, endpoint: &Endpoint, job: &TerminalJob) -> Result<()> {
        let call = (terminal, endpoint.clone(), job.clone());
        self.opened.lock().unwrap().push(call);
        self.open_result.lock().unwrap().clone()
    }

    fn stream(&self, endpoint: &Endpoint, job: &TerminalJob) -> LogStream {
        let call = (endpoint.clone(), job.clone());
        self.streamed.lock().unwrap().push(call);
        let output = self.output.lock().unwrap().take();
        output.unwrap_or_else(|| Box::pin(futures_util::stream::pending()))
    }
}

pub fn log_line(message: &str) -> LogEntry {
    LogEntry {
        source: LogSource::Stdout,
        timestamp: Some("2026-12-25T10:00:00.000000000Z".into()),
        message: message.into(),
    }
}
