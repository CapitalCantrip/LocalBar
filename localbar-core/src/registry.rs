use std::collections::HashMap;
use std::time::Instant;

use uuid::Uuid;

use crate::persistence::Persistence;
use crate::update_check::{restore_outcome, should_save_outcome, UpdateCheckOutcome};
use crate::types::{AppSettings, DiscoveryConfig, InstancePhase, ModelMemory, ModelMemoryKey, NamedProfile, ParamValues, ServerInstanceConfig, ServerType};

pub struct InstanceRecord {
    pub config: ServerInstanceConfig,
    pub phase: InstancePhase,
    observed: bool,
}

struct Launch {
    pid: u32,
    still_loading: bool,
}

pub struct InstanceRegistry {
    instances: Vec<InstanceRecord>,
    profiles: Vec<NamedProfile>,
    model_memory: HashMap<ModelMemoryKey, ModelMemory>,
    discovery_config: DiscoveryConfig,
    app_settings: AppSettings,
    persistence: Box<dyn Persistence>,
    start_times: HashMap<Uuid, Instant>,
    adopted_pids: HashMap<Uuid, u32>,
    launches: HashMap<Uuid, Launch>,
}

fn endpoints_on<'a>(
    instance: &ServerInstanceConfig,
    configs: impl Iterator<Item = &'a ServerInstanceConfig>,
) -> HashMap<Uuid, (&'a str, u16, ServerType)> {
    let relevant = configs.filter(|c| c.id == instance.id || c.port == instance.port);
    relevant.map(|c| (c.id, (c.host.as_str(), c.port, c.server_type))).collect()
}

impl InstanceRegistry {
    pub fn new(persistence: Box<dyn Persistence>) -> Self {
        Self {
            instances: Vec::new(),
            profiles: Vec::new(),
            model_memory: HashMap::new(),
            discovery_config: DiscoveryConfig::default(),
            app_settings: AppSettings::default(),
            persistence,
            start_times: HashMap::new(),
            adopted_pids: HashMap::new(),
            launches: HashMap::new(),
        }
    }

    pub fn add_instance(&mut self, config: ServerInstanceConfig) -> Uuid {
        let id = config.id;
        self.instances.push(InstanceRecord { config, phase: InstancePhase::Stopped, observed: false });
        id
    }

    pub fn remove_instance(&mut self, id: Uuid) -> Result<(), String> {
        let pos = self.instances.iter().position(|r| r.config.id == id)
            .ok_or_else(|| format!("remove_instance: no instance with id {id}"))?;
        self.instances.remove(pos);
        self.adopted_pids.remove(&id);
        self.launches.remove(&id);
        Ok(())
    }

    pub(crate) fn change_saved_elsewhere(&self, id: Uuid) -> Result<Option<String>, String> {
        let Some(config) = self.get_config(id) else { return Ok(None) };
        let saved = self.persistence.load_instances()?;
        if !saved.iter().any(|c| c.id == id) {
            return Ok(Some(format!("\"{}\" has been removed from LocalBar, so nothing was done", config.name)));
        }
        let unchanged = endpoints_on(config, saved.iter()) == endpoints_on(config, self.all_configs());
        Ok((!unchanged).then(|| {
            format!(
                "\"{}\" or another instance on its port was just changed in LocalBar, so nothing was done. Try again.",
                config.name
            )
        }))
    }

    pub(crate) fn remove_and_save(&mut self, id: Uuid) -> Result<(), String> {
        let remaining: Vec<_> = self.all_configs().filter(|c| c.id != id).cloned().collect();
        self.persistence.save_instances(&remaining)?;
        self.remove_instance(id)
    }

    pub fn set_phase(&mut self, id: Uuid, phase: InstancePhase) -> Result<(), String> {
        match self.instances.iter_mut().find(|r| r.config.id == id) {
            Some(r) => { r.phase = phase; r.observed = false; Ok(()) }
            None => Err(format!("set_phase: no instance with id {id}")),
        }
    }

    pub(crate) fn set_observed_phase(&mut self, id: Uuid, phase: InstancePhase) {
        if let Some(r) = self.instances.iter_mut().find(|r| r.config.id == id) {
            r.phase = phase;
            r.observed = true;
        }
    }

    pub(crate) fn phase_was_observed(&self, id: Uuid) -> bool {
        self.instances.iter().any(|r| r.config.id == id && r.observed)
    }

    pub fn get_phase(&self, id: Uuid) -> Option<&InstancePhase> {
        self.instances.iter().find(|r| r.config.id == id).map(|r| &r.phase)
    }

