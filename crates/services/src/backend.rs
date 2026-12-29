use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use domain::{
    ContainerAction, ContainerDetail, ContainerSummary, Dependency, DockerConnector, DomainError,
    Endpoint, Engine, EngineRepository, LogEntry, LogSource, LogStream, PruneKind, Result,
    Terminal, TerminalJob, TerminalLauncher, VmAction, VmStatus,
};
use futures_util::TryStreamExt as _;
use futures_util::stream::once;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};

use crate::compose::{DependencyState, compose_service, dependency_state, start_order};

use crate::logs::{LOG_CAP, LOG_TAIL, LogBatch, next_batch};
use crate::vm::join_error;
use crate::{
    AppState, ContainerService, LogBuffer, LogView, SystemService, SystemSnapshot, Toast,
    VmService, format_bytes, project_action,
};

const MAX_TOASTS: usize = 3;
const TOAST_TTL: Duration = Duration::from_secs(6);
const READY_RETRY: Duration = Duration::from_millis(500);

pub enum Command {
    Refresh,
    SelectProfile(String),
    Vm(VmAction),
    Container {
        id: String,
        action: ContainerAction,
    },
    /// Starts or stops the containers of a Compose project that need it.
    Project {
        name: String,
        start: bool,
    },
    DismissToast(u64),
    /// By container id. Replaces the open log.
    OpenLogs(String),
    CloseLogs,
    ClearLogs,
    /// By container id; `None` closes the detail.
    Inspect(Option<String>),
    /// Slow. Ignored while a load is in progress.
    LoadSystem,
    /// Deletes for good: send it only after the user confirmed.
    /// Does nothing unless `profile`, the one the user saw, is still selected and connected.
    Prune {
        profile: String,
        kind: PruneKind,
    },
    /// By container id.
    OpenShell(String),
    /// By container id. Replaces the container: send it only after the user confirmed.
    Rebuild(String),
    /// Stops the rebuild that runs.
    StopBuild,
    /// Removes the output of a rebuild that has ended.
    CloseBuild,
    SetTerminal(Terminal),
}

pub struct Deps {
    pub engines: Arc<dyn EngineRepository>,
    pub docker: Arc<dyn DockerConnector>,
    pub terminal: Arc<dyn TerminalLauncher>,
}

pub struct Timing {
    /// Between container listings while connected.
    pub poll: Duration,
    /// Between profile checks while not connected.
    pub vm_check: Duration,
    /// How long Docker may take to answer after a VM start.
    pub ready_timeout: Duration,
    /// Limit for connecting and for listing containers; slower counts as unreachable.
    pub docker_timeout: Duration,
    /// How long a project start waits for a service to be healthy or done.
    pub dependency_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(3),
            vm_check: Duration::from_secs(10),
            ready_timeout: Duration::from_secs(60),
            docker_timeout: Duration::from_secs(10),
            dependency_timeout: Duration::from_secs(120),
        }
    }
}

pub struct BackendHandle {
    pub state: watch::Receiver<Arc<AppState>>,
    commands: mpsc::Sender<Command>,
}

impl BackendHandle {
    /// Never blocks; a command is dropped when 64 are already waiting.
    pub fn send(&self, cmd: Command) {
        let _ = self.commands.try_send(cmd);
    }
}

/// Runs the backend on its own thread until the handle is dropped.
pub fn spawn(deps: Deps) -> BackendHandle {
    let (commands, command_rx) = mpsc::channel(64);
    let (state_tx, state) = watch::channel(Arc::default());
    std::thread::Builder::new()
        .name("backend".into())
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime")
                .block_on(run(deps, command_rx, state_tx, Timing::default()));
        })
        .expect("backend thread");
    BackendHandle { state, commands }
}

