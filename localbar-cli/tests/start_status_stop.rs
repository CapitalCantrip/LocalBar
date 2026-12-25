#![cfg(unix)]

use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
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
const COMMAND_WAIT: Duration = Duration::from_secs(60);
const STILL_LOADING_MS: &str = "120000";
const SIMULTANEOUS_STARTS: usize = 4;
const ROUNDS: usize = 8;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

struct Bench {
    folder: tempfile::TempDir,
    config: ServerInstanceConfig,
    loading_ms: &'static str,
    shell: PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let folder = self.folder.path();
        eventually(|| stop_all(processes_naming(folder).into_iter().filter(|pid| !leads_a_group(*pid))));
        eventually(|| stop_all(processes_naming(folder).into_iter()));
    }
}

fn leads_a_group(pid: u32) -> bool {
    OsProcessHost.process_group(pid) == Ok(pid)
}

fn stop_all(pids: impl Iterator<Item = u32>) -> bool {
    let found: Vec<u32> = pids.collect();
    for pid in &found {
        let stopped = if leads_a_group(*pid) {
            OsProcessHost.stop_group(*pid, Duration::ZERO)
        } else {
            OsProcessHost.stop(*pid, Duration::ZERO)
        };
        drop(stopped);
    }
    found.is_empty()
}

