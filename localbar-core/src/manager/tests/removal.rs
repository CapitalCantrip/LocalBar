use super::launch_notes::{in_background, FINISH_WAIT, LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS};
use super::refresh::{pair, two_mlx_servers, ANOTHER_MACHINE, OLLAMA_PORT};
use super::*;

const PID_NOBODY_CAN_LOOK_UP: u32 = 999_999;

impl Bench {
    fn manages(&self, id: Uuid) -> bool {
        self.manager.snapshot().iter().any(|s| s.id == id)
    }

    fn assert_removed_with_nothing_left(&self, id: Uuid) {
        assert_eq!(self.manager.remove(id), Ok(Removal::Removed));
        assert!(!self.manages(id));
    }

    pub(super) fn removed_with_server_left(&self, id: Uuid) -> LeftServer {
        let Ok(Removal::ServerLeftRunning(left)) = self.manager.remove(id) else { panic!("no server reported") };
        assert!(!self.manages(id));
        left
    }

    fn removed_with_server_left_to_others(&self, id: Uuid) -> (u16, Vec<String>) {
        let Ok(Removal::ServerLeftToOthers(left)) = self.manager.remove(id) else { panic!("no other instance named") };
        assert!(!self.manages(id));
        assert_eq!((left.name.as_str(), left.stop_failure), ("Work", None));
        (left.port, left.others)
    }

    fn falls_silent_once_its_stop_has_begun(&self) {
        self.falls_silent_during_its_stop_and_then(|| {});
    }

    pub(super) fn falls_silent_during_its_stop_and_then(&self, after_the_stop: impl FnOnce() + Send + 'static) {
        self.manager.refresh();
        let (health, next_event) = (self.health.clone(), self.during_event.clone());
        self.during_next_event(move || {
            *health.lock().unwrap() = HealthStatus::Unreachable;
            *next_event.lock().unwrap() = Some(Box::new(after_the_stop));
        });
    }
}

#[test]
fn removing_a_stopped_instance_signals_nothing_and_is_saved() {
    let saved = tempfile::tempdir().unwrap();
    let file = || FilePersistence::new(saved.path().join(STATE_FILE_NAME));
    let (work, personal) = (instance("Work", ServerType::MlxLm, PORT), instance("Personal", ServerType::MlxLm, PORT));
    let b = bench_with(Box::new(file()), &[work.clone(), personal.clone()]);
    b.assert_removed_with_nothing_left(work.id);
    assert!(b.signalled_nothing() && b.events.lock().unwrap().is_empty());
    let on_disk: Vec<Uuid> = file().load_instances().unwrap().iter().map(|c| c.id).collect();
    assert_eq!(on_disk, vec![personal.id]);
}

#[test]
fn removing_a_stopped_instance_leaves_another_instances_server_on_its_port_alone() {
    let (b, work, personal) = two_mlx_servers();
    let server = b.launch(personal);
    b.become_healthy(server);
    b.assert_removed_with_nothing_left(work);
    assert!(b.signalled_nothing() && b.host.alive(server));
    assert_eq!(b.refreshed(personal), InstancePhase::Running);
}

#[test]
fn removing_an_instance_whose_server_is_loading_or_running_stops_the_whole_group_first() {
    for loaded in [false, true] {
        let (b, id) = one_server();
        let pid = b.launch(id);
        if loaded {
            b.become_healthy(pid);
        }
        b.assert_removed_with_nothing_left(id);
        assert_eq!(b.host.stopped_groups(), vec![pid]);
        assert!(!b.note_file(id).exists());
    }
}

#[test]
fn removing_stops_a_server_this_manager_had_not_noticed_yet() {
    let (b, id) = one_server();
    let Ok(StartOutcome::Launched { pid, .. }) = b.another_manager().start(id) else { panic!("nothing launched") };
    b.assert_removed_with_nothing_left(id);
    assert_eq!(b.host.stopped_groups(), vec![pid]);

    let (b, id) = one_server();
    let pid = b.server_started_by_hand(PORT);
    b.assert_removed_with_nothing_left(id);
    assert_eq!(b.host.stopped(), vec![pid]);
}

