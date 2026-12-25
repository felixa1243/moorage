use domain::{ColimaProfile, DomainError, Result, VmStatus};

use super::*;
use crate::testing::*;

const SLOW: Duration = Duration::from_millis(200);

fn fast() -> Timing {
    Timing {
        poll: Duration::from_millis(20),
        vm_check: Duration::from_millis(20),
        ready_timeout: SLOW,
        docker_timeout: SLOW * 10,
    }
}

struct Harness {
    colima: Arc<MockColima>,
    connector: Arc<MockConnector>,
    commands: mpsc::Sender<Command>,
    state: watch::Receiver<Arc<AppState>>,
}

impl Harness {
    /// The `default` profile has containers `b` and `a`.
    fn new(profiles: Result<Vec<ColimaProfile>>) -> (Self, Arc<MockDocker>) {
        Self::with_timing(profiles, fast())
    }

    fn with_timing(
        profiles: Result<Vec<ColimaProfile>>,
        timing: Timing,
    ) -> (Self, Arc<MockDocker>) {
        let colima = MockColima::new(profiles);
        let docker = MockDocker::new(&["b", "a"]);
        let connector = Arc::new(MockConnector::default());
        connector.add("default", &docker);
        let deps = Deps {
            colima: colima.clone(),
            docker: connector.clone(),
            terminal: Arc::new(MockTerminal::default()),
        };
        let (commands, command_rx) = mpsc::channel(64);
        let (state_tx, state) = watch::channel(Arc::default());
        tokio::spawn(run(deps, command_rx, state_tx, timing));
        let harness = Self {
            colima,
            connector,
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
        dockers.insert(socket.into(), docker.clone());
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
    *h.colima.profiles.lock().unwrap() = Ok(vec![profile("default", VmStatus::Running)]);
    h.until_containers(&["a", "b"]).await;
}

#[tokio::test]
async fn missing_colima_is_not_found() {
    let (mut h, _) = Harness::new(Err(DomainError::ColimaNotFound));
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
async fn start_goes_starting_then_running_with_containers() {
    let (mut h, docker) = Harness::stopped();
    *h.colima.run_delay.lock().unwrap() = SLOW;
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
    let runs = h.colima.runs.lock().unwrap().clone();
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
async fn failed_start_becomes_toast() {
    let (mut h, _) = Harness::stopped();
    *h.colima.run_result.lock().unwrap() = Err(command_error("no disk"));
    h.send(Command::Vm(VmAction::Start)).await;
    let state = h.until("toast", |s| !s.toasts.is_empty()).await;
    assert_eq!(state.toasts[0].message, "no disk");
    assert_eq!(state.vm, VmStatus::Stopped);
}

#[tokio::test]
async fn stop_goes_stopping_then_stopped() {
    let (mut h, _) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *h.colima.run_delay.lock().unwrap() = SLOW;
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
    *h.colima.run_delay.lock().unwrap() = SLOW;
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
async fn toasts_keep_newest_three_and_expire() {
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
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(h.state.borrow().toasts.len(), 3);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(h.state.borrow().toasts.is_empty());
}

#[tokio::test]
async fn vm_dying_clears_containers() {
    let (mut h, docker) = Harness::running();
    h.until_containers(&["a", "b"]).await;
    *h.colima.profiles.lock().unwrap() = Ok(vec![profile("default", VmStatus::Stopped)]);
    *docker.containers.lock().unwrap() = Err(DomainError::VmUnreachable("gone".into()));
    let state = h.until("stopped", |s| s.vm == VmStatus::Stopped).await;
    assert!(state.containers.is_empty());
    assert!(state.toasts.is_empty());
    // Still alive: it reconnects once the VM is back.
    *docker.containers.lock().unwrap() = Ok(vec![container("c")]);
    *h.colima.profiles.lock().unwrap() = Ok(vec![profile("default", VmStatus::Running)]);
    h.until_containers(&["c"]).await;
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
    *h.colima.run_delay.lock().unwrap() = SLOW;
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
        colima: MockColima::new(Ok(vec![profile("default", VmStatus::Running)])),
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
    *h.colima.run_delay.lock().unwrap() = SLOW;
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
async fn repeated_colima_list_error_toasts_once() {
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
        Err(DomainError::ColimaNotFound),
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
        *h.colima.run_delay.lock().unwrap() = SLOW;
        h.send(Command::Vm(action.clone())).await;
        h.until("during", |s| s.vm == during).await;
        *docker.ping.lock().unwrap() = Ok(());
        let state = h.until("done", |s| s.vm != during).await;
        assert_eq!(state.vm, after);
        assert_eq!(state.profiles[0].status, after);
        let runs = h.colima.runs.lock().unwrap().clone();
        assert_eq!(runs, [("default".to_string(), action)]);
    }
}

#[tokio::test]
async fn colima_removed_while_unreachable_stays_not_found() {
    let (mut h, docker) = Harness::running();
    *docker.ping.lock().unwrap() = unreachable();
    h.until("unreachable", |s| {
        s.profiles_checked && s.vm == VmStatus::Stopped
    })
    .await;
    *h.colima.profiles.lock().unwrap() = Err(DomainError::ColimaNotFound);
    h.until("not found", |s| s.vm == VmStatus::NotFound).await;
    h.stays("not found", |s| s.vm == VmStatus::NotFound).await;
}
