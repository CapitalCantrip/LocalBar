use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::driver::{HealthStatus, LaunchPlan, ServerDriver, ShutdownPlan};
use crate::drivers::ollama::generate_modelfile;
use crate::host::{ProcessHost, SpawnError, SpawnSpec};
use crate::manager::Clock;
use crate::types::{
    CanonicalParam, ModelRef, ParamDescriptor, ParamValue, ParamValues, ServerInstanceConfig,
    ServerType,
};

pub struct MockDriver {
    pub server_type: ServerType,
    pub models: Vec<ModelRef>,
    pub health_status: HealthStatus,
    pub manages_lifecycle: bool,
    pub switch_requires_restart: bool,
    pub recognises_process: bool,
    pub managed_config_calls: Arc<Mutex<Vec<(String, String)>>>,
    pub delete_config_calls: Arc<Mutex<Vec<String>>>,
    pub launch_params: Arc<Mutex<Vec<ParamValues>>>,
    pub during_health_check: Arc<dyn Fn() + Send + Sync>,
}

impl MockDriver {
    pub fn new(server_type: ServerType) -> Self {
        Self {
            server_type,
            models: Self::default_models(),
            health_status: HealthStatus::Healthy,
            manages_lifecycle: true,
            switch_requires_restart: false,
            recognises_process: true,
            managed_config_calls: Arc::new(Mutex::new(Vec::new())),
            delete_config_calls: Arc::new(Mutex::new(Vec::new())),
            launch_params: Arc::new(Mutex::new(Vec::new())),
            during_health_check: Arc::new(|| {}),
        }
    }

    fn default_models() -> Vec<ModelRef> {
        fn mk(key: &str, name: &str) -> ModelRef {
            ModelRef { key: key.into(), display_name: name.into(), publisher: None, architecture: None, size_bytes: None, modified_secs: None }
        }
        vec![mk("model-a", "Model A"), mk("model-b", "Model B")]
    }

    pub fn new_unhealthy(server_type: ServerType) -> Self {
        Self {
            health_status: HealthStatus::Unhealthy("not ready".into()),
            ..Self::new(server_type)
        }
    }

    pub fn new_unmanaged_unhealthy(server_type: ServerType) -> Self {
        Self {
            health_status: HealthStatus::Unhealthy("not ready".into()),
            manages_lifecycle: false,
            ..Self::new(server_type)
        }
    }

    pub fn new_restart(server_type: ServerType) -> Self {
        Self { switch_requires_restart: true, ..Self::new(server_type) }
    }

    pub fn default_schema() -> Vec<ParamDescriptor> {
        vec![
            ParamDescriptor {
                param: CanonicalParam::Temperature,
                server_flag_name: "--temperature",
                modelfile_param_name: Some("temperature"),
                default_value: Some(ParamValue::Double(0.8)),
            },
            ParamDescriptor {
                param: CanonicalParam::MaxTokens,
                server_flag_name: "--max-tokens",
                modelfile_param_name: None,
                default_value: Some(ParamValue::Int(2048)),
            },
            ParamDescriptor {
                param: CanonicalParam::ContextLength,
                server_flag_name: "--ctx-size",
                modelfile_param_name: Some("num_ctx"),
                default_value: Some(ParamValue::Int(4096)),
            },
        ]
    }
}

impl ServerDriver for MockDriver {
    fn server_type(&self) -> ServerType {
        self.server_type
    }

    fn param_schema(&self) -> Vec<ParamDescriptor> {
        Self::default_schema()
    }

    fn launch(
        &self,
        config: &ServerInstanceConfig,
        _model: Option<&ModelRef>,
        params: &ParamValues,
    ) -> Result<LaunchPlan, String> {
        self.launch_params.lock().unwrap().push(params.clone());
        Ok(LaunchPlan {
            executable: config.executable_path.clone(),
            arguments: vec!["--port".to_string(), config.port.to_string()],
            environment: Vec::new(),
            working_directory: None,
        })
    }

    fn stop(&self, _config: &ServerInstanceConfig) -> ShutdownPlan {
        ShutdownPlan { grace_period_secs: 5.0 }
    }

    fn list_models(&self, _config: &ServerInstanceConfig) -> Result<Vec<ModelRef>, String> {
        Ok(self.models.clone())
    }

    fn switch_model(
        &self,
        _model: &ModelRef,
        _params: &ParamValues,
        _config: &ServerInstanceConfig,
    ) -> Result<(), String> {
        Ok(())
    }

    fn health_check(&self, _config: &ServerInstanceConfig) -> HealthStatus {
        (self.during_health_check)();
        self.health_status.clone()
    }

    fn recognises_process(&self, command_line: &str) -> bool {
        self.recognises_process && command_line != UNRELATED_PROCESS
    }

    fn manages_lifecycle(&self) -> bool {
        self.manages_lifecycle
    }

    fn switch_requires_restart(&self) -> bool {
        self.switch_requires_restart
    }

    fn generate_managed_config(
        &self,
        base_key: &str,
        params: &ParamValues,
        _config: &ServerInstanceConfig,
    ) -> Option<String> {
        if self.server_type == ServerType::Ollama {
            Some(generate_modelfile(&Self::default_schema(), base_key, params))
        } else {
            None
        }
    }

