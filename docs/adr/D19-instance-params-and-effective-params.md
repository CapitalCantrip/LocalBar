# ADR D19 — Instance params stay per instance; one rule for effective params

**Status:** Accepted; amended by its [2026-12-25 addendum](#addendum-2026-12-25-model-memory-reaches-only-instances-without-saved-params-148)
**Date:** 2026-10-22
**Deciders:** Jay

---

## Context

Three places decided which params an instance runs with, and they disagreed:

- The Servers tab param editor showed `ParamValues::resolve(profile, memory)` but saved to `instance_params`.
- mlx-lm launched with raw `instance_params`, ignoring Auto-memory and the Active profile.
- Ollama baked the Modelfile from `resolve(profile, memory)`, ignoring `instance_params`, so a saved edit never reached the server.
- After a successful start, ModelMemory re-recorded `resolve(profile, memory)`, so it never learned the values that ran, and the editor reverted to them after a refresh.

An architecture review (2026-10-22) proposed folding `instance_params` into ModelMemory, so that saved edits live per model, as the Auto-memory definition suggests.

## Decision

### Instance params stay per instance

Instance params are not merged into ModelMemory. The same model is often run with different settings for different uses (for example a low-temperature coding instance and a high-temperature writing instance on one model), and that needs the settings to belong to the instance. Future reviews should not re-suggest per-model storage for saved edits.

### One precedence rule

The effective params for an instance are computed in one core module, layering, each over the last:

1. the driver's param defaults
2. the ModelMemory of the selected model
3. the instance params
4. the Active profile

Every consumer uses that module: mlx-lm launch, Ollama Modelfile baking, the param editor's display, and the ModelMemory write after a successful start.

### Saving and remembering

- **Save params** stores every field as shown, so what the editor shows is what runs. A cleared field falls back to the lower layers.
- After a successful start, ModelMemory records the effective params that ran, so a new instance of that model starts from the last working setup.
- Saving params on a running mlx-lm instance shows that the change takes effect on the next start; mlx-lm reads params only at launch.

## Consequences

- No migration: `instance_params` keeps its shape in `state.json`.
- An instance's saved params carry over when its selected model changes, by design.
- #106's InstanceManager calls the effective-params module rather than moving three copies of the rule.

## Alternatives considered

**Per-model storage (saved edits written to ModelMemory):** one store instead of two and closer to the Auto-memory wording, but it rules out tuning one model differently on two instances. Rejected.

**Instance params above the Active profile:** rejected; choosing a profile is a deliberate act, and GLOSSARY already says the Active profile overrides the instance's own params.

## Addendum 2026-12-25: model memory reaches only instances without saved params (#148)

Until #148, `FilePersistence` could not save ModelMemory (a struct can't be a JSON object key), so layer 2 was always empty in the app. With saving fixed, the rules above would have had two effects nobody could undo in the editor:

- A cleared field, or a cleared system prompt, came back from memory, because the instance's own last run was remembered.
- Values from an Active profile were remembered, so they stayed after the profile was switched off.

Three rules change:

1. **ModelMemory applies only when the instance has no saved params.** Once params are saved, a cleared field falls back to the driver default. This keeps "what the editor shows is what runs". It also means an instance that already had saved params runs as it did before #148. Saving counts even when every field is blank: `params_saved` on the instance records it. Files from before #148 lack that flag, so there an instance counts as saved only if some value is set.
2. **A run with an Active profile doesn't update the remembered params.** Its restart time is still recorded.
3. **ModelMemory params apply to mlx-lm only.** Ollama reads params from the managed model, which LocalBar bakes when params, the profile or the model change on a running server, not on start. Remembered values would show in the editor without being baked, and values that never ran would be recorded. Ollama restart times are still recorded. #152 tracks adding Ollama.

An mlx-lm instance without saved params, new or old, starts from the latest working setup of its model.

`state.json` holds the entries as a list, `remembered_models`. The old `model_memory` field was only ever empty; it is ignored and dropped on the next save. Using a new name lets an older LocalBar still open the file.
