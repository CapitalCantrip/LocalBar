#![cfg(unix)]

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use localbar_core::host::{OsProcessHost, ProcessHost, SpawnError, SpawnSpec};

const GRACE: Duration = Duration::from_secs(5);
const SHORT_GRACE: Duration = Duration::from_millis(200);
const OUTPUT_WAIT: Duration = Duration::from_secs(20);
const EXIT_WAIT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

struct Spawned {
    pid: u32,
    spec: SpawnSpec,
}

impl Spawned {
    fn new(script: &str, dir: &std::path::Path) -> Self {
        let spec = shell(script, dir);
        Self { pid: OsProcessHost.spawn_detached(&spec).unwrap(), spec }
    }

    fn reported_pid(&self, label: &str) -> u32 {
        let log = wait_for_log(&self.spec, &format!("{label} ready"));
        let line = log.lines().find(|l| l.ends_with(&format!("{label} ready"))).expect("the process never got ready");
        line.split_whitespace().next().unwrap().parse().unwrap()
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = OsProcessHost.stop_group(self.pid, Duration::ZERO);
    }
}

struct Foreign(Child);

impl Drop for Foreign {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn eventually(condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + EXIT_WAIT;
    while !condition() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    true
}

fn ps_field(pid: u32, field: &str) -> String {
    let output = Command::new("ps").args(["-o", &format!("{field}="), "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn shell(script: &str, dir: &std::path::Path) -> SpawnSpec {
    SpawnSpec {
        program: "/bin/sh".into(),
        arguments: vec!["-c".into(), script.into()],
        environment: vec![("GREETING".into(), "hello".into())],
        working_directory: None,
        log_file: dir.join("logs").join("server.log"),
    }
}

fn wait_for_log(spec: &SpawnSpec, text: &str) -> String {
    let deadline = Instant::now() + OUTPUT_WAIT;
    loop {
        let log = std::fs::read_to_string(&spec.log_file).unwrap_or_default();
        if log.contains(text) || Instant::now() > deadline {
            return log;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[test]
fn a_spawned_process_leads_its_own_session_and_stops_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let pid = OsProcessHost.spawn_detached(&shell("exec sleep 30", dir.path())).unwrap();
    // SAFETY: getsid(2) only reads the session id of the given pid.
    let session = unsafe { libc::getsid(pid as libc::pid_t) };
    assert!(OsProcessHost.alive(pid));
    assert_eq!(OsProcessHost.stop(pid, GRACE), Ok(()));
    assert_eq!(session, pid as libc::pid_t);
    assert!(!OsProcessHost.alive(pid));
}

#[test]
fn output_and_errors_go_to_the_log_file_which_starts_afresh_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let first = shell("echo old run", dir.path());
    OsProcessHost.spawn_detached(&first).unwrap();
    assert!(wait_for_log(&first, "old run").contains("old run"));
    let second = shell("echo $GREETING; echo problem >&2", dir.path());
    OsProcessHost.spawn_detached(&second).unwrap();
    assert_eq!(wait_for_log(&second, "problem"), "hello\nproblem\n");
}

#[test]
fn a_process_that_ignores_the_polite_signal_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let spec = shell("trap '' TERM; echo ready; while :; do sleep 0.1; done", dir.path());
    let pid = OsProcessHost.spawn_detached(&spec).unwrap();
    wait_for_log(&spec, "ready");
    assert_eq!(OsProcessHost.stop(pid, SHORT_GRACE), Ok(()));
    assert!(!OsProcessHost.alive(pid));
}

#[test]
fn a_missing_executable_is_reported_as_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let spec = SpawnSpec { program: "/nope/server".into(), ..shell("", dir.path()) };
    assert!(matches!(OsProcessHost.spawn_detached(&spec), Err(SpawnError::NotFound(_))));
}

#[test]
fn the_listener_on_a_port_is_found_with_its_arguments() {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let pids = OsProcessHost.listeners_on(socket.local_addr().unwrap().port());
    assert_eq!(pids, Ok(vec![std::process::id()]));
    assert!(OsProcessHost.args(std::process::id()).unwrap().unwrap().contains("os_process_host"));
}

#[test]
fn process_zero_and_init_are_never_signalled() {
    assert!(OsProcessHost.stop(0, SHORT_GRACE).is_err());
    assert!(OsProcessHost.stop(1, SHORT_GRACE).is_err());
}

#[test]
fn a_log_file_that_is_a_link_is_refused_and_its_target_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let spec = shell("echo overwritten", dir.path());
    let target = dir.path().join("state.json");
    std::fs::write(&target, "precious").unwrap();
    std::fs::create_dir_all(spec.log_file.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &spec.log_file).unwrap();
    assert!(matches!(OsProcessHost.spawn_detached(&spec), Err(SpawnError::Failed(_))));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "precious");
}

#[test]
fn a_spawned_process_that_exits_is_reaped_and_no_longer_alive() {
    let dir = tempfile::tempdir().unwrap();
    let server = Spawned::new("exit 0", dir.path());
    assert!(eventually(|| !OsProcessHost.alive(server.pid)));
    assert_eq!(ps_field(server.pid, "stat"), "");
}