#[test]
fn removing_a_crashed_instance_clears_its_note_and_signals_nothing() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.crash(pid);
    b.assert_removed_with_nothing_left(id);
    assert!(b.signalled_nothing() && !b.note_file(id).exists());
}

#[test]
fn removing_an_instance_whose_server_is_not_localbars_leaves_it_running_and_says_so() {
    for server_type in [ServerType::External, ServerType::MlxLm] {
        let config = instance("Work", server_type, PORT);
        let b = bench(std::slice::from_ref(&config));
        let server = b.unrelated_listener();
        b.answer(HealthStatus::Healthy);
        let left = b.removed_with_server_left(config.id);
        assert_eq!((left.name.as_str(), left.port), ("Work", PORT));
        assert!(left.reason.contains("LocalBar didn't start this server"), "{}", left.reason);
        assert!(b.signalled_nothing() && b.host.alive(server));
    }
}

#[test]
fn removing_an_external_instance_never_signals_the_server_a_leftover_note_names() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    let mut config = b.configs[0].clone();
    config.server_type = ServerType::External;
    let external = b.another_manager_with(&[config]);
    assert!(matches!(external.remove(id), Ok(Removal::ServerLeftRunning(_))));
    assert!(external.snapshot().is_empty());
    assert!(b.signalled_nothing() && b.host.alive(pid));
}

#[test]
fn removing_an_instance_whose_server_will_not_stop_names_the_port_that_server_was_launched_on() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.host.make_unstoppable();
    let mut moved = b.configs[0].clone();
    moved.port = 9000;
    let manager = b.another_manager_with(&[moved]);
    let Ok(Removal::ServerLeftRunning(left)) = manager.remove(id) else { panic!("no server reported") };
    assert_eq!(left.port, PORT);
    assert!(left.reason.contains("survived SIGKILL"), "{}", left.reason);
    assert!(manager.snapshot().is_empty());
}

#[test]
fn removing_an_instance_on_a_shared_port_leaves_the_server_to_the_other_instance_and_says_so() {
    let (b, work, personal) = pair([ServerType::Ollama, ServerType::Ollama], OLLAMA_PORT);
    let server = b.server_started_by_hand(OLLAMA_PORT);
    assert_eq!(b.removed_with_server_left_to_others(work), (OLLAMA_PORT, vec!["Personal".to_string()]));
    assert!(b.signalled_nothing() && b.host.alive(server));
    assert_eq!(b.refreshed(personal), InstancePhase::Running);
}

#[test]
fn the_message_about_a_server_left_running_says_what_the_user_must_do() {
    let left = LeftServer { name: "Work".into(), port: PORT, reason: "it survived SIGKILL".into() };
    assert_eq!(
        left.to_string(),
        "\"Work\" was removed, but its server is still running on port 8080. LocalBar no longer manages it, so you must stop it where you started it. Why it wasn't stopped: it survived SIGKILL"
    );
}

#[test]
fn the_message_about_a_server_left_to_other_instances_names_them() {
    let left = |others: &[&str]| {
        let others = others.iter().map(|name| name.to_string()).collect();
        SharedServer { name: "Work".into(), port: PORT, others, stop_failure: None }.to_string()
    };
    assert_eq!(
        left(&["Personal"]),
        "\"Work\" was removed. The server on port 8080 is still running. \"Personal\" uses that port too, so it may be that instance's server."
    );
    assert_eq!(
        left(&["Personal", "Third"]),
        "\"Work\" was removed. The server on port 8080 is still running. \"Personal\", \"Third\" use that port too, so it may be one of theirs."
    );
}

#[test]
fn the_message_about_a_server_that_would_not_stop_gives_the_reason_and_names_the_others() {
    let left = |others: &[&str]| {
        let others = others.iter().map(|name| name.to_string()).collect();
        let stop_failure = Some("it survived SIGKILL".into());
        SharedServer { name: "Work".into(), port: PORT, others, stop_failure }.to_string()
    };
    assert_eq!(
        left(&["Personal"]),
        "\"Work\" was removed, but LocalBar couldn't stop its server, which is still running on port 8080. \"Personal\" uses that port too. Why it wasn't stopped: it survived SIGKILL"
    );
    assert!(left(&["Personal", "Third"]).contains("\"Personal\", \"Third\" use that port too."));
}

