# ADR D20 — Servers run detached and LocalBar re-finds them; the module map

**Status:** Accepted; amended by its [2026-12-25 addendum](#addendum-2026-12-25-sharing-servers-between-the-command-line-and-the-app), which persists a launch note per started server
**Date:** 2026-12-21
**Deciders:** Jay
**Supersedes:** D3, except its addenda (the quit ones hold until T6, the restore ones stand), and the parts of D12 that leave sequencing and process I/O in the Tauri layer and allow blocking network probes inside `lifecycle.rs`.

The step labels (S1a, T2, T5, T6 and so on) are the ones in the plan of attack, #115.

---

## Context

LocalBar is becoming a local inference supervisor that people and agents can both drive, and the menu bar is one of its faces (#115). A command line (`localbar start`, `stop`, `status`, `logs`) has to start a server that is still there when the command exits, and the app has to see a server the command started.

D3 made servers children of the LocalBar process, held as `Child` handles in the Tauri layer's `AppState` (its #61 addendum and D12 spell that out). That cannot serve a command line: its process exits straight after `start`. It also keeps three stop paths (`do_stop`, `stop_without_kill`, `stop_adopted_by_pid`) and two kill implementations, which #106 asks to collapse.

Adoption (D6, and D12's recognition revision) already solves half the problem. LocalBar can find a listener on a port, ask the driver whether that process is its own, and manage it without having spawned it.

## Decision

### Servers always run detached

LocalBar starts every server in its own session, with stdin closed and output going to the instance's log file, never to a pipe (D14 item 5's reason, a broken pipe, still holds). The server outlives the process that started it, whether that is the app or the command line, and survives that process crashing.

### LocalBar re-finds servers

A running server is found from its port: the listener on the instance's port, accepted only if `ServerDriver::recognises_process` says the command line is that server type's own. No PID is persisted, so there is no stored PID to go stale. Recognition checks the server type, not which instance a server belongs to, and a port can be taken by another process at any time, so recognition is re-checked every time a server is signalled, not remembered from an earlier start.

Two things the port cannot show are covered by a record of what this process spawned. It is kept in memory in the `InstanceRegistry`, replacing its existing adopted-PID map, and is gone when the process exits:

- **A server that is still loading.** Before it binds its port, nothing listens, yet the process is alive. The record (the PID, which is also the process group id) serves the start poll, and Stop and quit while Starting or SwitchingModel, since a restart switch has the same gap. After a restart the record is gone and a server still loading is not seen until it listens.
- **A server's children.** The record lets Stop signal the whole process group for a server this process spawned, which cleans up helpers such as `ollama runner`. For a server found only by its port, Stop signals that one process.

The host reaps the children it spawned, so an exited server is not left as a zombie that still answers `kill(pid, 0)`. The record entry is removed once the process has been reaped and its group is empty, so a PID the system has reused is never signalled from the record. The group counts because a launcher such as `uvx` can exit before the server it started.

### One stop path

Stopping finds the process, from the record if there is one and otherwise from the port, then runs one graceful stop: SIGTERM, a grace period, SIGKILL, and then checks that the port is free. If it is not, the instance goes to `Error(StopFailed)`, as D6's #75 addendum and D14 item 4 already say. It makes no difference whether this LocalBar process started the server. Stop on an External instance never signals anything (D6's #75 addendum, and `recognises_process` is false for them).

### An instance's port is its identity

Because the port is how a server is found (the lookup matches the port, whatever the host):

- Two instances cannot be active on one port. An instance is active in any phase but Stopped. Starting one whose port an active instance holds is a port conflict, as it is today when the port is open.
- Configured duplicates stay valid while they are not active. Adopt as External and the shared 11434 default rely on that, and existing configuration is not migrated. External instances are exempt, since Stop on one never signals anything.
- Stop finds a server by its port only for an instance whose own phase is active. Stopping or removing an instance that is Stopped signals nothing, so it can never take down another instance's server on the same port.
- Stop signals a server it found only by its port if LocalBar knows the instance's host to be this machine: `localhost`, a loopback address, or `0.0.0.0` or `::`. For any other host it signals nothing and says why, because the server found here may not be the instance's. That includes this Mac's own network address and host names, which LocalBar can't yet tell apart from another machine's (#169). A server with the instance's own live launch note is stopped whatever its host.
- Host and port cannot change while an instance is in any phase but Stopped. The manager rejects the edit.
- Removing an instance that is not Stopped runs the one stop path first. If LocalBar can't stop the server (the instance is External, the process is not recognised, its host is not known to be this machine, or the stop failed), or leaves it alone because an External instance shares it ([addendum](#a-server-an-external-instance-also-uses)), the instance is still removed and the server is left alone. That removal is never silent: unless another instance shows the same server (next point), its result says the server is still running, names the instance and the port, and says LocalBar no longer manages it, so the user must stop it where they started it. Refusing would leave the user with an instance they can never remove (#144).
- After that stop, removal looks at the server again. It reports one only if the instance's own server is running or that can't be ruled out, so a server that has gone is not reported because its launch note couldn't be deleted. If another instance on the same machine and port shows the same server, the result is a separate one (`ServerLeftToOthers`): it names those instances and says the server may be theirs, or, if LocalBar tried to stop it and failed, says so and why. It replaces the message above, because LocalBar still shows that server under another instance (#144).

S1a builds these rules into the manager, and S1b removes the Tauri paths that skip them.

### Decisions stay in core, and sequencing moves there

The decision functions (`lifecycle`, `quit`, `effective_params`) stay in `localbar-core`. What D12 left in `localbar-tauri/src/lib.rs`, the ordering of locks, spawns, polls and events, moves into an `InstanceManager` in core (#106). The probes the decisions need (`health_check`, `port_is_open`) are run by the manager outside the registry lock and passed in as data, which replaces D12's invariant that blocking network I/O is permitted in `lifecycle.rs`. The Tauri layer forwards commands to the manager and relays its events.

## The module map

```text
localbar-core/src/
├── host/              ProcessHost port: spawn_detached(SpawnSpec), alive, listeners_on, args, stop
│                      OS adapter (lsof, ps, kill, the login-shell PATH of D16); its fake is in testing.rs
├── manager/           InstanceManager: owns the registry, the host and the driver factory;
│                      start, stop, snapshot; emits events; no Tauri
├── lifecycle.rs       phase decisions (D12), called by the manager
├── quit.rs            quit and restore decisions (D3 addenda), called by the manager
├── effective_params.rs  the one precedence rule (D19)
└── drivers/           one Driver per server type, stateless (GLOSSARY)

localbar-cli/          new crate: parses arguments, builds a manager, prints results
localbar-tauri/        commands forward to the manager; relays events; tray and windows only
```

| Module | Owns | Must not depend on |
|---|---|---|
| `host` | every spawn, probe, signal or reap of a server process, and resolving its executable | Instance, Driver, `LaunchPlan`, Tauri |
| `manager` | the order of operations, the registry lock, the polls, the event stream | Tauri, `localbar-cli` |
| `localbar-cli`, `localbar-tauri` | their own faces | each other |

`spawn_detached` takes a plain `SpawnSpec` (program, arguments, environment, working directory, log file), which the manager builds from the driver's `LaunchPlan`. `exec_path` (D16) moves from `localbar-tauri` into the host's OS adapter, so the command line resolves executables the same way the app does.

`host` carries none of LocalBar's domain types. That is the line along which it could become a shared crate (#105), but it is built as a module of core first: the crate waits for a second user.

`host` is a real seam where D12 rejected a `ProcessSpawner` as a hypothetical one: it has an OS adapter and a fake, and a second caller in the command line. Its tests use the fake, plus a few against the OS adapter (spawn `sleep`, stop it, check it is gone). Every `cfg(unix)` split lives inside the OS adapter. How the start and adopted polls run, and on what clock, is settled in S1a.

## Consequences

- **D3 is superseded, except its addenda.** Quitting LocalBar no longer ends its servers by itself. Whether quit stops them is a policy the manager applies, which T6 settles. Until then D3's quit addendum (#61) holds: quit stops only servers LocalBar started, never External ones, and `keep_servers_running_on_quit` switches it off. The restore addenda (#82, #15) are not about process ownership and stand.
- **"LocalBar started it" needs a record that survives a restart.** The in-memory record above does not. T5 and T6 decide what, if anything, is persisted. A PID alone is never trusted without recognition.
- **Logs come with detaching.** A detached server has no parent to read its output, so each instance writes its own log file (T2). D14 item 5 (all three streams to `/dev/null`) is amended by this.
- **The command line and the app share servers, not a process.** Each runs its own manager over the same instances, so the registry lock covers one process only. Three things are open and settled in S1a: how both avoid overwriting `state.json`; how a running app notices a server the command line started; and how two starts of one instance avoid both spawning. The last also arises without the command line: a `start` returns once the server is spawned, so a second `start`, or an app relaunched with a kept server still loading, finds the port closed and spawns again. `start --wait` (T3) is part of the answer, and the guard against a second spawn is the rest.
- **A crash no longer takes servers down.** A LocalBar crash mid-generation no longer kills the server. Until T5's reconcile lands, a server left running after a crash shows as Stopped at the next launch; T5 makes the next launch find and adopt it.
- **`AppState` stops holding processes** (#106), and `kill_by_pid` and `graceful_kill` become one function.
- **GLOSSARY** no longer says a full driver "owns the process".

## Alternatives considered

**Keep children of the app and add a daemon for the command line.** One process would own the servers, and the command line would talk to it. Rejected: it adds a second always-on process and a protocol to a tool for one person, and a crash of the daemon still takes every server with it.

**Detach and write PID files.** Faster than probing a port, but a PID file goes stale after a reboot or a crash and then names an unrelated process. Rejected: recognising the process on the port is already built, and D20 re-checks it at every use.

**Let each server type choose whether it detaches.** Rejected: two lifecycles to test and to explain, for no user benefit.

## Addendum (2026-12-25): sharing servers between the command line and the app

This settles the three questions *Consequences* left open for S1a, and how the polls run. The spec for S1a is the issue linked from #115.

### `state.json`: the command line only reads it

- `localbar-cli` offers `start`, `stop` and `status`, and never writes `state.json`. Its manager gets a `Persistence` that refuses writes, because some start paths save today (startup metrics, a corrected model). With one writer, neither face can undo the other's change. Editing instances from the command line needs its own decision first.
- Every save writes a temporary file in the same folder and renames it over `state.json`, so a crash mid-save leaves the old file or the new one, never half of one. The app deletes temporary files older than an hour when it starts; the command line leaves them.
- A command reads `state.json` once, then may wait for the login shell or a port lock. So start looks at the saved instances again once it holds the lock. If its instance is gone, or the host, port or type of any instance on that port differs from what it read, it launches nothing and says so. Stop does the same before it signals a server found only by its port; a server with a live launch note is still stopped, since the note proves whose it is. Moving and removing an instance are the app's alone, the one writer, so they don't look again.
- **Known gap.** The command line cannot clear `was_running_when_quit`. A server the app has marked for restore, and that is then stopped from the command line, may start again when the app next opens. T5 settles that.

### Launch notes: one start, one server

- Starting a server writes a **launch note**: instance id, port, PID (also the process group id), the process's start time as a number, never as `ps` text, which changes with language and time zone, the system's boot identifier, and the clock time of the launch. The process's start time only identifies the process (its unit differs between systems), so another LocalBar process judges the startup timeout by the launch time. Notes are files in LocalBar's data folder, apart from `state.json`, and both faces write them, by temporary file and rename.
- A note is live while the noted PID is alive with the noted start time, or, if a launcher has exited, while a process the driver recognises is still in its group. An exited process nobody has reaped yet does not count as alive. `recognises_process` is not required of the noted process itself: it can reject a server's real command line (#146), and PID with start time already identifies the process.
- The note is kept until the server is stopped, not only while it loads. Without it, two instances on one port could not be told apart, and LocalBar could not stop a server it had started itself.
- Only start and stop write or delete notes, and only while holding the port lock. Refresh just reads them, so it cannot delete a note another process has just written. A note whose process is gone means the server exited by itself: it shows as an error until the next start or stop clears it. A note from before the last reboot is ignored.
- A listener belongs to the noted instance when it is in the noted process group, not only when the PIDs match, because launchers such as `uvx` serve from a child process. Stop signals the whole group for any server with a live note, whichever LocalBar process started it, and has succeeded when the group is gone. An open port is not the test there: it is closed while a server loads, and may belong to someone else.
- Start and stop hold an exclusive `flock` on a file for the instance's port, shared by all LocalBar processes. Start holds it from the check until the note is written; stop holds it until the server is gone. It is per port because two instances can share one. The operating system releases it if the holder crashes, the server does not inherit it, and lock files are never deleted.
- A note is covered by the lock of the port written in it, which can differ from the instance's port after an edit. So start and stop lock both ports, lowest number first so that two of them cannot deadlock, and look again once they hold them, because the note may have changed while they waited. A server with a live note is checked and stopped by the note's port.
- Start deletes a dead note before it launches, and a new note never replaces an existing file. Two starts that read different ports for one instance hold different locks; the second then fails to write its note and stops the server it launched.
- If the note cannot be written, the start stops the new server and fails.
- Starting an instance that is already starting or running succeeds and says so. This holds past the startup timeout: a server with a live note is never started a second time.
- **Known limits.** If LocalBar is killed between starting a server and writing its note, the server is found only once it listens. A server that moves itself out of its process group is treated as one LocalBar did not start.
- An External instance has no launch note of its own. If its id has one, because `state.json` was edited by hand, LocalBar ignores the note and leaves the file where it is, so the server it names is never signalled.

### Noticing servers started or stopped elsewhere

- The manager has one `refresh`, which works out what each instance's server is doing from its note and its port. It replaces the start poll and the adopted poll. The model switch poll stays until T4.
- Refresh leaves an instance alone while this manager is stopping it or switching its model. Errors that come from the note and the port are worked out again at every refresh, so they clear when another LocalBar process stops or restarts the server. Errors from an action in this process stay: `StopFailed` until the user acts, as D6's #75 addendum says, and a failed launch or switch, or a server without a note that is no longer reachable, until the user acts or the server is seen healthy. Another process writing or deleting the instance's note counts as the user acting. What refresh saw is discarded if this manager started or stopped the instance meanwhile, and it looks again if the note changed, so a new server is never judged by the one before it.
- The manager starts no timers or threads. It says how long to wait before the next refresh, and the caller waits. The clock is injected, so tests do not sleep. Refresh also reaps servers this process started.
- The wait is 500 ms while an instance is Starting (today's start poll), 5 seconds while a LocalBar window is visible, and 60 seconds otherwise, which keeps the menu bar icon at most about a minute behind. The app also refreshes when the tray popover opens, when the Settings window gains focus, and before Start, Stop, Quit, removing an instance or changing its host or port. The command line refreshes once per command.
- A live note without a healthy server shows as Starting, then as `Error(HealthCheckFailed)` once the startup timeout has passed since the noted start. The server is left alive, unlike in D5, because a large model may still be loading. Stop works in both, and the instance becomes Running if the server answers later.
- A server that answers its health check but whose process is not recognised still shows as Running, and Stop explains that LocalBar cannot stop it, as today (D12's #60 addendum, D6's #75 addendum).

### What this overrides

- D20 above: "No PID is persisted"; that T5 and T6 decide what is persisted; that a loading server is unseen after a restart; that a server left running shows as Stopped until T5 (S1b's refresh finds it); and the free-port check after stopping, for servers with a live note.
- The rejected PID-file alternative, in part. Its objection was a stale PID naming an unrelated process, which the start time rules out.
- D5's shutdown when the startup timeout passes.
- D20's rule that host and port change only while Stopped: they may also change in an error with no server left alive, since changing the port is how a port conflict is fixed.
- D20's rule that an instance is active in any phase but Stopped: in an error with no server left alive it does not hold its port, so a crashed server never blocks another instance on that port.
- The in-memory record stays, for one purpose more than reaping: it says which servers this app session started, which quit needs.

### A shared port with no launch note

- A server without a note, recognised or healthy, is matched to an instance only if exactly one non-External instance of its server type uses the port. If several do, none is marked, and Start and Stop on each of them signal nothing and report:

  > **Port 11434 is taken**
  > An Ollama server is already running on this port, but "Work" and "Personal" both use it, so LocalBar can't tell which one it belongs to. Stop that server where you started it, or give each instance its own port.

- If a launch note shows which instance holds the port, the conflict names that instance instead.

### A server an External instance also uses

Decided by the builder on 2026-12-26, in the final review of #138.

- An External instance on the port doesn't change whose server it is: a server without a live launch note still belongs to the one non-External instance of its type. But the user may be running that server themselves, so stopping it through that instance needs their confirmation.
- When Stop would signal a server it found by its port, and an External instance has the same port on the same machine, it signals nothing and returns a question naming those External instances. They count whether or not they show the server at that moment, since a busy server can miss a health check. A server with the instance's own live launch note is stopped without asking.
- A confirmed stop runs the one stop path again, with every check. The confirmation covers only the server (PID and start time) and the External instances the question showed. If another server has the port, or there is an External instance the user wasn't shown, Stop asks again. If no question would be needed any more but the server is a different one, including one launched for this instance since, it stops nothing and says so.
- Removing an instance never asks and never signals such a server. The result is `ServerLeftToOthers`, naming the External instances.
- `localbar stop` asks when its input and its error output, where the question appears, are both a terminal, and only `y` or `yes` stops the server. Otherwise it stops nothing, fails and points to `--yes`, which answers the question in advance. The port lock is not held while it waits for the answer.

### Quit, to be built in T6

- Quit stops only servers this app session started. Servers from the command line or an earlier session keep running. This is today's rule (D3's #61 addendum) and stays the default.
- `keep_servers_running_on_quit` stays as it is: one switch for the whole app. When it is on, quit stops nothing and asks nothing.
- When it is off and quit would leave other non-External servers alive, including ones still loading, it asks first, names them, and offers **Stop them too** or **Leave running**, with "Remember my choice". A notification was rejected: it needs permission and arrives too late to change the outcome.
- The remembered answer is a setting shown under that switch, **Servers started elsewhere**: ask (default), leave running, or stop. That is where a remembered answer is undone. It has no effect while the switch is on, so the two cannot contradict each other. One three-way setting replacing the switch was considered and turned down: it says the same thing with a migration.
- When the app is already exiting and cannot ask, a remembered "stop" still applies; otherwise those servers are left running.
- External instances are never stopped by quit.

### Module map

No module is added. Launch notes and the port lock live inside `manager`. `ProcessHost` also reports a process's group and start time, a group's members, and the system's boot identifier (not a clock time). The data folder is resolved by one function in core, so the command line and the app open the same one.
