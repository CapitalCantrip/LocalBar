use super::*;

fn turned_external_by_hand(b: &Bench) -> Arc<InstanceManager> {
    let mut configs = b.configs.clone();
    configs[0].server_type = ServerType::External;
    b.another_manager_with(&configs)
}

#[test]
fn an_external_instance_is_never_signalled_even_if_a_live_launch_note_names_it() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    let external = turned_external_by_hand(&b);
    external.refresh();
    assert_eq!(phase_in(&external, id), InstancePhase::Running);
    let message = external.stop(id).unwrap_err();
    assert!(message.contains("LocalBar didn't start this server, so it wasn't stopped"), "{message}");
    assert_eq!(error_kind_in(&external, id), InstanceErrorKind::StopFailed);
    assert!(b.signalled_nothing() && b.host.alive(pid));
    assert!(b.note_file(id).exists());
}

#[test]
fn a_leftover_launch_note_does_not_keep_an_external_instance_from_starting() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.exit(pid);
    let elsewhere = b.host.add_process("lm-studio");
    b.become_healthy(elsewhere);
    let external = turned_external_by_hand(&b);
    assert_eq!(external.start(id), Ok(StartOutcome::AlreadyRunning { pid: None }));
    assert!(b.note_file(id).exists());
}
