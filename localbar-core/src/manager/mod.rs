mod clock;
mod launch_note;
mod port_lock;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::driver::{HealthStatus, LaunchPlan, ServerDriver};
use crate::host::{ProcessHost, SpawnError, SpawnSpec};
use crate::lifecycle::{self, LifecycleEvent, Listener, NotedServer, StartProbe, StopKill};
use crate::registry::InstanceRegistry;
use crate::types::{InstanceErrorKind, InstancePhase, ServerInstanceConfig, ServerType};

use launch_note::{LaunchNote, LaunchNotes, NotedProcess};
use port_lock::HeldPorts;

pub use clock::{Clock, SystemClock};

const LOG_FOLDER: &str = "logs";
const LOG_EXTENSION: &str = "log";
const NOTE_FOLDER: &str = "launch-notes";
const LOCK_FOLDER: &str = "port-locks";
const REFRESH_ATTEMPTS: usize = 3;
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Activity {
    turns_taken: u64,
    under_way: u32,
}

struct State {
    registry: InstanceRegistry,
    launched: HashMap<Uuid, u32>,
    activity: HashMap<Uuid, Activity>,
}

struct Turn<'a> {
    state: &'a Mutex<State>,
    id: Uuid,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.activity.entry(self.id).or_default().under_way -= 1;
        }
    }
}

struct Subject {
    config: ServerInstanceConfig,
    driver: Box<dyn ServerDriver>,
    shared_port: Option<String>,
    note: Option<LaunchNote>,
    activity: Activity,
}

#[derive(Debug, Clone, Copy)]
enum StopTarget {
    NotedGroup(u32),
    FoundListener(u32),
    NoServerFound,
    AnotherInstancesServer,
}

