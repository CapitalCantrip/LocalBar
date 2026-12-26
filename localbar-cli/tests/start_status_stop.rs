#![cfg(unix)]

use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use localbar_core::driver::ServerDriver;
use localbar_core::drivers::mlx_lm::MLXLMDriver;
use localbar_core::host::{exec_path, OsProcessHost, ProcessHost};
use localbar_core::manager::log_file;
use localbar_core::persistence::{FilePersistence, Persistence, STATE_FILE_NAME};
use localbar_core::types::{ServerInstanceConfig, ServerType};

const SHELL_WITHOUT_A_PATH: &str = "/usr/bin/false";
const FAKE_SERVER_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mlx_server.rs");
const APP_MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../localbar-tauri/Cargo.toml");
const RUNNING_WAIT: Duration = Duration::from_secs(20);
const COMMAND_WAIT: Duration = Duration::from_secs(60);
const STILL_LOADING_MS: &str = "120000";
const SIMULTANEOUS_STARTS: usize = 4;
const ROUNDS: usize = 8;
const SHELL_STARTED: &str = "shell-started";
const SHELL_RELEASED: &str = "shell-released";
const RECOGNISED: &str = "mlx_lm.server";
const UNRECOGNISED: &str = "somebody-elses-server";
const INTERRUPTIONS: [(&str, i32); 3] = [("INT", libc::SIGINT), ("TERM", libc::SIGTERM), ("HUP", libc::SIGHUP)];
const END_OF_INPUT: &str = "\u{4}";
const QUESTION: &str = "Stop it anyway? [y/N]";
const LEFT_RUNNING: &str = "localbar: Nothing was stopped";
const POLL_INTERVAL: Duration = Duration::from_millis(100);

struct Bench {
    folder: tempfile::TempDir,
    config: ServerInstanceConfig,
    loading_ms: &'static str,
    shell: PathBuf,
    path: Option<String>,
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

fn own_processes_naming(folder: &Path) -> Vec<String> {
    // SAFETY: getuid(2) takes no arguments and cannot fail.
    let own_user = unsafe { libc::getuid() }.to_string();
    let listing = Command::new("ps").args(["-U", &own_user, "-ww", "-o", "pid=,args="]).output().unwrap();
    let named = folder.file_name().unwrap().to_str().unwrap();
    text(&listing.stdout).lines().filter(|line| line.contains(named)).map(str::to_string).collect()
}

fn processes_naming(folder: &Path) -> Vec<u32> {
    own_processes_naming(folder).iter().filter_map(|line| line.split_whitespace().next()?.parse().ok()).collect()
}

fn assert_no_process_names(folder: &Path) {
    let left = own_processes_naming(folder);
    assert!(left.is_empty(), "still running:\n{}", left.join("\n"));
}

fn localbar_that_heeds_interruptions() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_localbar"));
    // SAFETY: the closure runs in the forked child before exec and calls only signal(2), which is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            for (_, signal) in INTERRUPTIONS {
                libc::signal(signal, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    command
}

fn open_terminal() -> (File, OwnedFd) {
    let (mut keyboard, mut terminal) = (-1, -1);
    let (no_name, no_settings, no_size) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: both descriptors are written by openpty(3), which accepts null for the other three arguments.
    let opened = unsafe { libc::openpty(&mut keyboard, &mut terminal, no_name, no_settings, no_size) };
    assert_eq!(opened, 0);
    // SAFETY: openpty succeeded, so both descriptors are open and nothing else owns them.
    unsafe { (File::from_raw_fd(keyboard), OwnedFd::from_raw_fd(terminal)) }
}

struct Screen {
    keyboard: File,
    shown: Arc<Mutex<Vec<u8>>>,
}

impl Screen {
    fn of(keyboard: File) -> Self {
        let mut output = keyboard.try_clone().unwrap();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let seen = shown.clone();
        std::thread::spawn(move || {
            let mut piece = [0; 1024];
            while let Ok(length @ 1..) = output.read(&mut piece) {
                seen.lock().unwrap().extend_from_slice(&piece[..length]);
            }
        });
        Self { keyboard, shown }
    }

