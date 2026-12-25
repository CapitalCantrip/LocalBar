mod launch_notes;
mod refresh;
mod stop;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use uuid::Uuid;

use super::*;
use crate::executable::ExecutableNotFound;
use crate::lifecycle::STARTUP_TIMEOUT;
use crate::persistence::{FilePersistence, InMemoryPersistence, Persistence, ReadOnlyPersistence, STATE_FILE_NAME};
use crate::testing::{FakeProcessHost, HandClock, MockDriver};

const PORT: u16 = 8080;
const PAST_THE_STARTUP_TIMEOUT: Duration = STARTUP_TIMEOUT.saturating_add(Duration::from_secs(1));

struct Bench {
    manager: Arc<InstanceManager>,
    configs: Vec<ServerInstanceConfig>,
    data: tempfile::TempDir,
    host: Arc<FakeProcessHost>,
    clock: Arc<HandClock>,
    health: Arc<Mutex<HealthStatus>>,
    recognises: Arc<Mutex<bool>>,
    events: Arc<Mutex<Vec<InstancePhase>>>,
    during_event: Interruption,
    during_health_check: HealthCheckHook,
}

type HealthCheckHook = Arc<Mutex<Arc<dyn Fn() + Send + Sync>>>;
type Interruption = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

fn instance(name: &str, server_type: ServerType, port: u16) -> ServerInstanceConfig {
    let mut config = ServerInstanceConfig::new(name, server_type, port, "mlx_lm.server");
    config.selected_model_key = Some("model-a".into());
    config
}

fn mock_drivers(
    health: Arc<Mutex<HealthStatus>>,
    recognises: Arc<Mutex<bool>>,
    during_health_check: HealthCheckHook,
) -> DriverFactory {
    Arc::new(move |_, config| {
        Box::new(MockDriver {
            health_status: health.lock().unwrap().clone(),
            recognises_process: *recognises.lock().unwrap(),
            manages_lifecycle: config.server_type != ServerType::External,
            during_health_check: during_health_check.lock().unwrap().clone(),
            ..MockDriver::new(config.server_type)
        })
    })
}

fn phase_recorder(phases: Arc<Mutex<Vec<InstancePhase>>>, interruption: Interruption) -> EventSink {
    Arc::new(move |event| {
        let action = interruption.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        if let LifecycleEvent::PhaseChanged(_, phase) = event {
            phases.lock().unwrap().push(phase.clone());
        }
    })
}

fn bench_with(persistence: Box<dyn Persistence>, configs: &[ServerInstanceConfig]) -> Bench {
    bench_over(registry_of(persistence, configs))
}

fn bench_over(registry: InstanceRegistry) -> Bench {
    let configs = registry.all_configs().cloned().collect();
    let data = tempfile::tempdir().unwrap();
    let host = Arc::new(FakeProcessHost::default());
    let clock = Arc::new(HandClock::default());
    let health = Arc::new(Mutex::new(HealthStatus::Unreachable));
    let recognises = Arc::new(Mutex::new(true));
    let events = Arc::new(Mutex::new(Vec::new()));
    let during_event = Interruption::default();
    let during_health_check: HealthCheckHook = Arc::new(Mutex::new(Arc::new(|| {})));
    let manager = Arc::new(InstanceManager::new(ManagerParts {
        registry,
        host: host.clone(),
        drivers: mock_drivers(health.clone(), recognises.clone(), during_health_check.clone()),
        clock: clock.clone(),
        events: phase_recorder(events.clone(), during_event.clone()),
        data_dir: data.path().to_path_buf(),
    }));
    Bench { manager, configs, data, host, clock, health, recognises, events, during_event, during_health_check }
}

fn registry_of(persistence: Box<dyn Persistence>, configs: &[ServerInstanceConfig]) -> InstanceRegistry {
    let mut registry = InstanceRegistry::new(persistence);
    configs.iter().for_each(|config| {
        registry.add_instance(config.clone());
    });
    registry
}

fn bench(configs: &[ServerInstanceConfig]) -> Bench {
    bench_with(Box::new(InMemoryPersistence::default()), configs)
}

fn one_server() -> (Bench, Uuid) {
    let config = instance("Work", ServerType::MlxLm, PORT);
    (bench(std::slice::from_ref(&config)), config.id)
}

fn phase_in(manager: &InstanceManager, id: Uuid) -> InstancePhase {
    manager.snapshot().into_iter().find(|s| s.id == id).unwrap().phase
}

