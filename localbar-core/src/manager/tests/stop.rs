use super::refresh::{pair, OLLAMA_PORT, SHARED_PORT_MESSAGE};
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

#[test]
fn stopping_an_instance_while_an_unrelated_process_holds_its_port_says_it_is_not_running() {
    for visible_owner in [true, false] {
        let (b, id) = one_server();
        if visible_owner {
            b.unrelated_listener();
        } else {
            b.host.open_with_no_visible_owner(PORT);
        }
        assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
        assert_eq!(b.phase(id), InstancePhase::Stopped);
        assert!(b.signalled_nothing());
    }
}

#[test]
fn stopping_an_instance_with_a_dead_note_signals_nothing_even_if_a_stranger_has_its_port() {
    let (b, id) = one_server();
    let crashed = b.launch(id);
    let helper = b.host.add_child(crashed, "helper");
    b.crash(crashed);
    b.unrelated_listener();
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
    assert_eq!(b.phase(id), InstancePhase::Stopped);
    assert!(b.signalled_nothing() && b.host.alive(helper));
    assert!(!b.note_file(id).exists());
}

#[test]
fn stopping_an_instance_on_a_shared_port_gives_the_shared_port_message_and_clears_a_dead_note() {
    for dead_note in [false, true] {
        let (b, work, _) = pair([ServerType::Ollama, ServerType::Ollama], OLLAMA_PORT);
        if dead_note {
            let crashed = b.launch(work);
            b.crash(crashed);
        }
        let server = b.server_started_by_hand(OLLAMA_PORT);
        assert_eq!(b.manager.stop(work), Err(SHARED_PORT_MESSAGE.into()));
        assert_eq!(b.error_kind(work), InstanceErrorKind::PortConflict { port: OLLAMA_PORT });
        assert!(b.signalled_nothing() && !b.note_file(work).exists());
        b.host.exit(server);
        assert_eq!(b.refreshed(work), InstancePhase::Stopped);
    }
}

#[test]
fn a_server_that_exits_just_before_it_would_be_signalled_leaves_whoever_got_its_pid_alone() {
    for noted in [true, false] {
        let (b, id) = one_server();
        let pid = if noted { b.launch(id) } else { b.host.add_process("mlx_lm.server") };
        b.become_healthy(pid);
        b.manager.refresh();
        let (host, health) = (b.host.clone(), b.health.clone());
        b.during_next_event(move || {
            host.reuse_pid(pid, "something else");
            *health.lock().unwrap() = HealthStatus::Unreachable;
        });
        assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
        assert!(b.signalled_nothing() && b.host.alive(pid));
    }
}

#[test]
fn a_stop_that_cannot_clear_the_old_note_is_reported_as_failed() {
    let (b, id) = one_server();
    std::fs::create_dir_all(b.note_file(id)).unwrap();
    let message = b.manager.stop(id).unwrap_err();
    assert!(message.contains("couldn't delete the launch note"), "{message}");
    assert_eq!(b.error_kind(id), InstanceErrorKind::StopFailed);
}

#[test]
fn a_server_found_by_its_port_that_survives_stop_is_reported_as_failed() {
    let (b, id) = one_server();
    b.server_started_by_hand(PORT);
    b.host.make_unstoppable();
    assert!(b.manager.stop(id).unwrap_err().contains("survived SIGKILL"));
    assert_eq!(b.error_kind(id), InstanceErrorKind::StopFailed);
}
