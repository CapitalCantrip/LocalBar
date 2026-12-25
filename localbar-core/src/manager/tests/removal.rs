use super::launch_notes::{in_background, FINISH_WAIT, LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS};
use super::refresh::{pair, two_mlx_servers, ANOTHER_MACHINE, OLLAMA_PORT, SHARED_PORT_MESSAGE};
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

    fn removed_with_server_left(&self, id: Uuid) -> LeftServer {
        let Ok(Removal::ServerLeftRunning(left)) = self.manager.remove(id) else { panic!("no server reported") };
        assert!(!self.manages(id));
        left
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
fn removing_an_instance_on_a_shared_port_leaves_the_server_and_says_so() {
    let (b, work, personal) = pair([ServerType::Ollama, ServerType::Ollama], OLLAMA_PORT);
    let server = b.server_started_by_hand(OLLAMA_PORT);
    assert_eq!(b.removed_with_server_left(work).reason, SHARED_PORT_MESSAGE);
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