fn error_kind_in(manager: &InstanceManager, id: Uuid) -> InstanceErrorKind {
    match phase_in(manager, id) {
        InstancePhase::Error(e) => e.kind,
        other => panic!("expected an error, got {other:?}"),
    }
}

impl Bench {
    fn phase(&self, id: Uuid) -> InstancePhase {
        phase_in(&self.manager, id)
    }

    fn error_kind(&self, id: Uuid) -> InstanceErrorKind {
        error_kind_in(&self.manager, id)
    }

    fn another_manager(&self) -> Arc<InstanceManager> {
        self.another_manager_with(&self.configs)
    }

    fn another_manager_with(&self, configs: &[ServerInstanceConfig]) -> Arc<InstanceManager> {
        self.another_manager_over(Box::new(InMemoryPersistence::default()), configs)
    }

    fn another_manager_over(
        &self,
        persistence: Box<dyn Persistence>,
        configs: &[ServerInstanceConfig],
    ) -> Arc<InstanceManager> {
        Arc::new(InstanceManager::new(ManagerParts {
            registry: registry_of(persistence, configs),
            host: self.host.clone(),
            drivers: mock_drivers(self.health.clone(), self.recognises.clone(), self.during_health_check.clone()),
            clock: self.clock.clone(),
            events: Arc::new(|_| {}),
            data_dir: self.data.path().to_path_buf(),
        }))
    }

    fn note_file(&self, id: Uuid) -> PathBuf {
        self.data.path().join(NOTE_FOLDER).join(format!("{id}.json"))
    }

    fn during_next_event(&self, action: impl FnOnce() + Send + 'static) {
        *self.during_event.lock().unwrap() = Some(Box::new(action));
    }

    fn hold_port(&self, port: u16) -> HeldPorts {
        HeldPorts::wait_for(&self.data.path().join(LOCK_FOLDER), vec![port]).unwrap()
    }

    fn signalled_nothing(&self) -> bool {
        self.host.stopped().is_empty() && self.host.stopped_groups().is_empty()
    }

    fn become_healthy(&self, pid: u32) {
        self.host.listen(pid, PORT);
        *self.health.lock().unwrap() = HealthStatus::Healthy;
    }

    fn launch(&self, id: Uuid) -> u32 {
        match self.manager.start(id) {
            Ok(StartOutcome::Launched { pid, .. }) => pid,
            other => panic!("expected a launch, got {other:?}"),
        }
    }
}

#[test]
fn a_server_goes_from_starting_to_running_to_stopped() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Starting);

    b.become_healthy(pid);
    b.manager.refresh();
    let snapshot = b.manager.snapshot().remove(0);
    assert_eq!((snapshot.phase, snapshot.pid), (InstancePhase::Running, Some(pid)));

    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped_groups(), vec![pid]);
    assert_eq!(
        *b.events.lock().unwrap(),
        vec![InstancePhase::Starting, InstancePhase::Running, InstancePhase::Stopping, InstancePhase::Stopped]
    );
}

#[test]
fn the_server_is_spawned_with_the_drivers_plan_and_the_instances_log_file() {
    let (b, id) = one_server();
    b.launch(id);
    let spec = b.host.spawned().remove(0);
    assert_eq!(spec.program, "mlx_lm.server");
    assert_eq!(spec.arguments, vec!["--port", "8080"]);
    assert_eq!(spec.log_file, b.data.path().join(format!("logs/{id}.log")));
}

#[test]
fn a_second_manager_finds_and_stops_a_server_it_did_not_start() {
    let (b, id) = one_server();
    let pid = b.host.add_process("mlx_lm.server");
    b.host.listen(pid, PORT);
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Running);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped(), vec![pid]);
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn starting_a_server_that_is_starting_or_running_launches_nothing_more() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyStarting));
    b.become_healthy(pid);
    b.manager.refresh();
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    assert_eq!(b.host.spawned().len(), 1);
}

#[test]
fn starting_a_server_that_already_answers_reports_it_as_running() {
    let (b, id) = one_server();
    let pid = b.host.add_process("mlx_lm.server");
    b.become_healthy(pid);
    assert_eq!(b.manager.start(id), Ok(StartOutcome::AlreadyRunning { pid: Some(pid) }));
    assert!(b.host.spawned().is_empty());
}