#[test]
fn a_server_that_answers_on_another_machine_is_reported_even_if_its_port_cannot_be_probed() {
    for server_type in [ServerType::External, ServerType::MlxLm] {
        let mut config = instance("Work", server_type, PORT);
        config.host = ANOTHER_MACHINE.into();
        let b = bench(std::slice::from_ref(&config));
        b.answer(HealthStatus::Healthy);
        let left = b.removed_with_server_left(config.id);
        assert!(left.reason.contains("LocalBar didn't start this server"), "{}", left.reason);
    }
}

#[test]
fn an_external_server_that_answers_with_an_error_or_stopped_answering_is_still_reported() {
    let b = bench(&[instance("Work", ServerType::External, PORT)]);
    b.unrelated_listener();
    b.answer(HealthStatus::Unhealthy("503".into()));
    b.removed_with_server_left(b.configs[0].id);

    let b = bench(&[instance("Work", ServerType::External, PORT)]);
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.manager.refresh();
    b.answer(HealthStatus::Unreachable);
    b.removed_with_server_left(b.configs[0].id);
}

#[test]
fn a_stopped_external_instance_beside_a_silent_stranger_is_simply_removed() {
    let b = bench(&[instance("Work", ServerType::External, PORT)]);
    b.unrelated_listener();
    b.assert_removed_with_nothing_left(b.configs[0].id);
}

#[cfg(unix)]
#[test]
fn a_server_that_is_gone_is_not_reported_as_running_because_its_note_could_not_be_deleted() {
    use std::os::unix::fs::PermissionsExt;

    const FOLDER_NOTHING_CAN_BE_DELETED_FROM: u32 = 0o500;
    const ORDINARY_FOLDER: u32 = 0o755;
    for (crashed, silent_stranger) in [(true, false), (false, false), (true, true), (false, true)] {
        let (b, id) = one_server();
        let pid = b.launch(id);
        if crashed {
            b.crash(pid);
        }
        if silent_stranger {
            b.unrelated_listener();
        }
        let notes = b.data.path().join(NOTE_FOLDER);
        let set_mode = |mode| std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(mode)).unwrap();
        set_mode(FOLDER_NOTHING_CAN_BE_DELETED_FROM);
        let removal = b.manager.remove(id);
        set_mode(ORDINARY_FOLDER);
        assert_eq!(removal, Ok(Removal::Removed));
        assert!(b.note_file(id).exists() && !b.host.alive(pid));
    }
}

#[test]
fn a_server_that_will_not_stop_is_reported_even_if_it_let_go_of_its_port() {
    let (b, id) = one_server();
    let server = b.server_started_by_hand(PORT);
    b.host.make_unstoppable();
    let host = b.host.clone();
    b.host.during_next_stop(move || host.close(PORT));
    let left = b.removed_with_server_left(id);
    assert!(left.reason.contains("survived SIGKILL"), "{}", left.reason);
    assert!(b.host.alive(server));
}

#[test]
fn a_server_that_came_straight_back_after_its_stop_is_reported() {
    let (b, id) = one_server();
    b.server_started_by_hand(PORT);
    let host = b.host.clone();
    b.host.during_next_stop(move || {
        let restarted = host.add_process("mlx_lm.server");
        host.listen(restarted, PORT);
    });
    assert!(b.removed_with_server_left(id).reason.contains("still in use"));
}

#[test]
fn removing_an_external_instance_names_the_instance_that_manages_the_server_on_its_port() {
    let (b, work, personal) = pair([ServerType::External, ServerType::MlxLm], PORT);
    let server = b.launch(personal);
    b.become_healthy(server);
    assert_eq!(b.removed_with_server_left_to_others(work), (PORT, vec!["Personal".to_string()]));
    assert!(b.signalled_nothing());
    assert_eq!(b.refreshed(personal), InstancePhase::Running);
}

