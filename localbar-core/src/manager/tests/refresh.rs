use std::sync::mpsc;

use super::*;

pub(super) const OLLAMA_PORT: u16 = 11434;
pub(super) const ANOTHER_MACHINE: &str = "192.0.2.1";
const LOCK_WAIT: Duration = Duration::from_secs(20);
pub(super) const SHARED_PORT_MESSAGE: &str = "Port 11434 is taken. An Ollama server is already running on this port, but \"Work\" and \"Personal\" both use it, so LocalBar can't tell which one it belongs to. Stop that server where you started it, or give each instance its own port.";

pub(super) fn pair(types: [ServerType; 2], port: u16) -> (Bench, Uuid, Uuid) {
    let (work, personal) = (instance("Work", types[0], port), instance("Personal", types[1], port));
    (bench(&[work.clone(), personal.clone()]), work.id, personal.id)
}

pub(super) fn two_mlx_servers() -> (Bench, Uuid, Uuid) {
    pair([ServerType::MlxLm, ServerType::MlxLm], PORT)
}

pub(super) fn port_conflict() -> InstanceErrorKind {
    InstanceErrorKind::PortConflict { port: PORT }
}

pub(super) fn mid_switch(outcome: Option<Result<(), String>>) -> (Bench, Uuid) {
    let config = instance("Work", ServerType::Ollama, PORT);
    let id = config.id;
    let mut registry = registry_of(Box::new(InMemoryPersistence::default()), &[config]);
    let driver = MockDriver::new(ServerType::Ollama);
    lifecycle::adopt(&mut registry, id);
    lifecycle::switch_model(&mut registry, id, "model-b", &driver);
    if let Some(result) = outcome {
        lifecycle::finish_warm_load(&mut registry, id, &driver, result, None);
    }
    (bench_over(registry), id)
}

impl Bench {
    pub(super) fn refreshed(&self, id: Uuid) -> InstancePhase {
        self.manager.refresh();
        self.phase(id)
    }

    pub(super) fn refreshed_error(&self, id: Uuid) -> (InstanceErrorKind, String) {
        match self.refreshed(id) {
            InstancePhase::Error(e) => (e.kind, e.message),
            other => panic!("expected an error, got {other:?}"),
        }
    }

    pub(super) fn refreshed_error_kind(&self, id: Uuid) -> InstanceErrorKind {
        self.refreshed_error(id).0
    }

    pub(super) fn shown_pid(&self, id: Uuid) -> Option<u32> {
        self.manager.snapshot().into_iter().find(|s| s.id == id).unwrap().pid
    }

    pub(super) fn answer(&self, health: HealthStatus) {
        *self.health.lock().unwrap() = health;
    }

    pub(super) fn recognise(&self, recognises: bool) {
        *self.recognises.lock().unwrap() = recognises;
    }

    pub(super) fn server_started_by_hand(&self, port: u16) -> u32 {
        let pid = self.host.add_process("mlx_lm.server");
        self.host.listen(pid, port);
        pid
    }

    pub(super) fn unrelated_listener(&self) -> u32 {
        self.recognise(false);
        self.server_started_by_hand(PORT)
    }

    pub(super) fn crash(&self, pid: u32) {
        self.host.exit(pid);
        self.answer(HealthStatus::Unreachable);
    }

    fn assert_exited(&self, id: Uuid) {
        let log = log_file(self.data.path(), id);
        let expected = format!("the server exited unexpectedly. Log: {}", log.display());
        assert_eq!(self.refreshed_error(id), (InstanceErrorKind::LaunchFailed, expected));
    }
}

#[test]
fn live_note_with_its_group_listening_and_healthy_is_running() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(pid)));
}

#[test]
fn live_note_whose_listener_is_a_child_of_the_noted_process_is_running() {
    let (b, id) = one_server();
    let launcher = b.launch(id);
    let server = b.host.add_child(launcher, "mlx_lm.server");
    b.become_healthy(server);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(server)));
}

#[test]
fn live_note_with_nothing_listening_within_the_startup_timeout_is_starting() {
    let (b, id) = one_server();
    b.launch(id);
    let status = b.another_manager();
    status.refresh();
    assert_eq!(phase_in(&status, id), InstancePhase::Starting);
}

#[test]
fn live_note_listening_but_not_yet_healthy_within_the_startup_timeout_is_starting() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.listen(pid, PORT);
    let status = b.another_manager();
    status.refresh();
    assert_eq!(phase_in(&status, id), InstancePhase::Starting);
}

