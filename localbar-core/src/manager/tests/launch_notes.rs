use std::path::Path;
use std::sync::mpsc;

use super::*;

pub(super) const OTHER_PORT: u16 = 9000;
const THREADS: usize = 8;
const ROUNDS: usize = 25;
pub(super) const LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS: Duration = Duration::from_millis(200);
pub(super) const FINISH_WAIT: Duration = Duration::from_secs(20);

fn two_on_one_port() -> (Bench, Uuid, Uuid) {
    let (work, personal) = (instance("Work", ServerType::MlxLm, PORT), instance("Personal", ServerType::MlxLm, PORT));
    (bench(&[work.clone(), personal.clone()]), work.id, personal.id)
}

fn moved_to(port: u16, b: &Bench) -> Arc<InstanceManager> {
    let mut configs = b.configs.clone();
    configs[0].port = port;
    b.another_manager_with(&configs)
}

fn note_of(b: &Bench, id: Uuid) -> LaunchNote {
    serde_json::from_slice(&std::fs::read(b.note_file(id)).unwrap()).unwrap()
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect()
}

pub(super) fn in_background<T: Send + 'static>(action: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(action());
    });
    result
}

fn all_at_once<T: Send + 'static>(actions: Vec<Box<dyn FnOnce() -> T + Send>>) -> Vec<T> {
    let gate = Arc::new(std::sync::Barrier::new(actions.len()));
    let gated = actions.into_iter().map(|action| {
        let gate = gate.clone();
        std::thread::spawn(move || {
            gate.wait();
            action()
        })
    });
    gated.collect::<Vec<_>>().into_iter().map(|thread| thread.join().unwrap()).collect()
}

fn launches<E>(outcomes: &[Result<StartOutcome, E>]) -> usize {
    outcomes.iter().filter(|outcome| matches!(outcome, Ok(StartOutcome::Launched { .. }))).count()
}

struct SavedState {
    folder: tempfile::TempDir,
}

impl SavedState {
    fn new() -> Self {
        Self { folder: tempfile::tempdir().unwrap() }
    }

    fn persistence(&self) -> Box<dyn Persistence> {
        Box::new(FilePersistence::new(self.folder.path().join(STATE_FILE_NAME)))
    }

    fn loading_times(&self) -> Option<Vec<f64>> {
        let key = crate::types::ModelMemoryKey { server_type: ServerType::MlxLm, model_key: "model-a".into() };
        self.persistence().load_model_memory().unwrap().remove(&key).map(|memory| memory.restart_duration_samples)
    }
}

fn one_server_saving_to(saved: &SavedState) -> (Bench, Uuid) {
    let config = instance("Work", ServerType::MlxLm, PORT);
    (bench_with(saved.persistence(), std::slice::from_ref(&config)), config.id)
}

#[test]
fn a_launch_note_records_the_server_and_when_it_was_launched() {
    let (b, id) = one_server();
    let launched_at = b.clock.now();
    let pid = b.launch(id);
    let expected = LaunchNote {
        instance_id: id,
        port: PORT,
        pid,
        process_start_time: b.host.start_time(pid).unwrap(),
        boot_id: "boot-0".into(),
        launched_at,
    };
    assert_eq!(note_of(&b, id), expected);
    assert_eq!(files_in(&b.data.path().join(NOTE_FOLDER)), vec![b.note_file(id)]);
}

#[test]
fn a_start_from_another_process_while_the_server_loads_launches_nothing_even_past_the_startup_timeout() {
    let (b, id) = one_server();
    b.launch(id);
    let other = b.another_manager();
    assert_eq!(other.start(id), Ok(StartOutcome::AlreadyStarting));
    b.clock.advance(PAST_THE_STARTUP_TIMEOUT);
    b.manager.refresh();
    for manager in [&b.manager, &other, &b.another_manager()] {
        assert_eq!(manager.start(id), Ok(StartOutcome::AlreadyStarting));
        assert_eq!(error_kind_in(manager, id), InstanceErrorKind::HealthCheckFailed);
    }
    assert_eq!(b.host.spawned().len(), 1);
}

