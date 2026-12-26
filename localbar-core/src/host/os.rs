#[cfg(all(unix, any(test, not(target_os = "macos"))))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::time::Duration;

use super::{ProcessHost, SpawnError, SpawnSpec};
use crate::net;

pub use platform::is_executable_file;
pub(super) use platform::{
    end_session, end_temporary_session_when_interrupted, forget_temporary_session, spawn_temporary_session,
};

#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessState {
    Running { start_time: u64 },
    Gone,
    Hidden,
}

#[derive(Debug, Default)]
pub struct OsProcessHost;

impl ProcessHost for OsProcessHost {
    fn spawn_detached(&self, spec: &SpawnSpec) -> Result<u32, SpawnError> {
        platform::spawn_detached(spec)
    }

    fn alive(&self, pid: u32) -> bool {
        platform::alive(pid)
    }

    fn args(&self, pid: u32) -> Result<Option<String>, String> {
        platform::args(pid)
    }

    fn listeners_on(&self, port: u16) -> Result<Vec<u32>, String> {
        platform::listeners_on(port)
    }

    fn port_is_open(&self, host: &str, port: u16) -> bool {
        net::port_is_open(host, port)
    }

    fn stop(&self, pid: u32, grace: Duration) -> Result<(), String> {
        platform::stop(pid, grace)
    }

    fn stop_group(&self, group: u32, grace: Duration) -> Result<(), String> {
        platform::stop_group(group, grace)
    }

    fn process_group(&self, pid: u32) -> Result<u32, String> {
        platform::process_group(pid)
    }

    fn start_time(&self, pid: u32) -> Result<u64, String> {
        platform::start_time(pid)
    }

    fn group_members(&self, group: u32) -> Result<Vec<u32>, String> {
        platform::group_members(group)
    }

    fn boot_id(&self) -> Result<String, String> {
        platform::boot_id()
    }
}

#[cfg(unix)]
mod platform {
    use std::fs::File;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::time::{Duration, Instant};

    #[cfg(target_os = "macos")]
    use super::macos as kernel;
    use super::{ProcessState, SpawnError, SpawnSpec};
    use crate::executable::{self, PATH_ENV_VAR};
    use crate::host::exec_path;

    const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(50);
    const KILL_WAIT: Duration = Duration::from_secs(2);
    const LONGEST_GRACE: Duration = Duration::from_secs(60);
    const INIT_PID: libc::pid_t = 1;
    const NO_SESSION: libc::pid_t = 0;
    const INTERRUPTIONS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
    const ANY_EXECUTE_PERMISSION_BITS: u32 = 0o111;
    const SYSTEM_TOOL_FOLDERS: [&str; 4] = ["/usr/sbin", "/usr/bin", "/sbin", "/bin"];

    static TEMPORARY_SESSION: AtomicI32 = AtomicI32::new(NO_SESSION);

    #[cfg(not(target_os = "macos"))]
    mod kernel {
        use std::path::Path;

        use super::super::{linux, ProcessState};

        const PROC_FOLDER: &str = "/proc";

        pub fn state(pid: libc::pid_t) -> ProcessState {
            linux::state(Path::new(PROC_FOLDER), pid)
        }

        pub fn processes_in_group(group: libc::pid_t) -> Result<Vec<libc::pid_t>, String> {
            linux::processes_in_group(Path::new(PROC_FOLDER), group)
        }

