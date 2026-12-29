use domain::{
    ComposeService, ContainerDetail, ContainerStatus, ContainerSummary, Dependency,
    DependencyCondition, DiskUsage, DomainError, Endpoint, Engine, LogEntry, PruneKind, Result,
    Terminal, TerminalJob, VmStatus, VolumeSummary,
};

use super::*;
use crate::testing::*;

const SLOW: Duration = Duration::from_millis(200);

fn fast() -> Timing {
    Timing {
        poll: Duration::from_millis(20),
        vm_check: Duration::from_millis(20),
        ready_timeout: SLOW,
        docker_timeout: SLOW * 10,
        dependency_timeout: SLOW * 10,
    }
}

struct Harness {
    engines: Arc<MockEngines>,
    connector: Arc<MockConnector>,
    terminal: Arc<MockTerminal>,
    commands: mpsc::Sender<Command>,
    state: watch::Receiver<Arc<AppState>>,
}

impl Harness {
    /// The `default` profile has containers `b` and `a`.
    fn new(profiles: Result<Vec<Engine>>) -> (Self, Arc<MockDocker>) {
        Self::with_timing(profiles, fast())
    }

    fn with_timing(profiles: Result<Vec<Engine>>, timing: Timing) -> (Self, Arc<MockDocker>) {
        let engines = MockEngines::new(profiles);
        let docker = MockDocker::new(&["b", "a"]);
        let connector = Arc::new(MockConnector::default());
        connector.add("default", &docker);
        let terminal = Arc::new(MockTerminal::default());
        let deps = Deps {
            engines: engines.clone(),
            docker: connector.clone(),
            terminal: terminal.clone(),
        };
        let (commands, command_rx) = mpsc::channel(64);
        let (state_tx, state) = watch::channel(Arc::default());
        tokio::spawn(run(deps, command_rx, state_tx, timing));
        let harness = Self {
            engines,
            connector,
            terminal,
            commands,
            state,
        };
        (harness, docker)
    }

    fn running() -> (Self, Arc<MockDocker>) {
        Self::new(Ok(vec![profile("default", VmStatus::Running)]))
    }

    fn stopped() -> (Self, Arc<MockDocker>) {
        Self::new(Ok(vec![profile("default", VmStatus::Stopped)]))
    }

    async fn send(&self, command: Command) {
        self.commands.send(command).await.unwrap();
    }

    async fn act(&self, id: &str) {
        let (id, action) = (id.into(), ContainerAction::Stop);
        self.send(Command::Container { id, action }).await;
    }

    async fn until(&mut self, what: &str, ok: impl Fn(&AppState) -> bool) -> Arc<AppState> {
        let wait = self.state.wait_for(|s| ok(s));
        match tokio::time::timeout(Duration::from_secs(20), wait).await {
            Ok(state) => state.expect("backend stopped").clone(),
            Err(_) => panic!("never happened: {what}"),
        }
    }

    /// Checks every state published during the next `SLOW`.
    async fn stays(&mut self, what: &str, ok: impl Fn(&AppState) -> bool) {
        let deadline = tokio::time::Instant::now() + SLOW;
        assert!(ok(&self.state.borrow_and_update()), "not {what}");
        while let Ok(changed) = tokio::time::timeout_at(deadline, self.state.changed()).await {
            changed.unwrap();
            assert!(ok(&self.state.borrow_and_update()), "not {what}");
        }
    }

    async fn until_containers(&mut self, expected: &[&str]) -> Arc<AppState> {
        self.until("containers", |s| ids(s) == expected).await
    }
}

impl MockConnector {
    fn add(&self, socket: &str, docker: &Arc<MockDocker>) {
        let mut dockers = self.dockers.lock().unwrap();
        dockers.insert(Endpoint::Unix(socket.into()), docker.clone());
    }
}

fn ids(state: &AppState) -> Vec<&str> {
    state.containers.iter().map(|c| c.id.as_str()).collect()
}

fn command_error(message: &str) -> DomainError {
    DomainError::Command(message.into())
}

#[tokio::test]
async fn auto_connects_when_running() {
    let (mut h, _) = Harness::running();
    let state = h.until_containers(&["a", "b"]).await;
    assert_eq!(state.vm, VmStatus::Running);
    assert_eq!(state.selected, "default");
}

#[tokio::test]
async fn stopped_vm_shows_no_containers() {
    let (mut h, _) = Harness::stopped();
    let state = h.until("profiles", |s| !s.profiles.is_empty()).await;
    assert_eq!(state.vm, VmStatus::Stopped);
    assert!(state.containers.is_empty());
}

#[tokio::test]
async fn external_start_is_picked_up() {
    let (mut h, _) = Harness::stopped();
    h.until("profiles", |s| !s.profiles.is_empty()).await;
    *h.engines.profiles.lock().unwrap() = Ok(vec![profile("default", VmStatus::Running)]);
    h.until_containers(&["a", "b"]).await;
}

#[tokio::test]
async fn missing_engine_is_not_found() {
    let (mut h, _) = Harness::new(Err(DomainError::EngineNotFound));
    let state = h.until("not found", |s| s.vm == VmStatus::NotFound).await;
    assert!(state.toasts.is_empty());
}

#[tokio::test]
async fn first_profile_is_selected_without_default() {
    let (mut h, docker) = Harness::new(Ok(vec![profile("work", VmStatus::Running)]));
    h.connector.add("work", &docker);
    let state = h.until_containers(&["a", "b"]).await;
    assert_eq!(state.selected, "work");
}

#[tokio::test]
async fn selects_running_engine_without_default() {
    let (mut h, docker) = Harness::new(Ok(vec![
        profile("old", VmStatus::Stopped),
        profile("work", VmStatus::Running),
    ]));
    h.connector.add("work", &docker);
    let state = h.until("checked", |s| s.profiles_checked).await;
    assert_eq!(state.selected, "work");
    h.until_containers(&["a", "b"]).await;
}

#[tokio::test]
async fn moved_engine_is_reconnected() {
    let (mut h, old) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    let new = MockDocker::new(&["c"]);
    h.connector.add("moved", &new);
    *h.engines.profiles.lock().unwrap() = Ok(vec![Engine {
        endpoint: Endpoint::Unix("moved".into()),
        ..profile("default", VmStatus::Running)
    }]);
    h.send(Command::Refresh).await;
    h.until_containers(&["c"]).await;
    h.send(prune("default", PruneKind::Images)).await;
    h.until("pruned", |s| !s.toasts.is_empty()).await;
    assert!(old.prunes.lock().unwrap().is_empty());
    assert_eq!(*new.prunes.lock().unwrap(), [PruneKind::Images]);
}

