use super::launch_notes::{in_background, FINISH_WAIT, LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS, OTHER_PORT};
use super::*;

const REMOVED: &str = "\"Work\" has been removed from LocalBar, so nothing was done";
const CHANGED: &str = "\"Work\" or another instance on its port was just changed in LocalBar, so nothing was done. Try again.";

struct SavedElsewhere {
    bench: Bench,
    work: ServerInstanceConfig,
    folder: tempfile::TempDir,
}

fn saved_on_disk() -> SavedElsewhere {
    let folder = tempfile::tempdir().unwrap();
    let work = instance("Work", ServerType::MlxLm, PORT);
    let file = FilePersistence::new(folder.path().join(STATE_FILE_NAME));
    SavedElsewhere { bench: bench_with(Box::new(file), std::slice::from_ref(&work)), work, folder }
}

impl SavedElsewhere {
    fn save(&self, configs: &[ServerInstanceConfig]) {
        FilePersistence::new(self.folder.path().join(STATE_FILE_NAME)).save_instances(configs).unwrap();
    }

    fn changes(&self) -> Vec<(Vec<ServerInstanceConfig>, &'static str)> {
        let changed = |change: fn(&mut ServerInstanceConfig)| {
            let mut config = self.work.clone();
            change(&mut config);
            vec![config]
        };
        vec![
            (vec![], REMOVED),
            (changed(|c| c.host = "localhost".into()), CHANGED),
            (changed(|c| c.port = OTHER_PORT), CHANGED),
            (changed(|c| c.server_type = ServerType::Ollama), CHANGED),
            (vec![self.work.clone(), instance("New", ServerType::MlxLm, PORT)], CHANGED),
        ]
    }
}

#[test]
fn a_start_launches_nothing_if_the_saved_instances_on_its_port_changed_since_they_were_read() {
    let s = saved_on_disk();
    for (configs, expected) in s.changes() {
        s.save(&configs);
        assert_eq!(s.bench.manager.start(s.work.id), Err(expected.into()));
        assert!(s.bench.host.spawned().is_empty() && !s.bench.note_file(s.work.id).exists());
        assert_eq!(s.bench.phase(s.work.id), InstancePhase::Stopped);
    }
    s.save(&[s.work.clone(), instance("Elsewhere", ServerType::MlxLm, OTHER_PORT)]);
    s.bench.launch(s.work.id);
}

#[test]
fn a_start_that_waited_for_the_port_looks_at_the_saved_instances_after_the_wait() {
    let s = saved_on_disk();
    let held = s.bench.hold_port(PORT);
    let (manager, id) = (s.bench.manager.clone(), s.work.id);
    let started = in_background(move || manager.start(id));
    assert!(started.recv_timeout(LONG_ENOUGH_TO_FINISH_IF_NOTHING_BLOCKS).is_err());
    s.save(&[]);
    drop(held);
    assert_eq!(started.recv_timeout(FINISH_WAIT), Ok(Err(REMOVED.into())));
    assert!(s.bench.host.spawned().is_empty());
}

#[test]
fn a_start_launches_nothing_if_the_saved_instances_cannot_be_read() {
    let s = saved_on_disk();
    std::fs::write(s.folder.path().join(STATE_FILE_NAME), "not json").unwrap();
    assert!(s.bench.manager.start(s.work.id).unwrap_err().contains("state.json corrupt"));
    assert!(s.bench.host.spawned().is_empty());
}

#[test]
fn a_stop_leaves_a_server_without_a_note_alone_if_the_saved_instances_on_its_port_changed() {
    let s = saved_on_disk();
    let server = s.bench.server_started_by_hand(PORT);
    for (configs, expected) in s.changes() {
        s.save(&configs);
        assert_eq!(s.bench.manager.stop(s.work.id), Err(expected.into()));
        assert!(s.bench.signalled_nothing() && s.bench.host.alive(server));
    }
}

#[test]
fn a_stop_still_ends_the_server_its_own_note_names_after_the_instance_was_removed() {
    let s = saved_on_disk();
    let pid = s.bench.launch(s.work.id);
    s.save(&[]);
    assert_eq!(s.bench.manager.stop(s.work.id), Ok(StopOutcome::Stopped));
    assert_eq!(s.bench.host.stopped_groups(), vec![pid]);
}

#[test]
fn a_stop_works_while_the_saved_instances_cannot_be_read() {
    let s = saved_on_disk();
    s.bench.server_started_by_hand(PORT);
    std::fs::write(s.folder.path().join(STATE_FILE_NAME), "not json").unwrap();
    assert_eq!(s.bench.manager.stop(s.work.id), Ok(StopOutcome::Stopped));
}
