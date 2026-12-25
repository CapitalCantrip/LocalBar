mod clock;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::driver::{HealthStatus, LaunchPlan, ServerDriver};
use crate::host::{ProcessHost, SpawnError, SpawnSpec};
use crate::lifecycle::{self, LifecycleEvent, Listener, PollContext, StartProbe, StopKill};
use crate::registry::InstanceRegistry;
use crate::types::{InstanceErrorKind, InstancePhase, ServerInstanceConfig, ServerType};

pub use clock::{Clock, SystemClock};

const LOG_FOLDER: &str = "logs";
const LOG_EXTENSION: &str = "log";
const WAIT_WHILE_STARTING: Duration = Duration::from_millis(500);
const WAIT_WITH_WINDOW_VISIBLE: Duration = Duration::from_secs(5);
const WAIT_IN_BACKGROUND: Duration = Duration::from_secs(60);
const NOT_BUILT: &str = "this isn't available through the manager yet";

pub type DriverFactory = Arc<dyn Fn(&InstanceRegistry, &ServerInstanceConfig) -> Box<dyn ServerDriver> + Send + Sync>;
pub type EventSink = Arc<dyn Fn(&LifecycleEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Launched { pid: u32, log_file: PathBuf },
    AlreadyStarting,
    AlreadyRunning { pid: Option<u32> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    NotRunning,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstanceSnapshot {
    pub id: Uuid,
    pub name: String,
    pub server_type: ServerType,
    pub host: String,
    pub port: u16,
    pub phase: InstancePhase,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
struct Launched {
    pid: u32,
    at: Instant,
}

struct State {
    registry: InstanceRegistry,
    launched: HashMap<Uuid, Launched>,
}

struct Subject {
    config: ServerInstanceConfig,
    driver: Box<dyn ServerDriver>,
    shared_port: Option<String>,
    launched: Option<Launched>,
}

#[derive(Debug, Clone, Copy)]
enum StopTarget {
    LaunchedGroup(u32),
    FoundListener(u32),
}

struct Observation {
    healthy: bool,
    recognised: Option<u32>,
    process_alive: bool,
}

pub struct ManagerParts {
    pub registry: InstanceRegistry,
    pub host: Arc<dyn ProcessHost>,
    pub drivers: DriverFactory,
    pub clock: Arc<dyn Clock>,
    pub events: EventSink,
    pub data_dir: PathBuf,
}

pub struct InstanceManager {
    state: Mutex<State>,
    host: Arc<dyn ProcessHost>,
    drivers: DriverFactory,
    clock: Arc<dyn Clock>,
    events: EventSink,
    log_folder: PathBuf,
}

pub fn log_file(data_dir: &Path, id: Uuid) -> PathBuf {
    log_file_in(&data_dir.join(LOG_FOLDER), id)
}

fn log_file_in(folder: &Path, id: Uuid) -> PathBuf {
    folder.join(id.to_string()).with_extension(LOG_EXTENSION)
}

impl InstanceManager {
    pub fn new(parts: ManagerParts) -> Self {
        Self {
            state: Mutex::new(State { registry: parts.registry, launched: HashMap::new() }),
            host: parts.host,
            drivers: parts.drivers,
            clock: parts.clock,
            events: parts.events,
            log_folder: parts.data_dir.join(LOG_FOLDER),
        }
    }

    pub fn snapshot(&self) -> Vec<InstanceSnapshot> {
        let state = self.lock();
        state.registry.all_configs().map(|config| snapshot_of(&state, config)).collect()
    }

    pub fn start(&self, id: Uuid) -> Result<StartOutcome, String> {
        let subject = self.subject(id)?;
        if let Some(refusal) = subject.shared_port {
            return Err(refusal);
        }
        let begun = lifecycle::begin_start(&mut self.lock().registry, id);
        let Some(events) = begun else { return self.already_under_way(id) };
        self.emit(events);

        let probe = self.probe_start(&subject);
        let (plan, events) = lifecycle::finish_start(&mut self.lock().registry, id, &*subject.driver, &probe);
        self.emit(events);
        match plan {
            Some(plan) => self.launch(id, plan),
            None => self.already_under_way(id),
        }
    }

    pub fn stop(&self, id: Uuid) -> Result<StopOutcome, String> {
        let subject = self.subject(id)?;
        if let Some(refusal) = subject.shared_port {
            return Err(refusal);
        }
        let grace = self.begin_stop(id, &*subject.driver)?;
        let target = self.stop_target(&subject);
        let killed = target.map_or(Ok(()), |target| self.end(target, grace));
        let result = killed.and_then(|()| self.check_stopped(&subject.config, target));
        let events = {
            let mut state = self.lock();
            if result.is_ok() {
                state.launched.remove(&id);
            }
            lifecycle::finish_stop(&mut state.registry, id, &result)
        };
        self.emit(events);
        result.map(|()| if target.is_some() { StopOutcome::Stopped } else { StopOutcome::NotRunning })
    }

    pub fn refresh(&self) {
        let ids: Vec<Uuid> = self.lock().registry.all_configs().map(|c| c.id).collect();
        for id in ids {
            let Ok(subject) = self.subject(id) else { continue };
            let seen = self.observe(&subject);
            let events = self.apply(&subject, &seen);
            self.emit(events);
        }
    }

    pub fn next_refresh_wait(&self, window_visible: bool) -> Duration {
        let state = self.lock();
        let starting = state
            .registry
            .all_configs()
            .any(|c| state.registry.get_phase(c.id) == Some(&InstancePhase::Starting));
        match (starting, window_visible) {
            (true, _) => WAIT_WHILE_STARTING,
            (false, true) => WAIT_WITH_WINDOW_VISIBLE,
            (false, false) => WAIT_IN_BACKGROUND,
        }
    }

    pub fn change_endpoint(&self, _id: Uuid, _host: &str, _port: u16) -> Result<(), String> {
        Err(NOT_BUILT.to_string())
    }

    pub fn remove(&self, _id: Uuid) -> Result<(), String> {
        Err(NOT_BUILT.to_string())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn emit(&self, events: Vec<LifecycleEvent>) {
        events.iter().for_each(|event| (self.events)(event));
    }

    fn subject(&self, id: Uuid) -> Result<Subject, String> {
        let state = self.lock();
        let config = state.registry.get_config(id).cloned().ok_or_else(|| format!("no instance with id {id}"))?;
        let driver = (self.drivers)(&state.registry, &config);
        let shared_port = shared_port_refusal(&state.registry, &config);
        Ok(Subject { driver, shared_port, launched: state.launched.get(&id).copied(), config })
    }

    fn already_under_way(&self, id: Uuid) -> Result<StartOutcome, String> {
        let state = self.lock();
        match state.registry.get_phase(id) {
            Some(InstancePhase::Running) => Ok(StartOutcome::AlreadyRunning { pid: known_pid(&state, id) }),
            Some(InstancePhase::Starting) => Ok(StartOutcome::AlreadyStarting),
            Some(InstancePhase::Error(e)) => Err(e.message.clone()),
            _ => Err("the instance is being stopped or switched, so it wasn't started".to_string()),
        }
    }

    fn probe_start(&self, subject: &Subject) -> StartProbe {
        let config = &subject.config;
        let health = subject.driver.health_check(config);
        let port_open = health == HealthStatus::Healthy || self.host.port_is_open(&config.host, config.port);
        let listener = if port_open { self.listener(config.port) } else { None };
        StartProbe { health, port_open, listener }
    }

    fn listener(&self, port: u16) -> Option<Listener> {
        let pid = self.host.listener_on(port)?;
        Some(Listener { pid, command_line: self.host.args(pid).unwrap_or_default() })
    }

    fn launch(&self, id: Uuid, plan: LaunchPlan) -> Result<StartOutcome, String> {
        let log_file = log_file_in(&self.log_folder, id);
        let spec = SpawnSpec {
            program: plan.executable,
            arguments: plan.arguments,
            environment: plan.environment,
            working_directory: plan.working_directory,
            log_file: log_file.clone(),
        };
        let pid = self.host.spawn_detached(&spec).map_err(|e| self.launch_failed(id, &e))?;
        if self.record_launch(id, pid) {
            return Ok(StartOutcome::Launched { pid, log_file });
        }
        self.host.stop_group(pid, Duration::ZERO)?;
        Err("the instance was stopped while it was starting".to_string())
    }

    fn launch_failed(&self, id: Uuid, error: &SpawnError) -> String {
        let kind = match error {
            SpawnError::NotFound(_) => InstanceErrorKind::ExecutableNotFound,
            SpawnError::Failed(_) => InstanceErrorKind::LaunchFailed,
        };
        let message = error.message();
        let events = lifecycle::fail_start(&mut self.lock().registry, id, kind, &message);
        self.emit(events);
        message
    }

    fn record_launch(&self, id: Uuid, pid: u32) -> bool {
        let mut state = self.lock();
        let still_starting = state.registry.get_phase(id) == Some(&InstancePhase::Starting);
        if still_starting {
            state.launched.insert(id, Launched { pid, at: self.clock.now() });
        }
        still_starting
    }

    fn begin_stop(&self, id: Uuid, driver: &dyn ServerDriver) -> Result<Duration, String> {
        let (plan, events) = {
            let mut state = self.lock();
            if state.registry.get_phase(id) == Some(&InstancePhase::Stopping) {
                return Err("the instance is already being stopped".to_string());
            }
            lifecycle::stop(&mut state.registry, id, driver)
        };
        self.emit(events);
        Ok(Duration::from_secs_f64(plan.grace_secs.max(0.0)))
    }

    fn stop_target(&self, subject: &Subject) -> Option<StopTarget> {
        let launched = subject.launched.map(|l| l.pid).filter(|pid| self.host.alive(*pid));
        launched
            .map(StopTarget::LaunchedGroup)
            .or_else(|| self.recognised_listener(subject).map(StopTarget::FoundListener))
    }

    fn end(&self, target: StopTarget, grace: Duration) -> Result<(), String> {
        match target {
            StopTarget::LaunchedGroup(group) => self.host.stop_group(group, grace),
            StopTarget::FoundListener(pid) => self.host.stop(pid, grace),
        }
    }

    fn recognised_listener(&self, subject: &Subject) -> Option<u32> {
        lifecycle::recognised_pid(&*subject.driver, self.listener(subject.config.port).as_ref())
    }

    fn check_stopped(&self, config: &ServerInstanceConfig, target: Option<StopTarget>) -> Result<(), String> {
        let open = self.host.port_is_open(&config.host, config.port);
        match (target, open) {
            (Some(_), true) => Err(format!("The server was stopped, but port {} is still in use.", config.port)),
            (Some(_), false) => Ok(()),
            (None, open) => lifecycle::stop_outcome(StopKill::Nothing, config.port, open),
        }
    }

    fn observe(&self, subject: &Subject) -> Observation {
        Observation {
            healthy: subject.driver.health_check(&subject.config) == HealthStatus::Healthy,
            recognised: self.recognised_listener(subject),
            process_alive: subject.launched.is_some_and(|l| self.host.alive(l.pid)),
        }
    }

    fn apply(&self, subject: &Subject, seen: &Observation) -> Vec<LifecycleEvent> {
        let id = subject.config.id;
        let mut state = self.lock();
        if let Some(message) = &subject.shared_port {
            let occupied = seen.healthy || seen.recognised.is_some();
            return lifecycle::observe_shared_port(&mut state.registry, id, occupied, subject.config.port, message);
        }
        let starting = state.registry.get_phase(id) == Some(&InstancePhase::Starting);
        match (starting, subject.launched) {
            (true, Some(launched)) => {
                let elapsed = self.clock.now().saturating_duration_since(launched.at);
                let (_, events) = lifecycle::poll_once(
                    &mut state.registry, id, &*subject.driver, seen.healthy, seen.process_alive, elapsed, PollContext::Startup,
                );
                events
            }
            _ => lifecycle::observe_port(&mut state.registry, id, seen.healthy, seen.recognised),
        }
    }
}

fn known_pid(state: &State, id: Uuid) -> Option<u32> {
    let launched = state.launched.get(&id).map(|l| l.pid);
    state.registry.get_adopted_pid(id).or(launched)
}

fn snapshot_of(state: &State, config: &ServerInstanceConfig) -> InstanceSnapshot {
    let phase = state.registry.get_phase(config.id).cloned().unwrap_or(InstancePhase::Stopped);
    let pid = if phase.is_active() { known_pid(state, config.id) } else { None };
    InstanceSnapshot {
        id: config.id,
        name: config.name.clone(),
        server_type: config.server_type,
        host: config.host.clone(),
        port: config.port,
        phase,
        pid,
    }
}

fn shared_port_refusal(registry: &InstanceRegistry, config: &ServerInstanceConfig) -> Option<String> {
    if config.server_type == ServerType::External {
        return None;
    }
    let names: Vec<String> = registry
        .all_configs()
        .filter(|c| c.port == config.port && c.server_type == config.server_type)
        .map(|c| format!("\"{}\"", c.name))
        .collect();
    (names.len() > 1).then(|| {
        format!("Port {} is used by {}, and LocalBar can't tell them apart yet. Give each instance its own port.", config.port, names.join(" and "))
    })
}
