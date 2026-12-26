use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use uuid::Uuid;

use crate::driver::{HealthStatus, LaunchPlan, ServerDriver};
use crate::effective_params::effective_params;
use crate::net::port_is_open;
use crate::registry::InstanceRegistry;
use crate::types::{InstanceError, InstanceErrorKind, InstancePhase, ModelRef, ServerType};

#[derive(Debug, Clone, PartialEq)]
pub struct Listener {
    pub pid: u32,
    pub command_line: String,
}

pub type ListenerLookup = Result<Vec<Listener>, String>;

#[derive(Debug, Clone)]
pub struct PortProbe {
    pub health: HealthStatus,
    pub port_open: bool,
    pub listeners: ListenerLookup,
}

#[derive(Debug, Clone)]
pub enum LifecycleEvent {
    PhaseChanged(Uuid, InstancePhase),
    Reconnected { id: Uuid, pid: Option<u32> },
    ModelMemoryNotSaved { id: Uuid, reason: String },
}

#[derive(Debug, Clone)]
pub struct StopPlan {
    pub grace_secs: f64,
}

#[derive(Debug, Clone)]
pub enum PollContext {
    Startup,
    ModelSwitch { old_key: Option<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PollOutcome {
    Continue,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstancePid {
    pub pid: u32,
    pub adopted: bool,
}

pub fn displayed_pid(spawned: Option<u32>, adopted: Option<u32>, listener: Option<u32>) -> Option<InstancePid> {
    if let Some(pid) = adopted {
        return Some(InstancePid { pid, adopted: true });
    }
    spawned.map(|child_pid| InstancePid { pid: listener.unwrap_or(child_pid), adopted: false })
}

pub fn start(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    listener: Option<Listener>,
) -> (Option<LaunchPlan>, Vec<LifecycleEvent>) {
    let Some(config) = reg.get_config(id).cloned() else { return (None, vec![]) };
    let Some(mut events) = begin_start(reg, id) else { return (None, vec![]) };
    reg.record_start_time(id);
    let health = driver.health_check(&config);
    let port_open = health == HealthStatus::Healthy || port_is_open(&config.host, config.port);
    let (plan, rest) = finish_start(reg, id, driver, &PortProbe { health, port_open, listeners: Ok(listener.into_iter().collect()) });
    events.extend(rest);
    (plan, events)
}

pub fn begin_start(reg: &mut InstanceRegistry, id: Uuid) -> Option<Vec<LifecycleEvent>> {
    let config = reg.get_config(id).cloned()?;
    if !start_should_proceed(reg, id, &config) {
        return None;
    }
    Some(phase_events(reg, id, InstancePhase::Starting))
}

fn start_should_proceed(reg: &InstanceRegistry, id: Uuid, config: &crate::types::ServerInstanceConfig) -> bool {
    match reg.get_phase(id) {
        Some(InstancePhase::Starting | InstancePhase::Stopping) => false,
        Some(InstancePhase::Running) => config.server_type == ServerType::External,
        _ => true,
    }
}

pub fn finish_start(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    probe: &PortProbe,
) -> (Option<LaunchPlan>, Vec<LifecycleEvent>) {
    let Some(config) = reg.get_config(id).cloned() else { return (None, vec![]) };
    if reg.get_phase(id) != Some(&InstancePhase::Starting) {
        return (None, vec![]);
    }
    let config = &config;

    if probe.health == HealthStatus::Healthy {
        let pid = sole_recognised_pid(driver, &probe.listeners);
        let mut events = adopt_as_running(reg, id, pid);
        if driver.manages_lifecycle() {
            events.push(LifecycleEvent::Reconnected { id, pid });
        }
        return (None, events);
    }

    if probe.port_open {
        return handle_port_conflict(reg, id, driver, config, &probe.listeners);
    }

    if !driver.manages_lifecycle() {
        return (None, error_events(
            reg, id,
            InstanceErrorKind::HealthCheckFailed,
            &format!("no server detected at {}:{}", config.host, config.port),
        ));
    }

    plan_launch(reg, id, driver, config)
}

fn plan_launch(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    config: &crate::types::ServerInstanceConfig,
) -> (Option<LaunchPlan>, Vec<LifecycleEvent>) {
    let launch = effective_params(reg, id, driver).and_then(|params| driver.launch(config, None, &params));
    match launch {
        Ok(plan) => (Some(plan), vec![]),
        Err(e) => (None, error_events(reg, id, InstanceErrorKind::LaunchFailed, &e)),
    }
}

fn handle_port_conflict(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    config: &crate::types::ServerInstanceConfig,
    listeners: &ListenerLookup,
) -> (Option<LaunchPlan>, Vec<LifecycleEvent>) {
    if driver.manages_lifecycle() && !recognised_pids(driver, listeners).is_empty() {
        let pid = sole_recognised_pid(driver, listeners);
        let mut events = adopt_as_running(reg, id, pid);
        events.push(LifecycleEvent::Reconnected { id, pid });
        return (None, events);
    }
    let message = match listeners {
        Ok(_) => port_conflict_message(config.port, None),
        Err(reason) => unknown_holder_message(config.port, reason),
    };
    (None, error_events(reg, id, InstanceErrorKind::PortConflict { port: config.port }, &message))
}

pub fn recognised_pids(driver: &dyn ServerDriver, listeners: &ListenerLookup) -> Vec<u32> {
    let found = listeners.as_deref().unwrap_or_default().iter();
    found.filter(|l| driver.recognises_process(&l.command_line)).map(|l| l.pid).collect()
}

fn sole_recognised_pid(driver: &dyn ServerDriver, listeners: &ListenerLookup) -> Option<u32> {
    match recognised_pids(driver, listeners).as_slice() {
        [pid] => Some(*pid),
        _ => None,
    }
}

fn adopt_as_running(reg: &mut InstanceRegistry, id: Uuid, listener_pid: Option<u32>) -> Vec<LifecycleEvent> {
    reg.consume_start_time(id);
    if let Some(pid) = listener_pid {
        reg.set_adopted_pid(id, pid);
    }
    phase_events(reg, id, InstancePhase::Running)
}

pub fn stop(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
) -> (StopPlan, Vec<LifecycleEvent>) {
    let grace_secs = reg
        .get_config(id)
        .map(|c| driver.stop(c).grace_period_secs)
        .unwrap_or(0.0);
    let events = phase_events(reg, id, InstancePhase::Stopping);
    (StopPlan { grace_secs }, events)
}

#[derive(Debug, Clone)]
pub enum SwitchPlan {
    KeyOnly,
    Restart { plan: LaunchPlan, old_key: Option<String> },
    WarmLoad { model: ModelRef, old_key: Option<String> },
    Failed { message: String },
}

pub fn switch_model(
    reg: &mut InstanceRegistry,
    id: Uuid,
    model_key: &str,
    driver: &dyn ServerDriver,
) -> (SwitchPlan, Vec<LifecycleEvent>) {
    let old_key = reg.get_config(id).and_then(|c| c.selected_model_key.clone());

    if let Err(e) = crate::select_model(reg, id, model_key, driver) {
        return (SwitchPlan::Failed { message: e.clone() }, error_events(reg, id, InstanceErrorKind::ModelSwitchFailed, &e));
    }

    if !matches!(reg.get_phase(id), Some(InstancePhase::Running)) {
        return (SwitchPlan::KeyOnly, vec![]);
    }

    reg.record_start_time(id);
    let events = phase_events(reg, id, InstancePhase::SwitchingModel);

    let Some(config) = reg.get_config(id).cloned() else { return (SwitchPlan::KeyOnly, events) };

    if driver.switch_requires_restart() {
        switch_model_restart_plan(reg, id, driver, &config, old_key, events)
    } else {
        switch_model_warm_load_plan(&config, old_key, events)
    }
}

fn switch_model_restart_plan(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    config: &crate::types::ServerInstanceConfig,
    old_key: Option<String>,
    mut events: Vec<LifecycleEvent>,
) -> (SwitchPlan, Vec<LifecycleEvent>) {
    let launch = effective_params(reg, id, driver).and_then(|params| driver.launch(config, None, &params));
    match launch {
        Ok(plan) => (SwitchPlan::Restart { plan, old_key }, events),
        Err(e) => {
            reg.consume_start_time(id);
            restore_old_key(reg, id, &old_key);
            events.extend(error_events(reg, id, InstanceErrorKind::ModelSwitchFailed, &e));
            (SwitchPlan::Failed { message: e }, events)
        }
    }
}

fn switch_model_warm_load_plan(
    config: &crate::types::ServerInstanceConfig,
    old_key: Option<String>,
    events: Vec<LifecycleEvent>,
) -> (SwitchPlan, Vec<LifecycleEvent>) {
    let key = config.selected_model_key.clone().unwrap_or_default();
    let model = ModelRef { key: key.clone(), display_name: key, publisher: None, architecture: None, size_bytes: None, modified_secs: None };
    (SwitchPlan::WarmLoad { model, old_key }, events)
}

fn restore_old_key(reg: &mut InstanceRegistry, id: Uuid, old_key: &Option<String>) {
    reg.update_config(id, |c| c.selected_model_key = old_key.clone()).ok();
    reg.save().ok();
}

pub fn finish_warm_load(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    result: Result<(), String>,
    old_key: Option<String>,
) -> Vec<LifecycleEvent> {
    match result {
        Ok(()) => finish_warm_load_ok(reg, id, driver),
        Err(e) => finish_warm_load_err(reg, id, &old_key, &e),
    }
}

fn finish_warm_load_ok(reg: &mut InstanceRegistry, id: Uuid, driver: &dyn ServerDriver) -> Vec<LifecycleEvent> {
    let elapsed = reg.consume_start_time(id).map(|t| t.elapsed()).unwrap_or_default();
    let mut events = phase_events(reg, id, InstancePhase::Running);
    events.extend(persist_startup_metrics(reg, id, driver, elapsed));
    events
}

fn finish_warm_load_err(reg: &mut InstanceRegistry, id: Uuid, old_key: &Option<String>, msg: &str) -> Vec<LifecycleEvent> {
    restore_old_key(reg, id, old_key);
    reg.consume_start_time(id);
    error_events(reg, id, InstanceErrorKind::ModelSwitchFailed, msg)
}

pub fn adopt(reg: &mut InstanceRegistry, id: Uuid) -> Vec<LifecycleEvent> {
    phase_events(reg, id, InstancePhase::Running)
}

pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

pub fn poll_once(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    health: bool,
    process_alive: bool,
    since_phase_entered: Duration,
    ctx: PollContext,
) -> (PollOutcome, Vec<LifecycleEvent>) {
    let phase = reg.get_phase(id).cloned();
    if !matches!(phase, Some(InstancePhase::Starting) | Some(InstancePhase::SwitchingModel)) {
        return (PollOutcome::Done, vec![]);
    }

    if !process_alive {
        return done_with_error(
            reg, id, &ctx,
            InstanceErrorKind::LaunchFailed, "process exited unexpectedly",
            InstanceErrorKind::ModelSwitchFailed, "process exited unexpectedly during model switch",
        );
    }

    if health {
        reg.consume_start_time(id);
        let mut events = phase_events(reg, id, InstancePhase::Running);
        events.extend(persist_startup_metrics(reg, id, driver, since_phase_entered));
        return (PollOutcome::Done, events);
    }

    if since_phase_entered >= STARTUP_TIMEOUT {
        return done_with_error(
            reg, id, &ctx,
            InstanceErrorKind::HealthCheckFailed, &timeout_message("startup"),
            InstanceErrorKind::HealthCheckFailed, &timeout_message("model switch"),
        );
    }

    (PollOutcome::Continue, vec![])
}

pub fn poll_adopted(reg: &mut InstanceRegistry, id: Uuid, health: bool) -> Vec<LifecycleEvent> {
    let phase = reg.get_phase(id).cloned();
    match (health, phase) {
        (false, Some(InstancePhase::Running)) => error_events(
            reg, id,
            InstanceErrorKind::HealthCheckFailed,
            "server is no longer reachable",
        ),
        (true, Some(InstancePhase::Error(_))) => phase_events(reg, id, InstancePhase::Running),
        _ => vec![],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotedServer {
    pub pid: u32,
    pub launched_pid: u32,
    pub port: u16,
    pub since_launch: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteSeen {
    Nothing,
    Exited { log_file: PathBuf },
    Live(NotedServer),
}

impl NoteSeen {
    pub fn server_port(&self) -> Option<u16> {
        if let Self::Live(server) = self { Some(server.port) } else { None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenerOwner {
    ThisInstance,
    AnotherInstance(String),
    NoInstance,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedPort {
    pub port: u16,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct Sighting {
    pub note: NoteSeen,
    pub note_changed_elsewhere: bool,
    pub port: PortProbe,
    pub owner: ListenerOwner,
    pub shared_port: Option<SharedPort>,
}

pub fn observe(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    seen: &Sighting,
) -> Vec<LifecycleEvent> {
    if seen.note_changed_elsewhere {
        accept_new_evidence(reg, id);
    }
    let Some(phase) = reg.get_phase(id).cloned() else { return vec![] };
    let target = phase_seen(driver, seen);
    let healthy = target == InstancePhase::Running && seen.port.health == HealthStatus::Healthy;
    if !refresh_decides(reg, id, &phase, healthy) {
        return vec![];
    }
    remember_pid(reg, id, driver, seen);
    if phase == InstancePhase::Running && target == InstancePhase::Stopped && server_vanished(driver, seen) {
        return poll_adopted(reg, id, false);
    }
    let mut events = settle(reg, id, &phase, &target);
    events.extend(finish_noted_start(reg, id, driver, seen, &phase, &target));
    events
}

pub fn accept_new_evidence(reg: &mut InstanceRegistry, id: Uuid) {
    if let Some(error @ InstancePhase::Error(_)) = reg.get_phase(id).cloned() {
        reg.set_observed_phase(id, error);
    }
}

fn refresh_decides(reg: &InstanceRegistry, id: Uuid, phase: &InstancePhase, healthy: bool) -> bool {
    match phase {
        InstancePhase::Stopping | InstancePhase::SwitchingModel => false,
        InstancePhase::Error(_) if reg.phase_was_observed(id) => true,
        InstancePhase::Error(e) => healthy && e.kind != InstanceErrorKind::StopFailed,
        InstancePhase::Stopped | InstancePhase::Starting | InstancePhase::Running => true,
    }
}

fn phase_seen(driver: &dyn ServerDriver, seen: &Sighting) -> InstancePhase {
    match &seen.note {
        NoteSeen::Live(server) => noted_phase(server, seen),
        NoteSeen::Exited { log_file } if nothing_of_its_own_listens(seen) => error_phase(
            InstanceErrorKind::LaunchFailed,
            &format!("the server exited unexpectedly. Log: {}", log_file.display()),
        ),
        NoteSeen::Exited { .. } | NoteSeen::Nothing => unnoted_phase(driver, seen),
    }
}

fn nothing_of_its_own_listens(seen: &Sighting) -> bool {
    !seen.port.port_open || matches!(seen.owner, ListenerOwner::AnotherInstance(_))
}

fn noted_phase(server: &NotedServer, seen: &Sighting) -> InstancePhase {
    let holder = match &seen.owner {
        ListenerOwner::ThisInstance | ListenerOwner::Unknown => return own_server_phase(server, &seen.port),
        ListenerOwner::NoInstance if !seen.port.port_open => return unanswered_phase(server.since_launch),
        ListenerOwner::NoInstance => None,
        ListenerOwner::AnotherInstance(name) => Some(name.as_str()),
    };
    let message = port_conflict_message(server.port, holder);
    error_phase(InstanceErrorKind::PortConflict { port: server.port }, &message)
}

fn own_server_phase(server: &NotedServer, port: &PortProbe) -> InstancePhase {
    if port.health == HealthStatus::Healthy {
        return InstancePhase::Running;
    }
    unanswered_phase(server.since_launch)
}

fn unanswered_phase(since_launch: Duration) -> InstancePhase {
    if since_launch < STARTUP_TIMEOUT {
        return InstancePhase::Starting;
    }
    error_phase(InstanceErrorKind::HealthCheckFailed, &timeout_message("startup"))
}

fn unnoted_phase(driver: &dyn ServerDriver, seen: &Sighting) -> InstancePhase {
    if matches!(seen.owner, ListenerOwner::AnotherInstance(_)) || !serves(driver, &seen.port) {
        return InstancePhase::Stopped;
    }
    seen.shared_port.as_ref().map_or(InstancePhase::Running, shared_port_phase)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveServer {
    pub port: u16,
    pub listening: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarlierLook {
    pub was_stopped: bool,
    pub stop_found_server: bool,
}

pub fn live_server(
    reg: &InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    seen: &Sighting,
    earlier: EarlierLook,
) -> Option<LiveServer> {
    if let NoteSeen::Live(server) = &seen.note {
        return Some(LiveServer { port: server.port, listening: noted_server_listens(seen) });
    }
    let shows_server = if driver.manages_lifecycle() {
        unnoted_phase(driver, seen) != InstancePhase::Stopped || cannot_be_ruled_out(seen)
    } else {
        seen.port.health != HealthStatus::Unreachable || (seen.port.port_open && !earlier.was_stopped)
    };
    let may_be_silent = earlier.stop_found_server && !nothing_of_its_own_listens(seen);
    (shows_server || may_be_silent).then_some(LiveServer { port: reg.get_config(id)?.port, listening: true })
}

fn noted_server_listens(seen: &Sighting) -> bool {
    match seen.owner {
        ListenerOwner::ThisInstance => true,
        ListenerOwner::Unknown => seen.port.health == HealthStatus::Healthy,
        ListenerOwner::AnotherInstance(_) | ListenerOwner::NoInstance => false,
    }
}

fn cannot_be_ruled_out(seen: &Sighting) -> bool {
    seen.owner == ListenerOwner::Unknown && seen.port.port_open
}

pub fn refuse_move_with_live_server(
    reg: &InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    seen: &Sighting,
) -> Result<(), String> {
    let config = reg.get_config(id).ok_or_else(|| format!("no instance with id {id}"))?;
    let may_be_idle = matches!(reg.get_phase(id), Some(InstancePhase::Stopped | InstancePhase::Error(_)));
    let server_alive =
        matches!(seen.note, NoteSeen::Live(_)) || unnoted_phase(driver, seen) == InstancePhase::Running;
    if may_be_idle && !server_alive {
        return Ok(());
    }
    Err(format!("\"{}\" still has a server running, so its host or port can't change; stop it first", config.name))
}

fn server_vanished(driver: &dyn ServerDriver, seen: &Sighting) -> bool {
    !seen.note_changed_elsewhere && (!driver.manages_lifecycle() || !seen.port.port_open)
}

pub fn serves(driver: &dyn ServerDriver, port: &PortProbe) -> bool {
    let recognised = driver.manages_lifecycle() && !recognised_pids(driver, &port.listeners).is_empty();
    recognised || port.health == HealthStatus::Healthy
}

fn remember_pid(reg: &mut InstanceRegistry, id: Uuid, driver: &dyn ServerDriver, seen: &Sighting) {
    let pid = match (&seen.note, &seen.owner, &seen.port.listeners) {
        (NoteSeen::Live(_), ListenerOwner::ThisInstance, Ok(listeners)) => listeners.first().map(|l| l.pid),
        (NoteSeen::Live(server), ..) => Some(server.pid),
        _ => sole_recognised_pid(driver, &seen.port.listeners),
    };
    match pid {
        Some(pid) => reg.set_adopted_pid(id, pid),
        None => reg.clear_adopted_pid(id),
    }
}

fn finish_noted_start(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    seen: &Sighting,
    before: &InstancePhase,
    now: &InstancePhase,
) -> Option<LifecycleEvent> {
    let NoteSeen::Live(server) = &seen.note else { return None };
    let loaded_here = *now != InstancePhase::Starting && reg.finish_loading(id, server.launched_pid);
    if !loaded_here || (before, now) != (&InstancePhase::Starting, &InstancePhase::Running) {
        return None;
    }
    persist_startup_metrics(reg, id, driver, server.since_launch)
}

fn timeout_message(timed_out: &str) -> String {
    format!("{timed_out} timed out after {} s", STARTUP_TIMEOUT.as_secs())
}

pub fn port_conflict_message(port: u16, holder: Option<&str>) -> String {
    match holder {
        Some(name) => format!("port {port} is in use by \"{name}\""),
        None => format!("port {port} is in use by another process"),
    }
}

fn unknown_holder_message(port: u16, reason: &str) -> String {
    format!("port {port} is in use, but LocalBar couldn't find out by which process: {reason}")
}

pub fn unidentified_server_message(port: u16, reason: &str) -> String {
    format!("LocalBar couldn't find out which process is using port {port}, so it stopped nothing: {reason}")
}

pub(crate) fn unknown_host_message(name: &str, host: &str, port: u16) -> String {
    format!(
        "LocalBar found a server on port {port} of this computer, but \"{name}\" uses the host {host}, which LocalBar doesn't recognise as this computer. It has no record of launching that server for \"{name}\", so it stopped nothing. To stop that server, stop it where you started it."
    )
}

pub fn several_servers_message(port: u16, pids: &[u32]) -> String {
    let pids = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    format!(
        "LocalBar recognises several servers on port {port} (PIDs {pids}) and can't tell which one is this instance's, so it stopped nothing. Stop the ones you don't need where you started them."
    )
}

fn shared_port_phase(shared: &SharedPort) -> InstancePhase {
    error_phase(InstanceErrorKind::PortConflict { port: shared.port }, &shared.message)
}

pub fn refuse_on_shared_port(reg: &mut InstanceRegistry, id: Uuid, shared: &SharedPort) -> Vec<LifecycleEvent> {
    let error = shared_port_phase(shared);
    reg.set_observed_phase(id, error.clone());
    vec![LifecycleEvent::PhaseChanged(id, error)]
}

pub fn forget_lost_server(reg: &mut InstanceRegistry, id: Uuid) {
    let external = reg.get_config(id).is_some_and(|config| config.server_type == ServerType::External);
    if !external && matches!(reg.get_phase(id), Some(InstancePhase::Running | InstancePhase::Starting)) {
        reg.clear_adopted_pid(id);
        reg.set_phase(id, InstancePhase::Stopped).ok();
    }
}

fn settle(
    reg: &mut InstanceRegistry,
    id: Uuid,
    before: &InstancePhase,
    target: &InstancePhase,
) -> Vec<LifecycleEvent> {
    reg.set_observed_phase(id, target.clone());
    if before == target {
        return vec![];
    }
    vec![LifecycleEvent::PhaseChanged(id, target.clone())]
}

fn error_phase(kind: InstanceErrorKind, message: &str) -> InstancePhase {
    InstancePhase::Error(InstanceError { kind, message: message.to_string() })
}

pub fn finish_stop<T>(reg: &mut InstanceRegistry, id: Uuid, result: &Result<T, String>) -> Vec<LifecycleEvent> {
    match result {
        Ok(_) => {
            reg.clear_adopted_pid(id);
            reg.forget_launch(id);
            phase_events(reg, id, InstancePhase::Stopped)
        }
        Err(message) => error_events(reg, id, InstanceErrorKind::StopFailed, message),
    }
}

pub fn fail_start(reg: &mut InstanceRegistry, id: Uuid, kind: InstanceErrorKind, message: &str) -> Vec<LifecycleEvent> {
    error_events(reg, id, kind, message)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopKill {
    NotedGroup,
    AdoptedPid,
    Nothing,
    NoServer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServerProcess {
    pub(crate) pid: u32,
    pub(crate) start_time: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalInstance {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopQuestion {
    pub name: String,
    pub port: u16,
    pub externals: Vec<ExternalInstance>,
    pub(crate) server: ServerProcess,
}

impl StopQuestion {
    fn covers(&self, now: &Self) -> bool {
        self.server == now.server && now.externals.iter().all(|external| self.externals.contains(external))
    }
}

impl fmt::Display for StopQuestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, port, externals, .. } = self;
        let names = externals.iter().map(|external| format!("\"{}\"", external.name)).collect::<Vec<_>>().join(", ");
        let also = match externals.as_slice() {
            [_] => "is an External instance that uses",
            _ => "are External instances that use",
        };
        write!(f, "{names} {also} the same server as \"{name}\", on port {port}. LocalBar has no record of launching it for \"{name}\", so you may be running it yourself.")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopPermission {
    Granted,
    AskFirst(StopQuestion),
    ServerChanged,
}

pub(crate) fn stop_permission(found_by_port: Option<StopQuestion>, confirmed: Option<&StopQuestion>) -> StopPermission {
    match (found_by_port, confirmed) {
        (None, None) => StopPermission::Granted,
        (None, Some(_)) => StopPermission::ServerChanged,
        (Some(now), Some(shown)) if shown.covers(&now) => StopPermission::Granted,
        (Some(now), Some(_)) if now.externals.is_empty() => StopPermission::ServerChanged,
        (Some(now), None) if now.externals.is_empty() => StopPermission::Granted,
        (Some(now), _) => StopPermission::AskFirst(now),
    }
}

pub(crate) fn server_changed_message(name: &str, port: u16) -> String {
    format!("The server on port {port} changed after you were asked about stopping it, so nothing was stopped. Stop \"{name}\" again if you still want to.")
}

pub(crate) fn leave_as_it_was(reg: &mut InstanceRegistry, id: Uuid, before: InstancePhase) -> Vec<LifecycleEvent> {
    reg.set_observed_phase(id, before.clone());
    vec![LifecycleEvent::PhaseChanged(id, before)]
}

pub fn not_started_here_message(port: u16) -> String {
    format!("LocalBar didn't start this server, so it wasn't stopped. It is still listening on port {port}.")
}

pub fn stop_outcome(kill: StopKill, port: u16, port_still_open: bool) -> Result<(), String> {
    match (kill, port_still_open) {
        (StopKill::Nothing, true) => Err(not_started_here_message(port)),
        (StopKill::AdoptedPid, true) => Err(format!("The server was stopped, but port {port} is still in use.")),
        (StopKill::NotedGroup | StopKill::NoServer, _) | (_, false) => Ok(()),
    }
}

pub fn adopted_poll_continues(phase: Option<&InstancePhase>) -> bool {
    match phase {
        Some(InstancePhase::Running) => true,
        Some(InstancePhase::Error(e)) => e.kind != InstanceErrorKind::StopFailed,
        _ => false,
    }
}

pub fn reconnect_notice(pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!("Reconnected to running server (PID {pid})"),
        None => "Reconnected to running server".to_string(),
    }
}

pub fn adopt_health_warning(health: HealthStatus, port: u16) -> Option<String> {
    (health != HealthStatus::Healthy).then(|| format!(
        "The process on port {port} doesn't answer as an LLM server. It was adopted anyway, but will likely show as unreachable."
    ))
}

fn phase_events(reg: &mut InstanceRegistry, id: Uuid, phase: InstancePhase) -> Vec<LifecycleEvent> {
    reg.set_phase(id, phase.clone()).ok();
    vec![LifecycleEvent::PhaseChanged(id, phase)]
}

fn error_events(
    reg: &mut InstanceRegistry,
    id: Uuid,
    kind: InstanceErrorKind,
    msg: &str,
) -> Vec<LifecycleEvent> {
    phase_events(reg, id, error_phase(kind, msg))
}

fn done_with_error(
    reg: &mut InstanceRegistry,
    id: Uuid,
    ctx: &PollContext,
    startup_kind: InstanceErrorKind,
    startup_msg: &str,
    switch_kind: InstanceErrorKind,
    switch_msg: &str,
) -> (PollOutcome, Vec<LifecycleEvent>) {
    let events = match ctx {
        PollContext::Startup => error_events(reg, id, startup_kind, startup_msg),
        PollContext::ModelSwitch { old_key } => {
            reg.update_config(id, |c| c.selected_model_key = old_key.clone()).ok();
            reg.save().ok();
            error_events(reg, id, switch_kind, switch_msg)
        }
    };
    reg.consume_start_time(id);
    (PollOutcome::Done, events)
}

fn persist_startup_metrics(
    reg: &mut InstanceRegistry,
    id: Uuid,
    driver: &dyn ServerDriver,
    elapsed: Duration,
) -> Option<LifecycleEvent> {
    let saved = remember_params(reg, id, driver)
        .and_then(|()| crate::push_restart_duration_sample(reg, id, elapsed.as_secs_f64()));
    saved.err().map(|reason| LifecycleEvent::ModelMemoryNotSaved { id, reason })
}

fn remember_params(reg: &mut InstanceRegistry, id: Uuid, driver: &dyn ServerDriver) -> Result<(), String> {
    if !crate::reads_params_only_at_launch(driver.server_type()) || reg.get_active_profile_params(id).is_some() {
        return Ok(());
    }
    let ran = effective_params(reg, id, driver)?;
    crate::update_model_memory(reg, id, ran)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::persistence::{FilePersistence, InMemoryPersistence, Persistence, ReadOnlyPersistence, STATE_FILE_NAME};
    use crate::registry::InstanceRegistry;
    use crate::testing::MockDriver;
    use crate::types::{
        CanonicalParam, InstanceErrorKind, InstancePhase, ModelMemory, ModelMemoryKey, NamedProfile, ParamValue, ParamValues, ServerInstanceConfig, ServerType,
    };
    use uuid::Uuid;

    use super::{
        adopt, adopt_health_warning, effective_params, adopted_poll_continues, displayed_pid, finish_stop, finish_warm_load, poll_adopted,
        poll_once, reconnect_notice, finish_start, start, stop, stop_outcome, switch_model, InstancePid, LifecycleEvent, Listener, PollContext,
        PollOutcome, PortProbe, StopKill, SwitchPlan, STARTUP_TIMEOUT,
    };
    use crate::driver::HealthStatus;

    fn make_registry() -> InstanceRegistry {
        InstanceRegistry::new(Box::new(InMemoryPersistence::default()))
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn ollama_config(name: &str) -> ServerInstanceConfig {
        let mut cfg = ServerInstanceConfig::new(name, ServerType::Ollama, free_port(), "/usr/bin/ollama");
        cfg.selected_model_key = Some("llama3:8b".into());
        cfg
    }

    fn external_config(name: &str) -> ServerInstanceConfig {
        let mut cfg = ServerInstanceConfig::new(name, ServerType::External, free_port(), "");
        cfg.host = "127.0.0.1".into();
        cfg
    }

    const UNRELATED_COMMAND_LINE: &str = "python3 -m http.server 8090";

    fn listener_with_pid(pid: u32) -> Option<Listener> {
        Some(Listener { pid, command_line: "ollama serve".into() })
    }

    fn occupied_ollama_instance(reg: &mut InstanceRegistry) -> (Uuid, std::net::TcpListener) {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let mut cfg = ServerInstanceConfig::new("a", ServerType::Ollama, port, "/usr/bin/ollama");
        cfg.host = "127.0.0.1".into();
        (reg.add_instance(cfg), socket)
    }

    #[test]
    fn a_start_that_was_stopped_while_probing_does_not_go_ahead() {
        let mut reg = make_registry();
        let config = ServerInstanceConfig::new("Work", ServerType::Ollama, free_port(), "/usr/bin/ollama");
        let id = config.id;
        reg.add_instance(config);
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);
        let probe = PortProbe { health: HealthStatus::Unreachable, port_open: false, listeners: Ok(vec![]) };
        let (plan, events) = finish_start(&mut reg, id, &driver, &probe);
        assert!(plan.is_none() && events.is_empty());
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Stopped));
    }

    #[test]
    fn start_port_conflict_when_unhealthy_listener_unrecognised() {
        let mut reg = make_registry();
        let (id, _socket) = occupied_ollama_instance(&mut reg);
        let driver = MockDriver { recognises_process: false, ..MockDriver::new_unhealthy(ServerType::Ollama) };

        let listener = Listener { pid: 7777, command_line: UNRELATED_COMMAND_LINE.into() };
        let (plan, events) = start(&mut reg, id, &driver, Some(listener));
        assert!(plan.is_none());
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::PortConflict { .. })
        ));
        assert_eq!(reg.get_adopted_pid(id), None);
    }

    #[test]
    fn start_adopts_healthy_unrecognised_listener_without_recording_pid() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver { recognises_process: false, ..MockDriver::new(ServerType::Ollama) };

        let listener = Listener { pid: 8888, command_line: UNRELATED_COMMAND_LINE.into() };
        let (plan, events) = start(&mut reg, id, &driver, Some(listener));
        assert!(plan.is_none());
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_adopted_pid(id), None);
    }

    fn phase_of(events: &[LifecycleEvent]) -> Option<InstancePhase> {
        events.iter().rev().find_map(|e| match e {
            LifecycleEvent::PhaseChanged(_, p) => Some(p.clone()),
            _ => None,
        })
    }

    fn reconnected_pid(events: &[LifecycleEvent]) -> Option<Option<u32>> {
        events.iter().find_map(|e| match e {
            LifecycleEvent::Reconnected { pid, .. } => Some(*pid),
            _ => None,
        })
    }

    #[test]
    fn start_reports_reconnect_with_pid_when_adopting_recognised_healthy_server() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new(ServerType::Ollama);

        let (_, events) = start(&mut reg, id, &driver, listener_with_pid(4242));
        assert_eq!(reconnected_pid(&events), Some(Some(4242)));
    }

    #[test]
    fn start_reports_reconnect_without_pid_when_healthy_listener_unrecognised() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver { recognises_process: false, ..MockDriver::new(ServerType::Ollama) };

        let listener = Listener { pid: 8888, command_line: UNRELATED_COMMAND_LINE.into() };
        let (_, events) = start(&mut reg, id, &driver, Some(listener));
        assert_eq!(reconnected_pid(&events), Some(None));
    }

    #[test]
    fn start_reports_reconnect_when_adopting_recognised_unhealthy_listener() {
        let mut reg = make_registry();
        let (id, _socket) = occupied_ollama_instance(&mut reg);
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (_, events) = start(&mut reg, id, &driver, listener_with_pid(5151));
        assert_eq!(reconnected_pid(&events), Some(Some(5151)));
    }

    #[test]
    fn start_does_not_report_reconnect_when_launching_a_new_server() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (_, events) = start(&mut reg, id, &driver, None);
        assert_eq!(reconnected_pid(&events), None);
    }

    #[test]
    fn start_does_not_report_reconnect_for_external_instance() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("lm-studio"));
        let driver = MockDriver { manages_lifecycle: false, ..MockDriver::new(ServerType::External) };

        let (_, events) = start(&mut reg, id, &driver, None);
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
        assert_eq!(reconnected_pid(&events), None);
    }

    #[test]
    fn reconnect_notice_names_the_pid_when_known() {
        assert_eq!(reconnect_notice(Some(123)), "Reconnected to running server (PID 123)");
        assert_eq!(reconnect_notice(None), "Reconnected to running server");
    }

    #[test]
    fn start_returns_launch_plan_for_unhealthy_managed_instance() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, None);
        assert!(plan.is_some(), "should return a LaunchPlan");
        assert!(matches!(events.first(), Some(LifecycleEvent::PhaseChanged(_, InstancePhase::Starting))), "must emit Starting first");
    }

    #[test]
    fn start_adopts_healthy_instance_as_running() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, None);
        assert!(plan.is_none());
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
    }

    #[test]
    fn start_external_not_reachable_gives_health_check_failed() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("ext"));
        let driver = MockDriver::new_unmanaged_unhealthy(ServerType::External);

        let (plan, events) = start(&mut reg, id, &driver, None);
        assert!(plan.is_none());
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::HealthCheckFailed)
        ));
    }

    #[test]
    fn start_from_stopped_never_leaves_stopped_and_records_start_time() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Stopped));
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        start(&mut reg, id, &driver, None);

        assert_ne!(reg.get_phase(id), Some(&InstancePhase::Stopped), "start must move the instance out of Stopped");
        assert!(reg.consume_start_time(id).is_some(), "start must record the start time");
    }

    #[test]
    fn start_noop_when_starting_or_stopping() {
        for in_progress_phase in [InstancePhase::Starting, InstancePhase::Stopping] {
            let mut reg = make_registry();
            let id = reg.add_instance(ollama_config("a"));
            reg.set_phase(id, in_progress_phase.clone()).unwrap();
            let driver = MockDriver::new(ServerType::Ollama);

            let (plan, events) = start(&mut reg, id, &driver, None);

            assert!(plan.is_none());
            assert!(events.is_empty(), "must not emit events for {in_progress_phase:?}");
            assert_eq!(reg.get_phase(id), Some(&in_progress_phase));
            assert!(reg.consume_start_time(id).is_none(), "must not record a start time for {in_progress_phase:?}");
        }
    }

    #[test]
    fn start_noop_when_managed_instance_already_running() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        let driver = MockDriver::new(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, None);

        assert!(plan.is_none());
        assert!(events.is_empty());
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
        assert!(reg.consume_start_time(id).is_none());
    }

    #[test]
    fn start_proceeds_when_external_instance_already_running() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("lm-studio"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        let driver = MockDriver::new_unhealthy(ServerType::External);

        let (_, events) = start(&mut reg, id, &driver, None);

        assert_eq!(phase_of(&events), Some(InstancePhase::Starting));
    }

    #[test]
    fn stop_sets_stopping_and_returns_grace_secs() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        let driver = MockDriver::new(ServerType::Ollama);

        let (plan, events) = stop(&mut reg, id, &driver);
        assert!(plan.grace_secs >= 0.0);
        assert_eq!(phase_of(&events), Some(InstancePhase::Stopping));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Stopping));
    }

    struct FailLaunchDriver;
    impl crate::driver::ServerDriver for FailLaunchDriver {
        fn server_type(&self) -> crate::types::ServerType { crate::types::ServerType::MlxLm }
        fn param_schema(&self) -> Vec<crate::types::ParamDescriptor> { vec![] }
        fn switch_requires_restart(&self) -> bool { true }
        fn launch(&self, _: &crate::types::ServerInstanceConfig, _: Option<&crate::types::ModelRef>, _: &crate::types::ParamValues) -> Result<crate::driver::LaunchPlan, String> {
            Err("launch failed".into())
        }
        fn stop(&self, _: &crate::types::ServerInstanceConfig) -> crate::driver::ShutdownPlan {
            crate::driver::ShutdownPlan { grace_period_secs: 0.0 }
        }
        fn list_models(&self, _: &crate::types::ServerInstanceConfig) -> Result<Vec<crate::types::ModelRef>, String> { Ok(vec![]) }
        fn switch_model(&self, _: &crate::types::ModelRef, _: &crate::types::ParamValues, _: &crate::types::ServerInstanceConfig) -> Result<(), String> { Ok(()) }
        fn health_check(&self, _: &crate::types::ServerInstanceConfig) -> crate::driver::HealthStatus {
            crate::driver::HealthStatus::Unhealthy("not ready".into())
        }
        fn recognises_process(&self, _: &str) -> bool { false }
    }

    #[test]
    fn switch_model_not_running_returns_key_only() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new(ServerType::Ollama);

        let (plan, events) = switch_model(&mut reg, id, "new-model", &driver);

        assert!(matches!(plan, SwitchPlan::KeyOnly));
        assert!(events.is_empty(), "no phase change when instance is not running");
        assert_eq!(reg.get_config(id).unwrap().selected_model_key.as_deref(), Some("new-model"));
    }

    #[test]
    fn switch_model_restart_driver_returns_restart_plan() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        let driver = MockDriver::new_restart(ServerType::MlxLm);

        let (plan, events) = switch_model(&mut reg, id, "new-model", &driver);

        match plan {
            SwitchPlan::Restart { old_key, .. } => assert_eq!(old_key.as_deref(), Some("llama3:8b")),
            other => panic!("expected Restart, got {other:?}"),
        }
        assert_eq!(phase_of(&events), Some(InstancePhase::SwitchingModel));
        assert!(reg.consume_start_time(id).is_some(), "start time must be recorded before a restart");
    }

    #[test]
    fn switch_model_sync_driver_returns_warm_load_plan() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        let driver = MockDriver::new(ServerType::Ollama);

        let (plan, events) = switch_model(&mut reg, id, "new-model", &driver);

        match plan {
            SwitchPlan::WarmLoad { model, old_key } => {
                assert_eq!(model.key, "new-model");
                assert_eq!(old_key.as_deref(), Some("llama3:8b"));
            }
            other => panic!("expected WarmLoad, got {other:?}"),
        }
        assert_eq!(phase_of(&events), Some(InstancePhase::SwitchingModel));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::SwitchingModel), "must not resolve to Running until finish_warm_load");
    }

    #[test]
    fn switch_model_restart_launch_failure_restores_old_key_and_fails() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();

        let (plan, events) = switch_model(&mut reg, id, "new-model", &FailLaunchDriver);

        assert!(matches!(plan, SwitchPlan::Failed { .. }));
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::ModelSwitchFailed)
        ));
        assert_eq!(reg.get_config(id).unwrap().selected_model_key.as_deref(), Some("llama3:8b"), "old key must be restored");
        assert!(reg.consume_start_time(id).is_none(), "restart launch failure must not leak start time");
    }

    #[test]
    fn finish_warm_load_ok_sets_running_and_persists_metrics() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::SwitchingModel).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        let events = finish_warm_load(&mut reg, id, &driver, Ok(()), None);

        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
        assert!(reg.consume_start_time(id).is_none(), "start time must be consumed");
    }

    #[test]
    fn finish_warm_load_err_restores_old_key_and_sets_error() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::SwitchingModel).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);
        let old_key = Some("old-model".to_string());

        let events = finish_warm_load(&mut reg, id, &driver, Err("driver switch failed".into()), old_key.clone());

        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::ModelSwitchFailed)
        ));
        assert_eq!(reg.get_config(id).unwrap().selected_model_key, old_key, "must roll back to the old key");
        assert!(reg.consume_start_time(id).is_none(), "start time must be consumed");
    }

    #[test]
    fn adopt_sets_running() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("ext"));
        reg.set_phase(id, InstancePhase::Starting).unwrap();

        let events = adopt(&mut reg, id);
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
    }

    #[test]
    fn poll_once_continue_when_not_yet_healthy() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Starting).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        let (outcome, events) = poll_once(
            &mut reg, id, &driver,
            false, true, Duration::from_secs(1), PollContext::Startup,
        );
        assert_eq!(outcome, PollOutcome::Continue);
        assert!(events.is_empty());
    }

    #[test]
    fn poll_once_done_when_healthy() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Starting).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        let (outcome, events) = poll_once(
            &mut reg, id, &driver,
            true, true, Duration::from_secs(2), PollContext::Startup,
        );
        assert_eq!(outcome, PollOutcome::Done);
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
    }

    #[test]
    fn poll_once_done_on_process_exit() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Starting).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        let (outcome, events) = poll_once(
            &mut reg, id, &driver,
            false, false, Duration::from_secs(1), PollContext::Startup,
        );
        assert_eq!(outcome, PollOutcome::Done);
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::LaunchFailed)
        ));
    }

    fn poll_unanswered(phase: InstancePhase, since: Duration, ctx: PollContext) -> (PollOutcome, InstancePhase) {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, phase).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);
        let (outcome, _) = poll_once(&mut reg, id, &driver, false, true, since, ctx);
        (outcome, reg.get_phase(id).unwrap().clone())
    }

    #[test]
    fn a_server_not_yet_healthy_119_s_after_its_start_is_still_starting() {
        let polled = poll_unanswered(InstancePhase::Starting, Duration::from_secs(119), PollContext::Startup);
        assert_eq!(polled, (PollOutcome::Continue, InstancePhase::Starting));
    }

    #[test]
    fn a_server_not_healthy_120_s_after_its_start_has_failed_its_health_check() {
        let (outcome, phase) = poll_unanswered(InstancePhase::Starting, Duration::from_secs(120), PollContext::Startup);
        assert_eq!(outcome, PollOutcome::Done);
        assert!(matches!(&phase, InstancePhase::Error(e) if e.kind == InstanceErrorKind::HealthCheckFailed), "{phase:?}");
    }

    #[test]
    fn a_model_switch_is_still_switching_until_the_startup_timeout_and_then_has_failed_its_health_check() {
        let switch = || PollContext::ModelSwitch { old_key: Some("old-model".into()) };
        let just_before = STARTUP_TIMEOUT - Duration::from_secs(1);
        let polled = poll_unanswered(InstancePhase::SwitchingModel, just_before, switch());
        assert_eq!(polled, (PollOutcome::Continue, InstancePhase::SwitchingModel));
        let (outcome, phase) = poll_unanswered(InstancePhase::SwitchingModel, STARTUP_TIMEOUT, switch());
        assert_eq!(outcome, PollOutcome::Done);
        assert!(matches!(&phase, InstancePhase::Error(e) if e.kind == InstanceErrorKind::HealthCheckFailed), "{phase:?}");
    }

    #[test]
    fn both_timeout_messages_name_the_startup_timeout() {
        let message_after_the_timeout = |phase, ctx| match poll_unanswered(phase, STARTUP_TIMEOUT, ctx).1 {
            InstancePhase::Error(e) => e.message,
            other => panic!("expected an error, got {other:?}"),
        };
        let started = message_after_the_timeout(InstancePhase::Starting, PollContext::Startup);
        let switched = message_after_the_timeout(InstancePhase::SwitchingModel, PollContext::ModelSwitch { old_key: None });
        let seconds = STARTUP_TIMEOUT.as_secs();
        assert_eq!(started, format!("startup timed out after {seconds} s"));
        assert_eq!(switched, format!("model switch timed out after {seconds} s"));
    }

    #[test]
    fn poll_once_done_on_timeout() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Starting).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        let (outcome, events) = poll_once(
            &mut reg, id, &driver,
            false, true, STARTUP_TIMEOUT, PollContext::Startup,
        );
        assert_eq!(outcome, PollOutcome::Done);
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::HealthCheckFailed)
        ));
    }

    #[test]
    fn poll_once_model_switch_timeout_rolls_back_key() {
        let mut reg = make_registry();
        let mut cfg = ollama_config("a");
        cfg.selected_model_key = Some("new-model".into());
        let id = reg.add_instance(cfg);
        reg.set_phase(id, InstancePhase::SwitchingModel).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        let old_key = Some("old-model".to_string());
        let (outcome, _) = poll_once(
            &mut reg, id, &driver,
            false, true, STARTUP_TIMEOUT,
            PollContext::ModelSwitch { old_key: old_key.clone() },
        );
        assert_eq!(outcome, PollOutcome::Done);
        assert_eq!(reg.get_config(id).unwrap().selected_model_key, old_key, "must roll back");
    }

    #[test]
    fn poll_once_healthy_consumes_start_time() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Starting).unwrap();
        reg.record_start_time(id);
        let driver = MockDriver::new(ServerType::Ollama);

        poll_once(&mut reg, id, &driver, true, true, Duration::from_secs(2), PollContext::Startup);
        assert!(reg.consume_start_time(id).is_none(), "start time must be consumed");
    }

    #[test]
    fn poll_adopted_running_to_error_when_unhealthy() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("ext"));
        reg.set_phase(id, InstancePhase::Running).unwrap();

        let events = poll_adopted(&mut reg, id, false);
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::HealthCheckFailed)
        ));
    }

    #[test]
    fn poll_adopted_error_to_running_when_healthy() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("ext"));
        reg.set_phase(id, InstancePhase::Error(crate::types::InstanceError {
            kind: crate::types::InstanceErrorKind::HealthCheckFailed,
            message: "gone".into(),
        })).unwrap();

        let events = poll_adopted(&mut reg, id, true);
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
    }

    #[test]
    fn poll_adopted_no_event_when_healthy_and_running() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("ext"));
        reg.set_phase(id, InstancePhase::Running).unwrap();

        let events = poll_adopted(&mut reg, id, true);
        assert!(events.is_empty());
    }

    #[test]
    fn poll_once_noop_when_phase_is_terminal() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Stopped).unwrap();
        let driver = MockDriver::new(ServerType::Ollama);

        let (outcome, events) = poll_once(
            &mut reg, id, &driver,
            true, true, Duration::from_secs(1), PollContext::Startup,
        );
        assert_eq!(outcome, PollOutcome::Done);
        assert!(events.is_empty(), "terminal phase must produce no events");
    }

    #[test]
    fn start_port_in_use_gives_port_conflict() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut reg = make_registry();
        let mut cfg = ServerInstanceConfig::new("a", ServerType::Ollama, port, "/usr/bin/ollama");
        cfg.host = "127.0.0.1".into();
        cfg.selected_model_key = Some("llama3:8b".into());
        let id = reg.add_instance(cfg);
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, None);
        assert!(plan.is_none());
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::PortConflict { .. })
        ));
    }

    #[test]
    fn start_adopts_healthy_instance_records_pid_when_provided() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, listener_with_pid(4242));
        assert!(plan.is_none());
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_adopted_pid(id), Some(4242));
    }

    #[test]
    fn start_adopts_unhealthy_recognised_listener_with_pid() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut reg = make_registry();
        let mut cfg = ServerInstanceConfig::new("a", ServerType::Ollama, port, "/usr/bin/ollama");
        cfg.host = "127.0.0.1".into();
        cfg.selected_model_key = Some("llama3:8b".into());
        let id = reg.add_instance(cfg);
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, listener_with_pid(9999));
        assert!(plan.is_none());
        assert_eq!(phase_of(&events), Some(InstancePhase::Running));
        assert_eq!(reg.get_adopted_pid(id), Some(9999));
    }

    #[test]
    fn start_still_port_conflict_when_pid_unknown() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut reg = make_registry();
        let mut cfg = ServerInstanceConfig::new("a", ServerType::Ollama, port, "/usr/bin/ollama");
        cfg.host = "127.0.0.1".into();
        cfg.selected_model_key = Some("llama3:8b".into());
        let id = reg.add_instance(cfg);
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, None);
        assert!(plan.is_none());
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::PortConflict { .. })
        ));
        assert_eq!(reg.get_adopted_pid(id), None);
    }

    #[test]
    fn start_port_conflict_when_pid_known_but_driver_unmanaged() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut reg = make_registry();
        let mut cfg = ServerInstanceConfig::new("ext", ServerType::External, port, "");
        cfg.host = "127.0.0.1".into();
        let id = reg.add_instance(cfg);
        let driver = MockDriver::new_unmanaged_unhealthy(ServerType::External);

        let (plan, events) = start(&mut reg, id, &driver, listener_with_pid(1234));
        assert!(plan.is_none());
        assert!(matches!(
            phase_of(&events),
            Some(InstancePhase::Error(e)) if matches!(e.kind, crate::types::InstanceErrorKind::PortConflict { .. })
        ));
        assert_eq!(reg.get_adopted_pid(id), None);
    }

    #[test]
    fn start_launches_when_nothing_listening_and_pid_known_is_ignored() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        let driver = MockDriver::new_unhealthy(ServerType::Ollama);

        let (plan, events) = start(&mut reg, id, &driver, listener_with_pid(555));
        assert!(plan.is_some(), "nothing is listening, so a launch plan is still expected");
        assert_eq!(phase_of(&events), Some(InstancePhase::Starting));
        assert_eq!(reg.get_adopted_pid(id), None, "must not record a pid when nothing was actually adopted");
    }

    fn mlx_config(model_key: &str) -> ServerInstanceConfig {
        let mut cfg = ServerInstanceConfig::new("mlx", ServerType::MlxLm, free_port(), "/usr/bin/mlx");
        cfg.selected_model_key = Some(model_key.into());
        cfg
    }

    fn params(entries: &[(CanonicalParam, ParamValue)]) -> ParamValues {
        ParamValues { values: entries.iter().cloned().collect(), system_prompt: None }
    }

    fn remember(reg: &mut InstanceRegistry, server_type: ServerType, model_key: &str, last_used: ParamValues) {
        let mut memory = ModelMemory::new(server_type, model_key);
        memory.last_used_params = last_used;
        reg.upsert_model_memory(memory).unwrap();
    }

    fn last_launch_params(driver: &MockDriver) -> ParamValues {
        driver.launch_params.lock().unwrap().last().cloned().expect("driver.launch must have been called")
    }

    #[test]
    fn mlx_lm_start_launches_with_effective_params_not_raw_instance_params() {
        let mut reg = make_registry();
        let mut cfg = mlx_config("model-a");
        cfg.instance_params = params(&[(CanonicalParam::MaxTokens, ParamValue::Int(512))]);
        let id = reg.add_instance(cfg);
        let driver = MockDriver::new_unhealthy(ServerType::MlxLm);

        let (plan, _) = start(&mut reg, id, &driver, None);

        assert!(plan.is_some());
        let launched = last_launch_params(&driver);
        assert_eq!(launched.values.get(&CanonicalParam::Temperature), Some(&ParamValue::Double(0.8)));
        assert_eq!(launched.values.get(&CanonicalParam::MaxTokens), Some(&ParamValue::Int(512)));
        assert_eq!(launched.values.get(&CanonicalParam::ContextLength), Some(&ParamValue::Int(4096)));
    }

    #[test]
    fn mlx_lm_restart_switch_launches_with_the_new_models_effective_params() {
        let mut reg = make_registry();
        let id = reg.add_instance(mlx_config("model-a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        remember(&mut reg, ServerType::MlxLm, "model-b", params(&[(CanonicalParam::Temperature, ParamValue::Double(0.2))]));
        let driver = MockDriver::new_restart(ServerType::MlxLm);

        let (plan, _) = switch_model(&mut reg, id, "model-b", &driver);

        assert!(matches!(plan, SwitchPlan::Restart { .. }));
        assert_eq!(last_launch_params(&driver).values.get(&CanonicalParam::Temperature), Some(&ParamValue::Double(0.2)));
    }

    #[test]
    fn after_a_successful_start_the_editor_shows_what_was_saved() {
        let mut reg = make_registry();
        let id = reg.add_instance(mlx_config("model-a"));
        remember(&mut reg, ServerType::MlxLm, "model-a", params(&[(CanonicalParam::Temperature, ParamValue::Double(0.3))]));
        let driver = MockDriver::new_unhealthy(ServerType::MlxLm);
        let saved = ParamValues {
            system_prompt: Some("be brief".into()),
            ..params(&[(CanonicalParam::Temperature, ParamValue::Double(0.7)), (CanonicalParam::MaxTokens, ParamValue::Int(256))])
        };
        crate::set_instance_params(&mut reg, id, saved.clone(), &driver).unwrap();

        start(&mut reg, id, &driver, None);
        poll_once(&mut reg, id, &driver, true, true, Duration::from_secs(1), PollContext::Startup);

        let shown = effective_params(&reg, id, &driver).unwrap();
        for (param, value) in &saved.values {
            assert_eq!(shown.values.get(param), Some(value), "{param:?}");
        }
        assert_eq!(shown.system_prompt, saved.system_prompt);
    }

    #[test]
    fn after_a_successful_start_model_memory_records_the_effective_params_that_ran() {
        let mut reg = make_registry();
        let mut cfg = mlx_config("model-a");
        cfg.instance_params = params(&[(CanonicalParam::Temperature, ParamValue::Double(0.7))]);
        let id = reg.add_instance(cfg);
        remember(&mut reg, ServerType::MlxLm, "model-a", params(&[(CanonicalParam::Temperature, ParamValue::Double(0.3))]));
        let driver = MockDriver::new_unhealthy(ServerType::MlxLm);

        start(&mut reg, id, &driver, None);
        let ran = last_launch_params(&driver);
        poll_once(&mut reg, id, &driver, true, true, Duration::from_secs(1), PollContext::Startup);

        let key = ModelMemoryKey { server_type: ServerType::MlxLm, model_key: "model-a".into() };
        assert_eq!(reg.get_model_memory(&key).unwrap().last_used_params, ran);
    }

    fn run_once(reg: &mut InstanceRegistry, id: Uuid, driver: &MockDriver) -> Vec<LifecycleEvent> {
        start(reg, id, driver, None);
        poll_once(reg, id, driver, true, true, Duration::from_secs(1), PollContext::Startup).1
    }

    #[test]
    fn a_new_instance_of_a_model_starts_from_the_last_working_setup() {
        let mut reg = make_registry();
        let mut tuned = mlx_config("model-a");
        tuned.instance_params = params(&[(CanonicalParam::Temperature, ParamValue::Double(0.7))]);
        let tuned = reg.add_instance(tuned);
        let fresh = reg.add_instance(mlx_config("model-a"));
        let driver = MockDriver::new_unhealthy(ServerType::MlxLm);

        run_once(&mut reg, tuned, &driver);
        run_once(&mut reg, fresh, &driver);
        assert_eq!(last_launch_params(&driver).values.get(&CanonicalParam::Temperature), Some(&ParamValue::Double(0.7)));
    }

    #[test]
    fn a_run_with_an_active_profile_keeps_its_restart_time_but_not_its_params() {
        let profile = NamedProfile {
            id: Uuid::new_v4(),
            name: "hot".into(),
            params: params(&[(CanonicalParam::Temperature, ParamValue::Double(1.5))]),
            server_type: None,
        };
        let mut persistence = InMemoryPersistence::default();
        persistence.save_profiles(std::slice::from_ref(&profile)).unwrap();
        let mut reg = InstanceRegistry::new(Box::new(persistence));
        reg.load_profiles().unwrap();
        let id = reg.add_instance(mlx_config("model-a"));
        reg.update_config(id, |c| c.active_profile_id = Some(profile.id)).unwrap();

        run_once(&mut reg, id, &MockDriver::new_unhealthy(ServerType::MlxLm));
        let key = ModelMemoryKey { server_type: ServerType::MlxLm, model_key: "model-a".into() };
        let memory = reg.get_model_memory(&key).unwrap();
        assert_eq!(memory.last_used_params, ParamValues::default());
        assert_eq!(memory.restart_duration_samples, vec![1.0]);
    }

    #[test]
    fn params_saved_blank_after_a_run_stay_blank_on_the_next_start() {
        let mut reg = make_registry();
        let id = reg.add_instance(mlx_config("model-a"));
        let driver = MockDriver::new_unhealthy(ServerType::MlxLm);
        let tuned = ParamValues {
            system_prompt: Some("be brief".into()),
            ..params(&[(CanonicalParam::Temperature, ParamValue::Double(0.3))])
        };
        crate::set_instance_params(&mut reg, id, tuned, &driver).unwrap();
        run_once(&mut reg, id, &driver);
        reg.set_phase(id, InstancePhase::Stopped).unwrap();
        crate::set_instance_params(&mut reg, id, ParamValues::default(), &driver).unwrap();
        run_once(&mut reg, id, &driver);
        assert_eq!(driver.launch_params.lock().unwrap().len(), 2);

        let launched = last_launch_params(&driver);
        assert_eq!(launched.values.get(&CanonicalParam::Temperature), Some(&ParamValue::Double(0.8)));
        assert_eq!(launched.system_prompt, None);
    }

    #[test]
    fn params_saved_blank_stay_blank_after_the_state_file_is_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let open = || InstanceRegistry::new(Box::new(FilePersistence::new(dir.path().join(STATE_FILE_NAME))));
        let mut reg = open();
        let id = reg.add_instance(mlx_config("model-a"));
        let driver = MockDriver::new_unhealthy(ServerType::MlxLm);
        remember(&mut reg, ServerType::MlxLm, "model-a", params(&[(CanonicalParam::Temperature, ParamValue::Double(0.7))]));
        crate::set_instance_params(&mut reg, id, ParamValues::default(), &driver).unwrap();

        let mut reopened = open();
        reopened.load().unwrap();
        let shown = effective_params(&reopened, id, &driver).unwrap();
        assert_eq!(shown.values.get(&CanonicalParam::Temperature), Some(&ParamValue::Double(0.8)));
    }

    #[test]
    fn an_ollama_run_keeps_its_restart_time_but_not_its_params() {
        let mut reg = make_registry();
        let mut cfg = ollama_config("o");
        cfg.selected_model_key = Some("llama3:8b".into());
        let id = reg.add_instance(cfg);
        run_once(&mut reg, id, &MockDriver::new_unhealthy(ServerType::Ollama));
        let key = ModelMemoryKey { server_type: ServerType::Ollama, model_key: "llama3:8b".into() };
        let memory = reg.get_model_memory(&key).unwrap();
        assert_eq!(memory.last_used_params, ParamValues::default());
        assert_eq!(memory.restart_duration_samples, vec![1.0]);
    }

    #[test]
    fn a_model_memory_that_cannot_be_saved_is_reported_and_the_server_still_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut reg = InstanceRegistry::new(Box::new(ReadOnlyPersistence::new(dir.path().join(STATE_FILE_NAME))));
        let id = reg.add_instance(mlx_config("model-a"));
        let events = run_once(&mut reg, id, &MockDriver::new_unhealthy(ServerType::MlxLm));
        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Running));
        assert!(matches!(events.last(), Some(LifecycleEvent::ModelMemoryNotSaved { id: about, .. }) if *about == id));
    }

    #[test]
    fn record_and_consume_start_time() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        assert!(reg.consume_start_time(id).is_none(), "none before record");
        reg.record_start_time(id);
        let t = reg.consume_start_time(id);
        assert!(t.is_some(), "should have instant after record");
        assert!(reg.consume_start_time(id).is_none(), "consumed once means gone");
    }

    #[test]
    fn displayed_pid_adopted_wins_over_spawned_and_listener() {
        let result = displayed_pid(Some(111), Some(222), Some(333));
        assert_eq!(result, Some(InstancePid { pid: 222, adopted: true }));
    }

    #[test]
    fn displayed_pid_prefers_listener_over_spawned_child() {
        let result = displayed_pid(Some(111), None, Some(333));
        assert_eq!(result, Some(InstancePid { pid: 333, adopted: false }));
    }

    #[test]
    fn displayed_pid_falls_back_to_spawned_child_without_listener() {
        let result = displayed_pid(Some(111), None, None);
        assert_eq!(result, Some(InstancePid { pid: 111, adopted: false }));
    }

    #[test]
    fn displayed_pid_none_when_nothing_known() {
        assert_eq!(displayed_pid(None, None, None), None);
    }

    #[test]
    fn a_launch_is_forgotten_once_its_server_is_stopped_and_kept_if_the_stop_failed() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.record_launch(id, 4242);
        finish_stop(&mut reg, id, &Err::<(), _>("survived SIGKILL".to_string()));
        assert_eq!(reg.launched_pid(id), Some(4242));
        finish_stop(&mut reg, id, &Ok(()));
        assert_eq!(reg.launched_pid(id), None);
    }

    #[test]
    fn stop_of_a_noted_group_or_of_nothing_running_succeeds_even_if_a_stranger_has_the_port() {
        assert_eq!(stop_outcome(StopKill::NotedGroup, 8090, true), Ok(()));
        assert_eq!(stop_outcome(StopKill::NoServer, 8090, true), Ok(()));
    }

    #[test]
    fn stop_of_a_server_found_by_its_port_fails_if_the_port_is_still_open() {
        let still_open = Err("The server was stopped, but port 8090 is still in use.".to_string());
        assert_eq!(stop_outcome(StopKill::AdoptedPid, 8090, true), still_open);
        assert_eq!(stop_outcome(StopKill::AdoptedPid, 8090, false), Ok(()));
    }

    #[test]
    fn stop_without_kill_reports_server_still_listening_when_port_open() {
        let err = stop_outcome(StopKill::Nothing, 8090, true).unwrap_err();
        assert!(err.contains("wasn't stopped"));
        assert!(err.contains("8090"));
    }

    #[test]
    fn stop_without_kill_succeeds_when_port_closed() {
        assert_eq!(stop_outcome(StopKill::Nothing, 8090, false), Ok(()));
    }

    #[test]
    fn adopted_poll_stops_after_a_failed_stop() {
        let phase = InstancePhase::Error(crate::types::InstanceError {
            kind: crate::types::InstanceErrorKind::StopFailed,
            message: "still listening".into(),
        });
        assert!(!adopted_poll_continues(Some(&phase)));
    }

    #[test]
    fn adopted_poll_continues_while_running_or_unreachable() {
        let unreachable = InstancePhase::Error(crate::types::InstanceError {
            kind: crate::types::InstanceErrorKind::HealthCheckFailed,
            message: "server is no longer reachable".into(),
        });
        assert!(adopted_poll_continues(Some(&InstancePhase::Running)));
        assert!(adopted_poll_continues(Some(&unreachable)));
        assert!(!adopted_poll_continues(Some(&InstancePhase::Stopped)));
    }

    #[test]
    fn adopting_a_non_llm_server_warns() {
        let warning = adopt_health_warning(crate::driver::HealthStatus::Unhealthy("404".into()), 8090).unwrap();
        assert!(warning.contains("8090"));
    }

    #[test]
    fn adopting_a_healthy_server_does_not_warn() {
        assert_eq!(adopt_health_warning(crate::driver::HealthStatus::Healthy, 8090), None);
    }
}
