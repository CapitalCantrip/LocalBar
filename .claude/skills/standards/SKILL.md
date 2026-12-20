---
name: standards
description: >
  Engineering principles, the size rule and the *Boundary check: spec agreed*
  for agent-written code. Use when choosing where to start a piece of work,
  before a build starts, before declaring work done, before putting a question
  to the builder, when a correction recurs, or when a principle is named (prove
  it works, subtract before you add, ...).
---

# Standards

Each principle is one rule with a name. The name is the shorthand: when the
builder or a review says *prove it works*, open that file and apply it. Open a
file when its trigger matches; read only the files that apply.

## Where to start

- **Size rule** — at the start of any piece of work, to pick the step it begins
  at. [workflow.md](workflow.md)
- **Boundary check: spec agreed** — before a build starts, to check the spec
  and tickets are ready. [workflow.md](workflow.md)

## Reviewing

- **Review checks** — when reviewing a change.
  [review-checks.md](review-checks.md)

## Principles

- **Ask the builder** — before a decision that is irreversible, outward-facing
  or large in scope; whenever you write a question to the builder.
  [principles/ask-the-builder.md](principles/ask-the-builder.md)
- **Prove it works** — before saying a task is done.
  [principles/prove-it-works.md](principles/prove-it-works.md)
- **Explain the number** — before reporting or acting on a measured number.
  [principles/explain-the-number.md](principles/explain-the-number.md)
- **Build the lever** — when work is more than a couple of obvious edits.
  [principles/build-the-lever.md](principles/build-the-lever.md)
- **Sequence verifiable units** — when work runs to several steps, edits or
  commits. [principles/sequence-verifiable-units.md](principles/sequence-verifiable-units.md)
- **Test behaviour, not implementation** — when writing, changing or keeping a
  test. [principles/test-behaviour-not-implementation.md](principles/test-behaviour-not-implementation.md)
- **Subtract before you add** — when planning an addition, refactor or rewrite.
  [principles/subtract-before-you-add.md](principles/subtract-before-you-add.md)
- **Boundary discipline** — when placing validation or error handling.
  [principles/boundary-discipline.md](principles/boundary-discipline.md)
- **Make operations idempotent** — when writing a command, migration or setup
  step that may run twice or be interrupted.
  [principles/make-operations-idempotent.md](principles/make-operations-idempotent.md)
- **Minimise reader load** — when code is hard to trace, or before adding a
  layer or a piece of state.
  [principles/minimise-reader-load.md](principles/minimise-reader-load.md)
- **Fix root causes** — when debugging a failure, crash or wrong result.
  [principles/fix-root-causes.md](principles/fix-root-causes.md)
- **Fix order** — when a function fails `cc-check` or `crap`.
  [principles/fix-order.md](principles/fix-order.md)
- **Attack the premise** — when a second fix resting on the same assumption has
  failed. [principles/attack-the-premise.md](principles/attack-the-premise.md)
- **Guard the context window** — before a read or command that could return
  a lot of text, or when the session is long.
  [principles/guard-the-context-window.md](principles/guard-the-context-window.md)
- **Encode lessons in structure** — when the same correction arrives a second
  time. [principles/encode-lessons-in-structure.md](principles/encode-lessons-in-structure.md)
- **Date every "this can't be done"** — when recording or relying on a finding
  that something is impossible or unsupported.
  [principles/date-every-cant-be-done.md](principles/date-every-cant-be-done.md)
- **File an escape** — when you fix a problem that a merged change introduced.
  [principles/file-an-escape.md](principles/file-an-escape.md)
- **Stop and report when a loop runs on** — when an hour has passed without a
  commit; in every review round, to fix hard findings only; after round 4 with a
  hard finding open, to ask the builder; when two review rounds in a row end
  with hard findings, to run the step-back check and stop only when it shows a
  loop.
  [principles/stop-and-report.md](principles/stop-and-report.md)

Why the standards take this shape: [three layers](references/three-layers.md). Principles adapted from Lauren Tan's pstack keep its
MIT notice in [LICENSE-pstack](LICENSE-pstack).