#[tokio::test]
async fn connect_only_engine_ignores_vm_commands() {
    let external = Engine {
        controllable: false,
        ..profile("orbstack", VmStatus::Running)
    };
    let (mut h, docker) = Harness::new(Ok(vec![external]));
    h.connector.add("orbstack", &docker);
    h.until_containers(&["a", "b"]).await;
    let actions = [VmAction::Start, VmAction::Stop, VmAction::Restart];
    for action in actions.clone() {
        h.send(Command::Vm(action)).await;
    }
    h.stays("running", |s| s.vm == VmStatus::Running).await;
    // Its app quit: the name must not reach an adapter that would create such an engine.
    *docker.containers.lock().unwrap() = unreachable();
    *h.engines.profiles.lock().unwrap() = Err(DomainError::EngineNotFound);
    h.until("not found", |s| s.vm == VmStatus::NotFound).await;
    for action in actions {
        h.send(Command::Vm(action)).await;
    }
    h.stays("not found", |s| s.vm == VmStatus::NotFound).await;
    assert!(h.engines.runs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn start_goes_starting_then_running_with_containers() {
    let (mut h, docker) = Harness::stopped();
    *h.engines.run_delay.lock().unwrap() = SLOW;
    *docker.ping.lock().unwrap() = Err(DomainError::VmUnreachable("booting".into()));
    h.until("profiles", |s| !s.profiles.is_empty()).await;
    h.send(Command::Vm(VmAction::Start)).await;
    h.send(Command::Vm(VmAction::Start)).await;
    h.until("starting", |s| s.vm == VmStatus::Starting).await;
    // Several profile checks still say Stopped; Starting must survive them.
    tokio::time::sleep(SLOW / 2).await;
    assert_eq!(h.state.borrow().vm, VmStatus::Starting);
    *docker.ping.lock().unwrap() = Ok(());
    let state = h.until("running", |s| s.vm == VmStatus::Running).await;
    assert!(state.toasts.is_empty());
    h.until_containers(&["a", "b"]).await;
    let runs = h.engines.runs.lock().unwrap().clone();
    assert_eq!(runs, [("default".to_string(), VmAction::Start)]);
}

#[tokio::test]
async fn start_without_docker_times_out() {
    let (mut h, docker) = Harness::stopped();
    *docker.ping.lock().unwrap() = Err(DomainError::VmUnreachable("booting".into()));
    h.send(Command::Vm(VmAction::Start)).await;
    h.until("timeout toast", |s| {
        s.vm != VmStatus::Starting && s.toasts.iter().any(|t| t.message.contains("not ready"))
    })
    .await;
}

#[tokio::test]
async fn start_ends_when_docker_answers_with_an_error() {
    let (mut h, docker) = Harness::stopped();
    h.until("checked", |s| s.profiles_checked).await;
    *docker.ping.lock().unwrap() = Err(DomainError::Docker("not in the docker group".into()));
    h.send(Command::Vm(VmAction::Start)).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "not in the docker group");
    h.stays("running", |s| {
        s.vm == VmStatus::Running && s.toasts.len() == 1
    })
    .await;
}

#[tokio::test]
async fn unlisted_default_starts_only_where_that_creates_it() {
    for creates in [true, false] {
        let (mut h, _) = Harness::new(Err(command_error("broken")));
        *h.engines.creates_default.lock().unwrap() = creates;
        // The backend asks once, when it starts.
        h.until("checked", |s| s.profiles_checked).await;
        assert_eq!(h.state.borrow().controllable(), creates);
        h.send(Command::Vm(VmAction::Start)).await;
        h.stays("published", |_| true).await;
        assert_eq!(h.engines.runs.lock().unwrap().len(), usize::from(creates));
    }
}

#[tokio::test]
async fn failed_start_becomes_toast() {
    let (mut h, _) = Harness::stopped();
    *h.engines.run_result.lock().unwrap() = Err(command_error("no disk"));
    h.send(Command::Vm(VmAction::Start)).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "no disk");
    assert_eq!(state.vm, VmStatus::Stopped);
}

#[tokio::test]
async fn stop_goes_stopping_then_stopped() {
    let (mut h, _) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *h.engines.run_delay.lock().unwrap() = SLOW;
    h.send(Command::Vm(VmAction::Stop)).await;
    let state = h.until("stopping", |s| s.vm == VmStatus::Stopping).await;
    assert!(state.containers.is_empty());
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert!(state.toasts.is_empty());
}

#[tokio::test]
async fn slow_vm_start_does_not_block_toast_dismiss() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *docker.action_result.lock().unwrap() = Err(command_error("boom"));
    h.act("a").await;
    let id = h.until("toast", |s| !s.toasts.is_empty()).await.toasts[0].id;
    *h.engines.run_delay.lock().unwrap() = SLOW;
    h.send(Command::Vm(VmAction::Restart)).await;
    h.send(Command::DismissToast(id)).await;
    let state = h.until("dismissed", |s| s.toasts.is_empty()).await;
    assert_eq!(state.vm, VmStatus::Starting);
}

#[tokio::test]
async fn busy_container_ignores_duplicate_action() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *docker.action_delay.lock().unwrap() = SLOW;
    h.act("a").await;
    h.act("a").await;
    h.until("busy", |s| s.busy.contains("a")).await;
    *docker.containers.lock().unwrap() = Ok(vec![container("b")]);
    h.until("idle", |s| s.busy.is_empty()).await;
    h.until_containers(&["b"]).await;
    let actions = docker.actions.lock().unwrap().clone();
    assert_eq!(actions, [("a".to_string(), ContainerAction::Stop)]);
}

#[tokio::test]
async fn action_refreshes_without_waiting_for_the_poll() {
    let timing = Timing {
        poll: Duration::from_secs(3600),
        ..Timing::default()
    };
    let profiles = Ok(vec![profile("default", VmStatus::Running)]);
    let (mut h, docker) = Harness::with_timing(profiles, timing);
    h.until_containers(&["a", "b"]).await;
    // Let the first poll pass, so only the action can refresh.
    tokio::time::sleep(SLOW).await;
    *docker.containers.lock().unwrap() = Ok(vec![container("b")]);
    h.act("a").await;
    h.until_containers(&["b"]).await;
}

