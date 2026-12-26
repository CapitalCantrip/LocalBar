# LocalBar

A menu bar app for managing local LLM inference servers — start, stop, switch models, and tune generation parameters without touching a terminal. Built on a cross-platform Rust core; macOS now, Linux next.

---

## The gap

Every major local LLM inference server — mlx-lm, Ollama, llama.cpp — ships with its own CLI and its own way of doing things. Power users running local models on Apple Silicon end up with a fragmented setup: one tool to start a server, another to switch models, manual terminal work to change parameters, no unified view of what's actually running.

LM Studio solves this, but only for its own server. Ollamac and OllamaBar solve it for Ollama only. Nothing is generic.

LocalBar fills that gap.

| Tool | Servers supported | Param control | Process management |
|---|---|---|---|
| LM Studio | LM Studio only | ✅ | ✅ |
| Ollamac / OllamaBar | Ollama only | ❌ | ❌ |
| **LocalBar** | **mlx-lm, Ollama, any OpenAI-compatible** | **✅** | **✅** |

---

## What it does

**Server lifecycle**
- Start, stop, and restart any configured instance from the menu bar or Settings
- Four tray icon states: running, stopped, error, transitioning
- Concurrent-start warning if another server is already loaded into memory

**External server adoption**
- Detects servers already running on a port (launchd, external scripts, a manual terminal launch) and connects without restarting
- Port conflicts are surfaced explicitly — shows the loaded model and offers Adopt or Retry

**Model control**
- Switch models with one click; LocalBar handles the API call or server restart as required
- Auto-remembers last-used mlx-lm parameters per model and gives them to instances with no saved parameters of their own
- One-click rollback button after a failed model switch

**Generation parameters**
- Per-engine parameter schema — each server type exposes only the parameters it actually supports
- Canonical parameter names (Temperature, Top-P, Top-K, Min-P, Max Tokens, Repeat Penalty, Seed, KV Cache Size) with hover tooltips showing the underlying server flag

**Multiple instances**
- Multiple concurrent server instances on different ports and server types
- LocalBar is a control plane only — it does not proxy requests; your tools point at server ports directly

---

## Supported servers

| Server | Status |
|---|---|
| mlx-lm | ✅ |
| mlx-vlm | ✅ (same driver) |
| Ollama | ✅ |
| External (any OpenAI-compatible) | ✅ |
| llama.cpp | 🔜 |

---

## Requirements

