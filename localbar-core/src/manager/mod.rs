mod clock;
mod launch_note;
mod port_lock;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::driver::{HealthStatus, LaunchPlan, ServerDriver};
use crate::host::{ProcessHost, SpawnError, SpawnSpec};
use crate::lifecycle::{
    self, EarlierLook, LifecycleEvent, Listener, ListenerLookup, ListenerOwner, LiveServer, NoteSeen, NotedServer, PortProbe,
    ServerProcess, SharedPort, Sighting, StopKill, StopPermission,
};
use crate::net::is_local_ip;
use crate::registry::InstanceRegistry;
use crate::types::{InstanceErrorKind, InstancePhase, ServerInstanceConfig, ServerType};

use launch_note::{LaunchNote, LaunchNotes, NotedProcess};
use port_lock::HeldPorts;

pub use crate::lifecycle::{ExternalInstance, StopQuestion};
pub use clock::{Clock, SystemClock};

const LOG_FOLDER: &str = "logs";
const LOG_EXTENSION: &str = "log";
const NOTE_FOLDER: &str = "launch-notes";
const LOCK_FOLDER: &str = "port-locks";
const REFRESH_ATTEMPTS: usize = 3;
const WAIT_WHILE_STARTING: Duration = Duration::from_millis(500);
const WAIT_WITH_WINDOW_VISIBLE: Duration = Duration::from_secs(5);
const WAIT_IN_BACKGROUND: Duration = Duration::from_secs(60);

pub type DriverFactory = Arc<dyn Fn(&InstanceRegistry, &ServerInstanceConfig) -> Box<dyn ServerDriver> + Send + Sync>;
pub type EventSink = Arc<dyn Fn(&LifecycleEvent) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Launched { pid: u32, log_file: PathBuf },
    AlreadyStarting,
    AlreadyRunning { pid: Option<u32> },
}

#[must_use = "nothing is stopped while the answer is a question for the user"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    NotRunning,
    AskFirst(StopQuestion),
}

#[must_use = "the instance's server may still be running, and the user has to be told"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    Removed,
    ServerLeftRunning(LeftServer),
    ServerLeftToOthers(SharedServer),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftServer {
    pub name: String,
    pub port: u16,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedServer {
    pub name: String,
    pub port: u16,
    pub others: Vec<String>,
    pub stop_failure: Option<String>,
}

impl fmt::Display for SharedServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, port, others, stop_failure } = self;
        let names = others.iter().map(|other| format!("\"{other}\"")).collect::<Vec<_>>().join(", ");
        if let Some(failure) = stop_failure {
            let also = if others.len() == 1 { "uses" } else { "use" };
            return write!(
                f,
                "\"{name}\" was removed, but LocalBar couldn't stop its server, which is still running on port {port}. {names} {also} that port too. Why it wasn't stopped: {failure}"
            );
        }
        let whose = match others.as_slice() {
            [_] => "uses that port too, so it may be that instance's server",
            _ => "use that port too, so it may be one of theirs",
        };
        write!(f, "\"{name}\" was removed. The server on port {port} is still running. {names} {whose}.")
    }
}

