#![cfg(unix)]

use std::path::Path;
use std::time::{Duration, Instant};

use localbar_core::executable::{self, ShellFlavor, TargetOs, INTERACTIVE_LOGIN_SHELL_ARGS, LOGIN_SHELL_ARGS};
use localbar_core::host::exec_path::{is_executable_file, resolve_command, run_shell_for_path, SHELL_READ_TIMEOUT};
use localbar_core::host::{OsProcessHost, ProcessHost};

const HOME_ENV_VAR: &str = "HOME";
const SLOW_MACHINE_TIMEOUT: Duration = Duration::from_secs(20);

fn write_fake_shell(body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("localbar-fake-shell-{}", uuid::Uuid::new_v4()));
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn a_real_login_shell_reports_its_path_through_the_markers() {
    let dirs = run_shell_for_path("/bin/sh", &LOGIN_SHELL_ARGS, ShellFlavor::Posix, SHELL_READ_TIMEOUT).unwrap();
    assert!(dirs.iter().any(|d| d == "/bin" || d == "/usr/bin"), "{dirs:?}");
}

#[test]
fn a_shell_that_hangs_is_killed_at_the_timeout() {
    let shell = write_fake_shell("exec sleep 30");
    let started = Instant::now();
    let result = run_shell_for_path(shell.to_str().unwrap(), &LOGIN_SHELL_ARGS, ShellFlavor::Posix, Duration::from_millis(300));
    std::fs::remove_file(&shell).ok();
    assert_eq!(result, None);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_shell_runs_in_its_own_session_so_it_cannot_take_over_the_terminal() {
    let shell = write_fake_shell("PATH=/usr/bin:/bin; PATH=/group/$(ps -o pgid= -p $$ | tr -d ' '); for script; do :; done; eval \"$script\"");
    let result = run_shell_for_path(shell.to_str().unwrap(), &LOGIN_SHELL_ARGS, ShellFlavor::Posix, SLOW_MACHINE_TIMEOUT);
    std::fs::remove_file(&shell).ok();
    // SAFETY: getpgrp(2) takes no arguments and cannot fail.
    let own_group = unsafe { libc::getpgrp() };
    let reported = result.unwrap().remove(0);
    assert!(reported.len() > "/group/".len(), "{reported}");
    assert_ne!(reported, format!("/group/{own_group}"));
}

#[test]
fn a_shell_killed_at_the_timeout_takes_its_helpers_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let pid_file = folder.path().join("helper");
    let shell = write_fake_shell(&format!("sleep 60 & echo $! > '{}'; wait", pid_file.display()));
    let result = run_shell_for_path(shell.to_str().unwrap(), &LOGIN_SHELL_ARGS, ShellFlavor::Posix, SHELL_READ_TIMEOUT);
    std::fs::remove_file(&shell).ok();
    let helper = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert_eq!(result, None);
    assert!(!OsProcessHost.alive(helper));
}

#[test]
fn a_shell_that_fails_yields_no_path() {
    let shell = write_fake_shell("exit 1");
    let result = run_shell_for_path(shell.to_str().unwrap(), &INTERACTIVE_LOGIN_SHELL_ARGS, ShellFlavor::Posix, SHELL_READ_TIMEOUT);
    std::fs::remove_file(&shell).ok();
    assert_eq!(result, None);
}

#[test]
fn a_bare_command_resolves_to_an_absolute_path_on_the_search_path() {
    let resolved = resolve_command("sh").unwrap();
    assert!(resolved.program.is_absolute());
    assert!(resolved.path_env.contains("/bin"));
}

#[test]
fn a_missing_command_is_reported_with_the_folders_searched() {
    let err = resolve_command("localbar-definitely-missing-tool").unwrap_err();
    let home = std::env::var(HOME_ENV_VAR).ok();
    for dir in executable::fallback_dirs(home.as_deref(), TargetOs::current()) {
        assert!(err.searched.contains(&dir), "{dir} missing from {:?}", err.searched);
    }
}

#[test]
fn a_directory_is_not_treated_as_an_executable() {
    assert!(!is_executable_file(Path::new("/bin")));
    assert!(is_executable_file(Path::new("/bin/sh")));
}