- macOS 14.0+
- Rust + Cargo ([rustup.rs](https://rustup.rs))
- Node.js 20+
- [Tauri CLI](https://v2.tauri.app/start/prerequisites/): `cargo install tauri-cli`

For mlx-lm: `uv` installed (`brew install uv`) is the recommended zero-config path.

For Ollama: Ollama installed (`brew install ollama` or from [ollama.com](https://ollama.com)).

---

## Installation

There are two ways to get LocalBar on macOS. Pick one:

| | Download the DMG | Build it yourself |
|---|---|---|
| Effort | A few clicks, plus a one-time approval step | About 10–15 minutes the first time |
| What you need | Nothing extra | Xcode Command Line Tools, Rust, Node.js |
| macOS warning | Yes, once per version (see below) | None |

### Option 1: Download the DMG

Download the latest `LocalBar_<version>_universal.dmg` from [Releases](https://github.com/CapitalCantrip/LocalBar/releases) and drag `LocalBar.app` to Applications.

**Expect macOS to block it the first time.** LocalBar is free and open source, and isn't signed with a paid Apple Developer certificate (#93). macOS blocks every unsigned app downloaded from the internet, whatever it contains. Since macOS 15 the warning offers only **Move to Bin** or **Done**, and right-click → Open no longer works. This doesn't mean the app is damaged or harmful. If you'd rather not trust a download, use Option 2.

To allow it, do this once per downloaded version:

1. Open `LocalBar.app` from Applications. When macOS blocks it, click **Done** (not Move to Bin).
2. Open **System Settings → Privacy & Security** and scroll down to **Security**. Next to "LocalBar was blocked…", click **Open Anyway**.
3. Confirm with your password or Touch ID, then click **Open**.

LocalBar opens normally from then on.

**Or, if you're comfortable with Terminal,** this one command does the same thing. It removes the "downloaded from the internet" flag from the app:

```bash
xattr -dr com.apple.quarantine /Applications/LocalBar.app
```

### Option 2: Build it yourself

macOS runs apps you build on your own Mac without any warning.

One-time setup:

```bash
xcode-select --install                                              # Apple's command line tools
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh      # Rust (or see rustup.rs)
brew install node                                                   # Node.js 20+ (or nodejs.org)
cargo install tauri-cli --version "^2" --locked                     # Tauri's build tool
```

Build:

```bash
git clone https://github.com/CapitalCantrip/LocalBar.git
cd LocalBar/localbar-tauri/ui
npm ci && npm run build          # build the interface
cd ..
cargo tauri build                # build the app (takes a few minutes the first time)
```

The finished app is at `target/release/bundle/macos/LocalBar.app` in the repository root. A `.dmg` is in `target/release/bundle/dmg/`. Drag the app to Applications.

To update later, run `git pull` and repeat the build step.

For development:

```bash
cd localbar-tauri
cargo tauri dev        # hot-reloads the frontend; Rust changes trigger a recompile
```

Note that `cargo tauri dev` inherits your terminal's environment, so it can hide problems that only show up when the app is opened from Finder. Test release behaviour with the built app.

---

## Command line

`localbar` starts, stops and checks the servers you have set up in the app, so scripts and agents can drive them too. It isn't in the download yet, so build it from the repository root:

```bash
cargo build --release -p localbar-cli      # the command is target/release/localbar
```

```bash
localbar status            # every instance, its port and what it is doing
localbar start "Work"      # start an instance and leave its server running
localbar stop "Work"       # stop its server, even one that the app or you started
```

- Give an instance's name or its id. If two share a name, the error lists their ids.
- `start` returns once the server is launched. `localbar status` shows when it has loaded.
- A command that fails says why and exits with a non-zero code. Starting a server that is already running, or stopping one that isn't, succeeds and says so.
- `stop` on an External instance never touches its server, and no `stop` touches a process that LocalBar neither launched nor recognises.
- If the instance's host is anything other than `localhost`, a loopback address such as `127.0.0.1`, `0.0.0.0` or `::`, `stop` stops only a server that `localbar start` launched, and leaves any other server on that port running. This Mac's own network address and name count as other hosts too.
- If an External instance uses the same server as the one you stop, and LocalBar has no record of launching that server, `stop` asks first.
- When `stop` has to ask, it does so whenever it runs in a terminal, even from a script, and waits for the answer. So scripts should always pass `--yes`, which answers in advance. Without `--yes`, it stops nothing and fails if there is no terminal, or if its input or error output is redirected.
- The app doesn't use the same code as the command line yet. Until it does:
  - A server that the app started can't be seen by the command line while it loads. `status` shows Stopped and `stop` finds nothing to stop, so run `stop` again once `status` shows Running.
  - If you start a server with `localbar start` and stop it in the app, `status` says the server exited unexpectedly until the next `localbar start` or `localbar stop`.
  - The command line has no record of the servers the app launched. If an External instance uses one of them too, `stop` asks about it like any other.
- `--data-dir FOLDER` uses another LocalBar data folder. Add and edit instances in the app; the command line only reads them.

---

## Project structure

```
localbar/
├── localbar-core/          # Pure Rust: server drivers, lifecycle, persistence, types
│   └── src/
│       ├── drivers/        # mlx-lm, Ollama, external drivers; for_instance builds one from the registry
│       ├── host/           # Every spawn, probe and signal of a server process
│       ├── manager/        # InstanceManager: start, stop, status, launch notes and port locks
│       ├── lifecycle.rs    # Phase decisions, called by the manager
│       ├── effective_params.rs # The params an instance runs with: driver defaults, model memory, instance params, profile
│       └── types.rs        # Canonical types shared across crates
├── localbar-cli/           # The `localbar` command: start, stop, status
├── localbar-tauri/         # Tauri app shell
│   ├── src/lib.rs          # IPC commands, tray, window management
│   ├── ui/src/             # React frontend
│   │   ├── popover/        # Tray popover (operational surface)
│   │   └── settings/       # Settings window (configuration surface)
│   └── tauri.conf.json
└── docs/
    ├── adr/                # Architecture decision records
    ├── manual-tests/       # Dated checklists of tests to do by hand
    └── releasing.md        # How to cut a release
```

---

## Architecture decisions

| ADR | Decision |
|---|---|
| D1 | Ollama per-request-overridable params shown with advisory badge |
| D2 | Param memory keyed per server type (mlx-lm and Ollama get separate entries for the same weights) |
| D3 | Managed servers die with LocalBar; launchd keeps LocalBar alive for persistence (superseded by D20, except its addenda) |
| D4 | No auto-rollback on failed model switch — land in error, offer one-click manual rollback |
| D5 | 120 s startup timeout default |
| D6 | External server adoption: health-check-first, lsof for PID, escalating signals on stop |
| D7 | uvx as primary mlx-lm launcher; Python venv as fallback |
| D8 | Concurrent servers allowed; warn before starting a second |
| D9 | Dynamic activation policy — Cmd+Tab present while Settings is open, absent otherwise |
| D10 | Model scan path persisted; HF cache default |
| D11 | Model scan path persistence carried over to the Tauri app |
| D12 | Lifecycle logic lives in `localbar-core`, not the Tauri layer (sequencing part superseded by D20) |
| D13 | No code comments; rationale lives in ADRs, issues and test names |
| D14 | macOS shell workarounds |
| D15 | TypeScript types generated from Rust with ts-rs |
| D16 | Server executables found via the login-shell PATH plus common folders, so apps opened from Finder work |
| D17 | mlx-lm launcher detection and the Install offer |
| D18 | Version shown in the app; daily, opt-out check for new GitHub releases (notify only) |
| D19 | Instance params stay per instance; one rule computes the effective params every consumer uses |
| D20 | Servers always run detached and LocalBar re-finds them by port and launch note; the module map (`host`, `manager`, CLI). Supersedes D3 (its addenda excepted) and part of D12 |
| D-G | Tauri rewrite — Rust core + React frontend, replaces the Swift prototype |
| D-H | No in-app chat panel — LocalBar is a control plane, not a frontend |
| D-I | Windows: CLI binary first, GUI later |

---

## Status

**Released and in active development.** The latest version is on the [Releases](https://github.com/CapitalCantrip/LocalBar/releases) page. The app shows its own version and can tell you when a newer one is out.

| Platform | State |
|---|---|
| macOS 14+ (Apple Silicon and Intel) | ✅ Main platform. Universal DMG, unsigned (see [Installation](#installation), #93) |
| Linux (x86-64 and ARM64) | 🧪 `.deb`, `.rpm` and `.AppImage` are built with every release but haven't been tested by hand yet (#27) |
| Windows | ⏸ Parked ([D-I](docs/adr/D-I-windows-cli-first.md)) |

**Working:**
- Start, stop, restart and switch models on mlx-lm and Ollama servers
- Finds `uv`, `uvx`, `mlx_lm.server` or Python on its own, even when opened from Finder. If none is found, offers **Choose…** and **Install…**
- Shows progress while it searches for mlx-lm, with **Skip**
- Adopts servers that are already running, detects port conflicts, and offers Adopt/Retry
- Optionally keeps servers running when LocalBar quits, and restores them on the next launch. Asks which to start when several would launch at once
- Lists Ollama models even when the Ollama app isn't running. Model folders can be set globally or per server
- Each server type shows only the parameters it supports. mlx-lm parameters are remembered per model, for instances with none saved
- A command line (`localbar start`, `stop`, `status`) for scripts and agents, [built from source](#command-line)
- Several servers at once, with a memory warning before starting another
- Tray popover for day-to-day control, plus a Settings window. The tray icon has four states
- Shows the app version and checks GitHub once a day for new releases (can be turned off)

**Planned:**
- `localbar logs`, and the command line included in the download
- Server logs you can open when a start fails
- Extra launch flags per server
- llama.cpp driver
- Signed and notarised macOS build (#93)

**Parked for now:**
- Named profiles (save and switch parameter presets)
- Context window usage display
- Hand-testing the Linux app (#27)
- Windows ([D-I](docs/adr/D-I-windows-cli-first.md))

---

## Licence

LocalBar is dual-licensed.

**Open-source use — [GPL v3](LICENSE)**
Free for individuals, hobbyists, and open-source projects. Derivatives must also be released under GPL v3.

**Commercial use — [Commercial Licence](LICENSE-COMMERCIAL)**
Required if you embed LocalBar in a commercial product or deploy it within a for-profit organisation at scale. [Contact us](mailto:capitalcantrip@gmail.com) to discuss.

---

## Origin

LocalBar grew out of the [AgenticOS](https://github.com/CapitalCantrip) local agent stack, where managing local inference servers became acute enough to deserve its own dedicated tool.