#[test]
fn another_process_shows_a_loading_server_as_starting_until_the_timeout_and_as_running_once_it_answers() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    let other = b.another_manager();
    b.clock.advance(STARTUP_TIMEOUT - Duration::from_secs(1));
    other.refresh();
    let seen = other.snapshot().remove(0);
    assert_eq!((seen.phase, seen.pid), (InstancePhase::Starting, Some(pid)));
    b.clock.advance(Duration::from_secs(1));
    other.refresh();
    assert_eq!(error_kind_in(&other, id), InstanceErrorKind::HealthCheckFailed);
    b.become_healthy(pid);
    other.refresh();
    assert_eq!(phase_in(&other, id), InstancePhase::Running);
}

#[test]
fn another_process_can_stop_a_server_that_is_still_loading() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    assert_eq!(b.another_manager().stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped_groups(), vec![pid]);
    assert!(!b.note_file(id).exists());
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn many_simultaneous_starts_of_one_instance_launch_one_server() {
    for _ in 0..ROUNDS {
        let (b, id) = one_server();
        let shared = (0..THREADS / 2).map(|_| b.manager.clone());
        let separate = (0..THREADS / 2).map(|_| b.another_manager());
        let starts = shared.chain(separate).map(|m| Box::new(move || m.start(id)) as Box<dyn FnOnce() -> _ + Send>);
        let outcomes = all_at_once(starts.collect());
        assert_eq!(launches(&outcomes), 1, "{outcomes:?}");
        assert_eq!(outcomes.iter().filter(|o| **o == Ok(StartOutcome::AlreadyStarting)).count(), THREADS - 1);
        assert_eq!(b.host.spawned().len(), 1);
    }
}

#[test]
fn simultaneous_starts_of_two_instances_on_one_port_launch_one_and_name_it_to_the_other() {
    for _ in 0..ROUNDS {
        let (b, work, personal) = two_on_one_port();
        let starts = [(b.manager.clone(), work), (b.another_manager(), personal)];
        let outcomes = all_at_once(
            starts.into_iter().map(|(m, id)| Box::new(move || m.start(id)) as Box<dyn FnOnce() -> _ + Send>).collect(),
        );
        assert_eq!(launches(&outcomes), 1, "{outcomes:?}");
        let winner = if outcomes[0].is_ok() { "Work" } else { "Personal" };
        assert!(outcomes.contains(&Err(format!("port 8080 is in use by \"{winner}\""))), "{outcomes:?}");
        assert_eq!(b.host.spawned().len(), 1);
    }
}