#[test]
fn live_note_not_healthy_past_the_startup_timeout_is_an_error_until_the_server_answers_and_can_be_stopped() {
    for listening in [false, true] {
        let (b, id) = one_server();
        let pid = b.launch(id);
        if listening {
            b.host.listen(pid, PORT);
        }
        b.clock.advance(PAST_THE_STARTUP_TIMEOUT);
        assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::HealthCheckFailed);
        b.become_healthy(pid);
        assert_eq!(b.refreshed(id), InstancePhase::Running);
        b.answer(HealthStatus::Unreachable);
        assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::HealthCheckFailed);
        assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
        assert_eq!(b.host.stopped_groups(), vec![pid]);
    }
}

#[test]
fn live_note_with_another_process_listening_is_a_port_conflict_and_the_noted_server_can_be_stopped() {
    for (health, waited) in [
        (HealthStatus::Unreachable, Duration::ZERO),
        (HealthStatus::Healthy, Duration::ZERO),
        (HealthStatus::Unreachable, PAST_THE_STARTUP_TIMEOUT),
    ] {
        let (b, id) = one_server();
        let pid = b.launch(id);
        let stranger = b.server_started_by_hand(PORT);
        b.answer(health);
        b.clock.advance(waited);
        assert_eq!(b.refreshed_error(id), (port_conflict(), "port 8080 is in use by another process".into()));
        assert_eq!(b.manager.start(id), Err("port 8080 is in use by another process".into()));
        assert_eq!(b.host.spawned().len(), 1);
        assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
        assert_eq!(b.host.stopped_groups(), vec![pid]);
        assert!(b.host.alive(stranger));
    }
}

#[test]
fn live_note_with_an_open_port_that_has_no_visible_owner_is_a_port_conflict_until_the_port_closes() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.open_with_no_visible_owner(PORT);
    assert_eq!(b.refreshed_error_kind(id), port_conflict());
    b.host.close(PORT);
    assert_eq!(b.refreshed(id), InstancePhase::Starting);
    assert!(b.host.alive(pid));
}

#[test]
fn a_port_that_closes_while_refresh_looks_for_its_owner_is_not_a_conflict() {
    let (b, id) = one_server();
    b.launch(id);
    b.host.open_with_no_visible_owner(PORT);
    let host = b.host.clone();
    b.host.during_next_listener_lookup(move || host.close(PORT));
    assert_eq!(b.refreshed(id), InstancePhase::Starting);
}

#[test]
fn dead_note_with_nothing_listening_is_an_error_naming_the_log_until_the_next_start_or_stop() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.manager.refresh();
    b.crash(pid);
    b.assert_exited(id);
    b.assert_exited(id);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);

    let again = b.launch(id);
    b.crash(again);
    b.assert_exited(id);
    b.launch(id);
    assert_eq!(b.refreshed(id), InstancePhase::Starting);
}

#[test]
fn dead_note_with_a_listener_in_another_instances_noted_group_is_the_same_error() {
    let (b, work, personal) = two_mlx_servers();
    let crashed = b.launch(work);
    b.crash(crashed);
    let server = b.launch(personal);
    b.become_healthy(server);
    b.assert_exited(work);
    assert_eq!((b.phase(personal), b.shown_pid(work)), (InstancePhase::Running, None));
}

#[test]
fn dead_note_with_anything_else_listening_is_judged_as_if_there_were_no_note() {
    let crashed = || {
        let (b, id) = one_server();
        let pid = b.launch(id);
        b.crash(pid);
        b.assert_exited(id);
        (b, id)
    };
    let (b, id) = crashed();
    let by_hand = b.server_started_by_hand(PORT);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(by_hand)));
    b.host.exit(by_hand);
    b.assert_exited(id);

    let (b, id) = crashed();
    b.unrelated_listener();
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);

    let (b, id) = crashed();
    b.host.open_with_no_visible_owner(PORT);
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
}

#[test]
fn no_note_with_a_listener_in_another_instances_noted_group_is_not_running_and_start_names_the_holder() {
    let (b, work, personal) = two_mlx_servers();
    let pid = b.launch(work);
    b.become_healthy(pid);
    assert_eq!((b.refreshed(work), b.phase(personal)), (InstancePhase::Running, InstancePhase::Stopped));
    assert_eq!(b.manager.start(personal), Err("port 8080 is in use by \"Work\"".into()));
    assert_eq!(b.host.spawned().len(), 1);
}

