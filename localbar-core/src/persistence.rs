use std::collections::HashMap;
use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::update_check::UpdateCheckOutcome;
use crate::types::{AppSettings, DiscoveryConfig, ModelMemory, ModelMemoryKey, NamedProfile, ServerInstanceConfig};

pub trait Persistence: Send + Sync {
    fn save_instances(&mut self, configs: &[ServerInstanceConfig]) -> Result<(), String>;
    fn load_instances(&self) -> Result<Vec<ServerInstanceConfig>, String>;
    fn save_profiles(&mut self, profiles: &[NamedProfile]) -> Result<(), String>;
    fn load_profiles(&self) -> Result<Vec<NamedProfile>, String>;
    fn load_model_memory(&self) -> Result<HashMap<ModelMemoryKey, ModelMemory>, String>;
    fn upsert_model_memory(&mut self, entry: ModelMemory) -> Result<(), String>;
    fn save_discovery_config(&mut self, config: &DiscoveryConfig) -> Result<(), String>;
    fn load_discovery_config(&self) -> Result<DiscoveryConfig, String>;
    fn save_app_settings(&mut self, settings: &AppSettings) -> Result<(), String>;
    fn load_app_settings(&self) -> Result<AppSettings, String>;
    fn save_last_update_check(&mut self, secs: i64) -> Result<(), String>;
    fn load_last_update_check(&self) -> Result<Option<i64>, String>;
    fn save_last_update_outcome(&mut self, outcome: &UpdateCheckOutcome) -> Result<(), String>;
    fn load_last_update_outcome(&self) -> Result<Option<UpdateCheckOutcome>, String>;
}

#[derive(Debug, Default)]
pub struct InMemoryPersistence {
    instances: Vec<ServerInstanceConfig>,
    profiles: Vec<NamedProfile>,
    model_memory: HashMap<ModelMemoryKey, ModelMemory>,
    discovery_config: DiscoveryConfig,
    app_settings: AppSettings,
    last_update_check: Option<i64>,
    last_update_outcome: Option<UpdateCheckOutcome>,
}

impl Persistence for InMemoryPersistence {
    fn save_instances(&mut self, configs: &[ServerInstanceConfig]) -> Result<(), String> {
        self.instances = configs.to_vec();
        Ok(())
    }

    fn load_instances(&self) -> Result<Vec<ServerInstanceConfig>, String> {
        Ok(self.instances.clone())
    }

    fn save_profiles(&mut self, profiles: &[NamedProfile]) -> Result<(), String> {
        self.profiles = profiles.to_vec();
        Ok(())
    }

    fn load_profiles(&self) -> Result<Vec<NamedProfile>, String> {
        Ok(self.profiles.clone())
    }

    fn load_model_memory(&self) -> Result<HashMap<ModelMemoryKey, ModelMemory>, String> {
        Ok(self.model_memory.clone())
    }

    fn upsert_model_memory(&mut self, entry: ModelMemory) -> Result<(), String> {
        self.model_memory.insert(entry.key(), entry);
        Ok(())
    }

    fn save_discovery_config(&mut self, config: &DiscoveryConfig) -> Result<(), String> {
        self.discovery_config = config.clone();
        Ok(())
    }

    fn load_discovery_config(&self) -> Result<DiscoveryConfig, String> {
        Ok(self.discovery_config.clone())
    }

    fn save_app_settings(&mut self, settings: &AppSettings) -> Result<(), String> {
        self.app_settings = settings.clone();
        Ok(())
    }

    fn load_app_settings(&self) -> Result<AppSettings, String> {
        Ok(self.app_settings.clone())
    }

    fn save_last_update_check(&mut self, secs: i64) -> Result<(), String> {
        self.last_update_check = Some(secs);
        Ok(())
    }

    fn load_last_update_check(&self) -> Result<Option<i64>, String> {
        Ok(self.last_update_check)
    }