#[tokio::test]
async fn action_error_becomes_toast() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *docker.action_result.lock().unwrap() = Err(DomainError::PortConflict { port: 8080 });
    h.act("a").await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert!(state.toasts[0].is_error);
    assert_eq!(state.toasts[0].message, "Host port 8080 is already in use.");
    assert!(state.busy.is_empty());
}

#[tokio::test(start_paused = true)]
async fn error_toasts_keep_newest_three_until_dismissed() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    for n in 1..=4 {
        *docker.action_result.lock().unwrap() = Err(command_error(&format!("error {n}")));
        h.act("a").await;
        h.until("toast", |s| {
            s.busy.is_empty()
                && s.toasts
                    .last()
                    .is_some_and(|t| t.message.ends_with(&n.to_string()))
        })
        .await;
    }
    let messages: Vec<_> = h
        .state
        .borrow()
        .toasts
        .iter()
        .map(|t| t.message.clone())
        .collect();
    assert_eq!(messages, ["error 2", "error 3", "error 4"]);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(h.state.borrow().toasts.len(), 3);
}

#[tokio::test]
async fn vm_dying_clears_containers() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *h.engines.profiles.lock().unwrap() = Ok(vec![profile("default", VmStatus::Stopped)]);
    *docker.containers.lock().unwrap() = Err(DomainError::VmUnreachable("gone".into()));
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert!(state.containers.is_empty());
    assert!(state.toasts.is_empty());
    // Still alive: it reconnects once the VM is back.
    *docker.containers.lock().unwrap() = Ok(vec![container("c")]);
    *h.engines.profiles.lock().unwrap() = Ok(vec![profile("default", VmStatus::Running)]);
    h.until_containers(&["c"]).await;
}

#[tokio::test]
async fn docker_that_answers_with_an_error_is_not_unreachable() {
    let (mut h, docker) = Harness::running();
    *docker.ping.lock().unwrap() = Err(DomainError::VmUnreachable("gone".into()));
    h.until("unreachable", |s| {
        s.profiles_checked && s.vm == VmStatus::Stopped
    })
    .await;
    *docker.ping.lock().unwrap() = Err(DomainError::Docker("not in the docker group".into()));
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "not in the docker group");
    h.stays("running", |s| s.vm == VmStatus::Running).await;
}

#[tokio::test]
async fn result_of_previous_profile_is_dropped() {
    let (mut h, docker) = Harness::new(Ok(vec![
        profile("default", VmStatus::Running),
        profile("work", VmStatus::Running),
    ]));
    let work = MockDocker::new(&["w"]);
    h.connector.add("work", &work);
    h.until_containers(&["a", "b"]).await;
    *docker.list_delay.lock().unwrap() = SLOW;
    // Long enough for a slow poll of `default` to be in flight.
    tokio::time::sleep(SLOW / 4).await;
    h.send(Command::SelectProfile("work".into())).await;
    let deadline = tokio::time::Instant::now() + SLOW * 2;
    while let Ok(changed) = tokio::time::timeout_at(deadline, h.state.changed()).await {
        changed.unwrap();
        let state = h.state.borrow_and_update();
        if state.selected == "work" {
            assert!(matches!(ids(&state)[..], [] | ["w"]), "{:?}", ids(&state));
        }
    }
    assert_eq!(ids(&h.state.borrow()), ["w"]);
}

#[tokio::test]
async fn vm_action_of_previous_profile_does_not_change_the_selected_one() {
    let (mut h, _) = Harness::new(Ok(vec![
        profile("default", VmStatus::Stopped),
        profile("work", VmStatus::Stopped),
    ]));
    h.until("profiles", |s| !s.profiles.is_empty()).await;
    *h.engines.run_delay.lock().unwrap() = SLOW;
    h.send(Command::Vm(VmAction::Start)).await;
    h.send(Command::SelectProfile("work".into())).await;
    let state = h.until("work", |s| s.selected == "work").await;
    assert_eq!(state.vm, VmStatus::Stopped);
    let default_is = |s: &AppState, status| {
        let mut profiles = s.profiles.iter();
        profiles.any(|p| p.name == "default" && p.status == status)
    };
    assert!(default_is(&state, VmStatus::Starting));
    let state = h
        .until("default is up", |s| default_is(s, VmStatus::Running))
        .await;
    assert_eq!(
        (state.vm.clone(), state.containers.len()),
        (VmStatus::Stopped, 0)
    );
}

#[tokio::test]
async fn spawn_publishes_from_its_own_thread() {
    let connector = Arc::new(MockConnector::default());
    connector.add("default", &MockDocker::new(&["a"]));
    let mut handle = spawn(Deps {
        engines: MockEngines::new(Ok(vec![profile("default", VmStatus::Running)])),
        docker: connector,
        terminal: Arc::new(MockTerminal::default()),
    });
    handle.send(Command::Refresh);
    let connected = handle.state.wait_for(|s| ids(s) == ["a"]);
    let result = tokio::time::timeout(Duration::from_secs(20), connected).await;
    assert!(result.is_ok_and(|r| r.is_ok()));
}

fn unreachable<T>() -> Result<T> {
    Err(DomainError::VmUnreachable("gone".into()))
}

#[tokio::test]
async fn unreachable_docker_is_stopped_without_toasts_and_retried_at_poll_speed() {
    let timing = Timing {
        vm_check: Duration::from_secs(3600),
        ..fast()
    };
    let profiles = Ok(vec![profile("default", VmStatus::Running)]);
    let (mut h, docker) = Harness::with_timing(profiles, timing);
    *docker.ping.lock().unwrap() = unreachable();
    h.until("stopped", |s| {
        !s.profiles.is_empty() && s.vm == VmStatus::Stopped
    })
    .await;
    h.stays("quietly stopped", |s| {
        s.vm == VmStatus::Stopped && s.toasts.is_empty()
    })
    .await;
    *docker.ping.lock().unwrap() = Ok(());
    let state = h.until_containers(&["a", "b"]).await;
    assert_eq!(state.vm, VmStatus::Running);
}

#[tokio::test]
async fn unreachable_containers_do_not_flap_back_to_running() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *docker.containers.lock().unwrap() = unreachable();
    h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    // Profile checks keep saying Running.
    h.stays("quietly stopped", |s| {
        s.vm == VmStatus::Stopped && s.containers.is_empty() && s.toasts.is_empty()
    })
    .await;
}