/// The event loop. It alone owns the state and never waits for a repository: work runs in tasks
/// that return an `Event`.
pub async fn run(
    deps: Deps,
    mut commands: mpsc::Receiver<Command>,
    state: watch::Sender<Arc<AppState>>,
    timing: Timing,
) {
    let mut poll = interval(timing.poll);
    let mut vm_check = interval(timing.vm_check);
    for timer in [&mut poll, &mut vm_check] {
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    }
    let state_now = AppState {
        creates_default: deps.engines.creates_default(),
        ..AppState::default()
    };
    let mut backend = Backend {
        vm: VmService::new(deps.engines),
        connector: deps.docker,
        terminal: deps.terminal,
        ready_timeout: timing.ready_timeout,
        docker_timeout: timing.docker_timeout,
        dependency_timeout: timing.dependency_timeout,
        state: state_now,
        containers: None,
        system: None,
        unreachable: false,
        docker_error: None,
        profiles_error: None,
        vm_ops: BTreeMap::new(),
        next_toast: 0,
        tasks: JoinSet::new(),
        profile_task: JoinSet::new(),
        docker_task: JoinSet::new(),
        log_buffer: LogBuffer::new(LOG_CAP),
        log_task: JoinSet::new(),
        inspect_task: JoinSet::new(),
        system_task: JoinSet::new(),
        build_buffer: LogBuffer::new(LOG_CAP),
        build_task: JoinSet::new(),
    };
    let terminal = backend.terminal.clone();
    backend.tasks.spawn(async move {
        let load = move || Ok((terminal.available(), terminal.chosen()));
        Event::Terminals(blocking(load).await)
    });
    loop {
        // The first `vm_check` tick is immediate: that is the check on launch.
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => backend.command(command),
                None => return,
            },
            Some(Ok(event)) = backend.tasks.join_next() => backend.event(event),
            Some(Ok(event)) = backend.profile_task.join_next() => backend.event(event),
            Some(Ok(event)) = backend.docker_task.join_next() => backend.event(event),
            Some(Ok(event)) = backend.log_task.join_next() => backend.event(event),
            Some(Ok(event)) = backend.inspect_task.join_next() => backend.event(event),
            Some(Ok(event)) = backend.system_task.join_next() => backend.event(event),
            Some(Ok(event)) = backend.build_task.join_next() => backend.event(event),
            _ = poll.tick(), if backend.containers.is_some() || backend.unreachable => {
                if !backend.docker_task.is_empty() {
                    // Still busy with the previous one.
                } else if backend.containers.is_some() {
                    backend.refresh_containers();
                } else {
                    backend.sync_vm();
                }
            }
            _ = vm_check.tick(), if backend.containers.is_none() => {
                if backend.profile_task.is_empty() {
                    backend.refresh_profiles();
                }
            }
        }
        // Unchanged state does not wake the UI.
        state.send_if_modified(|published| {
            let changed = **published != backend.state;
            if changed {
                *published = Arc::new(backend.state.clone());
            }
            changed
        });
    }
}

enum Event {
    Profiles(Result<Vec<Engine>>),
    Connected(Result<(ContainerService, SystemService, Vec<ContainerSummary>)>),
    Containers(Result<Vec<ContainerSummary>>),
    ContainerDone {
        id: String,
        /// Set for a project action, whose errors must say which container failed.
        name: Option<String>,
        result: Result<()>,
    },
    VmDone {
        profile: String,
        /// The status to assume when `profiles` failed.
        status: VmStatus,
        result: Result<()>,
        profiles: Result<Vec<Engine>>,
    },
    ToastExpired(u64),
    Logs(LogBatch),
    Build(LogBatch),
    Inspected(Result<ContainerDetail>),
    System(Result<(SystemSnapshot, Option<DomainError>)>),
    Pruned {
        profile: String,
        kind: PruneKind,
        result: Result<u64>,
    },
    Terminals(Result<(Vec<Terminal>, Terminal)>),
    /// Of opening a shell or saving the terminal choice.
    TerminalDone(Result<()>),
}