#[test]
fn an_instance_sharing_a_port_with_a_noted_server_shows_as_stopped_and_stopping_it_signals_nothing() {
    let (b, work, personal) = two_on_one_port();
    let pid = b.launch(work);
    b.become_healthy(pid);
    b.manager.refresh();
    assert_eq!((b.phase(work), b.phase(personal)), (InstancePhase::Running, InstancePhase::Stopped));
    assert_eq!(b.manager.stop(personal), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
    assert!(b.host.alive(pid));
}

#[test]
fn a_note_stays_live_when_the_driver_does_not_recognise_the_noted_process() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    *b.recognises.lock().unwrap() = false;
    let other = b.another_manager();
    assert_eq!(other.start(id), Ok(StartOutcome::AlreadyStarting));
    assert_eq!(other.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!((b.host.spawned().len(), b.host.stopped_groups()), (1, vec![pid]));
}

#[test]
fn a_note_stays_live_when_the_launcher_has_exited_and_its_server_is_still_in_the_group() {
    let (b, id) = one_server();
    let launcher = b.launch(id);
    let server = b.host.add_child(launcher, "mlx_lm.server");
    b.host.exit(launcher);
    let other = b.another_manager();
    assert_eq!(other.start(id), Ok(StartOutcome::AlreadyStarting));
    b.become_healthy(server);
    other.refresh();
    let seen = other.snapshot().remove(0);
    assert_eq!((seen.phase, seen.pid), (InstancePhase::Running, Some(server)));
    assert_eq!(other.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!((b.host.spawned().len(), b.host.stopped_groups()), (1, vec![launcher]));
}

#[test]
fn nothing_is_signalled_for_a_dead_note_and_the_next_start_replaces_it() {
    let (b, id) = one_server();
    let first = b.launch(id);
    b.host.reuse_pid(first, "mlx_lm.server");
    let other = b.another_manager();
    let second = match other.start(id) {
        Ok(StartOutcome::Launched { pid, .. }) => pid,
        unexpected => panic!("{unexpected:?}"),
    };
    assert_ne!(first, second);
    assert_eq!(note_of(&b, id).pid, second);
    assert!(b.signalled_nothing());
}

#[test]
fn stopping_an_instance_whose_noted_pid_was_reused_signals_nothing_and_deletes_the_note() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.reuse_pid(pid, "mlx_lm.server");
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
    assert!(!b.note_file(id).exists());
}

#[test]
fn a_crashed_server_does_not_stop_another_instance_from_starting_on_its_port() {
    let (b, work, personal) = two_on_one_port();
    let crashed = b.launch(work);
    b.host.exit(crashed);
    b.manager.refresh();
    assert_eq!(b.error_kind(work), InstanceErrorKind::LaunchFailed);
    b.launch(personal);
    b.manager.refresh();
    assert_eq!((b.error_kind(work), b.phase(personal)), (InstanceErrorKind::LaunchFailed, InstancePhase::Starting));
}

#[test]
fn a_note_from_before_a_reboot_is_ignored_even_if_its_pid_and_start_time_match_a_process() {
    let (b, id) = one_server();
    let before = b.launch(id);
    let started = b.host.start_time(before);
    b.host.reboot();
    assert_eq!((b.host.add_process("mlx_lm.server"), b.host.start_time(before)), (before, started));
    let other = b.another_manager();
    other.refresh();
    assert_eq!(phase_in(&other, id), InstancePhase::Stopped);
    assert_eq!(other.stop(id), Ok(StopOutcome::NotRunning));
    assert!(matches!(other.start(id), Ok(StartOutcome::Launched { .. })));
    assert_eq!(note_of(&b, id).boot_id, "boot-1");
    assert!(b.signalled_nothing());
}

#[test]
fn a_start_replaces_a_note_from_before_a_reboot() {
    let (b, id) = one_server();
    b.launch(id);
    b.host.reboot();
    assert!(matches!(b.another_manager().start(id), Ok(StartOutcome::Launched { .. })));
    assert_eq!(note_of(&b, id).boot_id, "boot-1");
}

#[test]
fn a_corrupt_note_counts_as_none_and_the_next_start_replaces_it() {
    let (b, id) = one_server();
    std::fs::create_dir_all(b.data.path().join(NOTE_FOLDER)).unwrap();
    std::fs::write(b.note_file(id), "{\"pid\": 12").unwrap();
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Stopped);
    let pid = b.launch(id);
    assert_eq!(note_of(&b, id).pid, pid);
}

#[test]
fn a_start_does_not_delete_a_note_that_appeared_under_a_port_it_has_not_locked() {
    let (b, id) = one_server();
    let moved = moved_to(OTHER_PORT, &b);
    b.during_next_event(move || assert!(matches!(moved.start(id), Ok(StartOutcome::Launched { .. }))));
    let message = b.manager.start(id).unwrap_err();
    assert!(message.contains("the launch note names port 9000"), "{message}");
    let note = note_of(&b, id);
    assert_eq!(note.port, OTHER_PORT);
    assert!(b.host.alive(note.pid) && b.signalled_nothing());
    assert_eq!(b.host.spawned().len(), 1);
}

#[test]
fn a_start_never_overwrites_a_note_written_meanwhile_and_stops_the_server_it_launched() {
    let (b, id) = one_server();
    let moved = moved_to(OTHER_PORT, &b);
    b.host.during_next_spawn(move || assert!(matches!(moved.start(id), Ok(StartOutcome::Launched { .. }))));
    let message = b.manager.start(id).unwrap_err();
    assert!(message.contains("couldn't write the launch note"), "{message}");
    let note = note_of(&b, id);
    assert_eq!((note.port, b.host.spawned().len()), (OTHER_PORT, 2));
    assert!(b.host.alive(note.pid));
    let stopped = b.host.stopped_groups();
    assert!(stopped.len() == 1 && stopped[0] != note.pid && !b.host.alive(stopped[0]), "{stopped:?}");
}

#[test]
fn a_refresh_leaves_notes_alone_and_does_not_wait_for_the_port() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    let before = std::fs::read(b.note_file(id)).unwrap();
    let _held = b.hold_port(PORT);
    b.manager.refresh();
    b.host.exit(pid);
    b.manager.refresh();
    assert_eq!(b.error_kind(id), InstanceErrorKind::LaunchFailed);
    assert_eq!(std::fs::read(b.note_file(id)).unwrap(), before);
}

