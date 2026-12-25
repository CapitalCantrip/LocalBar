use std::time::Duration;

use super::{ProcessHost, SpawnError, SpawnSpec};
use crate::net;

#[derive(Debug, Default)]
pub struct OsProcessHost;

impl ProcessHost for OsProcessHost {
    fn spawn_detached(&self, spec: &SpawnSpec) -> Result<u32, SpawnError> {
        platform::spawn_detached(spec)
    }

    fn alive(&self, pid: u32) -> bool {
        platform::alive(pid)
    }

    fn args(&self, pid: u32) -> Option<String> {
        platform::args(pid)
    }

    fn listener_on(&self, port: u16) -> Option<u32> {
        platform::listener_on(port)
    }

    fn port_is_open(&self, host: &str, port: u16) -> bool {
        net::port_is_open(host, port)
    }

    fn stop(&self, pid: u32, grace: Duration) -> Result<(), String> {
        platform::stop(pid, grace)
    }
}

#[cfg(unix)]
mod platform {
    use std::fs::File;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{SpawnError, SpawnSpec};
    use crate::executable::PATH_ENV_VAR;
    use crate::host::exec_path;

    const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(50);
    const KILL_WAIT: Duration = Duration::from_secs(2);
    const LONGEST_GRACE: Duration = Duration::from_secs(60);
    const INIT_PID: libc::pid_t = 1;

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
        // SAFETY: the closure runs in the forked child before exec and calls only setsid(2), which is async-signal-safe.
        unsafe {
            command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
        command.spawn().map(|child| child.id()).map_err(|e| SpawnError::Failed(format!("spawn failed: {e}")))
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

    pub fn alive(pid: u32) -> bool {
        let Some(pid) = signalable(pid) else { return false };
        reap_if_exited(pid);
        // SAFETY: kill(2) with signal 0 only probes for the pid's existence and permission; it sends no signal.
        let found = unsafe { libc::kill(pid, 0) } == 0;
        found || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    fn reap_if_exited(pid: libc::pid_t) {
        // SAFETY: a null status pointer is allowed, and WNOHANG makes waitpid(2) return at once; it only affects our own children.
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    }

    fn command_output(program: &str, args: &[&str]) -> Option<String> {
        let output = Command::new(program).args(args).output().ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    pub fn args(pid: u32) -> Option<String> {
        command_output("ps", &["-ww", "-o", "args=", "-p", &pid.to_string()])
    }

    pub fn listener_on(port: u16) -> Option<u32> {
        command_output("lsof", &["-nP", "-t", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])?
            .lines()
            .next()?
            .trim()
            .parse()
            .ok()
    }

    pub fn stop(pid: u32, grace: Duration) -> Result<(), String> {
        let Some(target) = signalable(pid) else { return Err(format!("{pid} is not a process LocalBar can stop")) };
        send(target, libc::SIGTERM);
        if exits_within(pid, grace.min(LONGEST_GRACE)) {
            return Ok(());
        }
        send(target, libc::SIGKILL);
        if exits_within(pid, KILL_WAIT) {
            return Ok(());
        }
        Err(format!("process {pid} survived SIGKILL"))
    }

    fn send(pid: libc::pid_t, signal: libc::c_int) {
        // SAFETY: kill(2) is safe to call with any pid; signalable() has excluded process groups and init.
        unsafe { libc::kill(pid, signal) };
    }

    fn exits_within(pid: u32, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while alive(pid) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(EXIT_POLL_INTERVAL);
        }
        true
    }
}

#[cfg(not(unix))]
mod platform {
    use std::time::Duration;

    use super::{SpawnError, SpawnSpec};

    const UNSUPPORTED: &str = "managing server processes is not supported on this platform";

    pub fn spawn_detached(_spec: &SpawnSpec) -> Result<u32, SpawnError> {
        Err(SpawnError::Failed(UNSUPPORTED.to_string()))
    }

    pub fn alive(_pid: u32) -> bool {
        false
    }

    pub fn args(_pid: u32) -> Option<String> {
        None
    }

    pub fn listener_on(_port: u16) -> Option<u32> {
        None
    }

    pub fn stop(_pid: u32, _grace: Duration) -> Result<(), String> {
        Err(UNSUPPORTED.to_string())
    }
}