struct Backend {
    vm: VmService,
    connector: Arc<dyn DockerConnector>,
    terminal: Arc<dyn TerminalLauncher>,
    ready_timeout: Duration,
    docker_timeout: Duration,
    dependency_timeout: Duration,
    state: AppState,
    /// `Some` while connected to the selected profile.
    containers: Option<ContainerService>,
    /// Likewise.
    system: Option<SystemService>,
    /// Docker of the selected profile did not answer; shown as `Stopped` until it does.
    unreachable: bool,
    /// The last background errors, so one that repeats on every check is not shown again.
    docker_error: Option<DomainError>,
    profiles_error: Option<DomainError>,
    /// Profiles with a VM action in progress: `Starting` or `Stopping`.
    vm_ops: BTreeMap<String, VmStatus>,
    next_toast: u64,
    /// Work that always runs to completion.
    tasks: JoinSet<Event>,
    /// The profile listing in flight. Replacing the set drops an outdated result.
    profile_task: JoinSet<Event>,
    /// The connect or container listing in flight, for the selected profile only. Replaced likewise.
    docker_task: JoinSet<Event>,
    /// The lines of the open log.
    log_buffer: LogBuffer,
    /// Reads the open log, one batch per task. Replaced likewise.
    log_task: JoinSet<Event>,
    /// The inspection in flight. Replaced likewise.
    inspect_task: JoinSet<Event>,
    /// The system load in flight. Replaced likewise.
    system_task: JoinSet<Event>,
    build_buffer: LogBuffer,
    /// Reads the rebuild that runs. Not tied to the connection or a panel: ending it half way can
    /// leave the service without a container, so only `StopBuild` does.
    build_task: JoinSet<Event>,
}