    pub fn get_config(&self, id: Uuid) -> Option<&ServerInstanceConfig> {
        self.instances.iter().find(|r| r.config.id == id).map(|r| &r.config)
    }

    pub fn update_config<F: FnOnce(&mut ServerInstanceConfig)>(
        &mut self,
        id: Uuid,
        f: F,
    ) -> Result<(), String> {
        match self.instances.iter_mut().find(|r| r.config.id == id) {
            Some(r) => { f(&mut r.config); Ok(()) }
            None => Err(format!("update_config: no instance with id {id}")),
        }
    }

    pub(crate) fn move_and_save(&mut self, id: Uuid, host: &str, port: u16) -> Result<(), String> {
        let before = self.get_config(id).cloned();
        self.update_config(id, |config| {
            config.host = host.to_string();
            config.port = port;
        })?;
        self.save().inspect_err(|_| {
            before.into_iter().for_each(|old| drop(self.update_config(id, |config| *config = old)));
        })
    }

    pub fn all_configs(&self) -> impl Iterator<Item = &ServerInstanceConfig> {
        self.instances.iter().map(|r| &r.config)
    }

    pub fn any_running(&self) -> bool {
        self.instances.iter().any(|r| r.phase.is_active())
    }

    pub fn start_warning(&self, instance_id: Uuid) -> Option<String> {
        self.instances
            .iter()
            .find(|r| {
                r.config.id != instance_id
                    && r.config.server_type != ServerType::External
                    && r.phase.is_active()
            })
            .map(|r| {
                format!(
                    "\"{}\" is already running. Starting another instance at the same time may cause conflicts.",
                    r.config.name
                )
            })
    }

    pub fn save(&mut self) -> Result<(), String> {
        let configs: Vec<_> = self.instances.iter().map(|r| r.config.clone()).collect();
        self.persistence.save_instances(&configs)
    }

    pub fn load(&mut self) -> Result<(), String> {
        let configs = self.persistence.load_instances()?;
        self.instances = configs
            .into_iter()
            .map(|config| InstanceRecord { phase: InstancePhase::Stopped, config, observed: false })
            .collect();
        Ok(())
    }

    pub fn load_profiles(&mut self) -> Result<(), String> {
        self.profiles = self.persistence.load_profiles()?;
        Ok(())
    }

    pub fn load_model_memory(&mut self) -> Result<(), String> {
        self.model_memory = self.persistence.load_model_memory()?;
        Ok(())
    }

    pub fn get_active_profile_params(&self, instance_id: Uuid) -> Option<&ParamValues> {
        let record = self.instances.iter().find(|r| r.config.id == instance_id)?;
        let profile_id = record.config.active_profile_id?;
        self.profiles.iter().find(|p| p.id == profile_id).map(|p| &p.params)
    }

    pub fn get_model_memory(&self, key: &ModelMemoryKey) -> Option<&ModelMemory> {
        self.model_memory.get(key)
    }

    pub fn upsert_model_memory(&mut self, entry: ModelMemory) -> Result<(), String> {
        self.persistence.upsert_model_memory(entry.clone())?;
        self.model_memory.insert(entry.key(), entry);
        Ok(())
    }

    pub fn get_discovery_config(&self) -> &DiscoveryConfig {
        &self.discovery_config
    }

    pub fn set_discovery_config(&mut self, config: DiscoveryConfig) -> Result<(), String> {
        self.persistence.save_discovery_config(&config)?;
        self.discovery_config = config;
        Ok(())
    }

    pub fn load_discovery_config(&mut self) -> Result<(), String> {
        self.discovery_config = self.persistence.load_discovery_config()?;
        Ok(())
    }

    pub fn get_app_settings(&self) -> &AppSettings {
        &self.app_settings
    }

    pub fn set_app_settings(&mut self, settings: AppSettings) -> Result<(), String> {
        self.persistence.save_app_settings(&settings)?;
        self.app_settings = settings;
        Ok(())
    }

    pub fn load_app_settings(&mut self) -> Result<(), String> {
        self.app_settings = self.persistence.load_app_settings()?;
        Ok(())
    }

    pub fn last_update_check(&self) -> Option<i64> {
        self.persistence.load_last_update_check().ok().flatten()
    }

    pub fn record_update_check(&mut self, secs: i64) -> Result<(), String> {
        self.persistence.save_last_update_check(secs)
    }

