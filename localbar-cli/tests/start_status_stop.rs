#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use localbar_core::driver::ServerDriver;
use localbar_core::drivers::mlx_lm::MLXLMDriver;
use localbar_core::host::{exec_path, OsProcessHost, ProcessHost};
use localbar_core::manager::log_file;
use localbar_core::persistence::{FilePersistence, Persistence, STATE_FILE_NAME};
use localbar_core::types::{ServerInstanceConfig, ServerType};

const SHELL_WITHOUT_A_PATH: &str = "/usr/bin/false";
const FAKE_SERVER_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mlx_server.rs");
const RUNNING_WAIT: Duration = Duration::from_secs(20);
const SLOW_LOADING_MS: &str = "3000";
const POLL_INTERVAL: Duration = Duration::from_millis(100);

struct Bench {
    folder: tempfile::TempDir,
    config: ServerInstanceConfig,
    loading_ms: &'static str,
    shell: PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Some(pid) = OsProcessHost.listener_on(self.config.port) {
            let _ = OsProcessHost.stop(pid, Duration::ZERO);
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn build_fake_server(folder: &Path) -> PathBuf {
    let binary = folder.join("mlx_lm.server");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let built = Command::new(rustc)
        .args(["--edition", "2021", "--crate-name", "fake_mlx_server", FAKE_SERVER_SOURCE, "-o"])
        .arg(&binary)
        .status()
        .unwrap();
    assert!(built.success());
    binary
}

impl Bench {
    fn new() -> Self {
        Self::loading_for("0")
    }

    fn loading_for(loading_ms: &'static str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let server = build_fake_server(folder.path());
        let mut config = ServerInstanceConfig::new("Fake", ServerType::MlxLm, free_port(), server.to_str().unwrap());
        config.selected_model_key = Some("fake-model".into());
        FilePersistence::new(folder.path().join(STATE_FILE_NAME)).save_instances(std::slice::from_ref(&config)).unwrap();
        Self { folder, config, loading_ms, shell: SHELL_WITHOUT_A_PATH.into() }
    }

    fn use_executable(&mut self, executable: &str) {
        self.config.executable_path = executable.into();
        FilePersistence::new(self.folder.path().join(STATE_FILE_NAME))
            .save_instances(std::slice::from_ref(&self.config))
            .unwrap();
    }

    fn use_slow_shell_that_adds(&mut self, extra_folder: &Path) {
        let shell = self.folder.path().join("slow-shell");
        let script = format!(
            "#!/bin/sh\nsleep 1\nPATH='{}':$PATH\nfor script; do :; done\neval \"$script\"\n",
            extra_folder.display()
        );
        std::fs::write(&shell, script).unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        self.shell = shell;
    }

    fn localbar(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_localbar"))
            .env("FAKE_SERVER_LOADING_MS", self.loading_ms)
            .env("SHELL", &self.shell)
            .arg("--data-dir")
            .arg(self.folder.path())
            .args(args)
            .output()
            .unwrap()
    }

    fn succeeds(&self, args: &[&str]) -> String {
        let output = self.localbar(args);
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn status_until(&self, phase: &str) -> String {
        let deadline = Instant::now() + RUNNING_WAIT;
        loop {
            let status = self.succeeds(&["status"]);
            if status.contains(phase) || Instant::now() > deadline {
                assert!(status.contains(phase), "never became {phase}:\n{status}");
                return status;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    fn state_file(&self) -> Vec<u8> {
        std::fs::read(self.folder.path().join(STATE_FILE_NAME)).unwrap()
    }
}

#[test]
fn a_server_is_started_seen_and_stopped_by_separate_commands() {
    let bench = Bench::new();
    let state_before = bench.state_file();

    bench.succeeds(&["start", "Fake"]);
    let status = bench.status_until("Running");
    let pid = OsProcessHost.listener_on(bench.config.port).unwrap();
    assert!(status.contains(&pid.to_string()), "{status}");
    assert!(MLXLMDriver::default().recognises_process(&OsProcessHost.args(pid).unwrap()));
    let log = std::fs::read_to_string(log_file(bench.folder.path(), bench.config.id)).unwrap();
    assert!(log.contains("fake mlx server listening"), "{log}");
    assert!(bench.succeeds(&["start", "Fake"]).contains("already running"));

    bench.succeeds(&["stop", &bench.config.id.to_string()]);
    assert!(!OsProcessHost.alive(pid));
    bench.status_until("Stopped");
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Nothing to stop"));
    assert_eq!(bench.state_file(), state_before);
}

#[test]
fn stopping_a_server_that_is_still_loading_says_it_may_be_loading() {
    let bench = Bench::loading_for(SLOW_LOADING_MS);
    let started = bench.succeeds(&["start", "Fake"]);
    let stopped = bench.succeeds(&["stop", "Fake"]);
    bench.status_until("Running");
    assert!(started.contains("don't start it again"), "{started}");
    assert!(stopped.contains("may still be loading"), "{stopped}");
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Stopped"));
}

#[test]
fn start_waits_for_a_slow_login_shell_before_looking_for_the_executable() {
    let mut bench = Bench::new();
    let tools = bench.folder.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    std::fs::rename(bench.folder.path().join("mlx_lm.server"), tools.join("localbar-test-server")).unwrap();
    bench.use_executable("localbar-test-server");
    bench.use_slow_shell_that_adds(&tools);
    bench.succeeds(&["start", "Fake"]);
    bench.status_until("Running");
}

#[test]
fn a_missing_executable_gives_the_same_error_as_the_app() {
    let mut bench = Bench::new();
    bench.use_executable("localbar-definitely-missing-server");
    let output = bench.localbar(&["start", "Fake"]);
    let in_the_app = exec_path::resolve_command("localbar-definitely-missing-server").unwrap_err().message();
    assert!(!output.status.success());
    assert_eq!(String::from_utf8(output.stderr).unwrap(), format!("localbar: {in_the_app}\n"));
}

#[test]
fn a_failure_exits_non_zero_with_the_reason_on_stderr_only() {
    let folder = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_localbar"))
        .arg("--data-dir")
        .arg(folder.path())
        .args(["start", "Nobody"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("\"Nobody\""));
}