#[test]
fn a_start_waits_for_its_port_without_blocking_the_manager() {
    let (b, id) = one_server();
    let held = b.hold_port(PORT);
    let manager = b.manager.clone();
    let start = in_background(move || manager.start(id));
    assert!(start.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
    let manager = b.manager.clone();
    assert!(in_background(move || manager.snapshot()).recv_timeout(FINISH_WAIT).is_ok());
    assert!(b.host.spawned().is_empty());
    drop(held);
    assert!(matches!(start.recv_timeout(FINISH_WAIT), Ok(Ok(StartOutcome::Launched { .. }))));
}

#[test]
fn starts_on_different_ports_do_not_wait_for_each_other() {
    let (work, other) = (instance("Work", ServerType::MlxLm, PORT), instance("Other", ServerType::MlxLm, OTHER_PORT));
    let b = bench(&[work.clone(), other.clone()]);
    let (manager, started) = (b.manager.clone(), Arc::new(Mutex::new(None)));
    let result = started.clone();
    b.host.during_next_spawn(move || {
        let start = in_background(move || manager.start(other.id));
        *result.lock().unwrap() = start.recv_timeout(FINISH_WAIT).ok();
    });
    b.launch(work.id);
    assert!(matches!(&*started.lock().unwrap(), Some(Ok(StartOutcome::Launched { .. }))));
}

#[test]
fn if_the_note_cannot_be_written_the_new_server_is_stopped_and_the_start_fails() {
    let (b, id) = one_server();
    let in_the_way = b.note_file(id);
    let blocked = in_the_way.clone();
    b.host.during_next_spawn(move || std::fs::create_dir_all(blocked).unwrap());
    let message = b.manager.start(id).unwrap_err();
    assert!(message.contains("couldn't write the launch note"), "{message}");
    assert_eq!(b.host.stopped_groups().len(), 1);
    assert!(!b.host.alive(b.host.stopped_groups()[0]));
    assert_eq!(b.error_kind(id), InstanceErrorKind::LaunchFailed);
    std::fs::remove_dir(in_the_way).unwrap();
    b.launch(id);
}

#[test]
fn a_refresh_during_a_restart_after_a_crash_leaves_the_new_start_alone() {
    let (b, id) = one_server();
    let crashed = b.launch(id);
    b.host.exit(crashed);
    b.manager.refresh();
    let (manager, seen) = (b.manager.clone(), Arc::new(Mutex::new(None)));
    let phase = seen.clone();
    b.host.during_next_spawn(move || {
        manager.refresh();
        *phase.lock().unwrap() = Some(phase_in(&manager, id));
    });
    let pid = b.launch(id);
    assert_eq!(*seen.lock().unwrap(), Some(InstancePhase::Starting));
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Starting);
    assert!(b.host.alive(pid) && b.signalled_nothing());
}

#[test]
fn a_refresh_that_looked_at_a_crashed_server_does_not_judge_the_one_that_replaced_it() {
    for restart_in_another_process in [false, true] {
        let (b, id) = one_server();
        let crashed = b.launch(id);
        b.host.exit(crashed);
        let restarter = if restart_in_another_process { b.another_manager() } else { b.manager.clone() };
        b.host.during_next_listener_lookup(move || {
            assert!(matches!(restarter.start(id), Ok(StartOutcome::Launched { .. })));
        });
        b.manager.refresh();
        assert_eq!(b.phase(id), InstancePhase::Starting);
        assert!(!b.events.lock().unwrap().iter().any(|phase| matches!(phase, InstancePhase::Error(_))));
        assert!(b.signalled_nothing());
    }
}

#[test]
fn a_stop_that_finishes_while_a_refresh_is_looking_stays_stopped() {
    let (b, id) = one_server();
    let pid = b.host.add_process("mlx_lm.server");
    b.become_healthy(pid);
    let (manager, health) = (b.manager.clone(), b.health.clone());
    b.host.during_next_listener_lookup(move || {
        assert_eq!(manager.stop(id), Ok(StopOutcome::Stopped));
        *health.lock().unwrap() = HealthStatus::Unreachable;
    });
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn a_restart_after_a_crash_nobody_noticed_launches_a_new_server() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.manager.refresh();
    b.host.exit(pid);
    *b.health.lock().unwrap() = HealthStatus::Unreachable;
    assert_ne!(b.launch(id), pid);
}