impl Backend {
    fn command(&mut self, command: Command) {
        match command {
            Command::Refresh => {
                // An error that still holds is shown again, though its toast was dismissed.
                self.docker_error = None;
                self.refresh_profiles();
                self.refresh_containers();
            }
            Command::SelectProfile(name) => {
                let known = self.state.profiles.iter().any(|p| p.name == name);
                if known && name != self.state.selected {
                    self.select(name);
                    self.sync_vm();
                    self.refresh_profiles();
                }
            }
            Command::Vm(action) => self.vm_action(action),
            Command::Container { id, action } => self.container_action(id, None, action),
            Command::Project { name, start: true } => self.start_project(&name),
            Command::Project { name, start } => {
                for container in self.state.containers.clone().iter() {
                    if container.compose_project.as_ref() == Some(&name)
                        && let Some(action) = project_action(container, start)
                    {
                        let name = Some(container.name.clone());
                        self.container_action(container.id.clone(), name, action);
                    }
                }
            }
            Command::DismissToast(id) => self.state.toasts.retain(|t| t.id != id),
            Command::OpenLogs(id) => self.open_logs(id),
            Command::CloseLogs => self.close_logs(),
            Command::ClearLogs => {
                self.log_buffer.clear();
                self.publish_logs();
            }
            Command::Inspect(id) => {
                self.inspect_task = JoinSet::new();
                match (id, self.containers.clone()) {
                    (Some(id), Some(containers)) => {
                        self.inspect_task
                            .spawn(async move { Event::Inspected(containers.inspect(&id).await) });
                    }
                    _ => self.state.detail = None,
                }
            }
            Command::LoadSystem => {
                if !self.state.system_loading {
                    self.load_system();
                }
            }
            Command::Prune { profile, kind } => self.prune(profile, kind),
            Command::OpenShell(id) => self.open_shell(id),
            Command::Rebuild(id) => self.rebuild(id),
            Command::StopBuild => self.stop_build(),
            Command::CloseBuild => {
                if self.state.build.as_ref().is_some_and(|build| build.ended) {
                    self.state.build = None;
                    self.build_buffer.clear();
                }
            }
            Command::SetTerminal(choice) => {
                self.state.terminal = choice;
                let terminal = self.terminal.clone();
                self.tasks.spawn(async move {
                    Event::TerminalDone(blocking(move || terminal.choose(choice)).await)
                });
            }
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Profiles(profiles) => self.apply_profiles(profiles),
            Event::Connected(Ok((service, system, containers))) => {
                self.containers = Some(service);
                self.system = Some(system);
                self.unreachable = false;
                self.docker_error = None;
                self.state.containers = Arc::new(containers);
                self.state.containers_loaded = true;
                self.sync_vm();
            }
            Event::Containers(Ok(containers)) => {
                self.docker_error = None;
                self.state.containers = Arc::new(containers);
            }
            Event::Connected(Err(DomainError::VmUnreachable(_)))
            | Event::Containers(Err(DomainError::VmUnreachable(_))) => {
                let was_connected = self.containers.is_some();
                self.disconnect();
                self.unreachable = true;
                // Not `sync_vm`, which would reconnect at once: `poll` sets the pace.
                self.state.vm = VmStatus::Stopped;
                if was_connected {
                    self.refresh_profiles();
                }
            }
            Event::Connected(Err(error)) | Event::Containers(Err(error)) => {
                if self.unreachable {
                    // It answered, if only with an error.
                    self.unreachable = false;
                    self.state.vm = VmStatus::Running;
                }
                if self.docker_error.as_ref() != Some(&error) {
                    self.docker_error = Some(error.clone());
                    self.error_toast(error);
                }
            }
            Event::ContainerDone { id, name, result } => {
                self.state.busy.remove(&id);
                match (result, name) {
                    (Ok(()), _) => {}
                    (Err(error), Some(name)) => self.toast(format!("{name}: {error}"), true),
                    (Err(error), None) => self.error_toast(error),
                }
                self.refresh_containers();
            }
            Event::VmDone {
                profile,
                status,
                result,
                profiles,
            } => {
                let during = self.vm_ops.remove(&profile);
                if profile == self.state.selected && during == Some(VmStatus::Starting) {
                    self.unreachable = result.is_err();
                }
                self.set_status(&profile, status);
                if let Err(error) = result {
                    self.error_toast(error);
                }
                // A listing still in flight may predate the end of the action.
                self.profile_task = JoinSet::new();
                self.apply_profiles(profiles);
            }
            Event::ToastExpired(id) => self.state.toasts.retain(|t| t.id != id),
            Event::Logs(LogBatch { entries, rest }) => {
                if !entries.is_empty() {
                    self.log_buffer.append(entries);
                    self.publish_logs();
                }
                if let Some(view) = &mut self.state.logs {
                    view.ended = !matches!(rest, Ok(Some(_)));
                }
                match rest {
                    Ok(Some(stream)) => self.read_logs(stream),
                    // The container listing notices a lost VM and says so.
                    Ok(None) | Err(DomainError::VmUnreachable(_)) => {}
                    Err(error) => self.error_toast(error),
                }
            }
            Event::Build(LogBatch { mut entries, rest }) => {
                match rest {
                    Ok(Some(stream)) => self.read_build(stream),
                    Ok(None) => {
                        entries.push(note("Rebuild finished.".into()));
                        self.end_build();
                    }
                    Err(error) => {
                        entries.push(note(error.to_string()));
                        self.end_build();
                        self.error_toast(error);
                    }
                }
                self.build_buffer.append(entries);
                self.publish_build();
            }
            Event::Inspected(Ok(detail)) => self.state.detail = Some(Arc::new(detail)),
            Event::Inspected(Err(error)) => {
                self.state.detail = None;
                self.error_toast(error);
            }
            Event::System(result) => {
                self.state.system_loading = false;
                let error = match result {
                    Ok((snapshot, error)) => {
                        self.state.system = Some(Arc::new(snapshot));
                        error
                    }
                    Err(error) => Some(error),
                };
                if let Some(error) = error {
                    self.error_toast(error);
                }
            }
            Event::Pruned {
                profile,
                kind,
                result,
            } => {
                self.state.pruning.remove(&profile);
                match result {
                    Ok(reclaimed) => {
                        let what = match kind {
                            PruneKind::Containers => "stopped containers",
                            PruneKind::Images => "dangling images",
                            PruneKind::Volumes => "unused volumes",
                            PruneKind::BuildCache => "build cache",
                        };
                        let reclaimed = format_bytes(reclaimed);
                        let message = format!("{profile}: {what} pruned, {reclaimed} reclaimed.");
                        self.toast(message, false);
                    }
                    Err(error) => self.toast(format!("{profile}: {error}"), true),
                }
                if profile == self.state.selected {
                    // Replaces a load from before the prune.
                    self.load_system();
                    self.refresh_containers();
                }
            }
            Event::Terminals(Ok((available, chosen))) => {
                self.state.terminals = available;
                self.state.terminal = chosen;
            }
            Event::TerminalDone(Ok(())) => {}
            Event::Terminals(Err(error)) | Event::TerminalDone(Err(error)) => {
                self.error_toast(error);
            }
        }
    }

