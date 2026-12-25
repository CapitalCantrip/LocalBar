use super::launch_notes::{in_background, FINISH_WAIT, LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS, OTHER_PORT};
use super::refresh::{mid_switch, pair};
use super::*;

const LOCALHOST: &str = "127.0.0.1";
const NEW_HOST: &str = "localhost";

fn endpoint_in(manager: &InstanceManager, id: Uuid) -> (String, u16) {
    let shown = manager.snapshot().into_iter().find(|s| s.id == id).unwrap();
    (shown.host, shown.port)
}

impl Bench {
    fn assert_moves(&self, id: Uuid) {
        assert_eq!(self.manager.change_endpoint(id, NEW_HOST, OTHER_PORT), Ok(()));
        assert_eq!(endpoint_in(&self.manager, id), (NEW_HOST.to_string(), OTHER_PORT));
    }

    fn assert_stays(&self, id: Uuid) {
        let message = self.manager.change_endpoint(id, NEW_HOST, OTHER_PORT).unwrap_err();
        assert!(message.contains("\"Work\"") && message.contains("host or port"), "{message}");
        assert_eq!(endpoint_in(&self.manager, id), (LOCALHOST.to_string(), PORT));
    }
}

#[test]
fn a_stopped_instance_moves_to_another_host_and_port_and_the_move_is_saved() {
    let saved = tempfile::tempdir().unwrap();
    let file = || FilePersistence::new(saved.path().join(STATE_FILE_NAME));
    let config = instance("Work", ServerType::MlxLm, PORT);
    let b = bench_with(Box::new(file()), std::slice::from_ref(&config));
    b.assert_moves(config.id);
    let on_disk = file().load_instances().unwrap().remove(0);
    assert_eq!((on_disk.host.as_str(), on_disk.port), (NEW_HOST, OTHER_PORT));
    b.launch(config.id);
    assert_eq!(b.host.spawned()[0].arguments, vec!["--port", "9000"]);
}

#[test]
fn a_move_that_cannot_be_saved_leaves_the_instance_where_it_was() {
    let folder = tempfile::tempdir().unwrap();
    let config = instance("Work", ServerType::MlxLm, PORT);
    let read_only = ReadOnlyPersistence::new(folder.path().join(STATE_FILE_NAME));
    let b = bench_with(Box::new(read_only), std::slice::from_ref(&config));
    assert!(b.manager.change_endpoint(config.id, NEW_HOST, OTHER_PORT).unwrap_err().contains("read-only"));
    assert_eq!(endpoint_in(&b.manager, config.id), (LOCALHOST.to_string(), PORT));
}

#[test]
fn a_server_another_process_started_unnoticed_keeps_its_instance_where_it_is() {
    let (b, id) = one_server();
    let Ok(StartOutcome::Launched { pid, .. }) = b.another_manager().start(id) else { panic!("nothing launched") };
    b.assert_stays(id);
    assert_eq!(b.phase(id), InstancePhase::Starting);
    b.become_healthy(pid);
    b.assert_stays(id);
    assert_eq!(b.phase(id), InstancePhase::Running);
}

#[test]
fn an_instance_that_is_switching_model_stays_where_it_is() {
    let (b, id) = mid_switch(None);
    b.assert_stays(id);
}

#[test]
fn an_instance_in_an_error_whose_noted_server_is_alive_stays_where_it_is() {
    let (b, id) = one_server();
    b.launch(id);
    b.clock.advance(PAST_THE_STARTUP_TIMEOUT);
    b.assert_stays(id);
    assert_eq!(b.error_kind(id), InstanceErrorKind::HealthCheckFailed);
    b.unrelated_listener();
    b.assert_stays(id);
    assert_eq!(b.error_kind(id), InstanceErrorKind::PortConflict { port: PORT });
    b.host.make_unstoppable();
    b.manager.stop(id).unwrap_err();
    b.assert_stays(id);
    assert_eq!(b.error_kind(id), InstanceErrorKind::StopFailed);
}

#[test]
fn an_instance_whose_server_without_a_note_would_not_stop_stays_where_it_is_until_that_server_is_gone() {
    let (b, id) = one_server();
    let server = b.server_started_by_hand(PORT);
    b.host.make_unstoppable();
    b.manager.stop(id).unwrap_err();
    b.assert_stays(id);
    b.crash(server);
    assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::StopFailed);
    b.assert_moves(id);
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn moving_an_instance_off_a_port_a_stranger_holds_clears_the_conflict() {
    let (b, id) = one_server();
    b.unrelated_listener();
    b.manager.start(id).unwrap_err();
    assert_eq!(b.error_kind(id), InstanceErrorKind::PortConflict { port: PORT });
    b.assert_moves(id);
    assert_eq!(b.phase(id), InstancePhase::Stopped);
    b.launch(id);
}

#[test]
fn moving_an_instance_off_a_port_it_shares_with_a_server_of_unknown_owner_is_allowed() {
    let (b, work, personal) = pair([ServerType::MlxLm, ServerType::MlxLm], PORT);
    let server = b.server_started_by_hand(PORT);
    b.assert_moves(work);
    assert_eq!((b.refreshed(work), b.phase(personal)), (InstancePhase::Stopped, InstancePhase::Running));
    assert!(b.host.alive(server) && b.signalled_nothing());
}

#[test]
fn an_instance_whose_server_crashed_or_never_launched_can_move() {
    let (b, id) = one_server();
    b.host.fail_next_spawn(SpawnError::Failed("no".into()));
    b.manager.start(id).unwrap_err();
    b.assert_moves(id);

    let (b, id) = one_server();
    let crashed = b.launch(id);
    b.crash(crashed);
    b.assert_moves(id);
    assert_eq!(b.error_kind(id), InstanceErrorKind::LaunchFailed);
    b.launch(id);
}

#[test]
fn another_instances_server_on_the_port_does_not_keep_a_crashed_instance_there() {
    let (b, work, personal) = pair([ServerType::MlxLm, ServerType::MlxLm], PORT);
    let crashed = b.launch(work);
    b.crash(crashed);
    let server = b.launch(personal);
    b.become_healthy(server);
    b.assert_moves(work);
}

#[test]
fn a_move_waits_for_a_start_or_stop_that_holds_the_port() {
    let (b, id) = one_server();
    let held = b.hold_port(PORT);
    let manager = b.manager.clone();
    let moved = in_background(move || manager.change_endpoint(id, NEW_HOST, OTHER_PORT));
    assert!(moved.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
    assert_eq!(endpoint_in(&b.manager, id), (LOCALHOST.to_string(), PORT));
    drop(held);
    assert_eq!(moved.recv_timeout(FINISH_WAIT), Ok(Ok(())));
}