#[test]
fn an_instance_with_the_same_port_number_on_another_machine_does_not_manage_the_server_left_here() {
    let (work, mut other) = (instance("Work", ServerType::External, PORT), instance("Other", ServerType::External, PORT));
    other.host = ANOTHER_MACHINE.into();
    let b = bench(&[work.clone(), other]);
    b.answer(HealthStatus::Healthy);
    b.unrelated_listener();
    b.removed_with_server_left(work.id);
}

#[test]
fn a_loading_server_that_will_not_stop_is_not_left_to_an_instance_with_its_own_server_on_the_port() {
    let (b, work, personal) = two_mlx_servers();
    b.launch(work);
    let server = b.server_started_by_hand(PORT);
    b.answer(HealthStatus::Healthy);
    b.host.make_unstoppable();
    assert!(b.removed_with_server_left(work).reason.contains("survived SIGKILL"));
    assert!(b.host.alive(server));
    assert_eq!(b.refreshed(personal), InstancePhase::Running);
}

#[test]
fn a_server_that_will_not_stop_is_reported_as_such_even_if_another_instance_shows_it() {
    for other_type in [ServerType::MlxLm, ServerType::External] {
        let (b, work, _) = pair([ServerType::MlxLm, other_type], PORT);
        let server = b.launch(work);
        b.become_healthy(server);
        b.host.make_unstoppable();
        let removal = b.manager.remove(work).unwrap();
        let Removal::ServerLeftToOthers(left) = removal else { panic!("no other instance named") };
        assert_eq!(left.others, ["Personal"]);
        assert!(left.stop_failure.unwrap().contains("survived SIGKILL"));
    }
}

#[test]
fn a_server_whose_launcher_exits_but_whose_group_will_not_stop_is_reported() {
    let (b, id) = one_server();
    let launcher = b.launch(id);
    b.host.make_unstoppable();
    let host = b.host.clone();
    b.host.during_next_stop(move || host.exit(launcher));
    let mut moved = b.configs[0].clone();
    moved.port = 9000;
    let Ok(Removal::ServerLeftRunning(left)) = b.another_manager_with(&[moved]).remove(id) else {
        panic!("no server reported")
    };
    assert_eq!(left.port, PORT);
    assert!(left.reason.contains("survived SIGKILL"), "{}", left.reason);
}

#[test]
fn an_instance_that_shows_as_stopped_is_not_named_for_the_server_left_on_its_port() {
    let (b, work, personal) = pair([ServerType::External, ServerType::External], PORT);
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.manager.start(work).unwrap();
    b.answer(HealthStatus::Unreachable);
    b.removed_with_server_left(work);
    assert_eq!(b.refreshed(personal), InstancePhase::Stopped);
}

#[test]
fn an_instance_whose_server_stopped_answering_is_named_for_the_server_left_on_its_port() {
    let (b, work, _) = pair([ServerType::External, ServerType::External], PORT);
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.manager.refresh();
    b.answer(HealthStatus::Unreachable);
    assert_eq!(b.removed_with_server_left_to_others(work), (PORT, vec!["Personal".to_string()]));
}

#[test]
fn a_server_nobody_can_identify_may_belong_to_another_instance_on_its_port() {
    let (b, work, _) = two_mlx_servers();
    b.host.listen(PID_NOBODY_CAN_LOOK_UP, PORT);
    assert_eq!(b.removed_with_server_left_to_others(work), (PORT, vec!["Personal".to_string()]));
    assert!(b.signalled_nothing());
}

#[test]
fn a_removal_that_cannot_be_saved_keeps_the_instance() {
    let folder = tempfile::tempdir().unwrap();
    let config = instance("Work", ServerType::MlxLm, PORT);
    let read_only = ReadOnlyPersistence::new(folder.path().join(STATE_FILE_NAME));
    let b = bench_with(Box::new(read_only), std::slice::from_ref(&config));
    assert!(b.manager.remove(config.id).unwrap_err().contains("read-only"));
    assert_eq!(b.phase(config.id), InstancePhase::Stopped);
}