    pub fn record_update_outcome(&mut self, outcome: &UpdateCheckOutcome) -> Result<(), String> {
        if !should_save_outcome(outcome) {
            return Ok(());
        }
        self.persistence.save_last_update_outcome(outcome)
    }

    pub fn restored_update_outcome(&self, current_version: &str) -> Option<UpdateCheckOutcome> {
        restore_outcome(self.persistence.load_last_update_outcome().ok().flatten(), current_version)
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    pub fn record_start_time(&mut self, id: Uuid) {
        self.start_times.insert(id, Instant::now());
    }

    pub fn consume_start_time(&mut self, id: Uuid) -> Option<Instant> {
        self.start_times.remove(&id)
    }

    pub fn set_adopted_pid(&mut self, id: Uuid, pid: u32) {
        self.adopted_pids.insert(id, pid);
    }

    pub fn get_adopted_pid(&self, id: Uuid) -> Option<u32> {
        self.adopted_pids.get(&id).copied()
    }

    pub fn clear_adopted_pid(&mut self, id: Uuid) {
        self.adopted_pids.remove(&id);
    }

    pub fn record_launch(&mut self, id: Uuid, pid: u32) {
        self.launches.insert(id, Launch { pid, still_loading: true });
    }

    pub fn launched_pid(&self, id: Uuid) -> Option<u32> {
        self.launches.get(&id).map(|launch| launch.pid)
    }

    pub fn finish_loading(&mut self, id: Uuid, pid: u32) -> bool {
        let launch = self.launches.get_mut(&id).filter(|launch| launch.pid == pid);
        launch.is_some_and(|launch| std::mem::take(&mut launch.still_loading))
    }

    pub fn forget_launch(&mut self, id: Uuid) {
        self.launches.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::InMemoryPersistence;
    use crate::types::{InstanceError, InstanceErrorKind, InstancePhase, ServerType};

    fn make_registry() -> InstanceRegistry {
        InstanceRegistry::new(Box::new(InMemoryPersistence::default()))
    }

    fn ollama_config(name: &str) -> ServerInstanceConfig {
        ServerInstanceConfig::new(name, ServerType::Ollama, 11434, "/usr/bin/ollama")
    }

    fn external_config(name: &str) -> ServerInstanceConfig {
        ServerInstanceConfig::new(name, ServerType::External, 1234, "")
    }

    #[test]
    fn remove_instance_decrements_count() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.add_instance(ollama_config("b"));
        assert_eq!(reg.instance_count(), 2);
        reg.remove_instance(id).unwrap();
        assert_eq!(reg.instance_count(), 1);
    }

    #[test]
    fn remove_instance_unknown_id_returns_err() {
        let mut reg = make_registry();
        assert!(reg.remove_instance(uuid::Uuid::new_v4()).is_err());
    }

    #[test]
    fn get_config_missing_after_remove() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.remove_instance(id).unwrap();
        assert!(reg.get_config(id).is_none());
    }