    fn save_last_update_outcome(&mut self, outcome: &UpdateCheckOutcome) -> Result<(), String> {
        self.last_update_outcome = Some(outcome.clone());
        Ok(())
    }

    fn load_last_update_outcome(&self) -> Result<Option<UpdateCheckOutcome>, String> {
        Ok(self.last_update_outcome.clone())
    }
}

pub const STATE_FILE_NAME: &str = "state.json";
const TEMP_FILE_PREFIX: &str = ".state.json.";
const TEMP_FILE_SUFFIX: &str = ".tmp";
const TEMP_FILE_RANDOM_CHARS: usize = 6;
const TEMP_FILE_STALE_AFTER: Duration = Duration::from_secs(60 * 60);
#[cfg(unix)]
const NEW_FILE_MODE_BEFORE_UMASK: u32 = 0o666;
const APP_IDENTIFIER: &str = "com.localbar.app";
const READ_ONLY_REFUSAL: &str = "saved settings are read-only here; change them in the LocalBar app";

pub fn default_data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(APP_IDENTIFIER))
}

pub struct ReadOnlyPersistence {
    file: FilePersistence,
}

impl ReadOnlyPersistence {
    pub fn new(path: PathBuf) -> Self {
        Self { file: FilePersistence::new(path) }
    }
}

fn refuse_write() -> Result<(), String> {
    Err(READ_ONLY_REFUSAL.to_string())
}

impl Persistence for ReadOnlyPersistence {
    fn save_instances(&mut self, _configs: &[ServerInstanceConfig]) -> Result<(), String> {
        refuse_write()
    }

    fn load_instances(&self) -> Result<Vec<ServerInstanceConfig>, String> {
        self.file.load_instances()
    }

    fn save_profiles(&mut self, _profiles: &[NamedProfile]) -> Result<(), String> {
        refuse_write()
    }

    fn load_profiles(&self) -> Result<Vec<NamedProfile>, String> {
        self.file.load_profiles()
    }

    fn load_model_memory(&self) -> Result<HashMap<ModelMemoryKey, ModelMemory>, String> {
        self.file.load_model_memory()
    }

    fn upsert_model_memory(&mut self, _entry: ModelMemory) -> Result<(), String> {
        refuse_write()
    }

    fn save_discovery_config(&mut self, _config: &DiscoveryConfig) -> Result<(), String> {
        refuse_write()
    }

    fn load_discovery_config(&self) -> Result<DiscoveryConfig, String> {
        self.file.load_discovery_config()
    }

    fn save_app_settings(&mut self, _settings: &AppSettings) -> Result<(), String> {
        refuse_write()
    }

    fn load_app_settings(&self) -> Result<AppSettings, String> {
        self.file.load_app_settings()
    }

    fn save_last_update_check(&mut self, _secs: i64) -> Result<(), String> {
        refuse_write()
    }

    fn load_last_update_check(&self) -> Result<Option<i64>, String> {
        self.file.load_last_update_check()
    }

    fn save_last_update_outcome(&mut self, _outcome: &UpdateCheckOutcome) -> Result<(), String> {
        refuse_write()
    }

    fn load_last_update_outcome(&self) -> Result<Option<UpdateCheckOutcome>, String> {
        self.file.load_last_update_outcome()
    }
}