impl fmt::Display for LeftServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, port, reason } = self;
        write!(
            f,
            "\"{name}\" was removed, but its server is still running on port {port}. LocalBar no longer manages it, so you must stop it where you started it. Why it wasn't stopped: {reason}"
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstanceSnapshot {
    pub id: Uuid,
    pub name: String,
    pub server_type: ServerType,
    pub host: String,
    pub port: u16,
    pub server_port: Option<u16>,
    pub phase: InstancePhase,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Activity {
    changes: u64,
    under_way: u32,
    last_note: Option<LaunchNote>,
    server_port: Option<u16>,
}

struct State {
    registry: InstanceRegistry,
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
    note: Option<LaunchNote>,
    neighbours: Vec<Neighbour>,
    activity: Activity,
}

struct Neighbour {
    config: ServerInstanceConfig,
    driver: Box<dyn ServerDriver>,
    note: Option<LaunchNote>,
}

struct Listening {
    owner: ListenerOwner,
    may_be_its_own: ListenerLookup,
}

#[derive(Default)]
struct Sorted {
    own: Vec<Listener>,
    unclaimed: Vec<Listener>,
    noted_holder: Option<String>,
    unreadable: Option<String>,
}

#[derive(Debug, Clone)]
enum StopTarget {
    NotedGroup(u32),
    FoundListener(u32),
    OutOfReach,
    Unidentified(String),
    NoServer,
    OnSharedPort(SharedPort),
    AskFirst(StopQuestion),
    Changed(String),
}

struct StopAttempt {
    found_by_port: bool,
    result: Result<StopOutcome, StopFailure>,
}

struct LeftBehind {
    server: LiveServer,
    failure: StopFailure,
    shared_with: Vec<String>,
}

struct StopFailure {
    reason: String,
    server_survived: bool,
}

impl From<String> for StopFailure {
    fn from(reason: String) -> Self {
        Self { reason, server_survived: false }
    }
}

impl StopFailure {
    fn survived(reason: String) -> Self {
        Self { reason, server_survived: true }
    }

    fn of_survivor(self) -> Option<String> {
        self.server_survived.then_some(self.reason)
    }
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
            state: Mutex::new(State { registry: parts.registry, activity: HashMap::new() }),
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
        self.change_saved_elsewhere(id)?.map_or(Ok(()), Err)?;
        let _turn = self.take_turn(id);
        let subject = self.subject(id)?;
        self.remember_note(id, subject.note.clone());
        match self.live_note(&subject)? {
            Some(_) => self.join(&subject),
            None => self.start_afresh(&subject, &held),
        }
    }

    pub fn stop(&self, id: Uuid) -> Result<StopOutcome, String> {
        self.stop_if_allowed(id, None)
    }

    pub fn stop_confirmed(&self, id: Uuid, confirmed: &StopQuestion) -> Result<StopOutcome, String> {
        self.stop_if_allowed(id, Some(confirmed))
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

    pub fn change_endpoint(&self, id: Uuid, host: &str, port: u16) -> Result<(), String> {
        self.move_if_idle(id, host, port)?;
        self.refresh_instance(id);
        Ok(())
    }

    pub fn remove(&self, id: Uuid) -> Result<Removal, String> {
        let held = self.hold_ports(id)?;
        self.refresh_instance(id);
        let _turn = self.take_turn(id);
        let subject = self.subject(id)?;
        self.remember_note(id, subject.note.clone());
        let left = self.stop_before_removal(&subject, &held);
        self.lock().registry.remove_and_save(id)?;
        let Some(LeftBehind { server, failure, shared_with }) = left else { return Ok(Removal::Removed) };
        let ServerInstanceConfig { name, host, .. } = subject.config;
        let others = if shared_with.is_empty() { self.others_showing(server, &host) } else { shared_with };
        Ok(if others.is_empty() {
            Removal::ServerLeftRunning(LeftServer { name, port: server.port, reason: failure.reason })
        } else {
            Removal::ServerLeftToOthers(SharedServer { name, port: server.port, others, stop_failure: failure.of_survivor() })
        })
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
        let mut subject = self.unread_subject(id)?;
        subject.note = self.note_of(&subject.config);
        subject.neighbours.iter_mut().for_each(|n| n.note = self.note_of(&n.config));
        Ok(subject)
    }

    fn note_of(&self, config: &ServerInstanceConfig) -> Option<LaunchNote> {
        (config.server_type != ServerType::External).then(|| self.notes.read(config.id)).flatten()
    }

    fn unread_subject(&self, id: Uuid) -> Result<Subject, String> {
        let state = self.lock();
        let config = state.registry.get_config(id).cloned().ok_or_else(|| format!("no instance with id {id}"))?;
        let driver = |config: &ServerInstanceConfig| (self.drivers)(&state.registry, config);
        let others = state.registry.all_configs().filter(|c| c.id != id && c.server_type != ServerType::External);
        let neighbours = others.map(|c| Neighbour { config: c.clone(), driver: driver(c), note: None }).collect();
        let activity = state.activity.get(&id).cloned().unwrap_or_default();
        Ok(Subject { driver: driver(&config), note: None, neighbours, activity, config })
    }

    fn notes_unchanged(&self, subject: &Subject) -> bool {
        self.note_of(&subject.config) == subject.note
            && subject.neighbours.iter().all(|n| self.note_of(&n.config) == n.note)
    }

    fn remember_note(&self, id: Uuid, note: Option<LaunchNote>) {
        self.lock().activity.entry(id).or_default().last_note = note;
    }

    fn delete_note(&self, config: &ServerInstanceConfig, held: &HeldPorts) -> Result<(), String> {
        if config.server_type != ServerType::External {
            self.notes.delete(config.id, held)?;
        }
        self.remember_note(config.id, None);
        self.lock().activity.entry(config.id).or_default().server_port = None;
        Ok(())
    }

    fn ports_in_play(&self, id: Uuid) -> Result<Vec<u16>, String> {
        let config = self.config(id)?;
        if config.server_type == ServerType::External {
            return Ok(vec![]);
        }
        let noted = self.note_of(&config).map(|note| note.port);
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
        activity.changes += 1;
        activity.under_way += 1;
        Turn { state: &self.state, id }
    }

    fn live_note<'a>(&self, subject: &'a Subject) -> Result<Option<(&'a LaunchNote, u32)>, String> {
        let Some(note) = &subject.note else { return Ok(None) };
        match note.check(&*self.host, &*subject.driver)? {
            NotedProcess::Live { pid } => Ok(Some((note, pid))),
            NotedProcess::Exited | NotedProcess::BeforeReboot => Ok(None),
        }
    }

    fn sight(&self, subject: &Subject) -> Result<Sighting, String> {
        let note = self.look_at_note(subject)?;
        let number = note.server_port().unwrap_or(subject.config.port);
        let (port, owner) = self.look_at_port(subject, number)?;
        let note_changed_elsewhere = subject.activity.last_note != subject.note;
        let shared_port = self.shared_port(subject.config.id);
        Ok(Sighting { note, note_changed_elsewhere, port, owner, shared_port })
    }

    fn look_at_note(&self, subject: &Subject) -> Result<NoteSeen, String> {
        let Some(note) = &subject.note else { return Ok(NoteSeen::Nothing) };
        Ok(match note.check(&*self.host, &*subject.driver)? {
            NotedProcess::Live { pid } => NoteSeen::Live(NotedServer {
                pid,
                launched_pid: note.pid,
                port: note.port,
                since_launch: self.since(note.launched_at),
            }),
            NotedProcess::Exited => NoteSeen::Exited { log_file: log_file_in(&self.log_folder, subject.config.id) },
            NotedProcess::BeforeReboot => NoteSeen::Nothing,
        })
    }

    fn look_at_port(&self, subject: &Subject, port: u16) -> Result<(PortProbe, ListenerOwner), String> {
        let probe = self.probe(subject, port);
        let Listening { owner, may_be_its_own } = self.attribute(subject, port, probe.listeners)?;
        Ok((PortProbe { listeners: may_be_its_own, ..probe }, owner))
    }

    fn attribute(&self, subject: &Subject, port: u16, listeners: ListenerLookup) -> Result<Listening, String> {
        let found = match listeners {
            Ok(found) => found,
            Err(reason) => {
                return Ok(Listening { owner: self.owner_by_notes(subject, port)?, may_be_its_own: Err(reason) })
            }
        };
        let own_group = self.live_note(subject)?.map(|(note, _)| note.pid);
        let Sorted { own, unclaimed, noted_holder, unreadable } = self.sort_by_group(subject, own_group, found)?;
        if !own.is_empty() {
            return Ok(Listening { owner: ListenerOwner::ThisInstance, may_be_its_own: Ok(own) });
        }
        let recognised = unclaimed.iter().any(|l| subject.driver.recognises_process(&l.command_line));
        let owner = match (noted_holder, unreadable) {
            _ if recognised && own_group.is_none() => ListenerOwner::NoInstance,
            (Some(name), _) => ListenerOwner::AnotherInstance(name),
            (None, Some(reason)) => return Err(reason),
            (None, None) if recognised => ListenerOwner::NoInstance,
            (None, None) => only_neighbour_recognising(subject, port, &unclaimed)
                .map_or(ListenerOwner::NoInstance, ListenerOwner::AnotherInstance),
        };
        Ok(Listening { owner, may_be_its_own: Ok(unclaimed) })
    }

    fn sort_by_group(&self, subject: &Subject, own_group: Option<u32>, found: Vec<Listener>) -> Result<Sorted, String> {
        let mut sorted = Sorted::default();
        for listener in found {
            let group = match self.host.process_group(listener.pid) {
                Ok(group) => group,
                Err(reason) => {
                    sorted.unreadable = Some(reason);
                    continue;
                }
            };
            if own_group == Some(group) {
                sorted.own.push(listener);
            } else if let Some(name) = self.live_neighbour(subject, |note| note.pid == group)? {
                sorted.noted_holder = Some(name);
            } else {
                sorted.unclaimed.push(listener);
            }
        }
        Ok(sorted)
    }

    fn owner_by_notes(&self, subject: &Subject, port: u16) -> Result<ListenerOwner, String> {
        if self.live_note(subject)?.is_some_and(|(note, _)| note.port == port) {
            return Ok(ListenerOwner::Unknown);
        }
        let noted = self.live_neighbour(subject, |note| note.port == port)?;
        Ok(noted.map_or(ListenerOwner::Unknown, ListenerOwner::AnotherInstance))
    }

    fn live_neighbour(
        &self,
        subject: &Subject,
        wanted: impl Fn(&LaunchNote) -> bool,
    ) -> Result<Option<String>, String> {
        for Neighbour { config, driver, note } in &subject.neighbours {
            let Some(note) = note.as_ref().filter(|note| wanted(note)) else { continue };
            if matches!(note.check(&*self.host, &**driver)?, NotedProcess::Live { .. }) {
                return Ok(Some(config.name.clone()));
            }
        }
        Ok(None)
    }

    fn since(&self, launched_at: SystemTime) -> Duration {
        self.clock.now().duration_since(launched_at).unwrap_or_default()
    }

    fn look_for_holder(&self, subject: &Subject) -> Result<(PortProbe, Option<String>), String> {
        let ServerInstanceConfig { server_type, port, .. } = subject.config;
        let (probe, owner) = self.look_at_port(subject, port)?;
        let someone_found = probe.listeners.as_ref().is_ok_and(|found| !found.is_empty());
        let holder = match owner {
            ListenerOwner::AnotherInstance(name) => Some(name),
            _ if someone_found || server_type == ServerType::External => None,
            _ => self.live_neighbour(subject, |note| note.port == port)?,
        };
        Ok((probe, holder))
    }

    fn join(&self, subject: &Subject) -> Result<StartOutcome, String> {
        let id = subject.config.id;
        let seen = self.sight(subject)?;
        let events = {
            let mut state = self.lock();
            lifecycle::accept_new_evidence(&mut state.registry, id);
            state.activity.entry(id).or_default().server_port = seen.note.server_port();
            lifecycle::observe(&mut state.registry, id, &*subject.driver, &seen)
        };
        self.emit(events);
        if matches!(self.lock().registry.get_phase(id), Some(InstancePhase::Error(e)) if e.kind == InstanceErrorKind::HealthCheckFailed) {
            return Ok(StartOutcome::AlreadyStarting);
        }
        self.already_under_way(id)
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
        self.delete_note(&subject.config, held).map_err(|e| self.start_failed(id, InstanceErrorKind::LaunchFailed, e))?;

        let probe = self.probe_unclaimed_port(subject)?;
        let (plan, events) = lifecycle::finish_start(&mut self.lock().registry, id, &*subject.driver, &probe);
        self.emit(events);
        match plan {
            Some(plan) => self.launch(&subject.config, plan, held),
            None => self.already_under_way(id),
        }
    }

    fn probe_unclaimed_port(&self, subject: &Subject) -> Result<PortProbe, String> {
        let ServerInstanceConfig { id, port, .. } = subject.config;
        let (probe, holder) =
            self.look_for_holder(subject).map_err(|e| self.start_failed(id, InstanceErrorKind::LaunchFailed, e))?;
        if let Some(name) = holder {
            let message = lifecycle::port_conflict_message(port, Some(&name));
            return Err(self.start_failed(id, InstanceErrorKind::PortConflict { port }, message));
        }
        match self.shared_port(id) {
            Some(shared) if lifecycle::serves(&*subject.driver, &probe) => {
                let events = lifecycle::refuse_on_shared_port(&mut self.lock().registry, id, &shared);
                self.emit(events);
                Err(shared.message)
            }
            _ => Ok(probe),
        }
    }

    fn change_saved_elsewhere(&self, id: Uuid) -> Result<Option<String>, String> {
        self.lock().registry.change_saved_elsewhere(id)
    }

    fn shared_port(&self, id: Uuid) -> Option<SharedPort> {
        shared_port(&self.lock().registry, id)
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

    fn probe(&self, subject: &Subject, port: u16) -> PortProbe {
        let config = ServerInstanceConfig { port, ..subject.config.clone() };
        let health = subject.driver.health_check(&config);
        let healthy = health == HealthStatus::Healthy;
        let is_open = || self.host.port_is_open(&config.host, port);
        let open_at_first = healthy || is_open();
        let listeners = self.listeners(subject.config.server_type, port);
        let someone_found = listeners.as_ref().is_ok_and(|found| !found.is_empty());
        let port_open = someone_found || healthy || (open_at_first && is_open());
        PortProbe { health, port_open, listeners }
    }

    fn listeners(&self, server_type: ServerType, port: u16) -> ListenerLookup {
        if server_type == ServerType::External {
            return Ok(vec![]);
        }
        let described = |pid| Ok(Listener { pid, command_line: self.host.args(pid)?.unwrap_or_default() });
        self.host.listeners_on(port)?.into_iter().map(described).collect()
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
        state.registry.record_launch(id, pid);
        state.registry.set_adopted_pid(id, pid);
        state.activity.entry(id).or_default().server_port = Some(config.port);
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

    fn stop_if_allowed(&self, id: Uuid, confirmed: Option<&StopQuestion>) -> Result<StopOutcome, String> {
        self.refuse_a_second_stop(id)?;
        let held = self.hold_ports(id)?;
        let _turn = self.take_turn(id);
        let subject = self.subject(id)?;
        self.remember_note(id, subject.note.clone());
        if !matches!(self.live_note(&subject), Ok(Some(_))) {
            self.change_saved_elsewhere(id).unwrap_or_default().map_or(Ok(()), Err)?;
        }
        self.stop_server(&subject, &held, confirmed).result.map_err(|failure| failure.reason)
    }

    fn phase(&self, id: Uuid) -> InstancePhase {
        self.lock().registry.get_phase(id).cloned().unwrap_or(InstancePhase::Stopped)
    }

    fn begin_stop(&self, id: Uuid, driver: &dyn ServerDriver) -> Duration {
        let (plan, events) = lifecycle::stop(&mut self.lock().registry, id, driver);
        self.emit(events);
        Duration::from_secs_f64(plan.grace_secs.max(0.0))
    }

    fn stop_server(&self, subject: &Subject, held: &HeldPorts, confirmed: Option<&StopQuestion>) -> StopAttempt {
        let id = subject.config.id;
        let before = self.phase(id);
        let grace = self.begin_stop(id, &*subject.driver);
        let target =
            self.stop_target(subject, held).and_then(|target| self.with_permission(subject, target, confirmed));
        let found_by_port = matches!(
            target,
            Ok(StopTarget::FoundListener(_)
                | StopTarget::OutOfReach
                | StopTarget::Unidentified(_)
                | StopTarget::OnSharedPort(_)
                | StopTarget::AskFirst(_))
        );
        let result = match target {
            Ok(StopTarget::OnSharedPort(shared)) => self.refuse_on_shared_port(id, shared),
            Ok(StopTarget::AskFirst(question)) => self.leave_as_it_was(id, before, Ok(StopOutcome::AskFirst(question))),
            Ok(StopTarget::Changed(message)) => self.leave_as_it_was(id, before, Err(message.into())),
            target => self.carry_out(&subject.config, target, grace, held),
        };
        StopAttempt { found_by_port, result }
    }

    fn with_permission(
        &self,
        subject: &Subject,
        target: StopTarget,
        confirmed: Option<&StopQuestion>,
    ) -> Result<StopTarget, String> {
        let found_by_port = match target {
            StopTarget::FoundListener(pid) => {
                let externals = self.externals_sharing(&subject.config);
                if externals.is_empty() && confirmed.is_none() {
                    return Ok(target);
                }
                Some(self.stop_question(&subject.config, pid, externals)?)
            }
            StopTarget::NotedGroup(_) => None,
            _ => return Ok(target),
        };
        Ok(match lifecycle::stop_permission(found_by_port, confirmed) {
            StopPermission::Granted => target,
            StopPermission::AskFirst(question) => StopTarget::AskFirst(question),
            StopPermission::ServerChanged => {
                StopTarget::Changed(lifecycle::server_changed_message(&subject.config.name, subject.config.port))
            }
        })
    }

    fn externals_sharing(&self, config: &ServerInstanceConfig) -> Vec<ExternalInstance> {
        let there = self.instances_at(&config.host, config.port).into_iter();
        there
            .filter(|c| c.server_type == ServerType::External)
            .map(|c| ExternalInstance { id: c.id, name: c.name })
            .collect()
    }

    fn stop_question(
        &self,
        config: &ServerInstanceConfig,
        pid: u32,
        externals: Vec<ExternalInstance>,
    ) -> Result<StopQuestion, String> {
        let server = ServerProcess { pid, start_time: self.host.start_time(pid)? };
        Ok(StopQuestion { name: config.name.clone(), port: config.port, externals, server })
    }

    fn refuse_on_shared_port(&self, id: Uuid, shared: SharedPort) -> Result<StopOutcome, StopFailure> {
        let events = lifecycle::refuse_on_shared_port(&mut self.lock().registry, id, &shared);
        self.emit(events);
        Err(shared.message.into())
    }

    fn leave_as_it_was(
        &self,
        id: Uuid,
        before: InstancePhase,
        result: Result<StopOutcome, StopFailure>,
    ) -> Result<StopOutcome, StopFailure> {
        let events = lifecycle::leave_as_it_was(&mut self.lock().registry, id, before);
        self.emit(events);
        result
    }

    fn carry_out(
        &self,
        config: &ServerInstanceConfig,
        target: Result<StopTarget, String>,
        grace: Duration,
        held: &HeldPorts,
    ) -> Result<StopOutcome, StopFailure> {
        let result = target.map_err(StopFailure::from).and_then(|target| self.end(config, target, grace, held));
        let shown = result.as_ref().map_err(|failure| failure.reason.clone());
        let events = lifecycle::finish_stop(&mut self.lock().registry, config.id, &shown);
        self.emit(events);
        result
    }

    fn stop_target(&self, subject: &Subject, held: &HeldPorts) -> Result<StopTarget, String> {
        if let Some((note, _)) = self.live_note(subject)? {
            return Ok(StopTarget::NotedGroup(note.pid));
        }
        self.delete_note(&subject.config, held)?;
        if subject.config.server_type == ServerType::External {
            return Ok(StopTarget::OutOfReach);
        }
        self.target_on_port(subject)
    }

    fn target_on_port(&self, subject: &Subject) -> Result<StopTarget, String> {
        let ServerInstanceConfig { id, ref name, server_type, ref host, port, .. } = subject.config;
        let Listening { owner, may_be_its_own } =
            self.attribute(subject, port, self.listeners(server_type, port))?;
        if matches!(owner, ListenerOwner::AnotherInstance(_)) {
            return Ok(StopTarget::NoServer);
        }
        let recognised = lifecycle::recognised_pids(&*subject.driver, &may_be_its_own);
        let serving = !recognised.is_empty() || self.answers(subject);
        if let Some(shared) = self.shared_port(id).filter(|_| serving) {
            return Ok(StopTarget::OnSharedPort(shared));
        }
        Ok(match (recognised.as_slice(), may_be_its_own) {
            ([_], _) if !is_this_machine(host) => {
                StopTarget::Unidentified(lifecycle::unknown_host_message(name, host, port))
            }
            ([pid], _) => StopTarget::FoundListener(*pid),
            ([], Err(reason)) if serving || self.host.port_is_open(host, port) => {
                StopTarget::Unidentified(lifecycle::unidentified_server_message(port, &reason))
            }
            ([], _) if serving => StopTarget::OutOfReach,
            ([], _) => StopTarget::NoServer,
            (several, _) => StopTarget::Unidentified(lifecycle::several_servers_message(port, several)),
        })
    }

    fn end(
        &self,
        config: &ServerInstanceConfig,
        target: StopTarget,
        grace: Duration,
        held: &HeldPorts,
    ) -> Result<StopOutcome, StopFailure> {
        let (kill, outcome) = match target {
            StopTarget::NotedGroup(group) => {
                self.host.stop_group(group, grace).map_err(StopFailure::survived)?;
                self.delete_note(config, held)?;
                (StopKill::NotedGroup, StopOutcome::Stopped)
            }
            StopTarget::FoundListener(pid) => {
                self.host.stop(pid, grace).map_err(StopFailure::survived)?;
                (StopKill::AdoptedPid, StopOutcome::Stopped)
            }
            StopTarget::OutOfReach => (StopKill::Nothing, StopOutcome::NotRunning),
            StopTarget::Unidentified(message) => return Err(message.into()),
            StopTarget::NoServer | StopTarget::OnSharedPort(_) | StopTarget::AskFirst(_) | StopTarget::Changed(_) => {
                (StopKill::NoServer, StopOutcome::NotRunning)
            }
        };
        let port_still_open = self.host.port_is_open(&config.host, config.port);
        lifecycle::stop_outcome(kill, config.port, port_still_open)?;
        Ok(outcome)
    }

    fn answers(&self, subject: &Subject) -> bool {
        subject.driver.health_check(&subject.config) == HealthStatus::Healthy
    }

    fn stop_before_removal(&self, subject: &Subject, held: &HeldPorts) -> Option<LeftBehind> {
        let ServerInstanceConfig { id, port, .. } = subject.config;
        let before_stop = self.earlier_look(id);
        if before_stop.was_stopped && self.server_left(subject, before_stop).is_none() {
            return None;
        }
        let noted_port = self.live_note(subject).ok().flatten().map(|(note, _)| note.port);
        let StopAttempt { found_by_port, result: stopped } = self.stop_server(subject, held, None);
        if matches!(stopped, Ok(StopOutcome::Stopped)) {
            return None;
        }
        let survivor = stopped.as_ref().is_err_and(|failure| failure.server_survived);
        let unseen = survivor.then_some(LiveServer { port: noted_port.unwrap_or(port), listening: false });
        let earlier = EarlierLook { stop_found_server: found_by_port, ..before_stop };
        let server = self.server_left_now(id, earlier).or(unseen)?;
        let shared_with = external_names(&stopped);
        let failure = stopped.err().unwrap_or_else(|| lifecycle::not_started_here_message(server.port).into());
        Some(LeftBehind { server, failure, shared_with })
    }

    fn earlier_look(&self, id: Uuid) -> EarlierLook {
        let was_stopped = self.lock().registry.get_phase(id) == Some(&InstancePhase::Stopped);
        EarlierLook { was_stopped, stop_found_server: false }
    }

    fn server_left_now(&self, id: Uuid, earlier: EarlierLook) -> Option<LiveServer> {
        self.server_left(&self.subject(id).ok()?, earlier)
    }

    fn server_left(&self, subject: &Subject, earlier: EarlierLook) -> Option<LiveServer> {
        let ServerInstanceConfig { id, port, .. } = subject.config;
        match self.sight(subject) {
            Ok(seen) => lifecycle::live_server(&self.lock().registry, id, &*subject.driver, &seen, earlier),
            Err(_) => Some(LiveServer { port, listening: false }),
        }
    }

    fn others_showing(&self, server: LiveServer, host: &str) -> Vec<String> {
        let others = self.instances_at(host, server.port);
        let shows = |c: &ServerInstanceConfig| self.server_left_now(c.id, self.earlier_look(c.id)) == Some(server);
        others.into_iter().filter(shows).map(|c| c.name).collect()
    }

    fn instances_at(&self, host: &str, port: u16) -> Vec<ServerInstanceConfig> {
        let there = |c: &&ServerInstanceConfig| c.port == port && same_machine(&c.host, host);
        self.lock().registry.all_configs().filter(there).cloned().collect()
    }

    fn move_if_idle(&self, id: Uuid, host: &str, port: u16) -> Result<(), String> {
        let _held = self.hold_ports(id)?;
        self.refresh_instance(id);
        let _turn = self.take_turn(id);
        let subject = self.subject(id)?;
        let seen = self.sight(&subject)?;
        let mut state = self.lock();
        lifecycle::refuse_move_with_live_server(&state.registry, id, &*subject.driver, &seen)?;
        state.registry.move_and_save(id, host, port)?;
        lifecycle::accept_new_evidence(&mut state.registry, id);
        Ok(())
    }

    fn refresh_instance(&self, id: Uuid) {
        self.reap(id);
        for _ in 0..REFRESH_ATTEMPTS {
            let Ok(subject) = self.subject(id) else { return };
            let seen = self.sight(&subject);
            if !self.notes_unchanged(&subject) {
                continue;
            }
            if let Ok(seen) = seen {
                let events = self.apply(&subject, &seen);
                return self.emit(events);
            }
        }
    }

    fn reap(&self, id: Uuid) {
        let Some(pid) = self.lock().registry.launched_pid(id) else { return };
        if self.host.alive(pid) || self.host.group_members(pid) != Ok(vec![]) {
            return;
        }
        let mut state = self.lock();
        if state.registry.launched_pid(id) == Some(pid) {
            state.registry.forget_launch(id);
        }
    }

    fn apply(&self, subject: &Subject, seen: &Sighting) -> Vec<LifecycleEvent> {
        let id = subject.config.id;
        let mut state = self.lock();
        let now = state.activity.get(&id).cloned().unwrap_or_default();
        if now != subject.activity || now.under_way > 0 {
            return vec![];
        }
        let events = lifecycle::observe(&mut state.registry, id, &*subject.driver, seen);
        let activity = state.activity.entry(id).or_default();
        activity.last_note = subject.note.clone();
        activity.server_port = seen.note.server_port();
        activity.changes += u64::from(!events.is_empty());
        events
    }
}

fn external_names(stopped: &Result<StopOutcome, StopFailure>) -> Vec<String> {
    match stopped {
        Ok(StopOutcome::AskFirst(question)) => question.externals.iter().map(|e| e.name.clone()).collect(),
        _ => vec![],
    }
}

fn same_machine(one: &str, other: &str) -> bool {
    one == other || (is_this_machine(one) && is_this_machine(other))
}

fn is_this_machine(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse().is_ok_and(is_local_ip)
}

fn shared_port(registry: &InstanceRegistry, id: Uuid) -> Option<SharedPort> {
    let config = registry.get_config(id)?;
    let server = match config.server_type {
        ServerType::MlxLm => "mlx-lm",
        ServerType::Ollama => "Ollama",
        ServerType::External => return None,
    };
    let port = config.port;
    let sharing = registry.all_configs().filter(|c| c.port == port && c.server_type == config.server_type);
    let names: Vec<String> = sharing.map(|c| format!("\"{}\"", c.name)).collect();
    let users = match names.as_slice() {
        [] | [_] => return None,
        [one, other] => format!("{one} and {other} both"),
        [others @ .., last] => format!("{} and {last} all", others.join(", ")),
    };
    let message = format!(
        "Port {port} is taken. An {server} server is already running on this port, but {users} use it, so LocalBar can't tell which one it belongs to. Stop that server where you started it, or give each instance its own port."
    );
    Some(SharedPort { port, message })
}

fn only_neighbour_recognising(subject: &Subject, port: u16, listeners: &[Listener]) -> Option<String> {
    let recognises = |driver: &dyn ServerDriver| listeners.iter().any(|l| driver.recognises_process(&l.command_line));
    let mut owners = subject.neighbours.iter().filter(|n| n.config.port == port && recognises(&*n.driver));
    owners.next().filter(|_| owners.next().is_none()).map(|n| n.config.name.clone())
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
        server_port: state.activity.get(&config.id).and_then(|activity| activity.server_port),
        phase,
        pid,
    }
}
