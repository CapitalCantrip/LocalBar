# LocalBar

A macOS (and future cross-platform) menu bar app for managing local LLM inference servers. It starts, stops, and configures servers on the user's own hardware, handling model selection and parameter tuning.

## Architecture

`localbar-core` holds all platform-agnostic domain logic, drivers, and persistence, and has no dependency on Tauri. Tauri-specific code (commands, windows, tray) lives entirely in `localbar-tauri`.

## Language

### Servers and instances

**Instance**: A single configured inference server — one server type, one port, one set of parameters. A user may have multiple instances (e.g. an mlx-lm instance on 8080 and an Ollama instance on 11434).
_Avoid_: server, node, endpoint

**Server type**: The inference backend that an instance runs. Each type has a corresponding Driver. Current types: mlx-lm, Ollama, llama.cpp.
_Avoid_: backend, engine, runtime

**Driver**: The code responsible for a single server type's lifecycle — launching, health-checking, model listing, parameter schema, and teardown. Full drivers launch and stop the process; external drivers connect to an already-running process. Drivers are stateless — all mutable state lives in `InstanceRegistry` — and no code outside a driver implementation may downcast `dyn ServerDriver`.
_Avoid_: adapter, plugin, integration

**Full driver**: A Driver that launches the server process and stops it. Responsible for the full lifecycle from launch to shutdown. The server runs on its own, apart from LocalBar, and LocalBar finds it again by its launch note or its port.

**External driver**: A Driver that connects to a server process started outside LocalBar. The server exposes an OpenAI-compatible API; LocalBar provides configuration UI and status tracking but does not own the process.
_Avoid_: generic driver, pass-through driver

**Launch note**: A small file recording which instance a running server was started for, and its process. The app and the command line both write and read it, and check it against the live process before relying on it. Stopping the server deletes it.
_Avoid_: PID file, lock file, starting note

### Models

**Model**: A specific weights file or tag loadable by an instance. Identified by a key (driver-specific — HuggingFace repo path for mlx-lm, tag name for Ollama).
_Avoid_: checkpoint, weight, engine

**Model key**: The canonical string identifier for a model within a given server type. Used for persistence and switching.

**Managed model tag**: An Ollama-specific concept. A tag in the local Ollama registry in the form `localbar/<model>-<instanceId>` that LocalBar creates by running `ollama create` with a baked Modelfile.
_Avoid_: custom tag, derived model

**Modelfile**: An Ollama configuration file declaring a base model (`FROM`) and baked-in parameters (`PARAMETER` directives, `SYSTEM` block). LocalBar generates this file and passes it to `ollama create` to produce a managed model tag.

### Parameters and profiles

**Param**: A single tunable inference parameter (e.g. temperature, context length, top-p). Each param has a canonical identity (`CanonicalParam`) that is driver-agnostic where possible.
_Avoid_: setting, option, config field

**ParamValues**: The full bag of params for an instance at a point in time — a map of CanonicalParam → ParamValue, plus a separate system prompt.
_Avoid_: parameter set, config snapshot

**Instance params**: The ParamValues the user has saved on one instance. They belong to the instance, not the model, so two instances running the same model can be tuned for different uses.
_Avoid_: instance settings, saved params

**Effective params**: The ParamValues an instance actually runs with: driver defaults, overlaid by the instance params, or, on mlx-lm, by the selected model's ModelMemory if the instance has none saved, then the Active profile.
_Avoid_: resolved params, current params

**Profile**: A named, saved snapshot of ParamValues that can be applied to an instance. Profiles are global (not tied to one instance) and optionally scoped to a server type.
_Avoid_: preset, template, configuration

**Active profile**: The profile currently applied to an instance. When a profile is active, its ParamValues override the instance's own params for the purpose of Modelfile baking and inference.

**Auto-memory**: The default mode when no profile is active. LocalBar remembers the last-used ParamValues per model (via ModelMemory) and gives them to an instance that has no saved params of its own. mlx-lm only. Runs with an Active profile are not remembered.
_Avoid_: default params, remembered params

**ModelMemory**: A persisted record of the last-used ParamValues and restart-duration samples for a given model key. Drives auto-memory and adaptive timing estimates.

### UX surfaces

**Tray popover (A-mode)**: The menu bar popover — the operational surface for users whose configuration is settled. Start/stop instances, switch models, view status.
_Avoid_: menu, dropdown, popover

**Settings window (B-mode)**: The dedicated Settings window — the configuration surface for active experimentation. Add/remove instances, tune params, manage profiles. Contains two top-level tabs: Servers and Discovery.
_Avoid_: preferences, config window

**Servers tab**: The first tab in the Settings window. Master/detail list of instances with phase status, param editing, model selection, and start-on-launch controls.

**Discovery tab**: The second tab in the Settings window. Global configuration for how LocalBar finds models — driver-specific path and executable settings, plus a read-only list of all discovered models grouped by driver type. The canonical home for any path or executable configuration that affects model discovery across drivers.

**Phase**: The current lifecycle state of an instance: stopped, starting, running, stopping, switchingModel, error.
_Avoid_: state, status, mode

### Monetisation

**Personal use**: Use of LocalBar by an individual on their own hardware for their own work or learning. Personal use is free.

**Commercial use**: Use of LocalBar within an organisation to support business operations. Requires a licence.

**Fleet management**: A commercial-tier feature. Central visibility and control of instances running across multiple machines in an org.