pub struct FilePersistence {
    path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct StorageFile {
    #[serde(default)]
    instances: Vec<ServerInstanceConfig>,
    #[serde(default)]
    profiles: Vec<NamedProfile>,
    #[serde(default)]
    remembered_models: Vec<ModelMemory>,
    #[serde(default)]
    discovery: DiscoveryConfig,
    #[serde(default)]
    settings: AppSettings,
    #[serde(default)]
    last_update_check_secs: Option<i64>,
    #[serde(default)]
    last_update_outcome: Option<UpdateCheckOutcome>,
}

fn replace_file(path: &Path, contents: &str) -> std::io::Result<()> {
    let target = link_destination(path)?;
    let permissions = permissions_if_writable(&target)?;
    let folder = target.parent().unwrap_or(Path::new("."));
    let mut temp = new_temp_file(folder)?;
    if let Some(permissions) = permissions {
        temp.as_file().set_permissions(permissions)?;
    }
    temp.write_all(contents.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(&target)?;
    Ok(())
}

fn link_destination(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match std::fs::read_link(path) {
            Ok(next) => link_destination(&path.parent().unwrap_or(Path::new("")).join(next)),
            Err(_) => Ok(path.to_path_buf()),
        },
        resolved => resolved,
    }
}

#[cfg(unix)]
fn new_temp_file(folder: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .prefix(TEMP_FILE_PREFIX)
        .suffix(TEMP_FILE_SUFFIX)
        .rand_bytes(TEMP_FILE_RANDOM_CHARS)
        .permissions(Permissions::from_mode(NEW_FILE_MODE_BEFORE_UMASK))
        .tempfile_in(folder)
}

#[cfg(not(unix))]
fn new_temp_file(folder: &Path) -> std::io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMP_FILE_PREFIX)
        .suffix(TEMP_FILE_SUFFIX)
        .rand_bytes(TEMP_FILE_RANDOM_CHARS)
        .tempfile_in(folder)
}