    /// Ignored while the container is busy.
    fn container_action(&mut self, id: String, name: Option<String>, action: ContainerAction) {
        let Some(containers) = self.containers.clone() else {
            return;
        };
        if self.state.busy.insert(id.clone()) {
            self.tasks.spawn(async move {
                let target = id.clone();
                let act = async move { containers.act(&target, action).await };
                let result = catch_panic(act).await;
                Event::ContainerDone { id, name, result }
            });
        }
    }

    /// Starts together what can be, and the rest once what it depends on is up.
    fn start_project(&mut self, project: &str) {
        let Some(containers) = self.containers.clone() else {
            return;
        };
        let all = self.state.containers.clone();
        // Turns true once that service's container has started; dropped if it never will.
        let mut started: Vec<(&str, watch::Receiver<bool>)> = Vec::new();
        for container in start_order(&all, project) {
            let Some(action) = project_action(container, true) else {
                continue;
            };
            let id = container.id.clone();
            if !self.state.busy.insert(id.clone()) {
                continue;
            }
            let needs = container.compose_depends_on.clone();
            let needed = |service: &str| needs.iter().any(|n| n.service == service);
            let before: Vec<_> = started
                .iter()
                .filter(|(service, _)| needed(service))
                .map(|(service, up)| (service.to_string(), up.clone()))
                .collect();
            let (up, up_rx) = watch::channel(false);
            if let Some(service) = &container.compose_service {
                started.push((service, up_rx));
            }
            let (containers, project) = (containers.clone(), project.to_owned());
            let name = Some(container.name.clone());
            let limit = self.dependency_timeout;
            self.tasks.spawn(async move {
                let target = id.clone();
                let act = async move {
                    for (service, mut up) in before {
                        up.wait_for(|up| *up).await.map_err(|_| blocked(&service))?;
                    }
                    wait_for_dependencies(&containers, &project, &needs, limit).await?;
                    let result = containers.act(&target, action).await;
                    if matches!(result, Ok(()) | Err(DomainError::Warning(_))) {
                        up.send_replace(true);
                    }
                    result
                };
                let result = catch_panic(act).await;
                Event::ContainerDone { id, name, result }
            });
        }
    }

    fn prune(&mut self, profile: String, kind: PruneKind) {
        let system = self.system.clone();
        let Some(system) = system.filter(|_| profile == self.state.selected) else {
            let why = if profile == self.state.selected {
                "Docker is not connected"
            } else {
                "another engine is selected now"
            };
            return self.toast(format!("Nothing was deleted: {why}."), true);
        };
        if self.state.pruning.contains_key(&profile) {
            return;
        }
        self.state.pruning.insert(profile.clone(), kind);
        self.tasks.spawn(async move {
            let prune = async move { system.prune(kind).await };
            let result = catch_panic(prune).await;
            Event::Pruned {
                profile,
                kind,
                result,
            }
        });
    }

    fn load_system(&mut self) {
        if let Some(system) = self.system.clone() {
            self.state.system_loading = true;
            self.system_task = JoinSet::new();
            self.system_task
                .spawn(async move { Event::System(system.load().await) });
        }
    }

    /// The selected engine's endpoint, if it lists the container.
    fn listed_on(&self, id: &str) -> Option<Endpoint> {
        let mut profiles = self.state.profiles.iter();
        let profile = profiles.find(|p| p.name == self.state.selected)?;
        let listed = self.state.containers.iter().any(|c| c.id == id);
        listed.then(|| profile.endpoint.clone())
    }