#[test]
fn removing_an_unknown_instance_is_an_error() {
    let (b, id) = one_server();
    assert!(b.manager.remove(Uuid::new_v4()).is_err());
    assert!(b.manages(id));
}

#[test]
fn a_removal_waits_for_a_start_or_stop_that_holds_the_port() {
    let (b, id) = one_server();
    let held = b.hold_port(PORT);
    let manager = b.manager.clone();
    let removed = in_background(move || manager.remove(id));
    assert!(removed.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
    assert!(b.manages(id));
    drop(held);
    assert_eq!(removed.recv_timeout(FINISH_WAIT), Ok(Ok(Removal::Removed)));
}

#[test]
fn a_removal_that_cannot_tell_whose_server_is_on_the_port_says_one_is_still_running() {
    let (b, id) = one_server();
    b.host.listen(PID_NOBODY_CAN_LOOK_UP, PORT);
    let left = b.removed_with_server_left(id);
    assert_eq!((left.name.as_str(), left.port), ("Work", PORT));
    assert!(b.signalled_nothing());
}

#[test]
fn a_server_localbar_does_not_recognise_that_answers_the_stop_and_then_falls_silent_is_reported() {
    let (b, id) = one_server();
    let server = b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.falls_silent_once_its_stop_has_begun();
    let left = b.removed_with_server_left(id);
    assert_eq!((left.name.as_str(), left.port), ("Work", PORT));
    assert!(left.reason.contains("LocalBar didn't start this server"), "{}", left.reason);
    assert!(b.signalled_nothing() && b.host.alive(server));
}

#[test]
fn a_server_on_a_shared_port_that_answers_the_stop_and_then_falls_silent_is_reported() {
    let (b, work, _) = two_mlx_servers();
    let server = b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.falls_silent_once_its_stop_has_begun();
    let left = b.removed_with_server_left(work);
    assert!(left.reason.contains("LocalBar can't tell which one it belongs to"), "{}", left.reason);
    assert!(b.signalled_nothing() && b.host.alive(server));
}

#[test]
fn a_silent_worker_that_keeps_the_port_after_its_server_was_stopped_is_reported() {
    let (b, id) = one_server();
    let server = b.server_started_by_hand(PORT);
    let worker = b.host.add_child(server, "python3 worker");
    let (host, recognises) = (b.host.clone(), b.recognises.clone());
    b.host.during_next_stop(move || {
        host.listen(worker, PORT);
        *recognises.lock().unwrap() = false;
    });
    let left = b.removed_with_server_left(id);
    assert!(left.reason.contains("still in use"), "{}", left.reason);
    assert_eq!(b.host.stopped(), vec![server]);
    assert!(b.host.alive(worker));
}

#[test]
fn a_server_too_busy_for_the_stops_check_of_its_port_is_reported_if_the_port_is_open_afterwards() {
    let (b, id) = one_server();
    b.answer(HealthStatus::Healthy);
    let host = b.host.clone();
    b.falls_silent_during_its_stop_and_then(move || host.open_with_no_visible_owner(PORT));
    let left = b.removed_with_server_left(id);
    assert!(left.reason.contains("LocalBar didn't start this server"), "{}", left.reason);
    assert_eq!(b.events.lock().unwrap().last(), Some(&InstancePhase::Stopped));
}

#[test]
fn a_server_localbar_could_not_stop_is_not_reported_once_its_port_has_closed() {
    let (b, id) = one_server();
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    let host = b.host.clone();
    b.falls_silent_during_its_stop_and_then(move || host.close(PORT));
    b.assert_removed_with_nothing_left(id);
    let last = b.events.lock().unwrap().last().cloned();
    assert!(matches!(last, Some(InstancePhase::Error(e)) if e.kind == InstanceErrorKind::StopFailed));
}

#[test]
fn a_stopped_external_instance_whose_server_answers_the_removal_and_then_falls_silent_is_reported() {
    let b = bench(&[instance("Work", ServerType::External, PORT)]);
    b.unrelated_listener();
    b.falls_silent_once_its_stop_has_begun();
    let health = b.health.clone();
    let answering_after_the_refresh = Mutex::new(Some(HealthStatus::Healthy));
    *b.during_health_check.lock().unwrap() = Arc::new(move || {
        if let Some(answer) = answering_after_the_refresh.lock().unwrap().take() {
            *health.lock().unwrap() = answer;
        }
    });
    b.removed_with_server_left(b.configs[0].id);
}

#[test]
fn a_server_that_falls_silent_is_left_to_an_external_instance_that_shows_it() {
    let (b, work, _) = pair([ServerType::MlxLm, ServerType::External], PORT);
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    b.falls_silent_once_its_stop_has_begun();
    assert_eq!(b.removed_with_server_left_to_others(work), (PORT, vec!["Personal".to_string()]));
}

#[test]
fn a_port_that_another_instances_server_has_since_taken_is_not_reported() {
    let (b, work, personal) = two_mlx_servers();
    let theirs = b.launch(personal);
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    let host = b.host.clone();
    b.falls_silent_during_its_stop_and_then(move || host.listen(theirs, PORT));
    b.assert_removed_with_nothing_left(work);
    assert!(b.signalled_nothing() && b.host.alive(theirs));
}

#[test]
fn removing_an_instance_whose_server_an_external_instance_also_uses_leaves_it_to_that_instance() {
    for health in [HealthStatus::Healthy, HealthStatus::Unreachable] {
        let (b, work, personal) = pair([ServerType::MlxLm, ServerType::External], PORT);
        let server = b.server_started_by_hand(PORT);
        b.answer(health);
        assert_eq!(b.removed_with_server_left_to_others(work), (PORT, vec!["Personal".to_string()]));
        assert!(b.signalled_nothing() && b.host.alive(server));
        assert!(b.manages(personal));
    }
}

#[test]
fn removing_an_instance_still_stops_the_server_launched_for_it_beside_an_external_instance() {
    let (b, work, _) = pair([ServerType::MlxLm, ServerType::External], PORT);
    let server = b.launch(work);
    b.become_healthy(server);
    b.answer(HealthStatus::Unreachable);
    b.assert_removed_with_nothing_left(work);
    assert_eq!(b.host.stopped_groups(), vec![server]);
}

#[test]
fn a_removal_is_not_held_up_by_an_external_instance_on_another_machine() {
    let (work, mut other) = (instance("Work", ServerType::MlxLm, PORT), instance("Other", ServerType::External, PORT));
    other.host = ANOTHER_MACHINE.into();
    let b = bench(&[work.clone(), other]);
    let server = b.server_started_by_hand(PORT);
    b.assert_removed_with_nothing_left(work.id);
    assert_eq!(b.host.stopped(), vec![server]);
}

#[test]
fn removing_an_instance_whose_host_is_not_known_to_be_this_computer_leaves_a_server_here_running() {
    let mut work = instance("Work", ServerType::MlxLm, PORT);
    work.host = ANOTHER_MACHINE.into();
    let b = bench(&[work.clone(), instance("Personal", ServerType::External, PORT)]);
    let server = b.server_started_by_hand(PORT);
    let left = b.removed_with_server_left(work.id);
    assert!(left.reason.contains(ANOTHER_MACHINE) && left.reason.contains("stopped nothing"), "{}", left.reason);
    assert!(b.signalled_nothing() && b.host.alive(server));
}

#[test]
fn a_removal_that_left_the_shared_server_alone_but_cannot_be_saved_keeps_the_instance_running() {
    let folder = tempfile::tempdir().unwrap();
    let configs = [instance("Work", ServerType::MlxLm, PORT), instance("Personal", ServerType::External, PORT)];
    let b = bench_with(Box::new(ReadOnlyPersistence::new(folder.path().join(STATE_FILE_NAME))), &configs);
    b.server_started_by_hand(PORT);
    assert!(b.manager.remove(configs[0].id).unwrap_err().contains("read-only"));
    assert!(b.signalled_nothing());
    assert_eq!(b.phase(configs[0].id), InstancePhase::Running);
}