fn permissions_if_writable(path: &Path) -> std::io::Result<Option<Permissions>> {
    match OpenOptions::new().write(true).open(path) {
        Ok(file) => Ok(Some(file.metadata()?.permissions())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn is_temp_file_name(name: &str) -> bool {
    name.strip_prefix(TEMP_FILE_PREFIX)
        .and_then(|rest| rest.strip_suffix(TEMP_FILE_SUFFIX))
        .is_some_and(|random| random.len() == TEMP_FILE_RANDOM_CHARS && random.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn is_stale_temp_file(entry: &std::fs::DirEntry, now: SystemTime) -> bool {
    let named_like_ours = entry.file_name().to_str().is_some_and(is_temp_file_name);
    let age = || now.duration_since(entry.metadata().ok()?.modified().ok()?).ok();
    named_like_ours && age().is_some_and(|age| age > TEMP_FILE_STALE_AFTER)
}

impl FilePersistence {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn remove_stale_temp_files(&self, now: SystemTime) -> std::io::Result<()> {
        let target = link_destination(&self.path)?;
        let folder = target.parent().unwrap_or(Path::new("."));
        for entry in std::fs::read_dir(folder)?.flatten() {
            if is_stale_temp_file(&entry, now) {
                std::fs::remove_file(entry.path()).ok();
            }
        }
        Ok(())
    }

    fn read(&self) -> Result<StorageFile, String> {
        match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StorageFile::default()),
            Err(e) => Err(format!("state.json read error: {e}")),
            Ok(s) => serde_json::from_str(&s).map_err(|e| format!("state.json corrupt: {e}")),
        }
    }

    fn write(&mut self, file: &StorageFile) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        serde_json::to_string_pretty(file)
            .map_err(|e| e.to_string())
            .and_then(|json| replace_file(&self.path, &json).map_err(|e| format!("state.json save error: {e}")))
    }
}

impl Persistence for FilePersistence {
    fn save_instances(&mut self, configs: &[ServerInstanceConfig]) -> Result<(), String> {
        let mut file = self.read()?;
        file.instances = configs.to_vec();
        self.write(&file)
    }

    fn load_instances(&self) -> Result<Vec<ServerInstanceConfig>, String> {
        Ok(self.read()?.instances)
    }

    fn save_profiles(&mut self, profiles: &[NamedProfile]) -> Result<(), String> {
        let mut file = self.read()?;
        file.profiles = profiles.to_vec();
        self.write(&file)
    }

    fn load_profiles(&self) -> Result<Vec<NamedProfile>, String> {
        Ok(self.read()?.profiles)
    }

    fn load_model_memory(&self) -> Result<HashMap<ModelMemoryKey, ModelMemory>, String> {
        Ok(self.read()?.remembered_models.into_iter().map(|entry| (entry.key(), entry)).collect())
    }

    fn upsert_model_memory(&mut self, entry: ModelMemory) -> Result<(), String> {
        let mut file = self.read()?;
        file.remembered_models.retain(|other| other.key() != entry.key());
        file.remembered_models.push(entry);
        self.write(&file)
    }

    fn save_discovery_config(&mut self, config: &DiscoveryConfig) -> Result<(), String> {
        let mut file = self.read()?;
        file.discovery = config.clone();
        self.write(&file)
    }

    fn load_discovery_config(&self) -> Result<DiscoveryConfig, String> {
        Ok(self.read()?.discovery)
    }

    fn save_app_settings(&mut self, settings: &AppSettings) -> Result<(), String> {
        let mut file = self.read()?;
        file.settings = settings.clone();
        self.write(&file)
    }

    fn load_app_settings(&self) -> Result<AppSettings, String> {
        Ok(self.read()?.settings)
    }

    fn save_last_update_check(&mut self, secs: i64) -> Result<(), String> {
        let mut file = self.read()?;
        file.last_update_check_secs = Some(secs);
        self.write(&file)
    }

    fn load_last_update_check(&self) -> Result<Option<i64>, String> {
        Ok(self.read()?.last_update_check_secs)
    }

    fn save_last_update_outcome(&mut self, outcome: &UpdateCheckOutcome) -> Result<(), String> {
        let mut file = self.read()?;
        file.last_update_outcome = Some(outcome.clone());
        self.write(&file)
    }

    fn load_last_update_outcome(&self) -> Result<Option<UpdateCheckOutcome>, String> {
        Ok(self.read()?.last_update_outcome)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::types::{CanonicalParam, NamedProfile, ParamValue, ParamValues, ServerInstanceConfig, ServerType};
    use crate::update_check::UpdateCheckOutcome;
    use uuid::Uuid;

    fn ollama_config() -> ServerInstanceConfig {
        ServerInstanceConfig::new("ollama", ServerType::Ollama, 11434, "/usr/bin/ollama")
    }

    fn named_profile() -> NamedProfile {
        NamedProfile { id: Uuid::new_v4(), name: "p".into(), params: ParamValues::default(), server_type: None }
    }

    fn saved_state(dir: &Path) -> (PathBuf, FilePersistence) {
        let path = dir.join(STATE_FILE_NAME);
        let mut p = FilePersistence::new(path.clone());
        p.save_instances(&[ollama_config()]).unwrap();
        (path, p)
    }

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn file_names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[test]
    fn a_save_replaces_the_file_instead_of_writing_into_it() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut p) = saved_state(dir.path());
        let before = std::fs::read_to_string(&path).unwrap();
        let mut opened_before = std::fs::File::open(&path).unwrap();

        p.save_instances(&[]).unwrap();

        let mut still_seen = String::new();
        opened_before.read_to_string(&mut still_seen).unwrap();
        assert_eq!(still_seen, before);
        assert!(p.load_instances().unwrap().is_empty());
        assert_eq!(file_names(dir.path()), [STATE_FILE_NAME]);
    }

    #[test]
    fn when_the_temporary_file_cannot_be_written_the_old_file_stays_and_the_error_is_returned() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut p) = saved_state(dir.path());
        let before = std::fs::read(&path).unwrap();

        set_mode(dir.path(), 0o555);
        let result = p.save_instances(&[]);
        set_mode(dir.path(), 0o755);

        let error = result.unwrap_err();
        let temp_path_start = dir.path().join(TEMP_FILE_PREFIX);
        assert!(error.contains(temp_path_start.to_str().unwrap()), "must fail beside state.json: {error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_temporary_file_left_by_a_crash_affects_neither_loading_nor_saving() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut p) = saved_state(dir.path());
        let leftover = dir.path().join(format!("{TEMP_FILE_PREFIX}abc123{TEMP_FILE_SUFFIX}"));
        std::fs::write(&leftover, "{\"instances\": [").unwrap();
        set_mode(&leftover, 0o444);

        assert_eq!(p.load_instances().unwrap().len(), 1);
        p.save_instances(&[]).unwrap();
        assert!(p.load_instances().unwrap().is_empty());
    }

    #[test]
    fn only_temporary_files_from_an_old_crash_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (_, p) = saved_state(dir.path());
        let leftover = new_temp_file(dir.path()).unwrap().keep().unwrap().1;
        let not_ours = [".state.json.my-backup.tmp", ".state.json.swp", ".state.json.tmp", "notes.tmp"];
        for name in not_ours {
            std::fs::write(dir.path().join(name), "").unwrap();
        }

        p.remove_stale_temp_files(SystemTime::now()).unwrap();
        assert!(leftover.exists(), "a save in progress must not lose its file");

        p.remove_stale_temp_files(SystemTime::now() + TEMP_FILE_STALE_AFTER * 2).unwrap();
        let mut left = file_names(dir.path());
        left.sort();
        assert_eq!(left, [&not_ours[..], &[STATE_FILE_NAME]].concat());
    }

    #[test]
    fn one_undeletable_leftover_does_not_stop_the_others_being_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (_, p) = saved_state(dir.path());
        let undeletable = ["aaaaaa", "zzzzzz"].map(|random| format!("{TEMP_FILE_PREFIX}{random}{TEMP_FILE_SUFFIX}"));
        for name in &undeletable {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let leftovers = [(); 10].map(|()| new_temp_file(dir.path()).unwrap().keep().unwrap().1);

        p.remove_stale_temp_files(SystemTime::now() + TEMP_FILE_STALE_AFTER * 2).unwrap();
        assert!(leftovers.iter().all(|leftover| !leftover.exists()));
    }

    #[test]
    fn leftovers_are_removed_from_the_folder_a_linked_state_file_lives_in() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let (real, _) = saved_state(elsewhere.path());
        let link = dir.path().join(STATE_FILE_NAME);
        symlink(&real, &link).unwrap();
        let leftover = new_temp_file(elsewhere.path()).unwrap().keep().unwrap().1;

        FilePersistence::new(link).remove_stale_temp_files(SystemTime::now() + TEMP_FILE_STALE_AFTER * 2).unwrap();
        assert!(!leftover.exists());
    }

    #[test]
    fn a_save_keeps_the_files_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut p) = saved_state(dir.path());
        for mode in [0o600, 0o664] {
            set_mode(&path, mode);
            p.save_instances(&[]).unwrap();
            assert_eq!(mode_of(&path), mode);
        }
    }

    #[test]
    fn a_first_save_gives_the_file_the_same_permissions_as_any_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = saved_state(dir.path());
        let ordinary = dir.path().join("ordinary");
        std::fs::write(&ordinary, "").unwrap();
        assert_eq!(mode_of(&path), mode_of(&ordinary));
    }

    #[test]
    fn a_write_protected_file_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut p) = saved_state(dir.path());
        set_mode(&path, 0o444);
        assert!(p.save_instances(&[]).is_err());
        assert_eq!(p.load_instances().unwrap().len(), 1);
    }

    #[test]
    fn a_save_through_a_link_updates_the_linked_file_and_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let (real, _) = saved_state(elsewhere.path());
        let link = dir.path().join(STATE_FILE_NAME);
        symlink(&real, &link).unwrap();

        FilePersistence::new(link.clone()).save_instances(&[]).unwrap();

        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert!(FilePersistence::new(real).load_instances().unwrap().is_empty());
    }

    #[test]
    fn a_save_through_a_link_to_a_missing_folder_fails_and_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(STATE_FILE_NAME);
        symlink(dir.path().join("unplugged-drive").join(STATE_FILE_NAME), &link).unwrap();
        assert!(FilePersistence::new(link.clone()).save_instances(&[]).is_err());
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    }

    #[test]
    fn a_first_save_through_links_creates_the_file_they_lead_to() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(STATE_FILE_NAME);
        symlink("second-link", &link).unwrap();
        symlink("real.json", dir.path().join("second-link")).unwrap();
        FilePersistence::new(link.clone()).save_instances(&[ollama_config()]).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(FilePersistence::new(dir.path().join("real.json")).load_instances().unwrap().len(), 1);
    }

    #[test]
    fn read_only_persistence_loads_the_file_and_refuses_every_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let config = ollama_config();
        FilePersistence::new(path.clone()).save_instances(std::slice::from_ref(&config)).unwrap();
        let before = std::fs::read(&path).unwrap();

        let mut p = ReadOnlyPersistence::new(path.clone());
        assert_eq!(p.load_instances().unwrap(), vec![config]);
        assert_eq!(p.save_instances(&[]), refuse_write());
        assert_eq!(p.save_profiles(&[named_profile()]), refuse_write());
        assert_eq!(p.upsert_model_memory(ModelMemory::new(ServerType::Ollama, "m")), refuse_write());
        assert_eq!(p.save_discovery_config(&DiscoveryConfig::default()), refuse_write());
        assert_eq!(p.save_app_settings(&AppSettings::default()), refuse_write());
        assert_eq!(p.save_last_update_check(1), refuse_write());
        assert_eq!(p.save_last_update_outcome(&UpdateCheckOutcome::UpToDate), refuse_write());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn the_default_data_folder_is_the_one_the_app_has_always_used() {
        let tauri_conf = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../localbar-tauri/tauri.conf.json")).unwrap();
        let conf: serde_json::Value = serde_json::from_str(&tauri_conf).unwrap();
        let expected = dirs::data_dir().unwrap().join(conf["identifier"].as_str().unwrap());
        assert_eq!(default_data_dir(), Some(expected));
    }

    #[test]
    fn file_persistence_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let config = ollama_config();
        p.save_instances(std::slice::from_ref(&config)).unwrap();
        let loaded = p.load_instances().unwrap();
        assert_eq!(loaded, vec![config]);
    }

    #[test]
    fn file_persistence_empty_on_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = FilePersistence::new(dir.path().join("nonexistent.json"));
        assert!(p.load_instances().unwrap().is_empty());
    }

    #[test]
    fn file_persistence_error_on_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, b"not valid json {{{{").unwrap();
        let p = FilePersistence::new(path);
        assert!(p.load_instances().is_err());
    }

    #[test]
    fn file_persistence_save_instances_preserves_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        p.save_profiles(&[named_profile()]).unwrap();
        p.save_instances(&[ollama_config()]).unwrap();
        assert_eq!(p.load_profiles().unwrap().len(), 1);
    }

    #[test]
    fn file_persistence_creates_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("sub/dir/state.json"));
        p.save_instances(&[ollama_config()]).unwrap();
        assert_eq!(p.load_instances().unwrap().len(), 1);
    }

    #[test]
    fn file_persistence_discovery_config_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let cfg = crate::types::DiscoveryConfig {
            mlx_lm_search_paths: vec!["/models".into()],
            ..crate::types::DiscoveryConfig::default()
        };
        p.save_discovery_config(&cfg).unwrap();
        assert_eq!(p.load_discovery_config().unwrap(), cfg);
    }

    #[test]
    fn file_persistence_ollama_models_dir_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let cfg = crate::types::DiscoveryConfig {
            ollama_models_dir: Some("/Volumes/Models/Ollama".into()),
            ..crate::types::DiscoveryConfig::default()
        };
        p.save_discovery_config(&cfg).unwrap();
        assert_eq!(p.load_discovery_config().unwrap(), cfg);
    }

    #[test]
    fn file_persistence_legacy_ollama_executable_path_key_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            r#"{"instances":[],"discovery":{"mlx_lm_search_paths":["/models"],"ollama_executable_path":"/usr/local/bin/ollama"}}"#,
        )
        .unwrap();
        let p = FilePersistence::new(path);
        assert_eq!(
            p.load_discovery_config().unwrap(),
            crate::types::DiscoveryConfig { mlx_lm_search_paths: vec!["/models".into()], ..crate::types::DiscoveryConfig::default() }
        );
    }

    #[test]
    fn file_persistence_missing_discovery_key_gives_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, r#"{"instances":[]}"#).unwrap();
        let p = FilePersistence::new(path);
        assert_eq!(p.load_discovery_config().unwrap(), crate::types::DiscoveryConfig::default());
    }

    #[test]
    fn file_persistence_save_discovery_preserves_instances() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        p.save_instances(&[ollama_config()]).unwrap();
        p.save_discovery_config(&crate::types::DiscoveryConfig {
            mlx_lm_search_paths: vec!["/x".into()],
            ..crate::types::DiscoveryConfig::default()
        }).unwrap();
        assert_eq!(p.load_instances().unwrap().len(), 1);
    }

    #[test]
    fn in_memory_persistence_discovery_round_trip() {
        let mut p = InMemoryPersistence::default();
        let cfg = crate::types::DiscoveryConfig {
            mlx_lm_search_paths: vec!["/tmp/models".into()],
            ..crate::types::DiscoveryConfig::default()
        };
        p.save_discovery_config(&cfg).unwrap();
        assert_eq!(p.load_discovery_config().unwrap(), cfg);
    }

    #[test]
    fn file_persistence_app_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let settings = AppSettings { keep_servers_running_on_quit: true, ..AppSettings::default() };
        p.save_app_settings(&settings).unwrap();
        assert_eq!(p.load_app_settings().unwrap(), settings);
    }

    #[test]
    fn file_persistence_missing_settings_key_gives_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, r#"{"instances":[],"discovery":{}}"#).unwrap();
        let p = FilePersistence::new(path);
        assert_eq!(p.load_app_settings().unwrap(), AppSettings::default());
    }

    #[test]
    fn app_settings_default_stops_servers_on_quit() {
        assert!(!AppSettings::default().keep_servers_running_on_quit);
    }

    #[test]
    fn file_persistence_legacy_settings_without_restore_key_loads_restore_true() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            r#"{"instances":[],"discovery":{},"settings":{"keep_servers_running_on_quit":true}}"#,
        )
        .unwrap();
        let p = FilePersistence::new(path);
        assert!(p.load_app_settings().unwrap().restore_running_servers_on_launch);
    }

    #[test]
    fn file_persistence_legacy_state_without_update_fields_loads_check_on_and_never_checked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(
            &path,
            r#"{"instances":[],"discovery":{},"settings":{"keep_servers_running_on_quit":true,"restore_running_servers_on_launch":false}}"#,
        )
        .unwrap();
        let p = FilePersistence::new(path);
        assert!(p.load_app_settings().unwrap().check_for_updates);
        assert_eq!(p.load_last_update_check().unwrap(), None);
    }

    #[test]
    fn file_persistence_last_update_check_round_trips_and_preserves_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let settings = AppSettings { check_for_updates: false, ..AppSettings::default() };
        p.save_app_settings(&settings).unwrap();
        p.save_last_update_check(1_700_000_000).unwrap();
        assert_eq!(p.load_last_update_check().unwrap(), Some(1_700_000_000));
        assert_eq!(p.load_app_settings().unwrap(), settings);
    }

    #[test]
    fn file_persistence_save_app_settings_preserves_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let cfg = crate::types::DiscoveryConfig { mlx_lm_search_paths: vec!["/x".into()], ..crate::types::DiscoveryConfig::default() };
        p.save_discovery_config(&cfg).unwrap();
        p.save_app_settings(&AppSettings { keep_servers_running_on_quit: true, ..AppSettings::default() }).unwrap();
        assert_eq!(p.load_discovery_config().unwrap(), cfg);
    }

    #[test]
    fn file_persistence_last_update_outcome_round_trips_and_preserves_the_check_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = FilePersistence::new(dir.path().join("state.json"));
        let outcome = UpdateCheckOutcome::Available { version: "0.3.3".into(), url: "https://example.com/v0.3.3".into() };
        p.save_last_update_check(1_700_000_000).unwrap();
        p.save_last_update_outcome(&outcome).unwrap();
        assert_eq!(p.load_last_update_outcome().unwrap(), Some(outcome));
        assert_eq!(p.load_last_update_check().unwrap(), Some(1_700_000_000));
    }

    #[test]
    fn file_persistence_legacy_state_without_a_saved_outcome_loads_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, r#"{"instances":[],"discovery":{},"settings":{},"last_update_check_secs":1700000000}"#).unwrap();
        let p = FilePersistence::new(path);
        assert_eq!(p.load_last_update_outcome().unwrap(), None);
    }

    #[test]
    fn in_memory_persistence_last_update_outcome_round_trips() {
        let mut p = InMemoryPersistence::default();
        assert_eq!(p.load_last_update_outcome().unwrap(), None);
        p.save_last_update_outcome(&UpdateCheckOutcome::UpToDate).unwrap();
        assert_eq!(p.load_last_update_outcome().unwrap(), Some(UpdateCheckOutcome::UpToDate));
    }

    fn remembered(model_key: &str, restart_secs: f64) -> ModelMemory {
        let mut entry = ModelMemory::new(ServerType::MlxLm, model_key);
        entry.last_used_params.values.insert(CanonicalParam::Temperature, ParamValue::Double(0.3));
        entry.last_used_params.system_prompt = Some("be brief".into());
        entry.restart_duration_samples = vec![restart_secs];
        entry
    }

    #[test]
    fn model_memory_saved_to_a_file_is_read_back_equal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let mut p = FilePersistence::new(path.clone());
        p.save_instances(&[ollama_config()]).unwrap();
        for entry in [remembered("a", 1.0), remembered("b", 2.0), remembered("a", 3.0)] {
            p.upsert_model_memory(entry).unwrap();
        }
        let expected = [remembered("a", 3.0), remembered("b", 2.0)].map(|entry| (entry.key(), entry));
        let reopened = FilePersistence::new(path);
        assert_eq!(reopened.read().unwrap().remembered_models.len(), expected.len());
        assert_eq!(reopened.load_model_memory().unwrap(), HashMap::from(expected));
        assert_eq!(reopened.load_instances().unwrap().len(), 1);
    }

    #[test]
    fn a_state_file_written_before_model_memory_could_be_saved_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        let mut instance = serde_json::to_value(ollama_config()).unwrap();
        instance.as_object_mut().unwrap().remove("params_saved").expect("the field must exist to be left out");
        let old = serde_json::json!({"instances":[instance],"profiles":[],"model_memory":{},"discovery":{},"settings":{}});
        std::fs::write(&path, old.to_string()).unwrap();
        let mut p = FilePersistence::new(path);
        assert!(!p.load_instances().unwrap()[0].params_saved);
        assert!(p.load_model_memory().unwrap().is_empty());
        p.upsert_model_memory(remembered("a", 1.0)).unwrap();
        assert_eq!(p.load_model_memory().unwrap().len(), 1);
    }

    #[test]
    fn an_older_localbar_can_still_read_a_file_that_holds_model_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);
        FilePersistence::new(path.clone()).upsert_model_memory(remembered("a", 1.0)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(json.get("model_memory"), None);
    }
}