    fn open_shell(&mut self, id: String) {
        let Some(endpoint) = self.listed_on(&id) else {
            return;
        };
        let (terminal, choice) = (self.terminal.clone(), self.state.terminal);
        self.tasks.spawn(async move {
            let job = TerminalJob::Shell(id);
            let open = move || terminal.open(choice, &endpoint, &job);
            Event::TerminalDone(blocking(open).await)
        });
    }

    /// The output shows in the app.
    fn rebuild(&mut self, id: String) {
        if self.state.build.as_ref().is_some_and(|build| !build.ended) {
            return self.toast("A rebuild is already running.".into(), true);
        }
        let (Some(endpoint), Some(containers)) = (self.listed_on(&id), self.containers.clone())
        else {
            return;
        };
        let mut listed = self.state.containers.iter();
        let Some(name) = listed.find(|c| c.id == id).map(|c| c.name.clone()) else {
            return;
        };
        if !self.state.busy.insert(id.clone()) {
            return;
        }
        self.build_buffer.clear();
        self.state.build = Some(LogView {
            container_id: id.clone(),
            container_name: name,
            lines: Arc::default(),
            ended: false,
        });
        let terminal = self.terminal.clone();
        let start = async move {
            let labels = containers.inspect(&id).await?.labels;
            let service = compose_service(&labels).ok_or_else(|| {
                DomainError::Command("Compose did not record how to rebuild this.".into())
            })?;
            Ok(terminal.stream(&endpoint, &TerminalJob::Rebuild(service)))
        };
        self.read_build(Box::pin(once(start).try_flatten()));
    }

    fn read_build(&mut self, stream: LogStream) {
        self.build_task
            .spawn(async move { Event::Build(next_batch(stream).await) });
    }

    fn stop_build(&mut self) {
        if self.state.build.as_ref().is_some_and(|build| !build.ended) {
            self.build_task = JoinSet::new();
            self.build_buffer.push(note("Rebuild stopped.".into()));
            self.end_build();
            self.publish_build();
        }
    }

    fn end_build(&mut self) {
        if let Some(build) = &mut self.state.build {
            build.ended = true;
            self.state.busy.remove(&build.container_id);
        }
        self.refresh_containers();
    }

    fn publish_build(&mut self) {
        if let Some(build) = &mut self.state.build {
            build.lines = Arc::new(self.build_buffer.snapshot());
        }
    }

    fn open_logs(&mut self, id: String) {
        let mut listed = self.state.containers.iter();
        let (Some(containers), Some(container)) =
            (self.containers.clone(), listed.find(|c| c.id == id))
        else {
            return;
        };
        let container_name = container.name.clone();
        self.close_logs();
        self.state.logs = Some(LogView {
            container_name,
            lines: Arc::default(),
            ended: false,
            container_id: id.clone(),
        });
        self.read_logs(containers.logs(&id, LOG_TAIL));
    }

    fn close_logs(&mut self) {
        self.log_task = JoinSet::new();
        self.log_buffer.clear();
        self.state.logs = None;
    }

    fn read_logs(&mut self, stream: LogStream) {
        self.log_task
            .spawn(async move { Event::Logs(next_batch(stream).await) });
    }

    fn publish_logs(&mut self) {
        if let Some(view) = &mut self.state.logs {
            view.lines = Arc::new(self.log_buffer.snapshot());
        }
    }

    fn vm_action(&mut self, action: VmAction) {
        let profile = self.state.selected.clone();
        if self.vm_ops.contains_key(&profile) || !self.state.controllable() {
            return;
        }
        let stop = action == VmAction::Stop;
        let (during, after) = if stop {
            (VmStatus::Stopping, VmStatus::Stopped)
        } else {
            (VmStatus::Starting, VmStatus::Running)
        };
        self.vm_ops.insert(profile.clone(), during);
        self.sync_vm();

        let vm = self.vm.clone();
        let connector = self.connector.clone();
        let limit = self.ready_timeout;
        self.tasks.spawn(async move {
            let mut result = vm.run(profile.clone(), action).await;
            let status = match result {
                Ok(()) => after,
                Err(_) => VmStatus::Stopped,
            };
            if result.is_ok() && !stop {
                let ready = timeout(limit, wait_ready(vm.clone(), connector, profile.clone()));
                result = catch_panic(async move {
                    ready.await.map_err(|_| {
                        let seconds = limit.as_secs();
                        DomainError::Command(format!("Docker was not ready after {seconds} s."))
                    })
                })
                .await;
            }
            Event::VmDone {
                profile,
                status,
                result,
                profiles: vm.profiles().await,
            }
        });
    }

