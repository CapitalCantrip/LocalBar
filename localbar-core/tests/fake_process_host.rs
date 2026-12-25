use std::time::Duration;

use localbar_core::host::ProcessHost;
use localbar_core::testing::FakeProcessHost;

#[test]
fn a_group_outlives_its_leader_until_the_group_is_stopped() {
    let host = FakeProcessHost::default();
    let launcher = host.add_process("uvx");
    let server = host.add_child(launcher, "mlx_lm.server");
    host.exit(launcher);
    assert_eq!(host.process_group(server), Ok(launcher));
    assert_eq!(host.group_members(launcher), Ok(vec![server]));

    host.stop_group(launcher, Duration::ZERO).unwrap();
    assert!(!host.alive(server));
    assert_eq!((host.stopped_groups(), host.stopped()), (vec![launcher], vec![]));
}

#[test]
fn a_reused_pid_has_a_different_start_time() {
    let host = FakeProcessHost::default();
    let pid = host.add_process("mlx_lm.server");
    let started = host.start_time(pid).unwrap();
    host.exit(pid);
    assert!(host.start_time(pid).is_err());
    host.reuse_pid(pid, "vim");
    assert!(host.alive(pid));
    assert_ne!(host.start_time(pid), Ok(started));
}

#[test]
fn after_a_reboot_only_the_boot_identifier_tells_a_matching_process_apart() {
    let host = FakeProcessHost::default();
    let before = host.add_process("mlx_lm.server");
    let (started, boot) = (host.start_time(before), host.boot_id());
    host.reboot();
    assert!(!host.alive(before));
    assert_eq!(host.add_process("vim"), before);
    assert_eq!(host.start_time(before), started);
    assert_ne!(host.boot_id(), boot);
}
