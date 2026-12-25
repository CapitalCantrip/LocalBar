use super::refresh::{pair, two_mlx_servers};
use super::*;

const LOWER_PID_OF_AN_EXITED_PROCESS: u32 = 7;

impl Bench {
    fn stranger_with_a_lower_pid(&self) -> u32 {
        self.host.add_process(UNRELATED_PROCESS)
    }

    fn another_server_started_by_hand(&self, port: u16) -> u32 {
        let pid = self.host.add_process("mlx_lm.server");
        self.host.listen_alongside(pid, port);
        pid
    }
}

#[test]
fn a_noted_server_beside_a_stranger_is_running_and_only_its_group_is_stopped() {
    let (b, id) = one_server();
    let stranger = b.stranger_with_a_lower_pid();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.host.listen_alongside(stranger, PORT);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(pid)));
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!((b.host.stopped_groups(), b.host.stopped()), (vec![pid], vec![]));
    assert!(b.host.alive(stranger));
}

#[test]
fn a_recognised_server_beside_a_stranger_is_running_and_is_the_only_process_signalled() {
    let (b, id) = one_server();
    let stranger = b.stranger_with_a_lower_pid();
    let server = b.another_server_started_by_hand(PORT);
    b.host.listen_alongside(stranger, PORT);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(server)));
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(server) }));
    assert!(b.manager.stop(id).unwrap_err().contains("The server was stopped, but port 8080 is still in use"));
    assert_eq!((b.host.stopped_groups(), b.host.stopped()), (vec![], vec![server]));
    assert!(b.host.alive(stranger));
}

#[test]
fn a_server_noted_for_another_instance_is_never_the_one_signalled() {
    let (b, noted, by_hand) = pair([ServerType::Ollama, ServerType::MlxLm], PORT);
    let others = b.launch(noted);
    b.host.listen(others, PORT);
    let server = b.another_server_started_by_hand(PORT);
    assert_eq!((b.refreshed(by_hand), b.shown_pid(by_hand)), (InstancePhase::Running, Some(server)));
    assert!(b.manager.stop(by_hand).unwrap_err().contains("still in use"));
    assert_eq!((b.host.stopped_groups(), b.host.stopped()), (vec![], vec![server]));
    assert!(b.host.alive(others));
}

#[test]
fn another_instances_noted_server_is_found_behind_a_stranger() {
    let (b, noted, other) = two_mlx_servers();
    let stranger = b.stranger_with_a_lower_pid();
    let pid = b.launch(noted);
    b.become_healthy(pid);
    b.host.listen_alongside(stranger, PORT);
    assert_eq!(b.refreshed(other), InstancePhase::Stopped);
    assert_eq!(b.manager.start(other), Err("port 8080 is in use by \"Work\"".into()));
    assert_eq!(b.manager.stop(other), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
}

#[test]
fn a_loading_server_is_told_which_instance_holds_its_port_even_beside_a_server_started_by_hand() {
    let (b, first, second) = pair([ServerType::Ollama, ServerType::MlxLm], PORT);
    let holder = b.launch(first);
    let elsewhere = b.another_manager_with(&[ServerInstanceConfig { port: PORT + 1, ..b.configs[1].clone() }]);
    elsewhere.start(second).unwrap();
    let note = std::fs::read_to_string(b.note_file(second)).unwrap();
    std::fs::write(b.note_file(second), note.replace("8081", "8080")).unwrap();
    b.host.listen(holder, PORT);
    b.another_server_started_by_hand(PORT);
    assert_eq!(b.refreshed_error(second).1, "port 8080 is in use by \"Work\"");
}

#[test]
fn a_server_started_by_hand_beside_a_loading_one_is_not_blamed_on_an_instance_that_only_shares_its_type() {
    let (b, id, _) = two_mlx_servers();
    b.launch(id);
    b.another_server_started_by_hand(PORT);
    assert_eq!(b.refreshed_error(id).1, "port 8080 is in use by another process");
}

#[test]
fn several_recognised_servers_show_as_running_without_a_pid_and_none_is_signalled() {
    let (b, id) = one_server();
    let [first, second] = [0; 2].map(|_| b.another_server_started_by_hand(PORT));
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, None));
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: None }));
    let message = b.manager.stop(id).unwrap_err();
    assert_eq!(message, format!(
        "LocalBar recognises several servers on port 8080 (PIDs {first}, {second}) and can't tell which one is this instance's, so it stopped nothing. Stop the ones you don't need where you started them."
    ));
    assert!(b.signalled_nothing());
    assert_eq!(b.removed_with_server_left(id).reason, message);
}

#[test]
fn a_listener_that_exits_while_it_is_looked_up_does_not_hide_the_instances_server() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.host.listen_alongside(LOWER_PID_OF_AN_EXITED_PROCESS, PORT);
    assert_eq!(b.refreshed(id), InstancePhase::Running);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    let server = b.another_server_started_by_hand(PORT);
    assert_eq!((b.refreshed(id), b.shown_pid(id)), (InstancePhase::Running, Some(server)));
}
