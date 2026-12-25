use std::io::ErrorKind;
use std::path::Path;

use super::ProcessState;

const BOOT_ID_FILE: &str = "sys/kernel/random/boot_id";
const EXITED_STATES: [&str; 3] = ["Z", "X", "x"];
const STATE_FIELD: usize = 0;
const GROUP_FIELD: usize = 2;
const START_TIME_FIELD: usize = 19;

struct Stat {
    exited: bool,
    group: libc::pid_t,
    start_time: u64,
}

pub fn state(proc_folder: &Path, pid: libc::pid_t) -> ProcessState {
    match std::fs::read(stat_file(proc_folder, pid)) {
        Ok(text) => parse_stat(&text).map_or(ProcessState::Hidden, |stat| stat.state()),
        Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => ProcessState::Gone,
        Err(_) => ProcessState::Hidden,
    }
}

pub fn processes_in_group(proc_folder: &Path, group: libc::pid_t) -> Result<Vec<libc::pid_t>, String> {
    let failed = |e: std::io::Error| format!("couldn't list process group {group}: {e}");
    let mut members = Vec::new();
    for entry in std::fs::read_dir(proc_folder).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse().ok()) else { continue };
        if group_of(proc_folder, pid) == Some(group) {
            members.push(pid);
        }
    }
    Ok(members)
}

pub fn boot_id(proc_folder: &Path) -> Result<String, String> {
    std::fs::read_to_string(proc_folder.join(BOOT_ID_FILE))
        .map(|id| id.trim().to_string())
        .map_err(|e| format!("couldn't read the boot identifier: {e}"))
}

fn stat_file(proc_folder: &Path, pid: libc::pid_t) -> std::path::PathBuf {
    proc_folder.join(pid.to_string()).join("stat")
}

fn group_of(proc_folder: &Path, pid: libc::pid_t) -> Option<libc::pid_t> {
    parse_stat(&std::fs::read(stat_file(proc_folder, pid)).ok()?).map(|stat| stat.group)
}

fn parse_stat(text: &[u8]) -> Option<Stat> {
    let text = String::from_utf8_lossy(text);
    let (_, after_name) = text.rsplit_once(')')?;
    let fields: Vec<&str> = after_name.split_whitespace().collect();
    Some(Stat {
        exited: EXITED_STATES.contains(fields.get(STATE_FIELD)?),
        group: fields.get(GROUP_FIELD)?.parse().ok()?,
        start_time: fields.get(START_TIME_FIELD)?.parse().ok()?,
    })
}

impl Stat {
    fn state(&self) -> ProcessState {
        if self.exited {
            return ProcessState::Gone;
        }
        ProcessState::Running { start_time: self.start_time }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AFTER_GROUP: &str = "4242 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 1 0";

    fn proc_with(processes: &[(&str, &str, &str, &str)]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for (pid, name, state, group) in processes {
            std::fs::create_dir(folder.path().join(pid)).unwrap();
            let stat = format!("{pid} ({name}) {state} 1 {group} {AFTER_GROUP} 98765 1000 200 0\n");
            std::fs::write(folder.path().join(pid).join("stat"), stat).unwrap();
        }
        folder
    }

    #[test]
    fn a_start_time_is_read_past_a_name_with_spaces_and_brackets() {
        let folder = proc_with(&[("42", "my (odd) server) S 9 9", "S", "42")]);
        assert_eq!(state(folder.path(), 42), ProcessState::Running { start_time: 98765 });
    }

    #[test]
    fn an_exited_or_missing_process_is_gone_and_an_unreadable_one_is_hidden() {
        let folder = proc_with(&[("42", "server", "Z", "42"), ("43", "server", "S", "43")]);
        std::fs::write(folder.path().join("43").join("stat"), "nonsense").unwrap();
        assert_eq!(state(folder.path(), 42), ProcessState::Gone);
        assert_eq!(state(folder.path(), 43), ProcessState::Hidden);
        assert_eq!(state(folder.path(), 44), ProcessState::Gone);
    }

    #[test]
    fn a_group_lists_its_own_processes_and_skips_everything_else_in_the_folder() {
        let folder = proc_with(&[("42", "a", "S", "42"), ("43", "b", "S", "42"), ("44", "c", "S", "44")]);
        std::fs::create_dir(folder.path().join("sys")).unwrap();
        std::fs::create_dir(folder.path().join("45")).unwrap();
        let mut members = processes_in_group(folder.path(), 42).unwrap();
        members.sort_unstable();
        assert_eq!(members, vec![42, 43]);
        assert!(processes_in_group(&folder.path().join("missing"), 42).is_err());
    }

    #[test]
    fn the_boot_identifier_is_read_without_its_newline() {
        let folder = tempfile::tempdir().unwrap();
        assert!(boot_id(folder.path()).is_err());
        std::fs::create_dir_all(folder.path().join(BOOT_ID_FILE).parent().unwrap()).unwrap();
        std::fs::write(folder.path().join(BOOT_ID_FILE), "3f0c-boot\n").unwrap();
        assert_eq!(boot_id(folder.path()), Ok("3f0c-boot".to_string()));
    }
}