        pub fn boot_id() -> Result<String, String> {
            linux::boot_id(Path::new(PROC_FOLDER))
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Scope {
        Process,
        Group,
    }

    #[derive(Debug, Clone, Copy)]
    struct Target {
        scope: Scope,
        id: libc::pid_t,
        leader: ProcessState,
    }

    pub fn spawn_detached(spec: &SpawnSpec) -> Result<u32, SpawnError> {
        let resolved = exec_path::resolve_command(&spec.program).map_err(SpawnError::NotFound)?;
        let (stdout, stderr) = open_log(spec).map_err(|e| {
            SpawnError::Failed(format!("couldn't open the log file {}: {e}", spec.log_file.display()))
        })?;
        let mut command = Command::new(&resolved.program);
        command
            .args(&spec.arguments)
            .env(PATH_ENV_VAR, &resolved.path_env)
            .envs(spec.environment.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        if let Some(dir) = &spec.working_directory {
            command.current_dir(dir);
        }
        start_new_session(&mut command);
        command.spawn().map(|child| child.id()).map_err(|e| SpawnError::Failed(format!("spawn failed: {e}")))
    }

    fn start_new_session(command: &mut Command) {
        // SAFETY: the closure runs in the forked child before exec and calls only setsid(2), which is async-signal-safe.
        unsafe {
            command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }

    pub fn end_session(leader: &mut Child) {
        let _ = stop_group(leader.id(), Duration::ZERO);
        let _ = leader.wait();
    }

    pub fn spawn_temporary_session(command: &mut Command) -> std::io::Result<Child> {
        start_new_session(command);
        let leader = command.spawn()?;
        TEMPORARY_SESSION.store(signalable(leader.id()).unwrap_or(NO_SESSION), Ordering::SeqCst);
        Ok(leader)
    }

    pub fn forget_temporary_session() {
        TEMPORARY_SESSION.store(NO_SESSION, Ordering::SeqCst);
    }

    pub fn end_temporary_session_when_interrupted() {
        let handler = end_temporary_session_and_die as extern "C" fn(libc::c_int);
        for signal in INTERRUPTIONS {
            // SAFETY: the handler makes only async-signal-safe calls, and a signal that was ignored is ignored again.
            unsafe {
                if libc::signal(signal, handler as libc::sighandler_t) == libc::SIG_IGN {
                    libc::signal(signal, libc::SIG_IGN);
                }
            }
        }
    }

    extern "C" fn end_temporary_session_and_die(signal: libc::c_int) {
        let session = TEMPORARY_SESSION.load(Ordering::SeqCst);
        // SAFETY: kill(2), signal(2) and raise(3) are async-signal-safe, and signalable() has excluded init and "everything".
        unsafe {
            if session != NO_SESSION {
                libc::kill(-session, libc::SIGKILL);
            }
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }

    pub fn is_executable_file(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & ANY_EXECUTE_PERMISSION_BITS != 0)
    }

    fn open_log(spec: &SpawnSpec) -> std::io::Result<(File, File)> {
        if let Some(folder) = spec.log_file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let log = File::options()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&spec.log_file)?;
        let copy = log.try_clone()?;
        Ok((log, copy))
    }

    fn signalable(pid: u32) -> Option<libc::pid_t> {
        libc::pid_t::try_from(pid).ok().filter(|pid| *pid > INIT_PID)
    }

    fn signalable_group(group: u32, own_group: libc::pid_t) -> Option<libc::pid_t> {
        signalable(group).filter(|group| *group != own_group)
    }

    fn own_group() -> libc::pid_t {
        // SAFETY: getpgrp(2) takes no arguments and cannot fail.
        unsafe { libc::getpgrp() }
    }

    pub fn alive(pid: u32) -> bool {
        signalable(pid).is_some_and(is_running)
    }

    fn is_running(pid: libc::pid_t) -> bool {
        reap_if_exited(pid);
        kernel::state(pid) != ProcessState::Gone
    }

    fn reap_if_exited(pid: libc::pid_t) {
        // SAFETY: a null status pointer is allowed, and WNOHANG makes waitpid(2) return at once; it only affects our own children.
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    }

    pub fn process_group(pid: u32) -> Result<u32, String> {
        let target = signalable(pid).filter(|pid| is_running(*pid)).ok_or_else(|| not_running(pid))?;
        // SAFETY: getpgid(2) only reads the group id of the given pid.
        let group = unsafe { libc::getpgid(target) };
        u32::try_from(group).map_err(|_| not_running(pid))
    }

    pub fn start_time(pid: u32) -> Result<u64, String> {
        match signalable(pid).map(kernel::state) {
            Some(ProcessState::Running { start_time }) => Ok(start_time),
            Some(ProcessState::Hidden) => Err(format!("LocalBar isn't allowed to inspect process {pid}")),
            Some(ProcessState::Gone) | None => Err(not_running(pid)),
        }
    }

    fn not_running(pid: u32) -> String {
        format!("process {pid} isn't running")
    }

    pub fn group_members(group: u32) -> Result<Vec<u32>, String> {
        let group = signalable(group).ok_or_else(|| format!("{group} is not a process group LocalBar can inspect"))?;
        let running = kernel::processes_in_group(group)?.into_iter().filter(|pid| is_running(*pid));
        Ok(running.filter_map(|pid| u32::try_from(pid).ok()).collect())
    }

    pub fn boot_id() -> Result<String, String> {
        kernel::boot_id()
    }

    fn tool_folders(path: Option<&str>) -> Vec<String> {
        let system = SYSTEM_TOOL_FOLDERS.map(str::to_string);
        executable::merge_search_path(None, &executable::split_path(path.unwrap_or_default()), &system)
    }

    fn tool_output(folders: &[String], tool: &str, args: &[&str]) -> Result<Option<String>, String> {
        let program = executable::resolve_executable(tool, folders, is_executable_file).map_err(|e| e.message())?;
        let output =
            Command::new(program).args(args).output().map_err(|e| format!("couldn't run `{tool}`: {e}"))?;
        let [found, complaint] =
            [&output.stdout, &output.stderr].map(|bytes| String::from_utf8_lossy(bytes).trim().to_string());
        if !found.is_empty() {
            return Ok(Some(found));
        }
        if complaint.is_empty() && output.status.code().is_some() {
            return Ok(None);
        }
        Err(format!("`{tool}` failed ({}): {complaint}", output.status))
    }

    fn system_tool_output(tool: &str, args: &[&str]) -> Result<Option<String>, String> {
        tool_output(&tool_folders(std::env::var(PATH_ENV_VAR).ok().as_deref()), tool, args)
    }

    pub fn args(pid: u32) -> Result<Option<String>, String> {
        system_tool_output("ps", &["-ww", "-o", "args=", "-p", &pid.to_string()])
    }

    pub fn listeners_on(port: u16) -> Result<Vec<u32>, String> {
        let found = system_tool_output("lsof", &["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])?;
        Ok(found.unwrap_or_default().lines().filter_map(|line| line.trim().parse().ok()).collect())
    }

    pub fn stop(pid: u32, grace: Duration) -> Result<(), String> {
        let target = signalable(pid).ok_or_else(|| format!("{pid} is not a process LocalBar can stop"))?;
        end(Target::found(Scope::Process, target), grace, kernel::state)
    }

    pub fn stop_group(group: u32, grace: Duration) -> Result<(), String> {
        let target = signalable_group(group, own_group())
            .ok_or_else(|| format!("{group} is not a process group LocalBar can stop"))?;
        end(Target::found(Scope::Group, target), grace, kernel::state)
    }

    fn end(target: Target, grace: Duration, look: impl Fn(libc::pid_t) -> ProcessState) -> Result<(), String> {
        if target.is_gone(&look)? {
            return Ok(());
        }
        target.send(libc::SIGTERM);
        if target.goes_within(grace.min(LONGEST_GRACE), &look)? {
            return Ok(());
        }
        target.send(libc::SIGKILL);
        if target.goes_within(KILL_WAIT, &look)? {
            return Ok(());
        }
        Err(format!("{target} survived SIGKILL"))
    }

    impl Target {
        fn found(scope: Scope, id: libc::pid_t) -> Self {
            Self { scope, id, leader: kernel::state(id) }
        }

        fn send(self, signal: libc::c_int) {
            let id = match self.scope {
                Scope::Process => self.id,
                Scope::Group => -self.id,
            };
            // SAFETY: kill(2) touches no memory; signalable() and signalable_group() have excluded init, our own group and "everything".
            unsafe { libc::kill(id, signal) };
        }

        fn is_gone(self, look: impl Fn(libc::pid_t) -> ProcessState) -> Result<bool, String> {
            if self.id_was_reused(look(self.id)) {
                return Ok(true);
            }
            match self.scope {
                Scope::Process => Ok(!is_running(self.id)),
                Scope::Group => group_members(self.id.unsigned_abs()).map(|members| members.is_empty()),
            }
        }

        fn id_was_reused(self, now: ProcessState) -> bool {
            let someone_runs = matches!(now, ProcessState::Running { .. });
            someone_runs && self.leader != ProcessState::Hidden && self.leader != now
        }

        fn goes_within(self, limit: Duration, look: impl Fn(libc::pid_t) -> ProcessState) -> Result<bool, String> {
            let deadline = Instant::now() + limit;
            while !self.is_gone(&look)? {
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                std::thread::sleep(EXIT_POLL_INTERVAL);
            }
            Ok(true)
        }
    }

    impl std::fmt::Display for Target {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self.scope {
                Scope::Process => write!(f, "process {}", self.id),
                Scope::Group => write!(f, "process group {}", self.id),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::cell::Cell;
        use std::io::Read;

        use super::*;

        const OWN_GROUP: libc::pid_t = 500;
        const READY: &[u8; 6] = b"ready\n";
        const TIME_FOR_A_SIGNAL_TO_LAND: Duration = Duration::from_millis(500);

        #[test]
        fn a_group_that_would_reach_beyond_one_server_is_never_signalled() {
            let everything_once_negated = 1;
            let callers_group_once_negated = 0;
            let negative_as_a_pid = u32::MAX;
            let lowest_pid_as_unsigned = 1 << 31;
            for group in [everything_once_negated, callers_group_once_negated, 500, negative_as_a_pid, lowest_pid_as_unsigned] {
                assert_eq!(signalable_group(group, OWN_GROUP), None, "{group}");
            }
            assert_eq!(signalable_group(501, OWN_GROUP), Some(501));
        }

        #[test]
        fn a_pid_that_now_belongs_to_a_later_process_is_not_the_one_being_stopped() {
            let [earlier, later] = [1, 2].map(|start_time| ProcessState::Running { start_time });
            let reused = |leader, now| Target { scope: Scope::Group, id: 500, leader }.id_was_reused(now);
            assert!(reused(earlier, later));
            assert!(reused(ProcessState::Gone, later));
            assert!(!reused(earlier, earlier));
            assert!(!reused(earlier, ProcessState::Gone));
            assert!(!reused(ProcessState::Hidden, ProcessState::Hidden));
        }

        fn folder_with(tool: &str, script: &str) -> tempfile::TempDir {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join(tool);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            folder
        }

        #[test]
        fn a_system_tool_is_looked_for_in_the_system_folders_whatever_the_path_is() {
            assert_eq!(tool_folders(Some("/usr/bin:/custom")), ["/usr/bin", "/custom", "/usr/sbin", "/sbin", "/bin"]);
            assert_eq!(tool_folders(None), SYSTEM_TOOL_FOLDERS);
        }

        #[test]
        fn a_tool_that_finds_nothing_differs_from_one_that_is_missing_or_fails() {
            let run = |script: &str, wanted: &str| {
                let folder = folder_with("lookup", script);
                tool_output(&[folder.path().display().to_string()], wanted, &[])
            };
            assert_eq!(run("echo 42", "lookup"), Ok(Some("42".into())));
            assert_eq!(run("exit 1", "lookup"), Ok(None));
            assert!(run("exit 1", "missing").unwrap_err().contains("Couldn't find `missing`"));
            assert!(run("echo not allowed >&2; exit 1", "lookup").unwrap_err().contains("not allowed"));
            assert!(run("kill -9 $$", "lookup").unwrap_err().contains("`lookup` failed"));
        }

        fn survives(newcomer: &mut Child) -> bool {
            std::thread::sleep(TIME_FOR_A_SIGNAL_TO_LAND);
            let still_running = newcomer.try_wait().unwrap().is_none();
            newcomer.kill().unwrap();
            newcomer.wait().unwrap();
            still_running
        }

        #[test]
        fn a_process_that_took_over_the_pid_before_the_stop_is_not_asked_to_end() {
            let mut newcomer = Command::new("sleep").arg("60").spawn().unwrap();
            let id = libc::pid_t::try_from(newcomer.id()).unwrap();
            let earlier = Target { scope: Scope::Process, id, leader: ProcessState::Running { start_time: 0 } };
            let stopped = end(earlier, Duration::ZERO, kernel::state);
            assert_eq!((stopped, survives(&mut newcomer)), (Ok(()), true));
        }

        #[test]
        fn a_process_that_took_over_the_pid_after_the_stop_was_asked_for_is_not_killed() {
            let mut newcomer = Command::new("sh")
                .args(["-c", "trap '' TERM; echo ready; exec sleep 60"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut ready = [0u8; READY.len()];
            newcomer.stdout.as_mut().unwrap().read_exact(&mut ready).unwrap();
            let id = libc::pid_t::try_from(newcomer.id()).unwrap();
            let target = Target { scope: Scope::Process, id, leader: ProcessState::Running { start_time: 1 } };
            let looks = Cell::new(0);
            let taken_over_after_the_first_look = |_| {
                looks.set(looks.get() + 1);
                ProcessState::Running { start_time: looks.get() }
            };
            let stopped = end(target, Duration::ZERO, taken_over_after_the_first_look);
            assert_eq!(&ready, READY);
            assert_eq!((stopped, survives(&mut newcomer)), (Ok(()), true));
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use std::path::Path;
    use std::process::{Child, Command};
    use std::time::Duration;

    use super::{SpawnError, SpawnSpec};

    const UNSUPPORTED: &str = "managing server processes is not supported on this platform";

    pub fn spawn_detached(_spec: &SpawnSpec) -> Result<u32, SpawnError> {
        Err(SpawnError::Failed(UNSUPPORTED.to_string()))
    }

    pub fn alive(_pid: u32) -> bool {
        false
    }

    pub fn args(_pid: u32) -> Result<Option<String>, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn listeners_on(_port: u16) -> Result<Vec<u32>, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn stop(_pid: u32, _grace: Duration) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn stop_group(_group: u32, _grace: Duration) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn process_group(_pid: u32) -> Result<u32, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn start_time(_pid: u32) -> Result<u64, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn group_members(_group: u32) -> Result<Vec<u32>, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn boot_id() -> Result<String, String> {
        Err(UNSUPPORTED.to_string())
    }

    pub fn end_session(leader: &mut Child) {
        let _ = leader.kill();
        let _ = leader.wait();
    }

    pub fn spawn_temporary_session(command: &mut Command) -> std::io::Result<Child> {
        command.spawn()
    }

    pub fn forget_temporary_session() {}

    pub fn end_temporary_session_when_interrupted() {}

    pub fn is_executable_file(path: &Path) -> bool {
        path.is_file()
    }
}