#[test]
fn a_helper_of_another_instances_server_on_this_port_is_not_this_instances_server() {
    let (work, personal) = (instance("Work", ServerType::MlxLm, PORT), instance("Personal", ServerType::MlxLm, OLLAMA_PORT));
    let b = bench(&[work.clone(), personal.clone()]);
    let server = b.launch(work.id);
    let helper = b.host.add_child(server, "helper");
    b.host.listen(helper, OLLAMA_PORT);
    assert_eq!(b.refreshed(personal.id), InstancePhase::Stopped);
    assert_eq!(b.manager.start(personal.id), Err("port 11434 is in use by \"Work\"".into()));
    assert_eq!(b.manager.stop(personal.id), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
}

#[test]
fn no_note_with_a_recognised_or_healthy_server_and_one_instance_of_that_type_is_running() {
    let (b, id) = one_server();
    let recognised = b.server_started_by_hand(PORT);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(recognised)));

    let (b, id) = one_server();
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, None));
    assert!(b.manager.stop(id).unwrap_err().contains("it wasn't stopped"));
    assert!(b.signalled_nothing());
}

#[test]
fn an_instance_of_another_type_or_an_external_one_on_the_port_does_not_count_towards_several() {
    for other in [ServerType::External, ServerType::Ollama] {
        let (b, work, _) = pair([ServerType::MlxLm, other], PORT);
        b.server_started_by_hand(PORT);
        assert_eq!(b.refreshed(work), InstancePhase::Running);
        assert!(matches!(b.manager.start(work), Ok(StartOutcome::AlreadyRunning { .. })));
    }
}

#[test]
fn no_note_with_a_recognised_or_healthy_server_and_several_such_instances_marks_none_and_says_why() {
    for (health, recognised) in [(HealthStatus::Unreachable, true), (HealthStatus::Healthy, false)] {
        let (b, work, personal) = pair([ServerType::Ollama, ServerType::Ollama], OLLAMA_PORT);
        let server = b.server_started_by_hand(OLLAMA_PORT);
        b.answer(health);
        b.recognise(recognised);
        for id in [work, personal] {
            let shared = (InstanceErrorKind::PortConflict { port: OLLAMA_PORT }, SHARED_PORT_MESSAGE.to_string());
            assert_eq!((b.refreshed_error(id), b.shown_pid(id)), (shared, None));
            assert_eq!(b.manager.start(id), Err(SHARED_PORT_MESSAGE.into()));
        }
        b.crash(server);
        assert_eq!((b.refreshed(work), b.phase(personal)), (InstancePhase::Stopped, InstancePhase::Stopped));
        assert!(b.host.spawned().is_empty());
    }
}

#[test]
fn the_shared_port_message_names_every_instance_when_more_than_two_share_it() {
    let configs = ["A", "B", "C"].map(|name| instance(name, ServerType::MlxLm, PORT));
    let b = bench(&configs);
    b.server_started_by_hand(PORT);
    let message = b.refreshed_error(configs[0].id).1;
    assert!(message.contains("An mlx-lm server is already"), "{message}");
    assert!(message.contains("but \"A\", \"B\" and \"C\" all use it"), "{message}");
}

#[test]
fn no_note_with_any_other_listener_is_not_running_and_start_reports_a_port_conflict() {
    let (b, id) = one_server();
    b.unrelated_listener();
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
    assert_eq!(b.manager.start(id), Err("port 8080 is in use by another process".into()));
    assert_eq!(b.error_kind(id), port_conflict());
}

#[test]
fn no_note_with_an_open_port_that_has_no_visible_owner_is_not_running_and_start_reports_a_port_conflict() {
    let (b, id) = one_server();
    b.host.open_with_no_visible_owner(PORT);
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
    assert_eq!(b.manager.start(id), Err("port 8080 is in use by another process".into()));
    assert!(b.host.spawned().is_empty());
}

#[test]
fn no_note_with_nothing_listening_is_stopped() {
    let (b, id) = one_server();
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
    assert!(b.events.lock().unwrap().is_empty());
}