#[tokio::test]
async fn start_while_unreachable_goes_from_starting_to_running() {
    let (mut h, docker) = Harness::running();
    *docker.ping.lock().unwrap() = unreachable();
    h.until("stopped", |s| {
        !s.profiles.is_empty() && s.vm == VmStatus::Stopped
    })
    .await;
    *h.engines.run_delay.lock().unwrap() = SLOW;
    h.send(Command::Vm(VmAction::Start)).await;
    h.until("starting", |s| s.vm == VmStatus::Starting).await;
    *docker.ping.lock().unwrap() = Ok(());
    let state = h.until("done", |s| s.vm != VmStatus::Starting).await;
    assert_eq!(state.vm, VmStatus::Running);
    h.until_containers(&["a", "b"]).await;
}

#[tokio::test]
async fn frozen_docker_is_stopped() {
    let timing = Timing {
        docker_timeout: SLOW / 4,
        ..fast()
    };
    let profiles = Ok(vec![profile("default", VmStatus::Running)]);
    let (mut h, docker) = Harness::with_timing(profiles, timing);
    h.until_containers(&["a", "b"]).await;
    *docker.list_delay.lock().unwrap() = Duration::from_secs(3600);
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert!(state.containers.is_empty());
    // Reconnecting freezes as well, and must time out too.
    h.stays("stopped", |s| s.vm == VmStatus::Stopped).await;
    *docker.list_delay.lock().unwrap() = Duration::ZERO;
    h.until_containers(&["a", "b"]).await;
}

#[tokio::test]
async fn repeated_background_error_toasts_once() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    for _ in 0..2 {
        *docker.containers.lock().unwrap() = Err(DomainError::Docker("broken".into()));
        let state = h.until("toast", |s| !s.toasts.is_empty()).await;
        h.send(Command::DismissToast(state.toasts[0].id)).await;
        h.until("dismissed", |s| s.toasts.is_empty()).await;
        h.stays("quiet", |s| s.toasts.is_empty()).await;
        // Success resets it: the second round toasts again.
        *docker.containers.lock().unwrap() = Ok(vec![container("c")]);
        h.until_containers(&["c"]).await;
        *docker.containers.lock().unwrap() = Ok(Vec::new());
        h.until_containers(&[]).await;
    }
}

#[tokio::test]
async fn refresh_repeats_a_dismissed_docker_error() {
    let (mut h, docker) = Harness::running();
    *docker.ping.lock().unwrap() = Err(DomainError::Docker("not in the docker group".into()));
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    h.send(Command::DismissToast(state.toasts[0].id)).await;
    h.until("dismissed", |s| s.toasts.is_empty()).await;
    h.stays("quiet", |s| s.toasts.is_empty()).await;
    h.send(Command::Refresh).await;
    h.until("toast again", |s| !s.toasts.is_empty()).await;
}

#[tokio::test]
async fn repeated_engine_list_error_toasts_once() {
    let (mut h, _) = Harness::new(Err(command_error("bad config")));
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    h.send(Command::DismissToast(state.toasts[0].id)).await;
    h.until("dismissed", |s| s.toasts.is_empty()).await;
    h.stays("quiet", |s| s.toasts.is_empty()).await;
}

#[tokio::test]
async fn panicked_action_does_not_stay_busy() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    // A poisoned lock makes the mock panic.
    let poison = docker.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poison.action_result.lock();
        panic!("poison");
    })
    .join();
    h.act("a").await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert!(state.busy.is_empty());
}

#[tokio::test]
async fn profiles_are_checked_once_the_first_listing_ends() {
    for profiles in [
        Ok(Vec::new()),
        Err(DomainError::EngineNotFound),
        Err(command_error("bad config")),
    ] {
        let (mut h, _) = Harness::new(profiles);
        assert!(!h.state.borrow().profiles_checked);
        h.until("checked", |s| s.profiles_checked).await;
    }
}

#[tokio::test]
async fn containers_are_loaded_only_while_connected() {
    let (mut h, docker) = Harness::running();
    *docker.containers.lock().unwrap() = Ok(Vec::new());
    *docker.list_delay.lock().unwrap() = SLOW;
    let state = h.until("running", |s| s.vm == VmStatus::Running).await;
    assert!(!state.containers_loaded);
    let state = h.until("loaded", |s| s.containers_loaded).await;
    assert!(state.containers.is_empty());
    *docker.containers.lock().unwrap() = unreachable();
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert!(!state.containers_loaded);
}

#[tokio::test]
async fn stop_and_restart_work_while_docker_is_unreachable() {
    for (action, during, after) in [
        (VmAction::Stop, VmStatus::Stopping, VmStatus::Stopped),
        (VmAction::Restart, VmStatus::Starting, VmStatus::Running),
    ] {
        let (mut h, docker) = Harness::running();
        *docker.ping.lock().unwrap() = unreachable();
        h.until("unreachable", |s| {
            s.vm == VmStatus::Stopped && s.profiles.iter().any(|p| p.status == VmStatus::Running)
        })
        .await;
        *h.engines.run_delay.lock().unwrap() = SLOW;
        h.send(Command::Vm(action.clone())).await;
        h.until("during", |s| s.vm == during).await;
        *docker.ping.lock().unwrap() = Ok(());
        let state = h.until("done", |s| s.vm != during).await;
        assert_eq!(state.vm, after);
        assert_eq!(state.profiles[0].status, after);
        let runs = h.engines.runs.lock().unwrap().clone();
        assert_eq!(runs, [("default".to_string(), action)]);
    }
}

#[tokio::test]
async fn engine_removed_while_unreachable_stays_not_found() {
    let (mut h, docker) = Harness::running();
    *docker.ping.lock().unwrap() = unreachable();
    h.until("unreachable", |s| {
        s.profiles_checked && s.vm == VmStatus::Stopped
    })
    .await;
    *h.engines.profiles.lock().unwrap() = Err(DomainError::EngineNotFound);
    h.until("not found", |s| s.vm == VmStatus::NotFound).await;
    h.stays("not found", |s| s.vm == VmStatus::NotFound).await;
}

type LogSender = mpsc::UnboundedSender<Result<LogEntry>>;

/// The log of a container; it ends when the sender is dropped.
fn script_log(docker: &MockDocker, id: &str) -> LogSender {
    let (sender, receiver) = mpsc::unbounded_channel();
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async {
        receiver.recv().await.map(|entry| (entry, receiver))
    });
    let mut logs = docker.logs.lock().unwrap();
    logs.insert(id.into(), Box::pin(stream));
    sender
}

/// The backend dropped the stream.
async fn until_closed(log: &LogSender) {
    let closed = tokio::time::timeout(Duration::from_secs(20), log.closed());
    closed.await.expect("the stream is still open");
}

