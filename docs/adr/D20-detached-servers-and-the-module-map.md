# ADR D20 — Servers run detached and LocalBar re-finds them; the module map

**Status:** Accepted
**Date:** 2026-12-21
**Deciders:** Jay

Supersedes D3. Supersedes the parts of D12 that leave sequencing and process I/O in the Tauri layer.

---

## Context

LocalBar is becoming a local inference supervisor that people and agents can both drive, and the menu bar is one of its faces (#115). A command line (`localbar start`, `stop`, `status`, `logs`) has to start a server that is still there when the command exits, and the app has to see a server the command started.

D3 made servers children of the LocalBar process, held as `Child` handles in the Tauri layer's `AppState`. That cannot serve a command line: its process exits straight after `start`. It also keeps two stop paths, one for a `Child` and one for an adopted PID, which #106 asks to collapse.

Adoption (D6, and D12's recognition revision) already solves half the problem. LocalBar can find a listener on a port, ask the driver whether that process is its own, and manage it without having spawned it.

## Decision

### Servers always run detached

LocalBar starts every server in its own process group, with stdin closed and output going to the instance's log file, and keeps no handle to it. The server outlives the process that started it, whether that is the app, the command line or a crash.

### LocalBar re-finds servers; it does not remember them

A running server is found from its port: the listener on the instance's port, accepted only if `ServerDriver::recognises_process` says the command line is that server type's own. No PID file is written. A stale PID cannot mislead, because nothing stores one.

### One stop path

Stopping finds the process the same way, then runs one graceful stop: SIGTERM, a grace period, SIGKILL. It makes no difference whether this LocalBar process started the server. External instances are still never signalled (D14 item 4).

### Pure decisions stay in core, and sequencing moves there

The decision functions of D12 (`lifecycle`, `quit`, `effective_params`) stay in `localbar-core` as pure functions. What D12 left in `localbar-tauri/src/lib.rs`, the ordering of locks, spawns, polls and events, moves into an `InstanceManager` in core (#106). The Tauri layer forwards commands to it and relays its events.

## The module map

```text
localbar-core/src/
├── host/              ProcessHost port: spawn_detached, alive, listener_on, args, stop
│                      OS adapter (lsof, ps, kill) and a fake adapter for tests
├── manager/           InstanceManager: owns the registry, the host and the driver factory;
│                      start, stop, snapshot; emits events; no Tauri, no async runtime
├── lifecycle.rs       pure phase decisions (D12), called by the manager
├── quit.rs            pure quit and restore decisions (D3 addenda), called by the manager
├── effective_params.rs  the one precedence rule (D19)
└── drivers/           one Driver per server type, stateless (GLOSSARY)

localbar-cli/          new crate: parses arguments, builds a manager, prints results
localbar-tauri/        commands forward to the manager; relays events; tray and windows only
```

| Module | Owns | Must not depend on |
|---|---|---|
| `host` | every OS process call: spawn, probe, signal | Instance, Driver, Tauri |
| `manager` | the order of operations, one lock, the event stream | Tauri, `localbar-cli` |
| `localbar-cli`, `localbar-tauri` | their own faces | each other |

`host` carries none of LocalBar's domain types. That is the line along which it could become a shared crate (#105), but it is built as a module of core first: the crate waits for a second user.

`host`'s tests use the fake adapter, plus a few against the OS adapter (spawn `sleep`, stop it, check it is gone). Every `cfg(unix)` split lives inside the OS adapter.

## Consequences

- **D3 is superseded.** Quitting LocalBar no longer ends its servers by itself. Whether quit stops them is a policy the manager applies, which T6 settles. Until then the D3 addenda hold: quit stops only servers LocalBar started, never External ones, and `keep_servers_running_on_quit` switches it off.
- **"LocalBar started it" needs a record.** Without a `Child` handle, an instance is not known to be LocalBar's own after a restart. T5 and T6 decide where that is recorded.
- **Logs come with detaching.** A detached server has no parent to read its output, so each instance writes its own log file (T2).
- **The command line and the app share servers, not a process.** Each runs its own manager over the same instances. Both read and write `state.json`; how they avoid overwriting each other is settled in S1a.
- **A crash no longer takes servers down.** A LocalBar crash mid-generation no longer kills it, and the next launch finds the server and adopts it.
- **`AppState` stops holding processes** (#106), and `kill_by_pid` and `graceful_kill` become one function.

## Alternatives considered

**Keep children of the app and add a daemon for the command line.** One process would own the servers, and the command line would talk to it. Rejected: it adds a second always-on process and a protocol to a tool for one person, and a crash of the daemon still takes every server with it.

**Detach and write PID files.** Faster than probing a port, but a PID file goes stale after a reboot or a crash and then names an unrelated process. Rejected: recognising the process on the port is already built and cannot go stale.

**Let each server type choose whether it detaches.** Rejected: two lifecycles to test and to explain, for no user benefit.