#[test]
fn a_running_server_that_never_had_a_note_is_no_longer_reachable_once_gone_until_it_is_healthy_again() {
    let (b, id) = one_server();
    let pid = b.server_started_by_hand(PORT);
    b.manager.refresh();
    b.host.exit(pid);
    let unreachable = (InstanceErrorKind::HealthCheckFailed, "server is no longer reachable".to_string());
    assert_eq!(b.refreshed_error(id), unreachable);
    assert_eq!(b.refreshed_error(id), unreachable);
    let back = b.server_started_by_hand(PORT);
    assert_eq!(b.refreshed_error(id), unreachable);
    b.become_healthy(back);
    assert_eq!(b.refreshed(id), InstancePhase::Running);
}

#[test]
fn a_noted_server_that_another_process_stops_shows_as_stopped() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    assert_eq!(b.refreshed(id), InstancePhase::Running);
    b.answer(HealthStatus::Unreachable);
    assert_eq!(b.another_manager().stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
}

#[test]
fn a_running_server_that_start_joined_and_another_process_then_stops_shows_as_stopped() {
    let (b, id) = one_server();
    let (starter, joiner) = (b.another_manager(), &b.manager);
    let Ok(StartOutcome::Launched { pid, .. }) = starter.start(id) else { panic!("nothing launched") };
    b.become_healthy(pid);
    assert_eq!(joiner.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    b.answer(HealthStatus::Unreachable);
    assert_eq!(starter.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
}

#[test]
fn a_running_server_without_a_note_whose_port_a_stranger_takes_is_not_running() {
    let (b, id) = one_server();
    let pid = b.server_started_by_hand(PORT);
    b.manager.refresh();
    b.host.exit(pid);
    b.unrelated_listener();
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
}

#[test]
fn a_noted_server_that_another_process_stops_while_refresh_is_looking_is_not_taken_for_one_that_exited() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.listen(pid, PORT);
    b.manager.refresh();
    let other = b.another_manager();
    b.host.during_next_listener_lookup(move || assert_eq!(other.stop(id), Ok(StopOutcome::Stopped)));
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
    assert_eq!(*b.events.lock().unwrap(), vec![InstancePhase::Starting, InstancePhase::Stopped]);
}

#[test]
fn a_server_that_another_process_starts_while_refresh_is_looking_is_not_taken_for_one_started_by_hand() {
    let (b, id) = one_server();
    let (other, host) = (b.another_manager(), b.host.clone());
    b.host.during_next_listener_lookup(move || match other.start(id) {
        Ok(StartOutcome::Launched { pid, .. }) => host.listen(pid, PORT),
        unexpected => panic!("{unexpected:?}"),
    });
    assert_eq!(b.refreshed(id), InstancePhase::Starting);
    assert_eq!(*b.events.lock().unwrap(), vec![InstancePhase::Starting]);
}

#[test]
fn a_server_another_process_starts_for_the_other_instance_while_refresh_is_looking_is_not_taken_for_this_ones() {
    let (b, work, personal) = pair([ServerType::MlxLm, ServerType::Ollama], PORT);
    let (other, host) = (b.another_manager(), b.host.clone());
    b.host.during_next_listener_lookup(move || match other.start(personal) {
        Ok(StartOutcome::Launched { pid, .. }) => host.listen(pid, PORT),
        unexpected => panic!("{unexpected:?}"),
    });
    assert_eq!((b.refreshed(work), b.phase(personal)), (InstancePhase::Stopped, InstancePhase::Starting));
    assert_eq!(*b.events.lock().unwrap(), vec![InstancePhase::Starting]);
}

#[test]
fn a_refresh_overtaken_by_a_newer_one_does_not_bring_back_what_it_saw() {
    let (b, id) = one_server();
    let pid = b.server_started_by_hand(PORT);
    b.become_healthy(pid);
    b.manager.refresh();
    let (manager, host, health) = (b.manager.clone(), b.host.clone(), b.health.clone());
    b.host.during_next_listener_lookup(move || {
        host.exit(pid);
        *health.lock().unwrap() = HealthStatus::Unreachable;
        manager.refresh();
    });
    b.manager.refresh();
    assert_eq!(b.error_kind(id), InstanceErrorKind::HealthCheckFailed);
}

#[test]
fn a_start_and_stop_that_both_finish_while_refresh_is_looking_leave_the_instance_stopped() {
    let (b, id) = one_server();
    let pid = b.server_started_by_hand(PORT);
    b.become_healthy(pid);
    let (manager, health) = (b.manager.clone(), b.health.clone());
    b.host.during_next_listener_lookup(move || {
        assert!(matches!(manager.start(id), Ok(StartOutcome::AlreadyRunning { .. })));
        *health.lock().unwrap() = HealthStatus::Unreachable;
        assert_eq!(manager.stop(id), Ok(StopOutcome::Stopped));
    });
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn a_refresh_leaves_an_instance_this_manager_is_stopping_alone() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.manager.refresh();
    let (manager, seen) = (b.manager.clone(), Arc::new(Mutex::new(None)));
    let phase = seen.clone();
    b.host.during_next_stop(move || {
        manager.refresh();
        *phase.lock().unwrap() = Some(phase_in(&manager, id));
    });
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(*seen.lock().unwrap(), Some(InstancePhase::Stopping));
}

#[test]
fn a_refresh_leaves_an_instance_that_is_switching_model_alone() {
    let (b, id) = mid_switch(None);
    assert_eq!(b.refreshed(id), InstancePhase::SwitchingModel);
    let pid = b.server_started_by_hand(PORT);
    b.become_healthy(pid);
    assert_eq!(b.refreshed(id), InstancePhase::SwitchingModel);
}

#[test]
fn a_failed_switch_stays_an_error_until_the_server_is_healthy() {
    let (b, id) = mid_switch(Some(Err("no".into())));
    let pid = b.server_started_by_hand(PORT);
    assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::ModelSwitchFailed);
    b.become_healthy(pid);
    assert_eq!(b.refreshed(id), InstancePhase::Running);
}