fn messages(state: &AppState) -> Vec<&str> {
    let lines = state.logs.iter().flat_map(|l| l.lines.iter());
    lines.map(|l| l.message.as_str()).collect()
}

#[tokio::test]
async fn open_logs_publishes_lines() {
    let (mut h, docker) = Harness::running();
    let log = script_log(&docker, "a");
    h.until_containers(&["a", "b"]).await;
    h.send(Command::OpenLogs("a".into())).await;
    let state = h.until("open", |s| s.logs.is_some()).await;
    let view = state.logs.as_ref().unwrap();
    assert_eq!((&*view.container_id, &*view.container_name), ("a", "a"));

    log.send(Ok(log_line("one"))).unwrap();
    h.until("first line", |s| messages(s) == ["one"]).await;
    log.send(Ok(log_line("two"))).unwrap();
    h.until("second line", |s| messages(s) == ["one", "two"])
        .await;

    h.send(Command::ClearLogs).await;
    h.until("cleared", |s| s.logs.is_some() && messages(s).is_empty())
        .await;
    log.send(Ok(log_line("three"))).unwrap();
    h.until("after clear", |s| messages(s) == ["three"]).await;

    h.send(Command::CloseLogs).await;
    h.until("closed", |s| s.logs.is_none()).await;
    until_closed(&log).await;
}

#[tokio::test]
async fn busy_log_is_published_at_most_every_100_ms() {
    let (mut h, docker) = Harness::running();
    let log = script_log(&docker, "a");
    h.until_containers(&["a", "b"]).await;
    h.send(Command::OpenLogs("a".into())).await;
    h.until("open", |s| s.logs.is_some()).await;
    let start = tokio::time::Instant::now();
    let writer = tokio::spawn(async move {
        for i in 0..200 {
            log.send(Ok(log_line(&i.to_string()))).unwrap();
            sleep(Duration::from_millis(2)).await;
        }
    });
    let (mut updates, mut seen) = (0, 0);
    while seen < 200 {
        h.state.changed().await.unwrap();
        let count = messages(&h.state.borrow_and_update()).len();
        updates += usize::from(count != seen);
        seen = count;
    }
    writer.await.unwrap();
    // One more for the end of the stream, which does not wait.
    let limit = start.elapsed().as_millis() as usize / 100 + 1;
    assert!(updates <= limit, "{updates} updates, limit {limit}");
}

#[tokio::test]
async fn ended_log_keeps_its_lines() {
    let (mut h, docker) = Harness::running();
    let log = script_log(&docker, "a");
    h.until_containers(&["a", "b"]).await;
    h.send(Command::OpenLogs("a".into())).await;
    log.send(Ok(log_line("last words"))).unwrap();
    log.send(Err(command_error("log broke"))).unwrap();
    drop(log);
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "log broke");
    h.stays("keeping the lines", |s| messages(s) == ["last words"])
        .await;
}

#[tokio::test]
async fn log_is_marked_ended_until_reopened() {
    let ended = |s: &AppState| s.logs.as_ref().is_some_and(|l| l.ended);
    for error in [None, Some(command_error("log broke"))] {
        let (mut h, docker) = Harness::running();
        let log = script_log(&docker, "a");
        h.until_containers(&["a", "b"]).await;
        h.send(Command::OpenLogs("a".into())).await;
        log.send(Ok(log_line("one"))).unwrap();
        let state = h.until("line", |s| messages(s) == ["one"]).await;
        assert!(!ended(&state));
        if let Some(error) = error {
            log.send(Err(error)).unwrap();
        }
        drop(log);
        let state = h.until("ended", ended).await;
        assert_eq!(messages(&state), ["one"]);

        let _log = script_log(&docker, "a");
        h.send(Command::OpenLogs("a".into())).await;
        h.until("reopened", |s| s.logs.is_some() && !ended(s)).await;
    }
}

#[tokio::test]
async fn opening_other_logs_replaces_stream() {
    let (mut h, docker) = Harness::running();
    let (a, b) = (script_log(&docker, "a"), script_log(&docker, "b"));
    h.until_containers(&["a", "b"]).await;
    h.send(Command::OpenLogs("a".into())).await;
    a.send(Ok(log_line("from a"))).unwrap();
    h.until("log of a", |s| messages(s) == ["from a"]).await;
    // Still being collected when the other log opens.
    a.send(Ok(log_line("late"))).unwrap();
    h.send(Command::OpenLogs("b".into())).await;
    until_closed(&a).await;
    b.send(Ok(log_line("from b"))).unwrap();
    let state = h.until("log of b", |s| messages(s) == ["from b"]).await;
    assert_eq!(state.logs.as_ref().unwrap().container_id, "b");
}

#[tokio::test]
async fn vm_dying_cancels_log_stream() {
    let (mut h, docker) = Harness::running();
    let log = script_log(&docker, "a");
    h.until_containers(&["a", "b"]).await;
    h.send(Command::OpenLogs("a".into())).await;
    log.send(Ok(log_line("one"))).unwrap();
    h.until("line", |s| messages(s) == ["one"]).await;
    *docker.containers.lock().unwrap() = Err(DomainError::VmUnreachable("gone".into()));
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert_eq!(state.logs, None);
    until_closed(&log).await;
}

#[tokio::test]
async fn inspect_shows_and_hides_the_detail() {
    let (mut h, docker) = Harness::running();
    let detail = domain::ContainerDetail {
        id: "a".into(),
        name: "a".into(),
        env: vec![("KEY".into(), "value".into())],
        mounts: Vec::new(),
        networks: Vec::new(),
        command: Vec::new(),
        labels: BTreeMap::new(),
    };
    docker.details.lock().unwrap().insert("a".into(), detail);
    h.until_containers(&["a", "b"]).await;
    h.send(Command::Inspect(Some("a".into()))).await;
    let state = h.until("detail", |s| s.detail.is_some()).await;
    assert_eq!(state.detail.as_ref().unwrap().env[0].1, "value");
    h.send(Command::Inspect(None)).await;
    h.until("closed", |s| s.detail.is_none()).await;
    h.send(Command::Inspect(Some("b".into()))).await;
    h.until("not found", |s| s.toasts.len() == 1).await;
}

/// `web` runs, `job` and the one-off `migrate` have exited and `db` is paused in project `shop`; `solo` runs outside of it.
fn shop() -> Vec<ContainerSummary> {
    let member = |id, status| ContainerSummary {
        status,
        compose_project: Some("shop".into()),
        ..container(id)
    };
    vec![
        member("db", ContainerStatus::Paused),
        member("job", ContainerStatus::Exited),
        ContainerSummary {
            compose_oneoff: true,
            ..member("migrate", ContainerStatus::Exited)
        },
        container("solo"),
        member("web", ContainerStatus::Running),
    ]
}