#[test]
fn a_server_is_found_and_stopped_by_its_notes_port_after_the_instances_port_changed() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    let moved = moved_to(OTHER_PORT, &b);
    assert_eq!(moved.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    assert_eq!(moved.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!((b.host.spawned().len(), b.host.stopped_groups()), (1, vec![pid]));
    assert!(!b.note_file(id).exists());
}

fn ports_shown_in(manager: &InstanceManager, id: Uuid) -> (u16, Option<u16>) {
    let shown = manager.snapshot().into_iter().find(|s| s.id == id).unwrap();
    (shown.port, shown.server_port)
}

#[test]
fn a_noted_servers_own_port_is_shown_after_the_instances_port_changed_until_the_server_is_gone() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    assert_eq!(ports_shown_in(&b.manager, id), (PORT, Some(PORT)));
    let moved = moved_to(OTHER_PORT, &b);
    for loaded in [false, true] {
        if loaded {
            b.become_healthy(pid);
        }
        moved.refresh();
        assert_eq!(ports_shown_in(&moved, id), (OTHER_PORT, Some(PORT)));
    }
    let joined = moved_to(OTHER_PORT, &b);
    joined.start(id).unwrap();
    assert_eq!(ports_shown_in(&joined, id), (OTHER_PORT, Some(PORT)));
    assert_eq!(joined.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(ports_shown_in(&joined, id), (OTHER_PORT, None));
    moved.refresh();
    assert_eq!(ports_shown_in(&moved, id), (OTHER_PORT, None));
}

#[test]
fn a_noted_server_in_error_is_shown_on_its_own_port_and_a_crashed_one_is_not() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    let moved = moved_to(OTHER_PORT, &b);
    let stranger = b.host.add_process(UNRELATED_PROCESS);
    b.host.listen(stranger, PORT);
    moved.refresh();
    assert!(matches!(phase_in(&moved, id), InstancePhase::Error(_)));
    assert_eq!(ports_shown_in(&moved, id), (OTHER_PORT, Some(PORT)));
    b.host.exit(pid);
    moved.refresh();
    assert!(matches!(phase_in(&moved, id), InstancePhase::Error(_)));
    assert_eq!(ports_shown_in(&moved, id), (OTHER_PORT, None));
}