#[test]
fn a_failed_launch_stays_an_error_until_the_server_is_healthy_or_another_process_starts_it() {
    for started_elsewhere in [false, true] {
        let (b, id) = one_server();
        b.host.fail_next_spawn(SpawnError::Failed("no".into()));
        b.manager.start(id).unwrap_err();
        assert_eq!(b.refreshed_error(id), (InstanceErrorKind::LaunchFailed, "no".into()));
        if started_elsewhere {
            b.another_manager().start(id).unwrap();
            assert_eq!(b.refreshed(id), InstancePhase::Starting);
        } else {
            let pid = b.server_started_by_hand(PORT);
            assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::LaunchFailed);
            b.become_healthy(pid);
            assert_eq!(b.refreshed(id), InstancePhase::Running);
        }
    }
}

#[test]
fn a_failed_launch_is_not_cleared_by_another_instances_healthy_server() {
    let (b, work, personal) = two_mlx_servers();
    b.host.fail_next_spawn(SpawnError::Failed("no".into()));
    b.manager.start(work).unwrap_err();
    let pid = b.launch(personal);
    b.become_healthy(pid);
    assert_eq!(b.refreshed_error_kind(work), InstanceErrorKind::LaunchFailed);
    assert_eq!(b.phase(personal), InstancePhase::Running);
}

#[test]
fn a_start_refused_for_a_stranger_on_the_port_stays_an_error_after_the_stranger_leaves() {
    let (b, id) = one_server();
    let stranger = b.unrelated_listener();
    b.manager.start(id).unwrap_err();
    b.host.exit(stranger);
    assert_eq!(b.refreshed_error_kind(id), port_conflict());
    b.launch(id);
}

#[test]
fn a_start_refused_for_a_shared_port_clears_once_that_server_is_gone() {
    let (b, work, _) = two_mlx_servers();
    let server = b.server_started_by_hand(PORT);
    b.manager.start(work).unwrap_err();
    b.host.exit(server);
    assert_eq!(b.refreshed(work), InstancePhase::Stopped);
}

#[test]
fn a_failed_stop_stays_an_error_even_with_a_healthy_server_until_another_process_stops_it() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.host.make_unstoppable();
    b.manager.stop(id).unwrap_err();
    assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::StopFailed);
    b.host.make_stoppable();
    assert_eq!(b.another_manager().stop(id), Ok(StopOutcome::Stopped));
    b.answer(HealthStatus::Unreachable);
    assert_eq!(b.refreshed(id), InstancePhase::Stopped);
}

#[test]
fn a_failed_stop_of_a_server_another_process_started_stays_an_error() {
    let (b, id) = one_server();
    b.another_manager().start(id).unwrap();
    b.host.make_unstoppable();
    b.manager.stop(id).unwrap_err();
    assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::StopFailed);
}

