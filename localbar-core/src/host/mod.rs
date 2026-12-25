pub mod exec_path;
mod os;

use std::path::PathBuf;
use std::time::Duration;

use crate::executable::ExecutableNotFound;

pub use os::OsProcessHost;

const NOT_BUILT: &str = "this process check isn't available yet";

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
    fn args(&self, pid: u32) -> Option<String>;
    fn listener_on(&self, port: u16) -> Option<u32>;
    fn port_is_open(&self, host: &str, port: u16) -> bool;
    fn stop(&self, pid: u32, grace: Duration) -> Result<(), String>;

    fn process_group(&self, _pid: u32) -> Result<u32, String> {
        Err(NOT_BUILT.to_string())
    }

    fn start_time(&self, _pid: u32) -> Result<u64, String> {
        Err(NOT_BUILT.to_string())
    }

    fn group_members(&self, _group: u32) -> Result<Vec<u32>, String> {
        Err(NOT_BUILT.to_string())
    }

    fn boot_id(&self) -> Result<String, String> {
        Err(NOT_BUILT.to_string())
    }
}