    #[test]
    fn all_configs_returns_all() {
        let mut reg = make_registry();
        reg.add_instance(ollama_config("a"));
        reg.add_instance(ollama_config("b"));
        let names: Vec<_> = reg.all_configs().map(|c| c.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"a"));
        assert!(names.contains(&"b"));
    }

    #[test]
    fn any_running_false_when_all_stopped() {
        let mut reg = make_registry();
        reg.add_instance(ollama_config("a"));
        assert!(!reg.any_running());
    }

    #[test]
    fn any_running_true_when_one_active() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        assert!(reg.any_running());
    }

    #[test]
    fn update_config_mutates_field() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("original"));
        reg.update_config(id, |c| c.name = "updated".into()).unwrap();
        assert_eq!(reg.get_config(id).unwrap().name, "updated");
    }

    #[test]
    fn update_config_unknown_id_returns_err() {
        let mut reg = make_registry();
        assert!(reg.update_config(uuid::Uuid::new_v4(), |c| c.name = "x".into()).is_err());
    }

    #[test]
    fn start_warning_none_when_only_external_is_running() {
        let mut reg = make_registry();
        let ext = reg.add_instance(external_config("lm-studio"));
        let managed = reg.add_instance(ollama_config("ollama"));
        reg.set_phase(ext, InstancePhase::Running).unwrap();
        assert_eq!(reg.start_warning(managed), None);
    }

    #[test]
    fn start_warning_some_when_managed_is_running_and_external_also_up() {
        let mut reg = make_registry();
        let ext = reg.add_instance(external_config("lm-studio"));
        let a = reg.add_instance(ollama_config("alpha"));
        let b = reg.add_instance(ollama_config("beta"));
        reg.set_phase(ext, InstancePhase::Running).unwrap();
        reg.set_phase(a, InstancePhase::Running).unwrap();
        assert!(reg.start_warning(b).is_some());
    }

    #[test]
    fn remove_clears_phase_from_registry() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        reg.remove_instance(id).unwrap();
        assert!(reg.get_phase(id).is_none());
    }

    #[test]
    fn any_running_false_after_error_phase() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Error(InstanceError {
            kind: InstanceErrorKind::LaunchFailed,
            message: "test".into(),
        })).unwrap();
        assert!(!reg.any_running());
    }

    #[test]
    fn discovery_config_default_on_new_registry() {
        let reg = make_registry();
        assert_eq!(*reg.get_discovery_config(), crate::types::DiscoveryConfig::default());
    }

    #[test]
    fn set_discovery_config_persists_and_caches() {
        let mut reg = make_registry();
        let cfg = crate::types::DiscoveryConfig {
            mlx_lm_search_paths: vec!["/models".into()],
            ..crate::types::DiscoveryConfig::default()
        };
        reg.set_discovery_config(cfg.clone()).unwrap();
        assert_eq!(*reg.get_discovery_config(), cfg);
        reg.load_discovery_config().unwrap();
        assert_eq!(*reg.get_discovery_config(), cfg);
    }

    #[test]
    fn adopted_pid_roundtrips() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("a"));
        assert_eq!(reg.get_adopted_pid(id), None);
        reg.set_adopted_pid(id, 4242);
        assert_eq!(reg.get_adopted_pid(id), Some(4242));
    }

    #[test]
    fn clear_adopted_pid_removes_it() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("a"));
        reg.set_adopted_pid(id, 4242);
        reg.clear_adopted_pid(id);
        assert_eq!(reg.get_adopted_pid(id), None);
    }

    #[test]
    fn remove_instance_clears_adopted_pid() {
        let mut reg = make_registry();
        let id = reg.add_instance(external_config("a"));
        reg.set_adopted_pid(id, 4242);
        reg.remove_instance(id).unwrap();
        assert_eq!(reg.get_adopted_pid(id), None);
    }

    #[test]
    fn a_removed_instance_is_no_longer_recorded_as_launched() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.record_launch(id, 4242);
        assert_eq!(reg.launched_pid(id), Some(4242));
        reg.remove_instance(id).unwrap();
        assert_eq!(reg.launched_pid(id), None);
    }

    #[test]
    fn load_resets_phases_to_stopped() {
        let mut reg = make_registry();
        let id = reg.add_instance(ollama_config("a"));
        reg.set_phase(id, InstancePhase::Running).unwrap();
        reg.save().unwrap();

        reg.load().unwrap();

        assert_eq!(reg.get_phase(id), Some(&InstancePhase::Stopped));
    }

    fn available_outcome() -> UpdateCheckOutcome {
        UpdateCheckOutcome::Available { version: "0.3.3".into(), url: "https://example.com/v0.3.3".into() }
    }

    #[test]
    fn a_recorded_available_outcome_is_restored_by_a_registry_on_the_same_storage() {
        let mut reg = make_registry();
        reg.record_update_outcome(&available_outcome()).unwrap();
        assert_eq!(reg.restored_update_outcome("0.3.2"), Some(available_outcome()));
    }

    #[test]
    fn a_recorded_available_outcome_is_not_restored_once_the_running_version_catches_up() {
        let mut reg = make_registry();
        reg.record_update_outcome(&available_outcome()).unwrap();
        assert_eq!(reg.restored_update_outcome("0.3.3"), None);
    }

    #[test]
    fn a_failed_check_does_not_overwrite_the_saved_available_outcome() {
        let mut reg = make_registry();
        reg.record_update_outcome(&available_outcome()).unwrap();
        reg.record_update_outcome(&UpdateCheckOutcome::Failed).unwrap();
        assert_eq!(reg.restored_update_outcome("0.3.2"), Some(available_outcome()));
    }

    #[test]
    fn an_up_to_date_check_replaces_the_saved_available_outcome() {
        let mut reg = make_registry();
        reg.record_update_outcome(&available_outcome()).unwrap();
        reg.record_update_outcome(&UpdateCheckOutcome::UpToDate).unwrap();
        assert_eq!(reg.restored_update_outcome("0.3.2"), None);
    }
}