#[test]
fn an_exited_process_another_process_has_not_reaped_is_not_alive() {
    let script = "sleep 0.1 & echo $!; exec sleep 60";
    let mut parent = Foreign(Command::new("/bin/sh").args(["-c", script]).stdout(Stdio::piped()).spawn().unwrap());
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(parent.0.stdout.take().unwrap()), &mut line).unwrap();
    let pid: u32 = line.trim().parse().unwrap();
    assert!(eventually(|| ps_field(pid, "stat").starts_with('Z')));
    assert!(!OsProcessHost.alive(pid));
    assert!(OsProcessHost.start_time(pid).is_err());
    assert!(OsProcessHost.process_group(pid).is_err());
}

#[test]
fn a_running_process_owned_by_someone_else_is_alive() {
    let root_owned = Command::new("ps").args(["-axo", "pid=,user="]).output().unwrap();
    let listing = String::from_utf8(root_owned.stdout).unwrap();
    let daemon = listing
        .lines()
        .filter_map(|l| l.trim().split_once(' '))
        .filter(|(_, user)| user.trim() == "root")
        .filter_map(|(pid, _)| pid.parse::<u32>().ok())
        .find(|pid| *pid > 1);
    let Some(daemon) = daemon else { return };
    assert!(OsProcessHost.alive(daemon), "{daemon}");
}

#[test]
fn a_process_and_its_child_share_the_group_named_after_the_leader() {
    let dir = tempfile::tempdir().unwrap();
    let server = Spawned::new("sleep 60 & echo $! child ready; wait", dir.path());
    let child = server.reported_pid("child");
    assert_eq!(OsProcessHost.process_group(server.pid), Ok(server.pid));
    assert_eq!(OsProcessHost.process_group(child), Ok(server.pid));
    let mut members = OsProcessHost.group_members(server.pid).unwrap();
    members.sort_unstable();
    let mut expected = vec![server.pid, child];
    expected.sort_unstable();
    assert_eq!(members, expected);
}

#[test]
fn a_group_whose_leader_exited_still_lists_the_child_and_not_the_leader() {
    let dir = tempfile::tempdir().unwrap();
    let server = Spawned::new("sleep 60 & echo $! child ready", dir.path());
    let child = server.reported_pid("child");
    assert!(eventually(|| OsProcessHost.group_members(server.pid) == Ok(vec![child])));
    assert!(eventually(|| !OsProcessHost.alive(server.pid)));
}

#[test]
fn a_start_time_never_changes_and_a_later_process_has_a_later_one() {
    let dir = tempfile::tempdir().unwrap();
    let first = Spawned::new("echo $$ first ready; exec sleep 60", dir.path());
    let started = OsProcessHost.start_time(first.pid).unwrap();
    first.reported_pid("first");
    std::thread::sleep(Duration::from_millis(50));
    let second = Spawned::new("exec sleep 60", &dir.path().join("second"));
    assert_eq!(OsProcessHost.start_time(first.pid), Ok(started));
    assert!(OsProcessHost.start_time(second.pid).unwrap() > started);
}

#[test]
fn a_process_that_does_not_exist_has_no_start_time_or_group() {
    let dir = tempfile::tempdir().unwrap();
    let gone = Spawned::new("exit 0", dir.path());
    assert!(eventually(|| !OsProcessHost.alive(gone.pid)));
    assert!(OsProcessHost.start_time(gone.pid).is_err());
    assert!(OsProcessHost.process_group(gone.pid).is_err());
    assert_eq!(OsProcessHost.group_members(gone.pid), Ok(Vec::new()));
}

#[test]
fn the_boot_identifier_is_the_systems_own_and_not_a_clock_time() {
    let id = OsProcessHost.boot_id().unwrap();
    assert!(uuid::Uuid::parse_str(&id).is_ok(), "{id}");
    assert_eq!(OsProcessHost.boot_id(), Ok(id));
}

#[test]
fn stopping_a_group_also_ends_the_child_the_server_spawned() {
    let dir = tempfile::tempdir().unwrap();
    let server = Spawned::new("sleep 60 & echo $! child ready; wait", dir.path());
    let child = server.reported_pid("child");
    assert_eq!(OsProcessHost.stop_group(server.pid, GRACE), Ok(()));
    assert!(!OsProcessHost.alive(server.pid));
    assert!(!OsProcessHost.alive(child));
}

#[test]
fn a_child_that_ignores_the_polite_signal_is_killed_though_its_leader_exits_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let child_script = "trap \"\" TERM; echo $$ child ready; while :; do sleep 0.1; done";
    let script = format!("trap 'echo $$ leader ready; exit 0' TERM; /bin/sh -c '{child_script}' & while :; do sleep 0.1; done");
    let server = Spawned::new(&script, dir.path());
    let child = server.reported_pid("child");
    assert_eq!(OsProcessHost.stop_group(server.pid, Duration::from_secs(1)), Ok(()));
    assert_eq!(server.reported_pid("leader"), server.pid);
    assert!(!OsProcessHost.alive(child));
    assert_eq!(OsProcessHost.group_members(server.pid), Ok(Vec::new()));
}

#[test]
fn stopping_a_group_that_is_already_gone_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let server = Spawned::new("exit 0", dir.path());
    assert!(eventually(|| OsProcessHost.group_members(server.pid) == Ok(Vec::new())));
    assert_eq!(OsProcessHost.stop_group(server.pid, GRACE), Ok(()));
}
