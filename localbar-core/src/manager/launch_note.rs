use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::port_lock::HeldPorts;
use crate::driver::ServerDriver;
use crate::host::ProcessHost;

const NOTE_EXTENSION: &str = "json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchNote {
    pub instance_id: Uuid,
    pub port: u16,
    pub pid: u32,
    pub process_start_time: u64,
    pub boot_id: String,
    pub launched_at: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotedProcess {
    Live { pid: u32 },
    Exited,
    BeforeReboot,
}

impl LaunchNote {
    pub fn check(&self, host: &dyn ProcessHost, driver: &dyn ServerDriver) -> Result<NotedProcess, String> {
        if host.boot_id()? != self.boot_id {
            return Ok(NotedProcess::BeforeReboot);
        }
        if host.start_time(self.pid) == Ok(self.process_start_time) {
            return Ok(NotedProcess::Live { pid: self.pid });
        }
        if host.alive(self.pid) {
            return Ok(NotedProcess::Exited);
        }
        let recognised = |pid: &u32| host.args(*pid).is_some_and(|args| driver.recognises_process(&args));
        let server = host.group_members(self.pid)?.into_iter().find(recognised);
        Ok(server.map_or(NotedProcess::Exited, |pid| NotedProcess::Live { pid }))
    }
}

pub struct LaunchNotes {
    folder: PathBuf,
}

impl LaunchNotes {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn read(&self, id: Uuid) -> Option<LaunchNote> {
        parse(&std::fs::read(self.path(id)).ok()?, id)
    }

    pub fn write_new(&self, note: &LaunchNote, held: &HeldPorts) -> Result<(), String> {
        require(held, note.port)?;
        let text = serde_json::to_vec(note).map_err(|e| e.to_string())?;
        create(&self.folder, &self.path(note.instance_id), &text)
            .map_err(|e| format!("couldn't write the launch note: {e}"))
    }

    pub fn delete(&self, id: Uuid, held: &HeldPorts) -> Result<(), String> {
        let text = match std::fs::read(self.path(id)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            text => text.unwrap_or_default(),
        };
        if let Some(note) = parse(&text, id) {
            require(held, note.port)?;
        }
        match std::fs::remove_file(self.path(id)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("couldn't delete the launch note: {e}")),
            _ => Ok(()),
        }
    }

    fn path(&self, id: Uuid) -> PathBuf {
        self.folder.join(id.to_string()).with_extension(NOTE_EXTENSION)
    }
}

fn parse(text: &[u8], id: Uuid) -> Option<LaunchNote> {
    serde_json::from_slice(text).ok().filter(|note: &LaunchNote| note.instance_id == id)
}

fn require(held: &HeldPorts, port: u16) -> Result<(), String> {
    if held.cover(port) {
        return Ok(());
    }
    Err(format!("the launch note names port {port}, which another LocalBar process may be using; try again"))
}

fn create(folder: &Path, path: &Path, text: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(text)?;
    temp.persist_noclobber(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_not_written_unless_its_own_port_is_locked() {
        let folder = tempfile::tempdir().unwrap();
        let notes = LaunchNotes::new(folder.path().join("notes"));
        let note = LaunchNote {
            instance_id: Uuid::new_v4(),
            port: 8080,
            pid: 1000,
            process_start_time: 1,
            boot_id: "boot-0".into(),
            launched_at: SystemTime::now(),
        };
        let hold = |port| HeldPorts::wait_for(&folder.path().join("locks"), vec![port]).unwrap();
        assert!(notes.write_new(&note, &hold(9000)).is_err());
        assert_eq!(notes.read(note.instance_id), None);
        notes.write_new(&note, &hold(8080)).unwrap();
        assert_eq!(notes.read(note.instance_id), Some(note));
    }

    #[cfg(unix)]
    #[test]
    fn deleting_when_there_was_no_note_to_read_removes_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let notes = LaunchNotes::new(folder.path().to_path_buf());
        let id = Uuid::new_v4();
        std::os::unix::fs::symlink("nowhere", notes.path(id)).unwrap();
        let held = HeldPorts::wait_for(&folder.path().join("locks"), vec![]).unwrap();
        assert_eq!(notes.delete(id, &held), Ok(()));
        assert!(notes.path(id).is_symlink());
    }
}