async fn project(start: bool) -> (Harness, Arc<MockDocker>) {
    let (mut h, docker) = Harness::running();
    *docker.containers.lock().unwrap() = Ok(shop());
    h.until_containers(&["db", "job", "migrate", "solo", "web"])
        .await;
    let name = "shop".into();
    h.send(Command::Project { name, start }).await;
    (h, docker)
}

fn sorted_actions(docker: &MockDocker) -> Vec<(String, ContainerAction)> {
    let mut actions = docker.actions.lock().unwrap().clone();
    actions.sort_by(|a, b| a.0.cmp(&b.0));
    actions
}

#[tokio::test]
async fn project_stop_only_stops_running() {
    let (mut h, docker) = project(false).await;
    h.stays("without errors", |s| s.toasts.is_empty()).await;
    let stop = |id: &str| (id.to_string(), ContainerAction::Stop);
    assert_eq!(sorted_actions(&docker), [stop("db"), stop("web")]);
}

#[tokio::test]
async fn project_start_only_starts_stopped() {
    let (mut h, docker) = project(true).await;
    h.stays("without errors", |s| s.toasts.is_empty()).await;
    let expected = [
        ("db".to_string(), ContainerAction::Unpause),
        ("job".to_string(), ContainerAction::Start),
    ];
    assert_eq!(sorted_actions(&docker), expected);
}

#[tokio::test]
async fn project_action_skips_busy_containers() {
    let (mut h, docker) = Harness::running();
    *docker.containers.lock().unwrap() = Ok(shop());
    *docker.action_delay.lock().unwrap() = SLOW;
    h.until_containers(&["db", "job", "migrate", "solo", "web"])
        .await;
    let (id, action) = ("web".into(), ContainerAction::Restart);
    h.send(Command::Container { id, action }).await;
    for _ in 0..2 {
        let (name, start) = ("shop".into(), false);
        h.send(Command::Project { name, start }).await;
    }
    h.until("busy", |s| s.busy.len() == 2).await;
    h.until("idle", |s| s.busy.is_empty()).await;
    let expected = [
        ("db".to_string(), ContainerAction::Stop),
        ("web".to_string(), ContainerAction::Restart),
    ];
    assert_eq!(sorted_actions(&docker), expected);
}

#[tokio::test]
async fn port_conflict_toast() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *docker.action_result.lock().unwrap() = Err(DomainError::PortConflict { port: 5432 });
    let (id, action) = ("a".into(), ContainerAction::Start);
    h.send(Command::Container { id, action }).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "Host port 5432 is already in use.");
    assert!(state.toasts[0].is_error);
}

fn volume(name: &str) -> VolumeSummary {
    VolumeSummary {
        name: name.into(),
        driver: "local".into(),
        size: None,
        in_use: false,
    }
}

fn volumes(state: &AppState) -> Vec<&str> {
    let volumes = state.system.iter().flat_map(|s| &s.volumes);
    volumes.map(|v| v.name.as_str()).collect()
}

#[tokio::test]
async fn system_loads_on_demand_only() {
    let (mut h, docker) = Harness::running();
    *docker.volumes.lock().unwrap() = Ok(vec![volume("z"), volume("data")]);
    *docker.volumes_delay.lock().unwrap() = SLOW;
    h.until_containers(&["a", "b"]).await;
    h.stays("not loaded", |s| s.system.is_none() && !s.system_loading)
        .await;
    h.send(Command::LoadSystem).await;
    h.until("loading", |s| s.system_loading).await;
    tokio::time::sleep(SLOW / 4).await;
    h.send(Command::LoadSystem).await;
    let state = h.until("loaded", |s| !s.system_loading).await;
    assert_eq!(volumes(&state), ["data", "z"]);
    h.stays("loaded", |s| s.system.is_some()).await;
    assert_eq!(*docker.volume_lists.lock().unwrap(), 1);
}

#[tokio::test]
async fn system_shows_volumes_without_disk_usage() {
    let (mut h, docker) = Harness::running();
    *docker.volumes.lock().unwrap() = Ok(vec![volume("data")]);
    *docker.usage.lock().unwrap() = Err(command_error("df broke"));
    h.until_containers(&["a", "b"]).await;
    h.send(Command::LoadSystem).await;
    let state = h.until("loaded", |s| s.system.is_some()).await;
    assert_eq!(volumes(&state), ["data"]);
    assert_eq!(state.system.as_ref().unwrap().usage, None);
    assert_eq!(state.toasts[0].message, "df broke");
}

#[tokio::test]
async fn failed_system_load_ends_with_a_toast() {
    let (mut h, docker) = Harness::running();
    *docker.volumes.lock().unwrap() = Err(command_error("no volumes"));
    h.until_containers(&["a", "b"]).await;
    h.send(Command::LoadSystem).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "no volumes");
    assert!(!state.system_loading && state.system.is_none());
}

#[tokio::test]
async fn losing_docker_ends_the_system_load() {
    let (mut h, docker) = Harness::running();
    *docker.volumes_delay.lock().unwrap() = Duration::from_secs(3600);
    h.until_containers(&["a", "b"]).await;
    h.send(Command::LoadSystem).await;
    h.until("loading", |s| s.system_loading).await;
    *docker.containers.lock().unwrap() = unreachable();
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert!(!state.system_loading);
}

#[tokio::test]
async fn prune_refreshes_system() {
    let (mut h, docker) = Harness::running();
    *docker.volumes.lock().unwrap() = Ok(vec![volume("data"), volume("old")]);
    *docker.prune_result.lock().unwrap() = Ok(1_500_000);
    *docker.prune_delay.lock().unwrap() = SLOW;
    h.until_containers(&["a", "b"]).await;
    h.send(Command::LoadSystem).await;
    h.until("loaded", |s| volumes(s) == ["data", "old"]).await;
    // The second one stands for a double click.
    h.send(prune("default", PruneKind::Volumes)).await;
    h.send(prune("default", PruneKind::Volumes)).await;
    h.until("pruning", |s| s.pruning.contains_key("default"))
        .await;
    *docker.volumes.lock().unwrap() = Ok(vec![volume("data")]);
    *docker.usage.lock().unwrap() = Ok(DiskUsage {
        build_cache: 0,
        images: 1,
        containers: 2,
        volumes: 3,
    });
    let state = h.until("refreshed", |s| volumes(s) == ["data"]).await;
    let usage = state.system.as_ref().unwrap().usage.as_ref();
    assert_eq!(usage.map(DiskUsage::total), Some(6));
    assert!(state.pruning.is_empty());
    assert_eq!(state.toasts.len(), 1);
    assert!(!state.toasts[0].is_error);
    let message = &state.toasts[0].message;
    assert_eq!(message, "default: unused volumes pruned, 1.5 MB reclaimed.");
    assert_eq!(*docker.prunes.lock().unwrap(), [PruneKind::Volumes]);
}

