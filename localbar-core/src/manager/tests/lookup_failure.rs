use super::refresh::{pair, port_conflict, two_mlx_servers};
use super::*;

const REASON: &str = "Couldn't find `lsof`";
const START_REFUSED: &str =
    "port 8080 is in use, but LocalBar couldn't find out by which process: Couldn't find `lsof`";
const STOP_REFUSED: &str =
    "LocalBar couldn't find out which process is using port 8080, so it stopped nothing: Couldn't find `lsof`";

fn one_server_nobody_can_look_up() -> (Bench, Uuid) {
    let (b, id) = one_server();
    b.host.fail_listener_lookups(REASON);
    (b, id)
}

#[test]
fn a_noted_server_that_answers_is_running_and_can_be_joined_and_stopped() {
    let (b, id) = one_server_nobody_can_look_up();
    let pid = b.launch(id);
    b.become_healthy(pid);
    assert_eq!(b.refreshed(id), InstancePhase::Running);
    assert_eq!(b.manager.snapshot()[0].pid, Some(pid));
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped_groups(), vec![pid]);
}

#[test]
fn a_noted_server_that_does_not_answer_yet_is_starting_and_then_times_out_without_a_conflict() {
    let (b, id) = one_server_nobody_can_look_up();
    let pid = b.launch(id);
    b.host.listen(pid, PORT);
    assert_eq!(b.refreshed(id), InstancePhase::Starting);
    b.clock.advance(PAST_THE_STARTUP_TIMEOUT);
    assert_eq!(b.refreshed_error_kind(id), InstanceErrorKind::HealthCheckFailed);
}

#[test]
fn a_silent_process_on_the_port_refuses_start_and_stop_and_the_reason_is_the_lookup() {
    let (b, id) = one_server_nobody_can_look_up();
    b.server_started_by_hand(PORT);
    assert_eq!(b.manager.start(id), Err(START_REFUSED.into()));
    assert_eq!(b.error_kind(id), port_conflict());
    assert_eq!(b.manager.stop(id).unwrap_err(), STOP_REFUSED);
    assert!(b.host.spawned().is_empty() && b.signalled_nothing());
}

#[test]
fn a_server_without_a_note_that_answers_is_running_and_is_not_signalled() {
    let (b, id) = one_server_nobody_can_look_up();
    let pid = b.host.add_process("mlx_lm.server");
    b.become_healthy(pid);
    assert_eq!(b.refreshed(id), InstancePhase::Running);
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: None }));
    assert_eq!(b.manager.stop(id).unwrap_err(), STOP_REFUSED);
    assert!(b.signalled_nothing());
}

#[test]
fn an_instance_on_a_closed_port_still_starts_and_has_nothing_to_stop() {
    let (b, id) = one_server_nobody_can_look_up();
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
    b.launch(id);
}

#[test]
fn the_server_another_instances_note_names_on_the_port_is_that_instances() {
    let (b, work, personal) = two_mlx_servers();
    b.host.fail_listener_lookups(REASON);
    let pid = b.launch(work);
    b.become_healthy(pid);
    assert_eq!((b.refreshed(work), b.phase(personal)), (InstancePhase::Running, InstancePhase::Stopped));
    assert_eq!(b.manager.start(personal), Err("port 8080 is in use by \"Work\"".into()));
    assert_eq!(b.manager.stop(personal), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
}

#[test]
fn removing_an_instance_reports_the_process_on_its_port_that_may_be_its_server() {
    for shown_first in [true, false] {
        let (b, id) = one_server();
        let pid = b.server_started_by_hand(PORT);
        if shown_first {
            assert_eq!(b.refreshed(id), InstancePhase::Running);
        }
        b.host.fail_listener_lookups(REASON);
        let left = b.removed_with_server_left(id);
        assert_eq!((left.port, left.reason.as_str()), (PORT, STOP_REFUSED));
        assert!(b.host.alive(pid) && b.signalled_nothing());
    }
}

#[test]
fn a_server_whose_command_line_cannot_be_read_is_not_blamed_on_another_process_or_signalled() {
    let (b, id) = one_server();
    b.server_started_by_hand(PORT);
    b.host.fail_args_lookups(REASON);
    assert_eq!(b.manager.start(id), Err(START_REFUSED.into()));
    assert_eq!(b.manager.stop(id).unwrap_err(), STOP_REFUSED);
    assert!(b.signalled_nothing());
}

#[test]
fn a_note_is_kept_when_the_launcher_exited_and_command_lines_cannot_be_read() {
    let (b, id) = one_server();
    let launcher = b.launch(id);
    let server = b.host.add_child(launcher, "mlx_lm.server");
    b.host.exit(launcher);
    b.host.fail_args_lookups(REASON);
    assert_eq!(b.manager.start(id), Err(REASON.into()));
    assert_eq!(b.manager.stop(id).unwrap_err(), REASON);
    assert!(b.note_file(id).exists() && b.host.alive(server));
    assert!(b.host.spawned().len() == 1 && b.signalled_nothing());
}

#[test]
fn a_server_that_answered_a_stop_whose_lookup_failed_is_reported_though_the_next_lookup_works() {
    let (b, id) = one_server_nobody_can_look_up();
    b.unrelated_listener();
    b.answer(HealthStatus::Healthy);
    let host = b.host.clone();
    b.falls_silent_during_its_stop_and_then(move || host.mend_listener_lookups());
    let left = b.removed_with_server_left(id);
    assert!(!left.reason.is_empty() && b.signalled_nothing());
}

#[test]
fn a_noted_server_that_answers_but_will_not_stop_is_left_to_the_external_instance_that_shows_it() {
    let (b, work, _) = pair([ServerType::MlxLm, ServerType::External], PORT);
    b.host.fail_listener_lookups(REASON);
    let pid = b.launch(work);
    b.become_healthy(pid);
    b.host.make_unstoppable();
    let Ok(Removal::ServerLeftToOthers(left)) = b.manager.remove(work) else { panic!("no other instance named") };
    assert_eq!((left.port, left.others), (PORT, vec!["Personal".to_string()]));
}
