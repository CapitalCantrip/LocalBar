use super::refresh::{pair, ANOTHER_MACHINE, OLLAMA_PORT, SHARED_PORT_MESSAGE};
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

const HOSTS_NOT_KNOWN_TO_BE_THIS_COMPUTER: [&str; 2] = [ANOTHER_MACHINE, "studio.local"];

fn at_host(host: &str, name: &str, server_type: ServerType) -> ServerInstanceConfig {
    ServerInstanceConfig { host: host.into(), ..instance(name, server_type, PORT) }
}

#[test]
fn a_server_here_is_not_stopped_through_an_instance_whose_host_is_not_known_to_be_this_computer() {
    for host in HOSTS_NOT_KNOWN_TO_BE_THIS_COMPUTER {
        for beside_an_external_instance in [true, false] {
            let mut configs = vec![at_host(host, "Work", ServerType::MlxLm)];
            if beside_an_external_instance {
                configs.push(at_host("localhost", "Mine", ServerType::External));
            }
            let b = bench(&configs);
            let server = b.server_started_by_hand(PORT);
            let message = b.manager.stop(configs[0].id).unwrap_err();
            assert_eq!(message, format!("LocalBar found a server on port 8080 of this computer, but \"Work\" uses the host {host}, which LocalBar doesn't recognise as this computer. It has no record of launching that server for \"Work\", so it stopped nothing. To stop that server, stop it where you started it."));
            assert_eq!(b.error_kind(configs[0].id), InstanceErrorKind::StopFailed);
            assert!(b.signalled_nothing() && b.host.alive(server));
        }
    }
}

#[test]
fn a_confirmation_does_not_stop_a_server_here_once_the_instance_has_another_computers_host() {
    let (b, work, _, server) = shared_with_external();
    let shown = b.asked(work);
    let moved = ServerInstanceConfig { host: ANOTHER_MACHINE.into(), ..b.configs[0].clone() };
    let changed = b.another_manager_with(&[moved, b.configs[1].clone()]);
    assert!(changed.stop_confirmed(work, &shown).unwrap_err().contains("doesn't recognise as this computer"));
    assert!(b.signalled_nothing() && b.host.alive(server));
}

#[test]
fn a_server_launched_for_an_instance_is_running_and_stopped_whatever_its_host() {
    for host in HOSTS_NOT_KNOWN_TO_BE_THIS_COMPUTER {
        let config = at_host(host, "Work", ServerType::MlxLm);
        let b = bench(std::slice::from_ref(&config));
        let server = b.launch(config.id);
        b.become_healthy(server);
        assert_eq!(b.refreshed(config.id), InstancePhase::Running);
        assert_eq!(b.manager.stop(config.id), Ok(StopOutcome::Stopped));
        assert_eq!(b.host.stopped_groups(), vec![server]);
    }
}

#[test]
fn a_server_found_by_its_port_is_stopped_through_every_host_known_to_be_this_computer() {
    for host in ["localhost", "Localhost", "127.0.0.1", "0.0.0.0", "::1"] {
        let config = at_host(host, "Work", ServerType::MlxLm);
        let b = bench(std::slice::from_ref(&config));
        let server = b.server_started_by_hand(PORT);
        assert_eq!(b.manager.stop(config.id), Ok(StopOutcome::Stopped), "{host}");
        assert_eq!(b.host.stopped(), vec![server]);
    }
}

fn shared_with_external() -> (Bench, Uuid, Uuid, u32) {
    let (b, work, personal) = pair([ServerType::MlxLm, ServerType::External], PORT);
    let server = b.server_started_by_hand(PORT);
    b.answer(HealthStatus::Healthy);
    b.manager.refresh();
    (b, work, personal, server)
}

fn renamed(name: &str, config: &ServerInstanceConfig) -> ServerInstanceConfig {
    ServerInstanceConfig { name: name.into(), ..config.clone() }
}