    fn refresh_profiles(&mut self) {
        let vm = self.vm.clone();
        self.profile_task = JoinSet::new();
        self.profile_task
            .spawn(async move { Event::Profiles(vm.profiles().await) });
    }

    fn refresh_containers(&mut self) {
        if let Some(containers) = self.containers.clone() {
            let limit = self.docker_timeout;
            self.docker_task = JoinSet::new();
            self.docker_task.spawn(async move {
                Event::Containers(or_unreachable(limit, containers.list()).await)
            });
        }
    }

    fn apply_profiles(&mut self, result: Result<Vec<Engine>>) {
        self.state.profiles_checked = true;
        match result {
            Ok(profiles) => {
                self.profiles_error = None;
                let selected = &self.state.selected;
                let gone = !profiles.iter().any(|p| p.name == *selected)
                    && !self.vm_ops.contains_key(selected);
                if gone {
                    let default = profiles.iter().find(|p| p.name == "default");
                    let running = profiles.iter().find(|p| p.status == VmStatus::Running);
                    let best = default.or(running).or(profiles.first());
                    let name = best.map(|p| p.name.clone());
                    self.select(name.unwrap_or_else(|| "default".into()));
                } else if endpoint(&profiles, selected) != endpoint(&self.state.profiles, selected)
                {
                    // Another engine under the same name.
                    self.select(selected.clone());
                }
                self.state.profiles = profiles;
                self.sync_vm();
            }
            Err(DomainError::EngineNotFound) => {
                self.state.profiles.clear();
                // Otherwise `poll` keeps calling `sync_vm`, which turns NotFound into Stopped.
                self.unreachable = false;
                self.sync_vm();
                self.state.vm = VmStatus::NotFound;
            }
            Err(error) => {
                self.sync_vm();
                if self.profiles_error.as_ref() != Some(&error) {
                    self.profiles_error = Some(error.clone());
                    self.error_toast(error);
                }
            }
        }
    }

    /// Derives `vm` from the profiles, then connects or disconnects to match.
    fn sync_vm(&mut self) {
        for profile in &mut self.state.profiles {
            if let Some(status) = self.vm_ops.get(&profile.name) {
                profile.status = status.clone();
            }
        }
        let selected = &self.state.selected;
        let mut profiles = self.state.profiles.iter();
        let profile = profiles.find(|p| p.name == *selected);
        self.state.vm = self
            .vm_ops
            .get(selected)
            .or(profile.map(|p| &p.status))
            .cloned()
            .unwrap_or(VmStatus::Stopped);

        let running = profile.filter(|_| self.state.vm == VmStatus::Running);
        let Some(endpoint) = running.map(|p| p.endpoint.clone()) else {
            return self.disconnect();
        };
        if self.unreachable {
            self.state.vm = VmStatus::Stopped;
        }
        if self.containers.is_none() && self.docker_task.is_empty() {
            let connector = self.connector.clone();
            let limit = self.docker_timeout;
            self.docker_task.spawn(async move {
                Event::Connected(or_unreachable(limit, connect(&*connector, &endpoint)).await)
            });
        }
    }

    fn select(&mut self, name: String) {
        self.disconnect();
        self.unreachable = false;
        self.docker_error = None;
        self.state.selected = name;
    }