#[test]
fn replacing_a_note_that_names_an_old_port_waits_for_both_ports() {
    for held_port in [PORT, OTHER_PORT] {
        let (b, id) = one_server();
        let crashed = b.launch(id);
        b.host.exit(crashed);
        let moved = moved_to(OTHER_PORT, &b);
        let held = b.hold_port(held_port);
        let start = in_background(move || moved.start(id));
        assert!(start.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
        assert_eq!(note_of(&b, id).pid, crashed);
        drop(held);
        assert!(matches!(start.recv_timeout(FINISH_WAIT), Ok(Ok(StartOutcome::Launched { .. }))));
        assert_eq!(note_of(&b, id).port, OTHER_PORT);
    }
}

#[test]
fn a_note_that_changes_port_while_a_stop_waits_is_only_deleted_under_its_new_port() {
    let (b, id) = one_server();
    let crashed = b.launch(id);
    b.host.exit(crashed);
    let (old_port, new_port) = (b.hold_port(PORT), b.hold_port(OTHER_PORT));
    let manager = b.manager.clone();
    let stop = in_background(move || manager.stop(id));
    assert!(stop.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
    let moved = LaunchNote { port: OTHER_PORT, ..note_of(&b, id) };
    std::fs::write(b.note_file(id), serde_json::to_vec(&moved).unwrap()).unwrap();
    drop(old_port);
    assert!(stop.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
    assert_eq!(note_of(&b, id), moved);
    drop(new_port);
    assert_eq!(stop.recv_timeout(FINISH_WAIT), Ok(Ok(StopOutcome::NotRunning)));
    assert!(!b.note_file(id).exists());
}

#[test]
fn a_failed_launch_on_a_shared_port_stays_an_error_on_refresh() {
    let (b, work, _) = two_on_one_port();
    b.host.fail_next_spawn(SpawnError::Failed("no".into()));
    b.manager.start(work).unwrap_err();
    b.manager.refresh();
    assert_eq!(b.error_kind(work), InstanceErrorKind::LaunchFailed);
}

#[test]
fn the_time_to_load_is_remembered_by_the_process_that_launched_the_server_and_only_once() {
    let (saved, saved_by_other) = (SavedState::new(), SavedState::new());
    let (b, id) = one_server_saving_to(&saved);
    let pid = b.launch(id);
    let other = b.another_manager_over(saved_by_other.persistence(), &b.configs);
    other.refresh();
    b.clock.advance(Duration::from_secs(3));
    b.become_healthy(pid);
    for manager in [&b.manager, &other] {
        manager.refresh();
        manager.refresh();
    }
    assert_eq!((saved.loading_times(), saved_by_other.loading_times()), (Some(vec![3.0]), None));
}

#[test]
fn a_failed_start_does_not_claim_the_loading_time_of_another_process_launch() {
    let saved = SavedState::new();
    let (b, id) = one_server_saving_to(&saved);
    b.host.fail_next_spawn(SpawnError::Failed("no".into()));
    b.manager.start(id).unwrap_err();
    b.another_manager().start(id).unwrap();
    b.manager.refresh();
    b.become_healthy(note_of(&b, id).pid);
    b.manager.refresh();
    assert_eq!((b.phase(id), saved.loading_times()), (InstancePhase::Running, None));
}

#[test]
fn stopping_a_noted_server_does_not_first_wait_for_it_to_answer() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    let asked = Arc::new(Mutex::new(false));
    let flag = asked.clone();
    b.host.during_next_listener_lookup(move || *flag.lock().unwrap() = true);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert!(!*asked.lock().unwrap());
}

#[test]
fn a_server_that_answers_goes_quiet_and_answers_again_has_its_loading_time_remembered_once() {
    let saved = SavedState::new();
    let (b, id) = one_server_saving_to(&saved);
    let pid = b.launch(id);
    b.clock.advance(Duration::from_secs(3));
    b.become_healthy(pid);
    b.manager.refresh();
    *b.health.lock().unwrap() = HealthStatus::Unreachable;
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Starting);
    b.become_healthy(pid);
    b.manager.refresh();
    assert_eq!((b.phase(id), saved.loading_times()), (InstancePhase::Running, Some(vec![3.0])));
}

#[test]
fn a_loading_time_is_remembered_even_if_the_launcher_exited_before_its_server_answered() {
    let saved = SavedState::new();
    let (b, id) = one_server_saving_to(&saved);
    let launcher = b.launch(id);
    let server = b.host.add_child(launcher, "mlx_lm.server");
    b.host.exit(launcher);
    b.manager.refresh();
    b.clock.advance(Duration::from_secs(3));
    b.become_healthy(server);
    b.manager.refresh();
    assert_eq!(saved.loading_times(), Some(vec![3.0]));
}

fn loading_times_after_another_process_launches(end_the_first_attempt: fn(&Bench, Uuid)) -> Option<Vec<f64>> {
    let saved = SavedState::new();
    let (b, id) = one_server_saving_to(&saved);
    end_the_first_attempt(&b, id);
    b.manager.refresh();
    assert!(matches!(b.another_manager().start(id), Ok(StartOutcome::Launched { .. })));
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Starting);
    b.become_healthy(note_of(&b, id).pid);
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Running);
    saved.loading_times()
}

#[test]
fn a_server_that_crashed_while_loading_does_not_claim_the_loading_time_of_another_process_launch() {
    let crash = |b: &Bench, id| b.host.exit(b.launch(id));
    assert_eq!(loading_times_after_another_process_launches(crash), None);
}

#[test]
fn a_server_that_is_gone_is_forgotten_so_a_later_launch_with_the_same_pid_is_not_taken_for_it() {
    let gone_and_pids_start_over = |b: &Bench, id| {
        b.launch(id);
        b.host.reboot();
    };
    assert_eq!(loading_times_after_another_process_launches(gone_and_pids_start_over), None);
}

#[test]
fn a_crashed_server_whose_helper_lives_on_does_not_claim_the_loading_time_of_another_process_launch() {
    let crash_leaving_a_helper = |b: &Bench, id| {
        let server = b.launch(id);
        b.host.add_child(server, "ollama runner");
        b.host.exit(server);
        *b.recognises.lock().unwrap() = false;
    };
    assert_eq!(loading_times_after_another_process_launches(crash_leaving_a_helper), None);
}

#[test]
fn a_start_refused_for_a_port_conflict_does_not_claim_the_loading_time_of_another_process_launch() {
    let conflict = |b: &Bench, id| {
        let unrelated = b.host.add_process("python3 -m http.server");
        b.host.listen(unrelated, PORT);
        *b.recognises.lock().unwrap() = false;
        b.manager.start(id).unwrap_err();
        b.host.exit(unrelated);
        *b.recognises.lock().unwrap() = true;
    };
    assert_eq!(loading_times_after_another_process_launches(conflict), None);
}