#[tokio::test(start_paused = true)]
async fn success_toast_expires() {
    let (mut h, _docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    h.send(prune("default", PruneKind::Volumes)).await;
    h.until("toast", |s| s.toasts.iter().any(|t| !t.is_error))
        .await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(h.state.borrow().toasts.len(), 1);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(h.state.borrow().toasts.is_empty());
}

#[tokio::test]
async fn failed_prune_becomes_toast() {
    let (mut h, docker) = Harness::running();
    *docker.prune_result.lock().unwrap() = Err(command_error("prune is already running"));
    h.until_containers(&["a", "b"]).await;
    h.send(prune("default", PruneKind::Images)).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert!(state.toasts[0].is_error);
    assert!(state.pruning.is_empty());
}

#[tokio::test]
async fn rebuild_streams_the_build_into_the_app() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    let labels = [
        ("project", "shop"),
        ("service", "web"),
        ("project.working_dir", "/srv/shop"),
    ];
    let detail = |id: &str, labels: &[(&str, &str)]| ContainerDetail {
        id: id.into(),
        name: id.into(),
        env: Vec::new(),
        mounts: Vec::new(),
        networks: Vec::new(),
        command: Vec::new(),
        labels: labels
            .iter()
            .map(|(k, v)| (format!("com.docker.compose.{k}"), v.to_string()))
            .collect(),
    };
    docker.details.lock().unwrap().extend([
        ("a".to_string(), detail("a", &labels)),
        ("b".to_string(), detail("b", &[])),
    ]);
    h.send(Command::Rebuild("b".into())).await;
    let state = h.until("refused", |s| !s.toasts.is_empty()).await;
    assert_eq!(
        state.toasts[0].message,
        "Compose did not record how to rebuild this."
    );
    assert!(state.busy.is_empty());
    assert!(state.build.as_ref().unwrap().ended);

    let output = [Ok(log_line("built")), Err(command_error("exit status: 1"))];
    let output: LogStream = Box::pin(futures_util::stream::iter(output));
    *h.terminal.output.lock().unwrap() = Some(output);
    h.send(Command::Rebuild("a".into())).await;
    let state = h.until("failed", |s| s.toasts.len() == 2).await;
    let build = state.build.as_ref().unwrap();
    let lines: Vec<_> = build.lines.iter().map(|l| l.message.as_str()).collect();
    assert_eq!(lines, ["built", "exit status: 1"]);
    assert!(build.ended && state.busy.is_empty() && state.logs.is_none());
    let job = TerminalJob::Rebuild(ComposeService {
        project: "shop".into(),
        service: "web".into(),
        directory: "/srv/shop".into(),
        files: Vec::new(),
        env_files: Vec::new(),
    });
    assert_eq!(h.terminal.streamed.lock().unwrap()[0].1, job);
    h.send(Command::CloseBuild).await;
    h.until("closed", |s| s.build.is_none()).await;

    // One that runs: it stays when closed or asked again, and Stop drops its output.
    let held = Arc::new(());
    let holder = held.clone();
    let output: LogStream = Box::pin(futures_util::stream::poll_fn(move |_| {
        let _held = &holder;
        std::task::Poll::Pending
    }));
    *h.terminal.output.lock().unwrap() = Some(output);
    h.send(Command::Rebuild("a".into())).await;
    h.until("running", |s| s.busy.contains("a")).await;
    while h.terminal.streamed.lock().unwrap().len() < 2 {
        sleep(Duration::from_millis(5)).await;
    }
    h.send(Command::CloseBuild).await;
    h.send(Command::Rebuild("b".into())).await;
    let state = h.until("refused", |s| s.toasts.len() == 3).await;
    assert_eq!(state.toasts[2].message, "A rebuild is already running.");
    assert!(!state.build.as_ref().unwrap().ended);
    h.send(Command::StopBuild).await;
    let state = h
        .until("stopped", |s| s.build.as_ref().is_some_and(|b| b.ended))
        .await;
    let last = state.build.as_ref().unwrap().lines.last().unwrap();
    assert_eq!(last.message, "Rebuild stopped.");
    assert!(state.busy.is_empty());
    while Arc::strong_count(&held) > 1 {
        sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn shell_opens_in_the_chosen_terminal() {
    let (mut h, _) = Harness::running();
    h.until("terminals", |s| s.terminals.len() == 2).await;
    h.until_containers(&["a", "b"]).await;
    h.send(Command::SetTerminal(Terminal::Ghostty)).await;
    h.until("chosen", |s| s.terminal == Terminal::Ghostty).await;
    *h.terminal.open_result.lock().unwrap() = Err(command_error("not allowed"));
    h.send(Command::OpenShell("gone".into())).await;
    h.send(Command::OpenShell("a".into())).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "not allowed");
    // The mock endpoint is the engine name.
    let expected = (
        Terminal::Ghostty,
        Endpoint::Unix("default".into()),
        TerminalJob::Shell("a".into()),
    );
    assert_eq!(*h.terminal.opened.lock().unwrap(), [expected]);
    assert_eq!(*h.terminal.chosen.lock().unwrap(), Terminal::Ghostty);
}

#[tokio::test]
async fn saved_terminal_is_loaded() {
    let terminal = Arc::new(MockTerminal::default());
    *terminal.chosen.lock().unwrap() = Terminal::Ghostty;
    let mut handle = spawn(Deps {
        engines: MockEngines::new(Ok(Vec::new())),
        docker: Arc::new(MockConnector::default()),
        terminal,
    });
    let loaded = handle.state.wait_for(|s| s.terminal == Terminal::Ghostty);
    let result = tokio::time::timeout(Duration::from_secs(20), loaded).await;
    assert!(result.is_ok_and(|r| r.is_ok()));
}

fn prune(profile: &str, kind: PruneKind) -> Command {
    let profile = profile.into();
    Command::Prune { profile, kind }
}

#[tokio::test]
async fn project_failures_name_the_container() {
    let (mut h, docker) = Harness::running();
    *docker.containers.lock().unwrap() = Ok(shop());
    *docker.action_result.lock().unwrap() = Err(DomainError::PortConflict { port: 8080 });
    h.until_containers(&["db", "job", "migrate", "solo", "web"])
        .await;
    let (name, start) = ("shop".into(), true);
    h.send(Command::Project { name, start }).await;
    let state = h.until("toasts", |s| s.toasts.len() == 2).await;
    let mut messages: Vec<_> = state.toasts.iter().map(|t| t.message.as_str()).collect();
    messages.sort();
    let expected = [
        "db: Host port 8080 is already in use.",
        "job: Host port 8080 is already in use.",
    ];
    assert_eq!(messages, expected);
}

/// `default` is selected and connected; `work` runs too.
async fn two_profiles() -> (Harness, Arc<MockDocker>, Arc<MockDocker>) {
    let (mut h, docker) = Harness::new(Ok(vec![
        profile("default", VmStatus::Running),
        profile("work", VmStatus::Running),
    ]));
    let work = MockDocker::new(&["w"]);
    h.connector.add("work", &work);
    h.until_containers(&["a", "b"]).await;
    (h, docker, work)
}

#[tokio::test]
async fn prune_for_another_profile_deletes_nothing() {
    let (mut h, docker, work) = two_profiles().await;
    h.send(Command::SelectProfile("work".into())).await;
    h.until_containers(&["w"]).await;
    // Confirmed for `default` just before `work` was selected.
    h.send(prune("default", PruneKind::Volumes)).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert!(state.toasts[0].is_error);
    let message = &state.toasts[0].message;
    assert!(message.starts_with("Nothing was deleted: "), "{message}");
    assert!(state.pruning.is_empty());
    assert!(docker.prunes.lock().unwrap().is_empty());
    assert!(work.prunes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn prune_without_docker_says_nothing_was_deleted() {
    let (mut h, docker) = Harness::stopped();
    h.until("profiles", |s| !s.profiles.is_empty()).await;
    h.send(prune("default", PruneKind::Volumes)).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    let message = &state.toasts[0].message;
    assert!(message.starts_with("Nothing was deleted: "), "{message}");
    assert!(docker.prunes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn prune_of_previous_profile_leaves_the_selected_one_alone() {
    let (mut h, docker, work) = two_profiles().await;
    *docker.prune_delay.lock().unwrap() = SLOW * 2;
    *work.prune_delay.lock().unwrap() = SLOW * 5;
    h.send(prune("default", PruneKind::Images)).await;
    h.until("pruning", |s| s.pruning.contains_key("default"))
        .await;
    h.send(Command::SelectProfile("work".into())).await;
    h.until_containers(&["w"]).await;
    h.send(prune("work", PruneKind::Volumes)).await;
    h.until("both", |s| s.pruning.len() == 2).await;
    let state = h.until("default is done", |s| s.pruning.len() == 1).await;
    assert!(state.pruning.contains_key("work"));
    let message = &state.toasts[0].message;
    assert_eq!(message, "default: dangling images pruned, 0 B reclaimed.");
    assert!(!state.system_loading);
    h.until("work is done", |s| {
        s.pruning.is_empty() && s.system.is_some()
    })
    .await;
    assert_eq!(*docker.prunes.lock().unwrap(), [PruneKind::Images]);
    assert_eq!(*work.prunes.lock().unwrap(), [PruneKind::Volumes]);
    assert_eq!(*work.volume_lists.lock().unwrap(), 1);
    assert_eq!(*docker.volume_lists.lock().unwrap(), 0);
}

/// `web` needs `db` to meet `condition`; both have exited.
async fn web_needs_db(condition: DependencyCondition) -> (Harness, Arc<MockDocker>) {
    let member = |id: &str, needs: &[DependencyCondition]| ContainerSummary {
        status: ContainerStatus::Exited,
        status_text: "Exited (0) 1 second ago".into(),
        compose_project: Some("shop".into()),
        compose_service: Some(id.into()),
        compose_depends_on: needs
            .iter()
            .map(|&condition| Dependency {
                service: "db".into(),
                condition,
            })
            .collect(),
        ..container(id)
    };
    let (mut h, docker) = Harness::running();
    let shop = vec![member("db", &[]), member("web", &[condition])];
    *docker.containers.lock().unwrap() = Ok(shop);
    h.until_containers(&["db", "web"]).await;
    (h, docker)
}

async fn start_shop(h: &mut Harness) {
    let (name, start) = ("shop".into(), true);
    h.send(Command::Project { name, start }).await;
}

fn starts(docker: &MockDocker) -> Vec<String> {
    let actions = docker.actions.lock().unwrap();
    actions.iter().map(|(id, _)| id.clone()).collect()
}

#[tokio::test]
async fn project_start_follows_depends_on() {
    let (mut h, docker) = web_needs_db(DependencyCondition::Started).await;
    *docker.action_delay.lock().unwrap() = SLOW;
    // As Docker lists it once started.
    docker.started_text("Up 1 second");
    start_shop(&mut h).await;
    h.until("busy", |s| s.busy.len() == 2).await;
    h.until("idle", |s| s.busy.is_empty()).await;
    assert_eq!(starts(&docker), ["db", "web"]);
}

#[tokio::test]
async fn project_start_gives_up_on_an_unhealthy_dependency() {
    let (mut h, docker) = web_needs_db(DependencyCondition::Healthy).await;
    docker.started_text("Up 1 second (unhealthy)");
    start_shop(&mut h).await;
    h.until("said", |s| {
        s.toasts.iter().any(|t| t.message.starts_with("web: "))
    })
    .await;
    assert_eq!(starts(&docker), ["db"]);
}

#[tokio::test]
async fn project_start_skips_what_depends_on_a_failed_start() {
    let (mut h, docker) = web_needs_db(DependencyCondition::Started).await;
    *docker.action_result.lock().unwrap() = Err(command_error("boom"));
    start_shop(&mut h).await;
    h.until("both said", |s| s.toasts.len() == 2).await;
    assert_eq!(starts(&docker), ["db"]);
}

#[tokio::test]
async fn project_start_goes_on_after_a_warning() {
    let (mut h, docker) = web_needs_db(DependencyCondition::Started).await;
    docker.started_text("Up 1 second");
    *docker.action_result.lock().unwrap() = Err(DomainError::Warning("port".into()));
    start_shop(&mut h).await;
    h.until("both said", |s| s.toasts.len() == 2).await;
    assert_eq!(starts(&docker), ["db", "web"]);
}