#[test]
fn starting_on_a_port_held_by_an_unrelated_process_fails() {
    let (b, id) = one_server();
    let pid = b.host.add_process("python3 -m http.server");
    b.host.listen(pid, PORT);
    *b.recognises.lock().unwrap() = false;
    assert_eq!(b.manager.start(id), Err("port 8080 is in use by another process".into()));
    assert_eq!(b.error_kind(id), InstanceErrorKind::PortConflict { port: PORT });
    assert!(b.host.spawned().is_empty());
}

#[test]
fn stopping_an_instance_that_is_not_running_succeeds_and_signals_nothing() {
    let (b, id) = one_server();
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn a_server_whose_process_is_not_recognised_shows_as_running_and_is_not_signalled() {
    let (b, id) = one_server();
    let pid = b.host.add_process("something else");
    b.become_healthy(pid);
    *b.recognises.lock().unwrap() = false;
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Running);
    let message = b.manager.stop(id).unwrap_err();
    assert!(message.contains("it wasn't stopped"), "{message}");
    assert!(b.signalled_nothing());
    assert_eq!(b.error_kind(id), InstanceErrorKind::StopFailed);
}

#[test]
fn a_server_that_survives_stop_is_reported_and_stays_an_error_on_refresh() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.become_healthy(pid);
    b.host.make_unstoppable();
    assert!(b.manager.stop(id).is_err());
    b.manager.refresh();
    assert_eq!(b.error_kind(id), InstanceErrorKind::StopFailed);
    assert!(b.note_file(id).exists());
}

#[test]
fn a_missing_executable_fails_the_start_with_the_folders_searched() {
    let (b, id) = one_server();
    let missing = ExecutableNotFound { command: "mlx_lm.server".into(), searched: vec!["/bin".into()] };
    b.host.fail_next_spawn(SpawnError::NotFound(missing.clone()));
    assert_eq!(b.manager.start(id), Err(missing.message()));
    assert_eq!(b.error_kind(id), InstanceErrorKind::ExecutableNotFound);
}

#[test]
fn a_launched_server_that_exits_while_loading_shows_as_failed() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.exit(pid);
    b.manager.refresh();
    assert_eq!(b.error_kind(id), InstanceErrorKind::LaunchFailed);
}

#[test]
fn a_launched_server_that_never_answers_times_out_by_the_managers_clock() {
    let (b, id) = one_server();
    b.launch(id);
    b.clock.advance(PAST_THE_STARTUP_TIMEOUT);
    b.manager.refresh();
    assert_eq!(b.error_kind(id), InstanceErrorKind::HealthCheckFailed);
}

#[test]
fn a_running_server_that_disappears_shows_as_unreachable() {
    let (b, id) = one_server();
    let pid = b.host.add_process("mlx_lm.server");
    b.host.listen(pid, PORT);
    b.manager.refresh();
    b.host.exit(pid);
    b.manager.refresh();
    assert_eq!(b.error_kind(id), InstanceErrorKind::HealthCheckFailed);
}

#[test]
fn an_external_server_is_shown_by_health_alone_and_never_signalled() {
    let config = instance("LM Studio", ServerType::External, PORT);
    let b = bench(std::slice::from_ref(&config));
    *b.recognises.lock().unwrap() = false;
    let pid = b.host.add_process("lm-studio");
    b.become_healthy(pid);
    b.manager.refresh();
    assert_eq!(b.phase(config.id), InstancePhase::Running);
    assert!(b.manager.stop(config.id).is_err());
    assert!(b.signalled_nothing());
}

#[test]
fn a_server_without_a_note_on_a_shared_port_is_refused_by_name_and_marks_neither_instance() {
    let (work, personal) = (instance("Work", ServerType::MlxLm, PORT), instance("Personal", ServerType::MlxLm, PORT));
    let b = bench(&[work.clone(), personal.clone()]);
    let pid = b.host.add_process("mlx_lm.server");
    b.host.listen(pid, PORT);
    for id in [work.id, personal.id] {
        let message = b.manager.start(id).unwrap_err();
        assert!(message.contains("\"Work\" and \"Personal\""), "{message}");
        assert!(b.manager.stop(id).is_err());
    }
    b.manager.refresh();
    assert_eq!(b.error_kind(work.id), InstanceErrorKind::PortConflict { port: PORT });
    b.host.exit(pid);
    b.manager.refresh();
    assert_eq!(b.phase(personal.id), InstancePhase::Stopped);
    assert!(b.host.spawned().is_empty() && b.signalled_nothing());
}