    fn managed_config_tag(&self, model_key: &str, instance_id: Uuid) -> Option<String> {
        if self.server_type == ServerType::Ollama {
            let sanitized = model_key
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
                .collect::<String>();
            Some(format!("localbar/{sanitized}-{}", &instance_id.to_string()[..8]))
        } else {
            None
        }
    }

    fn apply_managed_config(
        &self,
        _config: &ServerInstanceConfig,
        tag: &str,
        content: &str,
    ) -> Result<(), String> {
        self.managed_config_calls.lock().unwrap().push((tag.to_string(), content.to_string()));
        Ok(())
    }

    fn delete_managed_config(
        &self,
        _config: &ServerInstanceConfig,
        tag: &str,
    ) -> Result<(), String> {
        self.delete_config_calls.lock().unwrap().push(tag.to_string());
        Ok(())
    }
}

pub struct HandClock {
    now: Mutex<SystemTime>,
}

impl Default for HandClock {
    fn default() -> Self {
        Self { now: Mutex::new(SystemTime::now()) }
    }
}

impl HandClock {
    pub fn advance(&self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }
}

impl Clock for HandClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }
}

pub const UNRELATED_PROCESS: &str = "an unrelated process";
const FIRST_FAKE_PID: u32 = 1000;
const THIS_MACHINE: &str = "127.0.0.1";

struct FakeProcess {
    command_line: String,
    group: u32,
    start_time: u64,
}

#[derive(Default)]
struct FakeProcesses {
    running: HashMap<u32, FakeProcess>,
    listeners: HashMap<u16, Vec<u32>>,
    ports_with_no_visible_owner: HashSet<u16>,
    spawned: Vec<SpawnSpec>,
    stopped: Vec<u32>,
    stopped_groups: Vec<u32>,
    started_since_boot: u32,
    boots: u32,
    next_spawn_error: Option<SpawnError>,
    listener_lookup_failure: Option<String>,
    args_failure: Option<String>,
    unstoppable: bool,
}

type Interruption = Mutex<Option<Box<dyn FnOnce() + Send>>>;

#[derive(Default)]
pub struct FakeProcessHost {
    processes: Mutex<FakeProcesses>,
    during_spawn: Interruption,
    during_stop: Interruption,
    during_listener_lookup: Interruption,
    during_probes: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

fn interrupt(interruption: &Interruption) {
    let action = interruption.lock().unwrap().take();
    if let Some(action) = action {
        action();
    }
}

impl FakeProcessHost {
    pub fn add_process(&self, command_line: &str) -> u32 {
        self.processes.lock().unwrap().add(command_line, None)
    }

    pub fn add_child(&self, parent: u32, command_line: &str) -> u32 {
        let mut processes = self.processes.lock().unwrap();
        let group = processes.running[&parent].group;
        processes.add(command_line, Some(group))
    }

    pub fn reuse_pid(&self, pid: u32, command_line: &str) {
        let mut processes = self.processes.lock().unwrap();
        processes.remove(pid);
        processes.insert(pid, command_line, pid);
    }

    pub fn reboot(&self) {
        let mut processes = self.processes.lock().unwrap();
        processes.running.clear();
        processes.listeners.clear();
        processes.started_since_boot = 0;
        processes.boots += 1;
    }

    pub fn listen(&self, pid: u32, port: u16) {
        self.processes.lock().unwrap().listeners.insert(port, vec![pid]);
    }

    pub fn listen_alongside(&self, pid: u32, port: u16) {
        let mut processes = self.processes.lock().unwrap();
        let listeners = processes.listeners.entry(port).or_default();
        listeners.push(pid);
        listeners.sort_unstable();
    }

    pub fn open_with_no_visible_owner(&self, port: u16) {
        self.processes.lock().unwrap().ports_with_no_visible_owner.insert(port);
    }

    pub fn close(&self, port: u16) {
        let mut processes = self.processes.lock().unwrap();
        processes.ports_with_no_visible_owner.remove(&port);
        processes.listeners.remove(&port);
    }

    pub fn exit(&self, pid: u32) {
        self.processes.lock().unwrap().remove(pid);
    }

    pub fn fail_next_spawn(&self, error: SpawnError) {
        self.processes.lock().unwrap().next_spawn_error = Some(error);
    }

    pub fn fail_listener_lookups(&self, reason: &str) {
        self.processes.lock().unwrap().listener_lookup_failure = Some(reason.to_string());
    }

    pub fn mend_listener_lookups(&self) {
        self.processes.lock().unwrap().listener_lookup_failure = None;
    }

    pub fn fail_args_lookups(&self, reason: &str) {
        self.processes.lock().unwrap().args_failure = Some(reason.to_string());
    }

    pub fn during_next_spawn(&self, action: impl FnOnce() + Send + 'static) {
        *self.during_spawn.lock().unwrap() = Some(Box::new(action));
    }

    pub fn during_next_stop(&self, action: impl FnOnce() + Send + 'static) {
        *self.during_stop.lock().unwrap() = Some(Box::new(action));
    }