enum Observation {
    Noted(NotedServer),
    Exited,
    HeldByAnother,
    Port { healthy: bool, recognised: Option<u32> },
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
    lock_folder: PathBuf,
    notes: LaunchNotes,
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
            state: Mutex::new(State { registry: parts.registry, launched: HashMap::new(), activity: HashMap::new() }),
            host: parts.host,
            drivers: parts.drivers,
            clock: parts.clock,
            events: parts.events,
            log_folder: parts.data_dir.join(LOG_FOLDER),
            lock_folder: parts.data_dir.join(LOCK_FOLDER),
            notes: LaunchNotes::new(parts.data_dir.join(NOTE_FOLDER)),
        }
    }

    pub fn snapshot(&self) -> Vec<InstanceSnapshot> {
        let state = self.lock();
        state.registry.all_configs().map(|config| snapshot_of(&state, config)).collect()
    }

    pub fn start(&self, id: Uuid) -> Result<StartOutcome, String> {
        let held = self.hold_ports(id)?;
        let _turn = self.take_turn(id);
        let subject = self.subject(id)?;
        match self.live_server(&subject)? {
            Some(server) => Ok(self.join(&subject, server)),
            None => self.start_afresh(&subject, &held),
        }
    }

    pub fn stop(&self, id: Uuid) -> Result<StopOutcome, String> {
        self.refuse_a_second_stop(id)?;
        let held = self.hold_ports(id)?;
        let _turn = self.take_turn(id);
        let subject = self.subject(id)?;
        let target = self.stop_target(&subject, &held)?;
        let grace = self.begin_stop(id, &*subject.driver);
        let result = self.end(&subject.config, target, grace, &held);
        let events = {
            let mut state = self.lock();
            if result.is_ok() {
                state.launched.remove(&id);
                state.registry.consume_start_time(id);
            }
            lifecycle::finish_stop(&mut state.registry, id, &result)
        };
        self.emit(events);
        result
    }

    pub fn refresh(&self) {
        let ids: Vec<Uuid> = self.lock().registry.all_configs().map(|c| c.id).collect();
        ids.into_iter().for_each(|id| self.refresh_instance(id));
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

    fn config(&self, id: Uuid) -> Result<ServerInstanceConfig, String> {
        self.lock().registry.get_config(id).cloned().ok_or_else(|| format!("no instance with id {id}"))
    }

    fn subject(&self, id: Uuid) -> Result<Subject, String> {
        let activity = self.lock().activity.get(&id).copied().unwrap_or_default();
        let note = self.notes.read(id);
        let state = self.lock();
        let config = state.registry.get_config(id).cloned().ok_or_else(|| format!("no instance with id {id}"))?;
        let driver = (self.drivers)(&state.registry, &config);
        let shared_port = shared_port_refusal(&state.registry, &config);
        Ok(Subject { driver, shared_port, note, activity, config })
    }

    fn ports_in_play(&self, id: Uuid) -> Result<Vec<u16>, String> {
        let config = self.config(id)?;
        if config.server_type == ServerType::External {
            return Ok(vec![]);
        }
        let noted = self.notes.read(id).map(|note| note.port);
        Ok(noted.into_iter().chain([config.port]).collect())
    }

    fn hold_ports(&self, id: Uuid) -> Result<HeldPorts, String> {
        loop {
            let held = HeldPorts::wait_for(&self.lock_folder, self.ports_in_play(id)?)?;
            if self.ports_in_play(id)?.into_iter().all(|port| held.cover(port)) {
                return Ok(held);
            }
        }
    }

    fn take_turn(&self, id: Uuid) -> Turn<'_> {
        let mut state = self.lock();
        let activity = state.activity.entry(id).or_default();
        activity.turns_taken += 1;
        activity.under_way += 1;
        Turn { state: &self.state, id }
    }

    fn live_server(&self, subject: &Subject) -> Result<Option<NotedServer>, String> {
        Ok(self.live_note(subject)?.map(|(note, pid)| self.look_at(subject, note, pid)))
    }

    fn live_note<'a>(&self, subject: &'a Subject) -> Result<Option<(&'a LaunchNote, u32)>, String> {
        let Some(note) = &subject.note else { return Ok(None) };
        match note.check(&*self.host, &*subject.driver)? {
            NotedProcess::Live { pid } => Ok(Some((note, pid))),
            NotedProcess::Exited | NotedProcess::BeforeReboot => Ok(None),
        }
    }

    fn look_at(&self, subject: &Subject, note: &LaunchNote, pid: u32) -> NotedServer {
        let config = ServerInstanceConfig { port: note.port, ..subject.config.clone() };
        let answers = subject.driver.health_check(&config) == HealthStatus::Healthy;
        let listener = if answers { self.host.listener_on(note.port) } else { None };
        let ours = listener.filter(|listener| self.host.process_group(*listener) == Ok(note.pid));
        NotedServer { pid: ours.unwrap_or(pid), healthy: ours.is_some(), since_launch: self.since(note.launched_at) }
    }

    fn since(&self, launched_at: SystemTime) -> Duration {
        self.clock.now().duration_since(launched_at).unwrap_or_default()
    }

    fn other_holder(&self, subject: &Subject) -> Result<Option<String>, String> {
        if subject.config.server_type == ServerType::External {
            return Ok(None);
        }
        for (config, driver) in self.other_instances(subject.config.id) {
            let Some(note) = self.notes.read(config.id).filter(|note| note.port == subject.config.port) else { continue };
            if matches!(note.check(&*self.host, &*driver)?, NotedProcess::Live { .. }) {
                return Ok(Some(config.name));
            }
        }
        Ok(None)
    }

    fn other_instances(&self, id: Uuid) -> Vec<(ServerInstanceConfig, Box<dyn ServerDriver>)> {
        let state = self.lock();
        let others = state.registry.all_configs().filter(|c| c.id != id && c.server_type != ServerType::External);
        others.map(|config| (config.clone(), (self.drivers)(&state.registry, config))).collect()
    }

    fn join(&self, subject: &Subject, server: NotedServer) -> StartOutcome {
        let id = subject.config.id;
        let events = {
            let mut state = self.lock();
            lifecycle::forget_failed_stop(&mut state.registry, id);
            lifecycle::observe_noted_server(&mut state.registry, id, &*subject.driver, server)
        };
        self.emit(events);
        if server.healthy {
            return StartOutcome::AlreadyRunning { pid: Some(server.pid) };
        }
        StartOutcome::AlreadyStarting
    }

    fn start_afresh(&self, subject: &Subject, held: &HeldPorts) -> Result<StartOutcome, String> {
        let id = subject.config.id;
        let begun = {
            let mut state = self.lock();
            lifecycle::forget_lost_server(&mut state.registry, id);
            lifecycle::begin_start(&mut state.registry, id)
        };
        let Some(events) = begun else { return self.already_under_way(id) };
        self.emit(events);
        self.notes.delete(id, held).map_err(|e| self.start_failed(id, InstanceErrorKind::LaunchFailed, e))?;

        let probe = self.probe_unclaimed_port(subject)?;
        let (plan, events) = lifecycle::finish_start(&mut self.lock().registry, id, &*subject.driver, &probe);
        self.emit(events);
        match plan {
            Some(plan) => self.launch(&subject.config, plan, held),
            None => self.already_under_way(id),
        }
    }

    fn probe_unclaimed_port(&self, subject: &Subject) -> Result<StartProbe, String> {
        let ServerInstanceConfig { id, port, .. } = subject.config;
        let conflict = |message| self.start_failed(id, InstanceErrorKind::PortConflict { port }, message);
        let holder = self.other_holder(subject).map_err(|e| self.start_failed(id, InstanceErrorKind::LaunchFailed, e))?;
        if let Some(name) = holder {
            return Err(conflict(format!("port {port} is in use by \"{name}\"")));
        }
        let probe = self.probe_start(subject);
        let recognised = lifecycle::recognised_pid(&*subject.driver, probe.listener.as_ref());
        match &subject.shared_port {
            Some(refusal) if probe.health == HealthStatus::Healthy || recognised.is_some() => Err(conflict(refusal.clone())),
            _ => Ok(probe),
        }
    }

    fn already_under_way(&self, id: Uuid) -> Result<StartOutcome, String> {
        let state = self.lock();
        match state.registry.get_phase(id) {
            Some(InstancePhase::Running) => Ok(StartOutcome::AlreadyRunning { pid: state.registry.get_adopted_pid(id) }),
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

    fn launch(&self, config: &ServerInstanceConfig, plan: LaunchPlan, held: &HeldPorts) -> Result<StartOutcome, String> {
        let id = config.id;
        let fail = |message| self.start_failed(id, InstanceErrorKind::LaunchFailed, message);
        let log_file = log_file_in(&self.log_folder, id);
        let boot_id = self.host.boot_id().map_err(fail)?;
        let launched_at = self.clock.now();
        let pid = self.host.spawn_detached(&spawn_spec(plan, &log_file)).map_err(|e| self.spawn_failed(id, &e))?;
        let noted = self.host.start_time(pid).and_then(|process_start_time| {
            let note = LaunchNote { instance_id: id, port: config.port, pid, process_start_time, boot_id, launched_at };
            self.notes.write_new(&note, held)
        });
        noted.map_err(|reason| fail(self.abandon(pid, &reason, &log_file)))?;
        let mut state = self.lock();
        state.launched.insert(id, pid);
        state.registry.set_adopted_pid(id, pid);
        Ok(StartOutcome::Launched { pid, log_file })
    }

    fn abandon(&self, pid: u32, reason: &str, log_file: &Path) -> String {
        let log = log_file.display();
        match self.host.stop_group(pid, Duration::ZERO) {
            Ok(()) => format!("the new server couldn't be tracked, so it was stopped: {reason}. Log: {log}"),
            Err(e) => format!("the new server couldn't be tracked ({reason}) and may still be running: {e}. Log: {log}"),
        }
    }

    fn spawn_failed(&self, id: Uuid, error: &SpawnError) -> String {
        let kind = match error {
            SpawnError::NotFound(_) => InstanceErrorKind::ExecutableNotFound,
            SpawnError::Failed(_) => InstanceErrorKind::LaunchFailed,
        };
        self.start_failed(id, kind, error.message())
    }

    fn start_failed(&self, id: Uuid, kind: InstanceErrorKind, message: String) -> String {
        let events = lifecycle::fail_start(&mut self.lock().registry, id, kind, &message);
        self.emit(events);
        message
    }

    fn refuse_a_second_stop(&self, id: Uuid) -> Result<(), String> {
        if self.lock().registry.get_phase(id) == Some(&InstancePhase::Stopping) {
            return Err("the instance is already being stopped".to_string());
        }
        Ok(())
    }

    fn begin_stop(&self, id: Uuid, driver: &dyn ServerDriver) -> Duration {
        let (plan, events) = lifecycle::stop(&mut self.lock().registry, id, driver);
        self.emit(events);
        Duration::from_secs_f64(plan.grace_secs.max(0.0))
    }

    fn stop_target(&self, subject: &Subject, held: &HeldPorts) -> Result<StopTarget, String> {
        if let Some((note, _)) = self.live_note(subject)? {
            return Ok(StopTarget::NotedGroup(note.pid));
        }
        self.notes.delete(subject.config.id, held)?;
        if self.other_holder(subject)?.is_some() {
            return Ok(StopTarget::AnotherInstancesServer);
        }
        let recognised = self.recognised_listener(subject);
        match &subject.shared_port {
            Some(refusal) if recognised.is_some() || self.answers(subject) => Err(refusal.clone()),
            _ => Ok(recognised.map_or(StopTarget::NoServerFound, StopTarget::FoundListener)),
        }
    }

    fn end(
        &self,
        config: &ServerInstanceConfig,
        target: StopTarget,
        grace: Duration,
        held: &HeldPorts,
    ) -> Result<StopOutcome, String> {
        match target {
            StopTarget::NotedGroup(group) => {
                self.host.stop_group(group, grace)?;
                self.notes.delete(config.id, held)?;
                Ok(StopOutcome::Stopped)
            }
            StopTarget::FoundListener(pid) => {
                self.host.stop(pid, grace)?;
                self.require_free_port(config)?;
                Ok(StopOutcome::Stopped)
            }
            StopTarget::NoServerFound => {
                let open = self.host.port_is_open(&config.host, config.port);
                lifecycle::stop_outcome(StopKill::Nothing, config.port, open).map(|()| StopOutcome::NotRunning)
            }
            StopTarget::AnotherInstancesServer => Ok(StopOutcome::NotRunning),
        }
    }

    fn require_free_port(&self, config: &ServerInstanceConfig) -> Result<(), String> {
        if self.host.port_is_open(&config.host, config.port) {
            return Err(format!("The server was stopped, but port {} is still in use.", config.port));
        }
        Ok(())
    }

    fn recognised_listener(&self, subject: &Subject) -> Option<u32> {
        lifecycle::recognised_pid(&*subject.driver, self.listener(subject.config.port).as_ref())
    }

    fn answers(&self, subject: &Subject) -> bool {
        subject.driver.health_check(&subject.config) == HealthStatus::Healthy
    }

    fn refresh_instance(&self, id: Uuid) {
        self.reap(id);
        for _ in 0..REFRESH_ATTEMPTS {
            let Ok(subject) = self.subject(id) else { return };
            let Ok(seen) = self.observe(&subject) else { return };
            if self.notes.read(id) == subject.note {
                let events = self.apply(&subject, seen);
                return self.emit(events);
            }
        }
    }

    fn reap(&self, id: Uuid) {
        let launched = self.lock().launched.get(&id).copied();
        let Some(pid) = launched.filter(|pid| !self.host.alive(*pid)) else { return };
        let mut state = self.lock();
        if state.launched.get(&id) == Some(&pid) {
            state.launched.remove(&id);
        }
    }

    fn observe(&self, subject: &Subject) -> Result<Observation, String> {
        let noted = subject.note.as_ref().map(|note| note.check(&*self.host, &*subject.driver)).transpose()?;
        if let (Some(note), Some(NotedProcess::Live { pid })) = (&subject.note, noted) {
            return Ok(Observation::Noted(self.look_at(subject, note, pid)));
        }
        let held_by_another = self.other_holder(subject)?.is_some();
        let exited = noted == Some(NotedProcess::Exited);
        if held_by_another {
            return Ok(if exited { Observation::Exited } else { Observation::HeldByAnother });
        }
        let (healthy, recognised) = (self.answers(subject), self.recognised_listener(subject));
        if exited && !healthy && recognised.is_none() {
            return Ok(Observation::Exited);
        }
        Ok(Observation::Port { healthy, recognised })
    }

    fn apply(&self, subject: &Subject, seen: Observation) -> Vec<LifecycleEvent> {
        let id = subject.config.id;
        let mut state = self.lock();
        let now = state.activity.get(&id).copied().unwrap_or_default();
        if now != subject.activity || now.under_way > 0 {
            return vec![];
        }
        let registry = &mut state.registry;
        match seen {
            Observation::Noted(server) => lifecycle::observe_noted_server(registry, id, &*subject.driver, server),
            Observation::Exited => lifecycle::observe_exited_server(registry, id),
            Observation::HeldByAnother => lifecycle::observe_no_server(registry, id),
            Observation::Port { healthy, recognised } => observe_unnoted(registry, subject, healthy, recognised),
        }
    }
}

fn observe_unnoted(
    registry: &mut InstanceRegistry,
    subject: &Subject,
    healthy: bool,
    recognised: Option<u32>,
) -> Vec<LifecycleEvent> {
    let ServerInstanceConfig { id, port, .. } = subject.config;
    let mut events = lifecycle::forget_vanished_start(registry, id);
    events.extend(match &subject.shared_port {
        Some(message) => lifecycle::observe_shared_port(registry, id, healthy || recognised.is_some(), port, message),
        None => lifecycle::observe_port(registry, id, healthy, recognised),
    });
    events
}

fn spawn_spec(plan: LaunchPlan, log_file: &Path) -> SpawnSpec {
    SpawnSpec {
        program: plan.executable,
        arguments: plan.arguments,
        environment: plan.environment,
        working_directory: plan.working_directory,
        log_file: log_file.to_path_buf(),
    }
}

fn snapshot_of(state: &State, config: &ServerInstanceConfig) -> InstanceSnapshot {
    let phase = state.registry.get_phase(config.id).cloned().unwrap_or(InstancePhase::Stopped);
    let pid = if phase.is_active() { state.registry.get_adopted_pid(config.id) } else { None };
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