#[test]
fn a_read_only_manager_leaves_the_state_file_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(STATE_FILE_NAME);
    let config = instance("Work", ServerType::MlxLm, PORT);
    FilePersistence::new(path.clone()).save_instances(std::slice::from_ref(&config)).unwrap();
    let before = std::fs::read(&path).unwrap();

    let b = bench_with(Box::new(ReadOnlyPersistence::new(path.clone())), std::slice::from_ref(&config));
    let pid = b.launch(config.id);
    b.become_healthy(pid);
    b.manager.refresh();
    assert_eq!(b.phase(config.id), InstancePhase::Running);
    b.manager.stop(config.id).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn the_next_refresh_is_soon_while_starting_and_slower_with_no_window_visible() {
    let (b, id) = one_server();
    assert_eq!(b.manager.next_refresh_wait(true), Duration::from_secs(5));
    assert_eq!(b.manager.next_refresh_wait(false), Duration::from_secs(60));
    b.launch(id);
    assert_eq!(b.manager.next_refresh_wait(false), Duration::from_millis(500));
}

#[test]
fn port_edits_and_removal_are_refused_until_they_are_built() {
    let (b, id) = one_server();
    assert!(b.manager.change_endpoint(id, "127.0.0.1", 9000).is_err());
    assert!(b.manager.remove(id).is_err());
}

#[test]
fn stopping_a_found_server_that_leaves_the_port_in_use_is_not_reported_as_success() {
    let (b, id) = one_server();
    let server = b.host.add_process("mlx_lm.server");
    b.host.listen(server, PORT);
    let (host, other) = (b.host.clone(), b.host.add_process("something else"));
    b.host.during_next_stop(move || host.listen(other, PORT));
    assert!(b.manager.stop(id).unwrap_err().contains("still in use"));
    assert_eq!(b.error_kind(id), InstanceErrorKind::StopFailed);
}

#[test]
fn stopping_a_noted_server_succeeds_even_if_another_process_holds_the_port() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    let other = b.host.add_process("something else");
    b.host.listen(other, PORT);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped_groups(), vec![pid]);
    assert!(b.host.alive(other));
    assert!(!b.note_file(id).exists());
}

#[test]
fn a_launched_process_that_already_exited_is_not_signalled() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    b.host.exit(pid);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::NotRunning));
    assert!(b.signalled_nothing());
}

#[test]
fn a_stop_during_a_start_waits_for_it_and_then_stops_the_new_server() {
    let (b, id) = one_server();
    let (manager, stopping) = (b.another_manager(), Arc::new(Mutex::new(None)));
    let handle = stopping.clone();
    b.host.during_next_spawn(move || *handle.lock().unwrap() = Some(std::thread::spawn(move || manager.stop(id))));
    let pid = b.launch(id);
    let stop = stopping.lock().unwrap().take().unwrap();
    assert_eq!(stop.join().unwrap(), Ok(StopOutcome::Stopped));
    assert_eq!(b.host.stopped_groups(), vec![pid]);
    b.manager.refresh();
    assert_eq!(b.phase(id), InstancePhase::Stopped);
}

#[test]
fn a_second_stop_while_one_is_under_way_is_refused() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    let manager = b.manager.clone();
    let second = Arc::new(Mutex::new(None));
    let seen = second.clone();
    b.host.during_next_stop(move || *seen.lock().unwrap() = Some(manager.stop(id)));
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert!(matches!(&*second.lock().unwrap(), Some(Err(message)) if message.contains("already being stopped")));
    assert_eq!(b.host.stopped_groups(), vec![pid]);
}

#[test]
fn stopping_a_server_this_manager_launched_also_ends_its_helper_processes() {
    let (b, id) = one_server();
    let pid = b.launch(id);
    let helper = b.host.add_child(pid, "ollama runner");
    b.become_healthy(pid);
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert!(!b.host.alive(helper));
    assert_eq!((b.host.stopped_groups(), b.host.stopped()), (vec![pid], vec![]));
}

#[test]
fn stopping_a_server_found_only_by_its_port_leaves_the_rest_of_its_group_alone() {
    let (b, id) = one_server();
    let terminal_job = b.host.add_process("make serve");
    let server = b.host.add_child(terminal_job, "mlx_lm.server");
    b.become_healthy(server);
    b.manager.refresh();
    assert_eq!(b.manager.stop(id), Ok(StopOutcome::Stopped));
    assert!(b.host.alive(terminal_job));
    assert_eq!((b.host.stopped_groups(), b.host.stopped()), (vec![], vec![server]));
}