    /// Drops everything that belongs to the current connection, including results on their way.
    fn disconnect(&mut self) {
        self.containers = None;
        self.system = None;
        self.docker_task = JoinSet::new();
        self.inspect_task = JoinSet::new();
        self.system_task = JoinSet::new();
        self.close_logs();
        self.state.containers = Arc::default();
        self.state.containers_loaded = false;
        self.state.detail = None;
        self.state.system = None;
        self.state.system_loading = false;
    }

    fn set_status(&mut self, name: &str, status: VmStatus) {
        let mut profiles = self.state.profiles.iter_mut();
        if let Some(profile) = profiles.find(|p| p.name == name) {
            profile.status = status;
        }
    }

    fn error_toast(&mut self, error: DomainError) {
        self.toast(error.to_string(), true);
    }

    fn toast(&mut self, message: String, is_error: bool) {
        let id = self.next_toast;
        self.next_toast += 1;
        let toasts = &mut self.state.toasts;
        // A repeated message replaces its older toast.
        toasts.retain(|t| t.message != message);
        toasts.push(Toast {
            id,
            message,
            is_error,
        });
        if toasts.len() > MAX_TOASTS {
            toasts.remove(0);
        }
        // An error stays until dismissed, so it cannot be missed.
        if !is_error {
            self.tasks.spawn(async move {
                sleep(TOAST_TTL).await;
                Event::ToastExpired(id)
            });
        }
    }
}

/// A line of Moorage's own in the output of a rebuild.
fn note(message: String) -> LogEntry {
    LogEntry {
        source: LogSource::Stdout,
        timestamp: None,
        message,
    }
}

fn endpoint<'a>(engines: &'a [Engine], name: &str) -> Option<&'a Endpoint> {
    let engine = engines.iter().find(|e| e.name == name);
    engine.map(|e| &e.endpoint)
}

fn blocked(service: &str) -> DomainError {
    DomainError::Command(format!(
        "Not started: {service}, which it needs, is not up."
    ))
}

/// Returns once every dependency is met, and fails when one cannot be or takes too long.
async fn wait_for_dependencies(
    containers: &ContainerService,
    project: &str,
    needs: &[Dependency],
    limit: Duration,
) -> Result<()> {
    let deadline = Instant::now() + limit;
    for dependency in needs {
        loop {
            let list = containers.list().await?;
            match dependency_state(&list, project, dependency) {
                DependencyState::Met => break,
                DependencyState::Waiting if Instant::now() < deadline => sleep(READY_RETRY).await,
                _ => return Err(blocked(&dependency.service)),
            }
        }
    }
    Ok(())
}

/// A frozen socket accepts the request and never answers.
async fn or_unreachable<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(DomainError::VmUnreachable("Docker did not answer".into())))
}

/// Turns a panic into an error, so the caller still reports that the work is over.
async fn catch_panic<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    tokio::spawn(work)
        .await
        .unwrap_or_else(|error| Err(join_error(error)))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    spawn_blocking(work).await.map_err(join_error)?
}

async fn connect(
    connector: &dyn DockerConnector,
    endpoint: &Endpoint,
) -> Result<(ContainerService, SystemService, Vec<ContainerSummary>)> {
    let docker = connector.connect(endpoint)?;
    docker.ping().await?;
    let service = ContainerService::new(docker.clone());
    let containers = service.list().await?;
    Ok((service, SystemService::new(docker), containers))
}

/// Returns once Docker answers; the caller sets the time limit.
async fn wait_ready(vm: VmService, connector: Arc<dyn DockerConnector>, name: String) {
    let mut endpoint = None;
    loop {
        if endpoint.is_none() {
            // The first start creates the profile, so its endpoint may be unknown until now.
            let profiles = vm.profiles().await.unwrap_or_default();
            let profile = profiles.into_iter().find(|p| p.name == name);
            endpoint = profile.map(|p| p.endpoint);
        }
        if let Some(endpoint) = &endpoint
            && let Ok(docker) = connector.connect(endpoint)
            // An error is an answer too; the connection that follows shows it.
            && matches!(docker.ping().await, Ok(()) | Err(DomainError::Docker(_)))
        {
            return;
        }
        sleep(READY_RETRY).await;
    }
}

#[cfg(test)]
mod tests;
