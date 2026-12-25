pub mod exec_path;
mod os;

use std::path::PathBuf;
use std::time::Duration;

use crate::executable::ExecutableNotFound;

pub use os::OsProcessHost;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    pub program: String,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub working_directory: Option<String>,
    pub log_file: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnError {
    NotFound(ExecutableNotFound),
    Failed(String),
}

impl SpawnError {
    pub fn message(&self) -> String {
        match self {
            SpawnError::NotFound(e) => e.message(),
            SpawnError::Failed(message) => message.clone(),
        }
    }
}

pub trait ProcessHost: Send + Sync {
    fn spawn_detached(&self, spec: &SpawnSpec) -> Result<u32, SpawnError>;
    fn alive(&self, pid: u32) -> bool;
    fn args(&self, pid: u32) -> Result<Option<String>, String>;
    fn listeners_on(&self, port: u16) -> Result<Vec<u32>, String>;
    fn port_is_open(&self, host: &str, port: u16) -> bool;
    fn stop(&self, pid: u32, grace: Duration) -> Result<(), String>;
    fn stop_group(&self, group: u32, grace: Duration) -> Result<(), String>;
    fn process_group(&self, pid: u32) -> Result<u32, String>;
    fn start_time(&self, pid: u32) -> Result<u64, String>;
    fn group_members(&self, group: u32) -> Result<Vec<u32>, String>;
    fn boot_id(&self) -> Result<String, String>;
}