    fn type_in(&mut self, typed: &str) {
        self.keyboard.write_all(typed.as_bytes()).unwrap();
    }

    fn text(&self) -> String {
        text(&self.shown.lock().unwrap())
    }

    fn wait_for(&self, expected: &str) {
        self.wait_for_times(1, expected);
    }

    fn wait_for_times(&self, times: usize, expected: &str) {
        let shown = eventually(|| self.text().matches(expected).count() >= times);
        assert!(shown, "never showed {expected:?} {times} times: {}", self.text());
    }
}

fn finished(mut command: Child, args: &[&str]) -> Output {
    if !eventually_within(COMMAND_WAIT, || command.try_wait().unwrap().is_some()) {
        command.kill().unwrap();
        panic!("{args:?} never finished");
    }
    command.wait_with_output().unwrap()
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
        let bench = Self { folder, config, loading_ms, shell: SHELL_WITHOUT_A_PATH.into(), path: None };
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

    fn put_on_one_port(&self, instances: &[(&str, ServerType)]) {
        let configs: Vec<ServerInstanceConfig> = instances
            .iter()
            .map(|(name, server_type)| {
                let executable = self.config.executable_path.clone();
                let mut config = ServerInstanceConfig::new(*name, *server_type, self.config.port, executable);
                config.selected_model_key = self.config.selected_model_key.clone();
                config
            })
            .collect();
        self.save(&configs);
    }

    fn run_server_by_hand(&self, file_name: &str) -> Child {
        let program = self.folder.path().join(file_name);
        if !program.exists() {
            std::fs::hard_link(&self.config.executable_path, &program).unwrap();
        }
        let port = self.config.port;
        let server = Command::new(program).args(["--port", &port.to_string()]).stdout(Stdio::null()).spawn().unwrap();
        assert!(eventually(|| OsProcessHost.listeners_on(port) == Ok(vec![server.id()])));
        server
    }

    fn fails(&self, args: &[&str]) -> String {
        let output = self.localbar(args);
        assert!(!output.status.success(), "{args:?}: {}", text(&output.stdout));
        assert!(output.stdout.is_empty());
        text(&output.stderr)
    }

    fn use_executable(&mut self, executable: &str) {
        self.config.executable_path = executable.into();
        self.save(std::slice::from_ref(&self.config));
    }

    fn use_shell_that_waits_to_be_released(&mut self) {
        let folder = self.folder.path().display();
        let script = format!(
            "#!/bin/sh\ntouch '{folder}/{SHELL_STARTED}'\nwhile [ ! -e '{folder}/{SHELL_RELEASED}' ]; do sleep 0.05; done\n"
        );
        self.use_shell("waiting-shell", &script);
    }

    fn write_script(&self, file_name: &str, script: &str) -> PathBuf {
        let path = self.folder.path().join(file_name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn use_shell(&mut self, file_name: &str, script: &str) {
        self.shell = self.write_script(file_name, script);
    }

    fn break_the_listener_lookup(&mut self) {
        self.write_script("lsof", "#!/bin/sh\necho 'lsof: broken for this test' >&2\nexit 1\n");
        let path = std::env::var("PATH").unwrap();
        self.path = Some(format!("{}:{path}", self.folder.path().display()));
    }

    fn server_pid(&self) -> u32 {
        OsProcessHost.listeners_on(self.config.port).unwrap()[0]
    }

    fn use_slow_shell_that_adds(&mut self, extra_folder: &Path) {
        let script = format!(
            "#!/bin/sh\nsleep 1\nPATH='{}':$PATH\nfor script; do :; done\neval \"$script\"\n",
            extra_folder.display()
        );
        self.use_shell("slow-shell", &script);
    }

    fn launch_record(&self) -> PathBuf {
        self.folder.path().join("launches")
    }

    fn launches(&self) -> usize {
        std::fs::read_to_string(self.launch_record()).unwrap_or_default().lines().count()
    }

    fn begin(&self, args: &[&str]) -> Child {
        let mut command = Command::new(env!("CARGO_BIN_EXE_localbar"));
        command.stdin(Stdio::null());
        self.begin_through(command, args)
    }

    fn begin_ignoring_hangups(&self, args: &[&str]) -> Child {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", "trap '' HUP; exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_localbar")]);
        self.begin_through(shell, args)
    }

    fn begin_through(&self, command: Command, args: &[&str]) -> Child {
        self.begin_reporting_to(Stdio::piped(), command, args)
    }

    fn begin_reporting_to(&self, errors: Stdio, mut command: Command, args: &[&str]) -> Child {
        command
            .env("FAKE_SERVER_LOADING_MS", self.loading_ms)
            .env("FAKE_SERVER_LAUNCHES", self.launch_record())
            .env("SHELL", &self.shell)
            .envs(self.path.as_ref().map(|path| ("PATH", path)))
            .arg("--data-dir")
            .arg(self.folder.path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(errors)
            .spawn()
            .unwrap()
    }

    fn begin_in_a_terminal(&self, args: &[&str]) -> (Child, Screen) {
        let (keyboard, terminal) = open_terminal();
        let errors = terminal.try_clone().unwrap().into();
        let mut command = Command::new(env!("CARGO_BIN_EXE_localbar"));
        command.stdin(terminal);
        (self.begin_reporting_to(errors, command, args), Screen::of(keyboard))
    }

    fn begin_in_a_terminal_with_errors_redirected(&self, args: &[&str]) -> (Child, File) {
        let (keyboard, terminal) = open_terminal();
        let mut command = Command::new(env!("CARGO_BIN_EXE_localbar"));
        command.stdin(terminal);
        (self.begin_through(command, args), keyboard)
    }

    fn begin_in_a_terminal_with_input_redirected(&self, args: &[&str]) -> (Child, Screen) {
        let (keyboard, terminal) = open_terminal();
        let mut command = Command::new(env!("CARGO_BIN_EXE_localbar"));
        command.stdin(Stdio::null());
        (self.begin_reporting_to(terminal.into(), command, args), Screen::of(keyboard))
    }

    fn answering(&self, typed: &str, args: &[&str]) -> (Output, Screen) {
        let (command, mut screen) = self.begin_in_a_terminal(args);
        screen.type_in(typed);
        (finished(command, args), screen)
    }

    fn share_a_server_run_by_hand(&self) -> Child {
        self.put_on_one_port(&[("Fake", ServerType::MlxLm), ("Mine", ServerType::External)]);
        self.run_server_by_hand(RECOGNISED)
    }

    fn localbar(&self, args: &[&str]) -> Output {
        finished(self.begin(args), args)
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
    let pid = bench.server_pid();
    assert!(status.contains(&pid.to_string()), "{status}");
    assert!(MLXLMDriver::default().recognises_process(&OsProcessHost.args(pid).unwrap().unwrap()));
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
    let port_in_use = bench.config.port;
    bench.config.port = free_port();
    bench.save(std::slice::from_ref(&bench.config));
    let status = bench.succeeds(&["status"]);
    assert!(status.contains(&format!("{port_in_use}  Running")), "{status}");
    assert!(!status.contains(&bench.config.port.to_string()), "{status}");
    assert!(bench.succeeds(&["start", "Fake"]).contains("already running"));
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Stopped"));
    assert_no_process_names(bench.folder.path());
    assert!(bench.succeeds(&["status"]).contains(&format!("{}  Stopped", bench.config.port)));
}

#[test]
fn stopping_a_loading_server_that_has_no_launch_note_says_to_try_again_once_it_has_loaded() {
    let bench = Bench::new();
    let mut server = Command::new(&bench.config.executable_path)
        .args(["--port", &bench.config.port.to_string()])
        .env("FAKE_SERVER_LOADING_MS", STILL_LOADING_MS)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let said = bench.succeeds(&["stop", "Fake"]);
    assert!(server.try_wait().unwrap().is_none());
    assert!(said.starts_with("Nothing to stop: ") && !said.contains("isn't running"), "{said}");
    assert!(said.contains("may still be loading") && said.contains("`localbar status` shows Running"), "{said}");
}

#[test]
fn stopping_an_external_instance_with_no_server_does_not_mention_loading() {
    let bench = Bench::new();
    bench.put_on_one_port(&[("Fake", ServerType::External)]);
    assert_eq!(bench.succeeds(&["stop", "Fake"]), "Nothing to stop: \"Fake\" isn't running.\n");
}

#[test]
fn a_server_run_by_hand_is_stopped() {
    let bench = Bench::new();
    let mut server = bench.run_server_by_hand(RECOGNISED);
    assert!(bench.succeeds(&["status"]).contains("Running"));
    assert_eq!(bench.succeeds(&["stop", "Fake"]), "Stopped \"Fake\".\n");
    assert!(eventually(|| server.try_wait().unwrap().is_some()));
    assert!(bench.succeeds(&["status"]).contains("Stopped"));
}

#[test]
fn a_server_localbar_does_not_recognise_is_left_running_and_the_stop_fails() {
    for (server_type, file_name) in [(ServerType::MlxLm, UNRECOGNISED), (ServerType::External, RECOGNISED)] {
        let bench = Bench::new();
        bench.put_on_one_port(&[("Fake", server_type)]);
        let mut server = bench.run_server_by_hand(file_name);
        let message = bench.fails(&["stop", "Fake"]);
        assert!(message.contains("LocalBar didn't start this server, so it wasn't stopped"), "{message}");
        assert!(server.try_wait().unwrap().is_none());
    }
}

#[test]
fn stopping_a_server_an_external_instance_also_uses_asks_and_only_yes_stops_it() {
    let bench = Bench::new();
    let mut server = bench.share_a_server_run_by_hand();
    for typed in ["n\n", "\n", "yep\n", END_OF_INPUT, "y\u{4}\u{4}"] {
        let (output, screen) = bench.answering(typed, &["stop", "Fake"]);
        for expected in ["\"Mine\" is an External instance", QUESTION, LEFT_RUNNING] {
            screen.wait_for(expected);
        }
        assert_eq!(output.status.code(), Some(1), "{typed:?}: {}", screen.text());
        assert!(output.stdout.is_empty() && server.try_wait().unwrap().is_none());
    }
    for typed in ["y\n", "YES\n"] {
        let (output, screen) = bench.answering(typed, &["stop", "Fake"]);
        assert!(output.status.success(), "{typed:?}: {}", screen.text());
        assert_eq!(text(&output.stdout), "Stopped \"Fake\".\n");
        assert!(eventually(|| server.try_wait().unwrap().is_some()));
        server = bench.run_server_by_hand(RECOGNISED);
    }
}

#[test]
fn a_question_the_user_could_not_see_or_answer_is_not_asked_and_nothing_is_stopped() {
    let bench = Bench::new();
    let mut server = bench.share_a_server_run_by_hand();
    let refused = "Nothing was stopped. Add --yes to stop it anyway.";

    let (unseen, _keyboard) = bench.begin_in_a_terminal_with_errors_redirected(&["stop", "Fake"]);
    let output = finished(unseen, &["stop", "Fake"]);
    let said = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("\"Mine\"") && said.contains(refused) && !said.contains(QUESTION), "{said}");
    assert!(server.try_wait().unwrap().is_none());

    let (unanswerable, screen) = bench.begin_in_a_terminal_with_input_redirected(&["stop", "Fake"]);
    assert_eq!(finished(unanswerable, &["stop", "Fake"]).status.code(), Some(1));
    screen.wait_for(refused);
    assert!(!screen.text().contains(QUESTION), "{}", screen.text());
    assert!(server.try_wait().unwrap().is_none());
}

#[test]
fn outside_a_terminal_a_shared_server_is_only_stopped_with_yes() {
    let bench = Bench::new();
    let mut server = bench.share_a_server_run_by_hand();
    let message = bench.fails(&["stop", "Fake"]);
    assert!(message.contains("\"Mine\"") && message.contains("--yes") && !message.contains(QUESTION), "{message}");
    assert!(server.try_wait().unwrap().is_none());
    assert_eq!(bench.succeeds(&["stop", "Fake", "--yes"]), "Stopped \"Fake\".\n");
    assert!(eventually(|| server.try_wait().unwrap().is_some()));
}

#[test]
fn yes_changes_nothing_for_a_stop_that_would_not_ask() {
    let bench = Bench::new();
    let mut server = bench.share_a_server_run_by_hand();
    assert!(bench.fails(&["stop", "Mine", "--yes"]).contains("LocalBar didn't start this server"));
    bench.put_on_one_port(&[("Fake", ServerType::MlxLm), ("Second", ServerType::MlxLm), ("Mine", ServerType::External)]);
    assert!(bench.fails(&["stop", "Fake", "--yes"]).contains("LocalBar can't tell which one it belongs to"));
    assert!(server.try_wait().unwrap().is_none());
}

#[test]
fn a_started_server_beside_an_external_instance_is_stopped_without_a_question() {
    let bench = Bench::new();
    bench.put_on_one_port(&[("Fake", ServerType::MlxLm), ("Mine", ServerType::External)]);
    bench.succeeds(&["start", "Fake"]);
    bench.status_until("Running");
    let pid = bench.server_pid();
    assert_eq!(bench.succeeds(&["stop", "Fake"]), "Stopped \"Fake\".\n");
    assert!(!OsProcessHost.alive(pid));
}

#[test]
fn a_stop_waiting_for_an_answer_does_not_hold_up_another_command_on_the_port() {
    let bench = Bench::new();
    let mut server = bench.share_a_server_run_by_hand();
    let (waiting, mut screen) = bench.begin_in_a_terminal(&["stop", "Fake"]);
    screen.wait_for(QUESTION);
    assert_eq!(bench.succeeds(&["stop", "Fake", "--yes"]), "Stopped \"Fake\".\n");
    assert!(eventually(|| server.try_wait().unwrap().is_some()));
    screen.type_in("y\n");
    let output = finished(waiting, &["stop", "Fake"]);
    assert!(output.status.success() && text(&output.stdout).starts_with("Nothing to stop"), "{output:?}");
}

#[test]
fn an_answer_given_after_another_server_took_the_port_is_asked_for_again() {
    let bench = Bench::new();
    let mut shown = bench.share_a_server_run_by_hand();
    let (waiting, mut screen) = bench.begin_in_a_terminal(&["stop", "Fake"]);
    screen.wait_for(QUESTION);
    shown.kill().unwrap();
    shown.wait().unwrap();
    let mut new = bench.run_server_by_hand(RECOGNISED);
    screen.type_in("y\n");
    screen.wait_for_times(2, QUESTION);
    assert!(new.try_wait().unwrap().is_none());
    screen.type_in("n\n");
    assert_eq!(finished(waiting, &["stop", "Fake"]).status.code(), Some(1));
    assert!(new.try_wait().unwrap().is_none());
}

#[test]
fn the_server_on_a_port_is_found_when_the_path_lacks_the_folder_of_the_listener_lookup() {
    let mut bench = Bench::new();
    bench.path = Some("/usr/bin:/bin".into());
    bench.succeeds(&["start", "Fake"]);
    let status = bench.status_until("Running");
    assert!(status.contains(&bench.server_pid().to_string()), "{status}");
    assert!(bench.succeeds(&["start", "Fake"]).contains("already running"));
    bench.succeeds(&["stop", "Fake"]);
    let mut by_hand = bench.run_server_by_hand(RECOGNISED);
    assert_eq!(bench.succeeds(&["stop", "Fake"]), "Stopped \"Fake\".\n");
    assert!(eventually(|| by_hand.try_wait().unwrap().is_some()));
}

#[test]
fn a_started_server_beside_a_process_with_a_lower_pid_on_its_port_is_running_and_stopped() {
    let bench = Bench::new();
    bench.succeeds(&["start", "Fake"]);
    bench.status_until("Running");
    let server = bench.server_pid();
    let Ok(_stranger) = TcpListener::bind(("::1", bench.config.port)) else { return };
    let mut both = [std::process::id(), server];
    both.sort_unstable();
    assert_eq!(OsProcessHost.listeners_on(bench.config.port), Ok(both.to_vec()));
    let status = bench.succeeds(&["status"]);
    assert!(status.contains("Running") && status.contains(&server.to_string()), "{status}");
    assert!(bench.succeeds(&["start", "Fake"]).contains("already running"));
    assert_eq!(bench.succeeds(&["stop", "Fake"]), "Stopped \"Fake\".\n");
    assert!(!OsProcessHost.alive(server));
}

#[test]
fn a_started_server_is_running_and_can_be_stopped_when_the_listener_lookup_fails() {
    let mut bench = Bench::new();
    bench.break_the_listener_lookup();
    bench.succeeds(&["start", "Fake"]);
    bench.status_until("Running");
    assert!(bench.succeeds(&["start", "Fake"]).contains("already running"));
    assert_eq!(bench.succeeds(&["stop", "Fake"]), "Stopped \"Fake\".\n");
    assert_no_process_names(bench.folder.path());
}

#[test]
fn a_server_run_by_hand_is_left_running_and_the_stop_says_the_listener_lookup_failed() {
    let mut bench = Bench::new();
    let mut server = bench.run_server_by_hand(RECOGNISED);
    bench.break_the_listener_lookup();
    let message = bench.fails(&["stop", "Fake"]);
    assert!(message.contains("couldn't find out which process") && message.contains("broken for this test"), "{message}");
    assert!(server.try_wait().unwrap().is_none());
}

#[test]
fn an_unrelated_process_that_does_not_answer_is_not_the_instances_server() {
    let bench = Bench::new();
    let _never_answers = TcpListener::bind(("127.0.0.1", bench.config.port)).unwrap();
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Nothing to stop"));
    assert!(bench.fails(&["start", "Fake"]).contains("is in use by another process"));
}

#[test]
fn a_crashed_servers_note_is_cleared_by_stop() {
    let bench = Bench::new();
    bench.succeeds(&["start", "Fake"]);
    bench.status_until("Running");
    let pid = bench.server_pid();
    OsProcessHost.stop(pid, Duration::ZERO).unwrap();
    assert!(bench.succeeds(&["status"]).contains("exited unexpectedly"));
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Nothing to stop"));
    assert!(bench.succeeds(&["status"]).contains("Stopped"));
}

#[test]
fn a_server_two_instances_could_own_is_left_running_and_the_stop_says_why() {
    let bench = Bench::new();
    bench.add_instance("Second", bench.config.port);
    let mut server = bench.run_server_by_hand(RECOGNISED);
    assert!(bench.fails(&["stop", "Fake"]).contains("LocalBar can't tell which one it belongs to"));
    assert!(server.try_wait().unwrap().is_none());
}

#[test]
fn a_server_run_by_hand_belongs_to_the_one_instance_on_its_port_of_its_type() {
    let bench = Bench::new();
    bench.put_on_one_port(&[("Fake", ServerType::MlxLm), ("Other", ServerType::Ollama)]);
    let mut server = bench.run_server_by_hand(RECOGNISED);
    assert!(bench.fails(&["start", "Other"]).contains("is in use by \"Fake\""));
    let status = bench.succeeds(&["status"]);
    assert_eq!((status.matches("Running").count(), status.matches("Stopped").count()), (1, 1), "{status}");
    assert!(bench.succeeds(&["stop", "Other"]).contains("Nothing to stop"));
    assert!(server.try_wait().unwrap().is_none());
    assert!(bench.succeeds(&["stop", "Fake"]).contains("Stopped"));
}

#[test]
fn no_instance_is_named_when_two_could_own_the_server_on_the_port() {
    let bench = Bench::new();
    bench.put_on_one_port(&[("Fake", ServerType::MlxLm), ("Second", ServerType::MlxLm), ("Other", ServerType::Ollama)]);
    let mut server = bench.run_server_by_hand(RECOGNISED);
    let output = bench.localbar(&["start", "Other"]);
    let said = text(&output.stdout) + &text(&output.stderr);
    assert!(!said.contains("\"Fake\"") && !said.contains("\"Second\""), "{said}");
    assert!(server.try_wait().unwrap().is_none());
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
    let running = own_processes_naming(&folder);
    assert_eq!(running.len(), 1, "expected only the server:\n{}", running.join("\n"));
    drop(bench);
    assert_no_process_names(&folder);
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
fn an_interrupted_start_ends_at_once_and_takes_a_hanging_login_shell_and_its_helper_with_it() {
    for (name, number) in INTERRUPTIONS {
        let mut bench = Bench::new();
        let pids = bench.folder.path().join("shell-pids");
        let helper = bench.write_script("shell-helper", "#!/bin/sh\nwhile :; do sleep 1; done\n");
        let (helper, listed) = (helper.display(), pids.display());
        let script = format!("#!/bin/sh\n'{helper}' &\necho $$ $! > '{listed}.new'\nmv '{listed}.new' '{listed}'\nwait\n");
        bench.use_shell("hanging-shell", &script);
        let mut start = bench.begin_through(localbar_that_heeds_interruptions(), &["start", "Fake"]);
        assert!(eventually(|| pids.exists()));
        let shell: Vec<u32> =
            std::fs::read_to_string(&pids).unwrap().split_whitespace().map(|pid| pid.parse().unwrap()).collect();
        assert!(Command::new("kill").args([format!("-{name}"), start.id().to_string()]).status().unwrap().success());
        assert_eq!(start.wait().unwrap().signal(), Some(number), "{name}");
        assert!(eventually(|| shell.iter().all(|pid| !OsProcessHost.alive(*pid))), "{name} left {shell:?} running");
        assert_eq!(bench.launches(), 0);
    }
}

#[test]
fn a_start_told_to_ignore_hangups_carries_on_through_one() {
    let mut bench = Bench::new();
    bench.use_shell_that_waits_to_be_released();
    let start = bench.begin_ignoring_hangups(&["start", "Fake"]);
    assert!(eventually(|| bench.folder.path().join(SHELL_STARTED).exists()));
    assert!(Command::new("kill").args(["-HUP", &start.id().to_string()]).status().unwrap().success());
    std::fs::write(bench.folder.path().join(SHELL_RELEASED), "").unwrap();
    let output = start.wait_with_output().unwrap();
    assert!(output.status.success() && text(&output.stdout).contains("Launched"), "{output:?}");
}

#[test]
fn a_start_launches_nothing_if_its_instance_was_removed_or_moved_while_it_waited() {
    for removed in [true, false] {
        let mut bench = Bench::new();
        bench.use_shell_that_waits_to_be_released();
        let start = bench.begin(&["start", "Fake"]);
        assert!(eventually(|| bench.folder.path().join(SHELL_STARTED).exists()));
        let mut moved = bench.config.clone();
        moved.port = free_port();
        bench.save(if removed { &[] } else { std::slice::from_ref(&moved) });
        std::fs::write(bench.folder.path().join(SHELL_RELEASED), "").unwrap();
        let output = start.wait_with_output().unwrap();
        assert!(!output.status.success() && output.stdout.is_empty(), "{output:?}");
        let expected = if removed { "has been removed from LocalBar" } else { "Try again" };
        assert!(text(&output.stderr).contains(expected), "{output:?}");
        assert_eq!(bench.launches(), 0);
        assert!(OsProcessHost.listeners_on(bench.config.port) == Ok(vec![]));
    }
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
fn the_command_line_shows_the_apps_version() {
    let manifest = std::fs::read_to_string(APP_MANIFEST).unwrap();
    let version = manifest.lines().find_map(|line| line.strip_prefix("version = ")).unwrap().trim_matches('"');
    let output = Command::new(env!("CARGO_BIN_EXE_localbar")).arg("--version").output().unwrap();
    assert_eq!(text(&output.stdout), format!("localbar {version}\n"));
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