    pub fn during_next_listener_lookup(&self, action: impl FnOnce() + Send + 'static) {
        *self.during_listener_lookup.lock().unwrap() = Some(Box::new(action));
    }

    pub fn during_every_probe(&self, action: impl Fn() + Send + Sync + 'static) {
        *self.during_probes.lock().unwrap() = Some(Arc::new(action));
    }

    fn probed(&self) -> MutexGuard<'_, FakeProcesses> {
        let action = self.during_probes.lock().unwrap().clone();
        if let Some(action) = action {
            action();
        }
        self.processes.lock().unwrap()
    }

    pub fn make_unstoppable(&self) {
        self.processes.lock().unwrap().unstoppable = true;
    }

    pub fn make_stoppable(&self) {
        self.processes.lock().unwrap().unstoppable = false;
    }

    pub fn spawned(&self) -> Vec<SpawnSpec> {
        self.processes.lock().unwrap().spawned.clone()
    }

    pub fn stopped(&self) -> Vec<u32> {
        self.processes.lock().unwrap().stopped.clone()
    }

    pub fn stopped_groups(&self) -> Vec<u32> {
        self.processes.lock().unwrap().stopped_groups.clone()
    }
}

impl FakeProcesses {
    fn add(&mut self, command_line: &str, group: Option<u32>) -> u32 {
        let pid = FIRST_FAKE_PID + self.started_since_boot;
        self.insert(pid, command_line, group.unwrap_or(pid));
        pid
    }

    fn insert(&mut self, pid: u32, command_line: &str, group: u32) {
        self.started_since_boot += 1;
        let start_time = u64::from(self.started_since_boot);
        self.running.insert(pid, FakeProcess { command_line: command_line.to_string(), group, start_time });
    }

    fn members(&self, group: u32) -> Vec<u32> {
        self.running.iter().filter(|(_, process)| process.group == group).map(|(pid, _)| *pid).collect()
    }

    fn find(&self, pid: u32) -> Result<&FakeProcess, String> {
        self.running.get(&pid).ok_or_else(|| format!("process {pid} isn't running"))
    }

    fn remove(&mut self, pid: u32) {
        self.running.remove(&pid);
        self.listeners.values_mut().for_each(|listeners| listeners.retain(|listener| *listener != pid));
        self.listeners.retain(|_, listeners| !listeners.is_empty());
    }
}

impl ProcessHost for FakeProcessHost {
    fn spawn_detached(&self, spec: &SpawnSpec) -> Result<u32, SpawnError> {
        interrupt(&self.during_spawn);
        let mut processes = self.processes.lock().unwrap();
        if let Some(error) = processes.next_spawn_error.take() {
            return Err(error);
        }
        let pid = processes.add(&format!("{} {}", spec.program, spec.arguments.join(" ")), None);
        processes.spawned.push(spec.clone());
        Ok(pid)
    }

    fn alive(&self, pid: u32) -> bool {
        self.probed().running.contains_key(&pid)
    }

    fn args(&self, pid: u32) -> Result<Option<String>, String> {
        let processes = self.probed();
        processes.args_failure.clone().map_or(Ok(()), Err)?;
        Ok(processes.running.get(&pid).map(|p| p.command_line.clone()))
    }

    fn listeners_on(&self, port: u16) -> Result<Vec<u32>, String> {
        interrupt(&self.during_listener_lookup);
        let processes = self.probed();
        processes.listener_lookup_failure.clone().map_or(Ok(()), Err)?;
        Ok(processes.listeners.get(&port).cloned().unwrap_or_default())
    }

    fn port_is_open(&self, host: &str, port: u16) -> bool {
        let processes = self.probed();
        let open_here = processes.listeners.contains_key(&port) || processes.ports_with_no_visible_owner.contains(&port);
        host == THIS_MACHINE && open_here
    }

    fn stop(&self, pid: u32, _grace: Duration) -> Result<(), String> {
        interrupt(&self.during_stop);
        let mut processes = self.processes.lock().unwrap();
        processes.stopped.push(pid);
        if processes.unstoppable {
            return Err(format!("process {pid} survived SIGKILL"));
        }
        processes.remove(pid);
        Ok(())
    }

    fn stop_group(&self, group: u32, _grace: Duration) -> Result<(), String> {
        interrupt(&self.during_stop);
        let mut processes = self.processes.lock().unwrap();
        processes.stopped_groups.push(group);
        if processes.unstoppable {
            return Err(format!("process group {group} survived SIGKILL"));
        }
        processes.members(group).into_iter().for_each(|pid| processes.remove(pid));
        Ok(())
    }

    fn process_group(&self, pid: u32) -> Result<u32, String> {
        self.probed().find(pid).map(|process| process.group)
    }

    fn start_time(&self, pid: u32) -> Result<u64, String> {
        self.probed().find(pid).map(|process| process.start_time)
    }

    fn group_members(&self, group: u32) -> Result<Vec<u32>, String> {
        Ok(self.probed().members(group))
    }

    fn boot_id(&self) -> Result<String, String> {
        Ok(format!("boot-{}", self.probed().boots))
    }
}