#[test]
fn a_failed_stop_that_cleared_a_dead_note_itself_stays_an_error() {
    let (b, id) = one_server();
    let crashed = b.launch(id);
    b.crash(crashed);
    b.manager.refresh();
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.manager.stop(id).unwrap_err();
    assert!(!b.note_file(id).exists());
    assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::StopFailed);
}

#[test]
fn starting_a_server_that_would_not_stop_counts_as_the_user_acting() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.host.make_unstoppable();
    b.manager.stop(id).unwrap_err();
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    assert_eq!(b.refreshed(id), InstancePhase::Running);
}

#[test]
fn an_error_worked_out_from_the_note_clears_when_another_process_stops_or_restarts_the_server() {
    for restart in [false, true] {
        let (b, id) = one_server();
        let pid = b.launch(id);
        b.crash(pid);
        b.assert_exited(id);
        let other = b.another_manager();
        if restart {
            assert!(matches!(other.start(id), Ok(StartOutcome::Launched { .. })));
        } else {
            assert!(other.stop(id).is_ok());
        }
        let expected = if restart { InstancePhase::Starting } else { InstancePhase::Stopped };
        assert_eq!(b.refreshed(id), expected);
    }
}

#[test]
fn a_server_noted_for_an_instance_that_no_longer_exists_counts_as_an_unknown_listener() {
    let (b, work, personal) = two_mlx_servers();
    let pid = b.launch(work);
    b.host.listen(pid, PORT);
    let without_work = b.another_manager_with(&b.configs[1..]);
    without_work.refresh();
    assert_eq!(phase_in(&without_work, personal), InstancePhase::Running);
}

#[test]
fn an_external_instance_is_judged_by_its_health_check_alone() {
    let config = instance("LM Studio", ServerType::External, PORT);
    let b = bench(std::slice::from_ref(&config));
    let pid = b.server_started_by_hand(PORT);
    assert_eq!(b.refreshed(config.id), InstancePhase::Stopped);
    b.become_healthy(pid);
    assert_eq!(b.refreshed(config.id), InstancePhase::Running);
    b.answer(HealthStatus::Unreachable);
    assert_eq!(b.refreshed_error_kind(config.id), InstanceErrorKind::HealthCheckFailed);
}

#[test]
fn a_local_process_on_the_same_port_number_has_nothing_to_do_with_an_external_instance_on_another_machine() {
    let mut config = instance("Studio", ServerType::External, PORT);
    config.host = ANOTHER_MACHINE.into();
    let b = bench(std::slice::from_ref(&config));
    b.server_started_by_hand(PORT);
    assert_eq!(b.refreshed(config.id), InstancePhase::Stopped);
    assert_eq!(b.manager.start(config.id), Err("no server detected at 192.0.2.1:8080".into()));
    assert_eq!(b.refreshed_error_kind(config.id), InstanceErrorKind::HealthCheckFailed);
    assert_eq!(b.manager.stop(config.id), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());

    b.answer(HealthStatus::Healthy);
    assert_eq!((b.refreshed(config.id), b.shown_pid(config.id)), (InstancePhase::Running, None));
}

#[test]
fn no_probe_runs_while_the_registry_is_locked() {
    let (b, work, personal) = two_mlx_servers();
    let blocked = Arc::new(Mutex::new(Vec::new()));
    let (manager, seen) = (b.manager.clone(), blocked.clone());
    let check: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let (manager, (done, finished)) = (manager.clone(), mpsc::channel());
        std::thread::spawn(move || done.send(manager.snapshot().len()));
        seen.lock().unwrap().push(finished.recv_timeout(LOCK_WAIT).is_err());
    });
    *b.during_health_check.lock().unwrap() = check.clone();
    b.host.during_every_probe(move || check());

    let pid = b.launch(work);
    b.become_healthy(pid);
    b.manager.refresh();
    b.crash(pid);
    b.manager.refresh();
    let server = b.server_started_by_hand(PORT);
    b.manager.refresh();
    b.crash(server);
    assert_eq!(b.manager.change_endpoint(work, "localhost", PORT), Ok(()));
    b.launch(personal);
    assert_eq!(b.manager.stop(personal), Ok(StopOutcome::Stopped));
    b.launch(personal);
    assert_eq!(b.manager.remove(personal), Ok(Removal::Removed));
    let blocked = blocked.lock().unwrap();
    assert!(!blocked.is_empty() && !blocked.contains(&true), "{blocked:?}");
}
