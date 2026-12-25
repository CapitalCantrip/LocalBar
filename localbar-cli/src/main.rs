#![deny(clippy::cognitive_complexity)]
#![deny(clippy::too_many_lines)]

mod instance_lookup;
mod status_table;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};

use localbar_core::drivers;
use localbar_core::host::{exec_path, OsProcessHost};
use localbar_core::manager::{InstanceManager, InstanceSnapshot, ManagerParts, StartOutcome, StopOutcome, SystemClock};
use localbar_core::persistence::{default_data_dir, ReadOnlyPersistence, STATE_FILE_NAME};
use localbar_core::registry::InstanceRegistry;
use localbar_core::types::ServerType;

const LOADING_LIMIT: &str =
    "While it loads, `localbar status` shows it as Stopped and `localbar stop` can't reach it; don't start it again.";

#[derive(Parser)]
#[command(name = "localbar", version, about = "Start, stop and check your local LLM servers")]
struct Cli {
    #[arg(long, global = true, value_name = "FOLDER", help = "Use another LocalBar data folder")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Start an instance and leave it running")]
    Start {
        #[arg(help = "The instance's name or id")]
        instance: String,
    },
    #[command(about = "Stop an instance")]
    Stop {
        #[arg(help = "The instance's name or id")]
        instance: String,
    },
    #[command(about = "List every instance and what it is doing")]
    Status,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(text) => {
            let _ = writeln!(std::io::stdout(), "{text}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "localbar: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<String, String> {
    let data_dir = data_folder(cli.data_dir)?;
    let manager = open_manager(data_dir)?;
    match cli.command {
        Command::Start { instance } => start(&manager, &instance),
        Command::Stop { instance } => stop(&manager, &instance),
        Command::Status => {
            manager.refresh();
            Ok(status_table::render(&manager.snapshot()))
        }
    }
}

fn data_folder(chosen: Option<PathBuf>) -> Result<PathBuf, String> {
    match chosen {
        Some(folder) if !folder.is_dir() => Err(format!("there is no folder at {}", folder.display())),
        Some(folder) => Ok(folder),
        None => default_data_dir().ok_or("couldn't find your data folder; use --data-dir".to_string()),
    }
}

fn open_registry(data_dir: &Path) -> Result<InstanceRegistry, String> {
    let mut registry = InstanceRegistry::new(Box::new(ReadOnlyPersistence::new(data_dir.join(STATE_FILE_NAME))));
    registry.load()?;
    registry.load_model_memory()?;
    registry.load_profiles()?;
    registry.load_discovery_config()?;
    registry.load_app_settings()?;
    Ok(registry)
}

fn open_manager(data_dir: PathBuf) -> Result<InstanceManager, String> {
    let registry = open_registry(&data_dir)?;
    Ok(InstanceManager::new(ManagerParts {
        registry,
        host: Arc::new(OsProcessHost),
        drivers: Arc::new(|registry, config| drivers::for_instance(registry, config, exec_path::resolver())),
        clock: Arc::new(SystemClock),
        events: Arc::new(|_| {}),
        data_dir,
    }))
}

fn find(manager: &InstanceManager, wanted: &str) -> Result<InstanceSnapshot, String> {
    instance_lookup::find(&manager.snapshot(), wanted).cloned()
}

fn start(manager: &InstanceManager, wanted: &str) -> Result<String, String> {
    let instance = find(manager, wanted)?;
    let name = &instance.name;
    exec_path::wait_for_shell_path();
    Ok(match manager.start(instance.id)? {
        StartOutcome::Launched { pid, log_file } => {
            format!(
                "Launched \"{name}\" on port {} (PID {pid}). {LOADING_LIMIT}\nLog: {}",
                instance.port,
                log_file.display()
            )
        }
        StartOutcome::AlreadyStarting => format!("\"{name}\" is already starting."),
        StartOutcome::AlreadyRunning { pid: Some(pid) } => format!("\"{name}\" is already running (PID {pid})."),
        StartOutcome::AlreadyRunning { pid: None } => format!("\"{name}\" is already running."),
    })
}

fn stop(manager: &InstanceManager, wanted: &str) -> Result<String, String> {
    let instance = find(manager, wanted)?;
    Ok(match manager.stop(instance.id)? {
        StopOutcome::Stopped => format!("Stopped \"{}\".", instance.name),
        StopOutcome::NotRunning if instance.server_type == ServerType::External => {
            format!("Nothing to stop: \"{}\" isn't running.", instance.name)
        }
        StopOutcome::NotRunning => format!(
            "Nothing to stop: no server for \"{}\" is listening on port {}. If you just started it, it may still be loading; try again once `localbar status` shows Running.",
            instance.name, instance.port
        ),
    })
}

#[cfg(test)]
mod tests {
    use localbar_core::types::ServerInstanceConfig;

    use super::*;

    #[test]
    fn the_command_line_cannot_save_to_the_state_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = open_registry(dir.path()).unwrap();
        registry.add_instance(ServerInstanceConfig::new("Work", ServerType::MlxLm, 8080, "mlx_lm.server"));
        assert!(registry.save().is_err());
        assert!(!dir.path().join(STATE_FILE_NAME).exists());
    }

    #[test]
    fn a_mistyped_data_folder_is_an_error_that_names_it() {
        let missing = tempfile::tempdir().unwrap().path().join("typo");
        assert!(data_folder(Some(missing)).unwrap_err().contains("typo"));
    }
}