impl Bench {
    fn asked(&self, id: Uuid) -> StopQuestion {
        asked_by(&self.manager, id)
    }

    fn assert_asks_again(&self, manager: &InstanceManager, id: Uuid, shown: &StopQuestion) -> StopQuestion {
        let Ok(StopOutcome::AskFirst(again)) = manager.stop_confirmed(id, shown) else { panic!("not asked again") };
        assert!(self.signalled_nothing());
        again
    }
}

fn asked_by(manager: &InstanceManager, id: Uuid) -> StopQuestion {
    let Ok(StopOutcome::AskFirst(question)) = manager.stop(id) else { panic!("not asked") };
    question
}

fn names(question: &StopQuestion) -> Vec<&str> {
    question.externals.iter().map(|external| external.name.as_str()).collect()
}

#[test]
fn stopping_a_server_an_external_instance_also_uses_signals_nothing_until_the_user_confirms() {
    let (b, work, personal, server) = shared_with_external();
    let question = b.asked(work);
    assert_eq!((question.name.as_str(), question.port), ("Work", PORT));
    assert_eq!(question.externals, vec![ExternalInstance { id: personal, name: "Personal".into() }]);
    assert!(b.signalled_nothing() && b.host.alive(server));

    assert_eq!(b.manager.stop_confirmed(work, &question), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped(), vec![server]);
    assert_eq!(b.phase(work), InstancePhase::Stopped);
}

#[test]
fn a_stop_the_user_does_not_confirm_leaves_the_instance_running() {
    let (b, work, _, _) = shared_with_external();
    b.asked(work);
    assert_eq!(b.phase(work), InstancePhase::Running);
    assert_eq!(b.events.lock().unwrap().last(), Some(&InstancePhase::Running));
    assert_eq!(b.refreshed(work), InstancePhase::Running);
}

#[test]
fn every_external_instance_on_the_same_machine_and_port_is_named_even_if_it_does_not_show_the_server() {
    let work = instance("Work", ServerType::MlxLm, PORT);
    let mut others = ["Local", "Everywhere", "Elsewhere"].map(|name| instance(name, ServerType::External, PORT));
    others[0].host = "localhost".into();
    others[1].host = "0.0.0.0".into();
    others[2].host = ANOTHER_MACHINE.into();
    let next_door = instance("Next door", ServerType::External, PORT + 1);
    let b = bench(&[&[work.clone(), next_door], &others[..]].concat());
    b.server_started_by_hand(PORT);
    assert_eq!(names(&b.asked(work.id)), ["Local", "Everywhere"]);
    assert!(b.signalled_nothing());
}

#[test]
fn an_external_instance_on_another_machine_does_not_hold_up_a_stop() {
    let (work, mut other) = (instance("Work", ServerType::MlxLm, PORT), instance("Other", ServerType::External, PORT));
    other.host = ANOTHER_MACHINE.into();
    let b = bench(&[work.clone(), other]);
    let server = b.server_started_by_hand(PORT);
    assert_eq!(b.manager.stop(work.id), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped(), vec![server]);
}

#[test]
fn a_server_launched_for_this_instance_is_stopped_without_asking_beside_an_external_instance() {
    let (b, work, _) = pair([ServerType::MlxLm, ServerType::External], PORT);
    let server = b.launch(work);
    b.become_healthy(server);
    assert_eq!(b.manager.stop(work), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped_groups(), vec![server]);
}

#[test]
fn a_confirmation_does_not_cover_another_server_even_with_the_same_pid() {
    for same_pid in [true, false] {
        let (b, work, _, server) = shared_with_external();
        let shown = b.asked(work);
        if same_pid {
            b.host.reuse_pid(server, "mlx_lm.server");
        } else {
            b.host.exit(server);
        }
        let new = if same_pid { server } else { b.host.add_process("mlx_lm.server") };
        b.host.listen(new, PORT);
        let again = b.assert_asks_again(&b.manager, work, &shown);
        assert_eq!(b.manager.stop_confirmed(work, &again), Ok(StopOutcome::Stopped));
        assert_eq!(b.host.stopped(), vec![new]);
    }
}