fn processes_naming(folder: &Path) -> Vec<u32> {
    let listing = Command::new("ps").args(["-A", "-ww", "-o", "pid=,args="]).output().unwrap();
    let named = folder.file_name().unwrap().to_str().unwrap();
    String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter(|line| line.contains(named))
        .filter_map(|line| line.split_whitespace().next()?.parse().ok())
        .collect()
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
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
        let bench = Self { folder, config, loading_ms, shell: SHELL_WITHOUT_A_PATH.into() };
        bench.save(std::slice::from_ref(&bench.config));
        bench
    }

    fn save(&self, configs: &[ServerInstanceConfig]) {
        FilePersistence::new(self.folder.path().join(STATE_FILE_NAME)).save_instances(configs).unwrap();
    }

    fn add_instance(&self, name: &str, port: u16) {
        let mut config = ServerInstanceConfig::new(name, ServerType::MlxLm, port, self.config.executable_path.clone());
        config.selected_model_key = self.config.selected_model_key.clone();
        self.save(&[self.config.clone(), config]);
    }

    fn use_executable(&mut self, executable: &str) {
        self.config.executable_path = executable.into();
        self.save(std::slice::from_ref(&self.config));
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

    fn launch_record(&self) -> PathBuf {
        self.folder.path().join("launches")
    }

    fn launches(&self) -> usize {
        std::fs::read_to_string(self.launch_record()).unwrap_or_default().lines().count()
    }

    fn begin(&self, args: &[&str]) -> Child {
        Command::new(env!("CARGO_BIN_EXE_localbar"))
            .env("FAKE_SERVER_LOADING_MS", self.loading_ms)
            .env("FAKE_SERVER_LAUNCHES", self.launch_record())
            .env("SHELL", &self.shell)
            .arg("--data-dir")
            .arg(self.folder.path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn localbar(&self, args: &[&str]) -> Output {
        let mut command = self.begin(args);
        if !eventually_within(COMMAND_WAIT, || command.try_wait().unwrap().is_some()) {
            command.kill().unwrap();
            panic!("{args:?} never finished");
        }
        command.wait_with_output().unwrap()
    }

    fn all_at_once(&self, commands: &[&[&str]]) -> Vec<Output> {
        let running: Vec<Child> = commands.iter().map(|args| self.begin(args)).collect();
        running.into_iter().map(|child| child.wait_with_output().unwrap()).collect()
    }

    fn begin_a_start_that_gets_stuck_holding_its_port(&self) -> (Child, (TcpListener, TcpStream)) {
        let listener = TcpListener::bind(("127.0.0.1", self.config.port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut start = self.begin(&["start", "Fake"]);
        let mut connection = None;
        let connected = eventually(|| {
            connection = listener.accept().ok();
            connection.is_some()
        });
        assert!(connected && start.try_wait().unwrap().is_none());
        (start, (listener, connection.unwrap().0))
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

fn eventually(condition: impl FnMut() -> bool) -> bool {
    eventually_within(RUNNING_WAIT, condition)
}

fn eventually_within(wait: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + wait;
    while !condition() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    true
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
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
fn a_server_that_is_still_loading_is_shown_as_starting_and_stopped_by_separate_commands() {
    let bench = Bench::loading_for(STILL_LOADING_MS);
    let started = bench.succeeds(&["start", "Fake"]);
    assert!(eventually(|| bench.launches() == 1));
    let status = bench.succeeds(&["status"]);
    let pid: u32 = std::fs::read_to_string(bench.launch_record()).unwrap().trim().parse().unwrap();
    assert!(status.contains("Starting") && status.contains(&pid.to_string()), "{status}");
    assert!(started.contains(&pid.to_string()), "{started}");
    assert!(bench.succeeds(&["start", "Fake"]).contains("already starting"));
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Stopped"));
    assert!(!OsProcessHost.alive(pid));
    assert!(bench.succeeds(&["status"]).contains("Stopped"));
    assert_eq!(bench.launches(), 1);
}

#[test]
fn a_running_server_is_still_found_and_stopped_after_its_instance_moved_to_another_port() {
    let mut bench = Bench::new();
    bench.succeeds(&["start", "Fake"]);
    bench.status_until("Running");
    bench.config.port = free_port();
    bench.save(std::slice::from_ref(&bench.config));
    assert!(bench.succeeds(&["status"]).contains("Running"));
    assert!(bench.succeeds(&["start", "Fake"]).contains("already running"));
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Stopped"));
    assert!(processes_naming(bench.folder.path()).is_empty());
}

#[test]
fn simultaneous_start_commands_launch_one_server_and_all_succeed() {
    for loading_ms in ["0", STILL_LOADING_MS] {
        let bench = Bench::loading_for(loading_ms);
        for round in 1..=ROUNDS {
            let outputs = bench.all_at_once(&[&["start", "Fake"][..]; SIMULTANEOUS_STARTS]);
            assert!(outputs.iter().all(|o| o.status.success()), "{outputs:?}");
            let said = |words: &str| outputs.iter().filter(|o| text(&o.stdout).contains(words)).count();
            assert_eq!((said("Launched"), said("is already")), (1, SIMULTANEOUS_STARTS - 1), "{outputs:?}");
            assert!(eventually(|| bench.launches() == round));
            bench.succeeds(&["stop", "Fake"]);
            assert_eq!(bench.launches(), round);
        }
    }
}

#[test]
fn simultaneous_starts_of_two_instances_on_one_port_launch_one_and_name_it_to_the_other() {
    let bench = Bench::loading_for(STILL_LOADING_MS);
    bench.add_instance("Second", bench.config.port);
    for round in 1..=ROUNDS {
        let outputs = bench.all_at_once(&[&["start", "Fake"], &["start", "Second"]]);
        let (winner, loser) = if outputs[0].status.success() { ("Fake", &outputs[1]) } else { ("Second", &outputs[0]) };
        assert!(!loser.status.success(), "{outputs:?}");
        assert!(text(&loser.stderr).contains(&format!("is in use by \"{winner}\"")), "{outputs:?}");
        assert!(eventually(|| bench.launches() == round));
        bench.succeeds(&["stop", winner]);
        assert_eq!(bench.launches(), round);
    }
}

#[test]
fn the_started_server_does_not_hold_the_port_lock() {
    let bench = Bench::loading_for(STILL_LOADING_MS);
    bench.succeeds(&["start", "Fake"]);
    assert!(eventually(|| bench.launches() == 1));
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Stopped"));
}

#[test]
fn a_start_that_is_killed_releases_its_port() {
    let bench = Bench::new();
    let (mut stuck, never_answers) = bench.begin_a_start_that_gets_stuck_holding_its_port();
    stuck.kill().unwrap();
    stuck.wait().unwrap();
    drop(never_answers);
    assert!(bench.succeeds(&["start", "Fake"]).contains("Launched"));
}

#[test]
fn starts_on_different_ports_do_not_wait_for_each_other() {
    let bench = Bench::new();
    bench.add_instance("Elsewhere", free_port());
    let (mut stuck, _never_answers) = bench.begin_a_start_that_gets_stuck_holding_its_port();
    assert!(bench.succeeds(&["start", "Elsewhere"]).contains("Launched"));
    assert!(stuck.try_wait().unwrap().is_none());
    stuck.kill().unwrap();
    stuck.wait().unwrap();
}

#[test]
fn the_bench_leaves_no_process_behind_even_if_the_server_never_finished_loading() {
    let bench = Bench::loading_for(STILL_LOADING_MS);
    let folder = bench.folder.path().to_path_buf();
    bench.succeeds(&["start", "Fake"]);
    assert_eq!(processes_naming(&folder).len(), 1);
    drop(bench);
    assert!(processes_naming(&folder).is_empty());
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
