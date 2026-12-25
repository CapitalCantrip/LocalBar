use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::executable::{
    self, CommandResolver, ExecutableNotFound, ResolvedCommand, ShellFlavor, TargetOs,
    INTERACTIVE_LOGIN_SHELL_ARGS, LOGIN_SHELL_ARGS, PATH_ENV_VAR, SHELL_ENV_VAR,
};

pub const SHELL_READ_TIMEOUT: Duration = Duration::from_secs(4);
const SHELL_POLL_INTERVAL: Duration = Duration::from_millis(25);
const HOME_ENV_VAR: &str = "HOME";
#[cfg(unix)]
const ANY_EXECUTE_PERMISSION_BITS: u32 = 0o111;

static SHELL_PATH: OnceLock<Option<Vec<String>>> = OnceLock::new();

pub fn start_shell_path_read() {
    std::thread::spawn(|| {
        let _ = SHELL_PATH.set(read_login_shell_path());
    });
}

fn read_login_shell_path() -> Option<Vec<String>> {
    let shell = executable::login_shell(std::env::var(SHELL_ENV_VAR).ok().as_deref(), TargetOs::current());
    let flavor = executable::shell_flavor(&shell);
    run_shell_for_path(&shell, &INTERACTIVE_LOGIN_SHELL_ARGS, flavor, SHELL_READ_TIMEOUT)
        .or_else(|| run_shell_for_path(&shell, &LOGIN_SHELL_ARGS, flavor, SHELL_READ_TIMEOUT))
}

pub fn run_shell_for_path(shell: &str, args: &[&str], flavor: ShellFlavor, timeout: Duration) -> Option<Vec<String>> {
    let mut child = Command::new(shell)
        .args(args)
        .arg(executable::path_print_script(flavor))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + timeout;
    let exited = wait_until(&mut child, deadline);
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let buf = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()?;
    executable::parse_marked_path(&String::from_utf8_lossy(&buf), flavor)
}

fn wait_until(child: &mut std::process::Child, deadline: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(SHELL_POLL_INTERVAL),
            _ => return false,
        }
    }
}

pub fn search_path() -> Vec<String> {
    let shell = SHELL_PATH.get().and_then(|p| p.as_deref());
    let process = std::env::var(PATH_ENV_VAR).map(|p| executable::split_path(&p)).unwrap_or_default();
    let home = std::env::var(HOME_ENV_VAR).ok();
    let fallbacks = executable::fallback_dirs(home.as_deref(), TargetOs::current());
    executable::merge_search_path(shell, &process, &fallbacks)
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & ANY_EXECUTE_PERMISSION_BITS != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn resolve_command(configured: &str) -> Result<ResolvedCommand, ExecutableNotFound> {
    let search = search_path();
    let program = executable::resolve_executable(configured, &search, is_executable_file)?;
    Ok(ResolvedCommand { program, path_env: executable::join_path(&search) })
}

pub fn resolver() -> CommandResolver {
    Arc::new(resolve_command)
}