#[test]
fn a_confirmation_does_not_cover_an_external_instance_the_user_was_not_shown() {
    let (b, work, _, _) = shared_with_external();
    let shown = b.asked(work);
    let added = b.another_manager_with(&[&b.configs[..], &[instance("New", ServerType::External, PORT)]].concat());
    assert_eq!(names(&b.assert_asks_again(&added, work, &shown)), ["Personal", "New"]);
    let renamed = b.another_manager_with(&[b.configs[0].clone(), renamed("Mine", &b.configs[1])]);
    assert_eq!(names(&b.assert_asks_again(&renamed, work, &shown)), ["Mine"]);
}

#[test]
fn a_confirmation_still_holds_for_the_same_server_once_an_external_instance_is_gone() {
    let (b, work, personal, server) = shared_with_external();
    let shown = b.asked(work);
    assert!(b.manager.remove(personal).is_ok());
    assert_eq!(b.manager.stop_confirmed(work, &shown), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped(), vec![server]);
}

#[test]
fn a_confirmed_stop_refuses_a_server_the_user_was_not_shown_even_if_no_question_would_be_needed() {
    for launched in [true, false] {
        let (b, work, personal, server) = shared_with_external();
        let shown = b.asked(work);
        b.crash(server);
        if launched {
            b.launch(work);
        } else {
            assert!(b.manager.remove(personal).is_ok());
            b.server_started_by_hand(PORT);
        }
        let before = b.refreshed(work);
        let message = b.manager.stop_confirmed(work, &shown).unwrap_err();
        assert!(message.contains("changed after you were asked") && message.contains("\"Work\""), "{message}");
        assert!(b.signalled_nothing());
        assert_eq!(b.phase(work), before);
        assert_eq!(b.manager.stop(work), Ok(StopOutcome::Stopped));
    }
}

#[test]
fn confirming_after_the_server_has_gone_finds_nothing_to_stop() {
    let (b, work, _, server) = shared_with_external();
    let shown = b.asked(work);
    b.crash(server);
    assert_eq!(b.manager.stop_confirmed(work, &shown), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
}

#[test]
fn a_confirmed_stop_still_refuses_when_another_instance_of_its_type_shares_the_port() {
    let (b, work, _, _) = shared_with_external();
    let shown = b.asked(work);
    let shared = b.another_manager_with(&[&b.configs[..], &[instance("Third", ServerType::MlxLm, PORT)]].concat());
    assert!(shared.stop_confirmed(work, &shown).unwrap_err().contains("LocalBar can't tell which one it belongs to"));
    assert!(b.signalled_nothing());
}

#[test]
fn stopping_the_external_instance_itself_is_refused_as_before_beside_an_instance_of_the_servers_type() {
    let (b, _, personal, server) = shared_with_external();
    let message = b.manager.stop(personal).unwrap_err();
    assert_eq!(
        message,
        "LocalBar didn't start this server, so it wasn't stopped. It is still listening on port 8080."
    );
    assert!(b.signalled_nothing() && b.host.alive(server));
}

#[test]
fn the_question_names_the_external_instances_that_use_the_server() {
    let (b, work, _, _) = shared_with_external();
    let one = b.asked(work);
    assert_eq!(
        one.to_string(),
        "\"Personal\" is an External instance that uses the same server as \"Work\", on port 8080. LocalBar has no record of launching it for \"Work\", so you may be running it yourself."
    );
    let externals = [&one.externals[..], &one.externals[..]].concat();
    let several = StopQuestion { externals, ..one };
    assert!(several.to_string().starts_with("\"Personal\", \"Personal\" are External instances that use the same"));
}
