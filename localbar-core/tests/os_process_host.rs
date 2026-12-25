#![cfg(unix)]

use std::time::{Duration, Instant};

use localbar_core::host::{OsProcessHost, ProcessHost, SpawnError, SpawnSpec};

const GRACE: Duration = Duration::from_secs(5);
const SHORT_GRACE: Duration = Duration::from_millis(200);
const OUTPUT_WAIT: Duration = Duration::from_secs(5);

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
        std::thread::sleep(Duration::from_millis(20));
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
    let pid = OsProcessHost.listener_on(socket.local_addr().unwrap().port());
    assert_eq!(pid, Some(std::process::id()));
    assert!(OsProcessHost.args(std::process::id()).unwrap().contains("os_process_host"));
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
