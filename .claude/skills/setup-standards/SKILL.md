---
name: setup-standards
description: >
  Set up or upgrade a project for the quality-gates standards: issue tracker
  and agent docs, gates, baselines, hooks, CI and the asking rule. Use when
  asked to set up the standards, or after bumping the quality-gates pin.
---

# /setup-standards

Prepare this project for all three layers of the standards (workflow,
principles, gates) and end with a report the builder can read without
engineering knowledge. Run on a set-up project, every step finds its work
already in place and changes nothing, so this is also the upgrade after a pin
bump.

The pin this skill belongs to: `v0.18.0`. Install line, used in step 2:

```bash
uv tool install --with-executables-from coverage "quality-gates[coverage] @ git+https://github.com/CapitalCantrip/quality-gates@v0.18.0"
```

Ask the builder only where a choice is theirs, in the form the `standards`
skill's *ask the builder* sets out. Everything else, decide and state the
default in the report.

Keep a running list as you go: for each step, **done**, **already in place**,
or **not done** with the reason. Step 7 reads from it.

When the builder asks what a component does, run `qg explain <name>`, read the
explainer it prints, and say what it means for this project. Never write an
explanation fresh.

## 1. Agent docs and the glossary

1. Pick the issue tracker from `git remote -v`: GitHub for github.com, GitLab
   for a GitLab host. Ask the builder only when there is no remote or it is
   neither; offer GitHub, GitLab or local markdown files.
2. If `.claude/agents/` holds `issue-tracker.md`, `triage-labels.md` or
   `domain.md` (Pocock's earlier layout), `git mv` each into `docs/agents/`.
3. Run `qg-agent-docs --tracker <github|gitlab|local>`. It writes
   `docs/agents/` from Matt Pocock's setup templates, writes
   `.github/pull_request_template.md` with the `pr` skill's headings, writes
   `CODING_STANDARDS.md` at the root when the project has none (a heading and
   the format paragraph of the `standards` skill's *review checks* page), adds the
   Agent skills block to `CLAUDE.md` (with a *Pull requests* section that
   sends PR bodies to the `pr` skill), on a GitHub tracker writes
   `.github/ISSUE_TEMPLATE/escaped.md` (the escape template: four questions,
   the fourth listing the project's gates), and never overwrites a file the project edited. Copy
   every line of its output into the report, including any template diff and
   any `not written` line, so the builder can choose to adopt it. A project's
   own `CODING_STANDARDS.md` is reported as kept, with no diff.
4. On GitHub, create each of the five labels in `docs/agents/triage-labels.md`
   that `gh label list` lacks, with `gh label create`, and the `escaped` label
   the same way: `gh label create escaped --description "A problem that got past every gate and was found later" --color D93F0B`.
5. Glossary: if `CONTEXT.md` exists and `GLOSSARY.md` does not, `git mv` it to
   `GLOSSARY.md`, replace `CONTEXT` with `GLOSSARY` in `docs/agents/domain.md`,
   and run `qg-agent-docs` again. If neither exists, write `GLOSSARY.md`
   holding the project's name as a heading and one sentence on what the
   project is, taken from its README.
6. If `docs/adr/` does not exist, create it with an empty `.gitkeep`.
7. Read `CLAUDE.md` for lines that restate what `docs/agents/` now holds: a
   label list, issue tracker commands, where the glossary lives, a path to
   `issue-tracker.md`, `triage-labels.md` or `domain.md` under
   `.claude/agents/`, or a mention of `CONTEXT.md`. Replace each such line
   with a one-line context pointer to the file that holds it, and leave a line
   that names a shipped agent in `.claude/agents/` as it is. A context pointer says
   what is at the other end, so an agent knows when to open it: "GitHub Issues
   on this repo, through the `gh` CLI. See `docs/agents/issue-tracker.md`.",
   not "See `docs/agents/issue-tracker.md`." Check the pointers already in
   `CLAUDE.md` the same way, and rewrite any that only name a file. Put each
   before and after in the report.

8. When step 3's output says `CODING_STANDARDS.md: created`, put one line in
   the report's *Next* block telling the builder to move the rules only a
   review checks out of `CLAUDE.md` into `CODING_STANDARDS.md`: numbered, each
   with its **Reason** and **Source**. Move none yourself, and say nothing of it
   when the file was already there.

Done when `qg-agent-docs` reports every file, the five labels and `escaped`
exist, a glossary and `docs/adr/` exist, no line in `CLAUDE.md` contradicts
`docs/agents/`, and every line in `CLAUDE.md` that names a file in
`docs/agents/` also says what that file holds.

## 2. Languages and components

1. Add the pinned requirement to the project's dev dependencies (Python), or
   to the CI install step (others), replacing any older `quality-gates` pin,
   and install it. quality-gates pins `radon` and `lizard` to exact versions:
   when the project's own dependencies need another radon or lizard, the
   resolver fails; move the project's own requirement, or install the gates
   with `uv tool install` instead.
2. Run `qg setup`. It writes nothing. It proposes the languages, from project
   markers and from the files git would commit, test folders included and
   fixture folders left out (shell
   counts by suffix or by a shell first line such as `#!/bin/sh`), and one
   row per component: its description, its cost (commit delay, CI time,
   outside tools) and a tick on the recommended set. With no choice file
   `quality-gates.json` yet, what is installed is **chosen**, except a comment
   language row such as `no-comments-rust`, which is only ever chosen by
   `--choose`. Any other
   component that applies and that the file does not list is **offered**,
   ticked, even when `qg-skills` already copied its skill: it is recorded
   only when `--choose` or `--decline` names it.
3. Show the builder that table as it stands. Under it, `qg setup` prints the
   debt report of each **offered** comment language row (`no-comments-rust`):
   the comments that language already has, by kind, by area and the worst
   files. Show it whole, with the two choices printed under it: record them as
   debt, so only new comments fail, or clean first, which pays down a scope
   the builder picks before the rest is recorded (the `no-comments` skill,
   *Clean first*). Recommend record as debt, because it is one step and only
   new comments fail. Recommend clean first instead when the builder wants
   an area clean before the gate goes on, for example a small area the report
   shows with many rationale lines. When the language's code uses a
   recognised convention (`qg explain no-comments` names them), also ask
   whether to switch it on so those comments are not recorded; recommend on
   when the code has `// SAFETY:` lines above `unsafe` (`rust-safety`). Then
   ask the builder to say "go" or name changes, and end with one line: *Ask
   me about any row, or run `qg explain <name>`.*
4. "Go" accepts every ticked row: add `--choose <id>` for each **offered** row
   the builder did not turn down, except a comment row the builder wants
   cleaned first or whose convention the builder switches on; step 6 chooses
   those. Turn each change into a flag on `qg setup`:
   `--add-language <name>` (a
   language may be added before it has code), `--remove-language <name>`,
   `--choose <id>`, `--decline <id>`. When it refuses (the core, a gate the
   project has, or a language that still has code), tell the builder plainly:
   switching those off waits on recorded reasons, and nothing was changed.
5. Run `qg setup --go` with the same flags. It writes `quality-gates.json`,
   and moves the `--exclude` prefixes of the `comment-debt` commands in the
   hook and CI into the file. For each comment language it switches on, it
   first records that language's comments in `comment-debt.json` as debt,
   in place of any older entries for that language; every other entry stays
   as it was, less any entry of zero. Then remove the `--exclude` flags from
   the hook and CI, since `comment-debt` refuses them. Run `comment-debt`: it passes. Commit
   `quality-gates.json`, `comment-debt.json`, `silencer-baseline.json`, the hook
   and CI together.
6. Take each comment row step 4 left out, now that `quality-gates.json`
   exists. When the builder switched a convention on, add its name to
   `settings.no-comments.conventions` in `quality-gates.json` (no flag sets
   it), then rerun `comment-debt --report <language>` and show the builder
   the smaller report. For a row to clean first, follow the `no-comments`
   skill's *Clean first* section: it commits each paid file or batch with its
   tests as it goes, then chooses the row, runs `comment-debt` and commits
   `quality-gates.json` and `comment-debt.json`. For a row to record as debt,
   run `qg setup --go --choose <id>` and `comment-debt`, then commit
   `quality-gates.json` and `comment-debt.json`.
7. Run `qg-agent-docs --tracker <github|gitlab|local>` again. On GitHub, the
   escape template's fourth question now lists every chosen gate; commit
   `.github/ISSUE_TEMPLATE/escaped.md` and `docs/agents/.base/escaped.md`.

From here on, do only the blocks for the languages the file records, and only
for chosen components.

- **All projects:** run `qg-skills`: it copies the skills, the agents, the
  stage guard and the no-background hook into `.claude/`, registers the guard in `.claude/settings.json`,
  and adds the asking-rule line to `CLAUDE.md`. When it stops on a project
  agent that has a shipped agent's name (as its filename or its frontmatter
  `name:`), ask the builder: rename the project's
  agent and keep both, or delete it and take the shipped one. Recommend
  renaming when the project's agent holds rules the shipped one lacks.
- **Python:** `comment-debt`, `cc-check`, `crap`. The `/no-comments` skill
  describes the comment gate.
- **Swift:** the complexity gate is SwiftLint's `cyclomatic_complexity` block,
  exactly as `/cc-swift` gives it, in `.swiftlint.yml`. The CRAP gate is
  `crap --lang swift`, reading coverage as `/crap` describes: an Xcode project
  from its `.xcresult` bundle (`--xcresult`), or a SwiftPM package with a test
  target from the llvm-cov export JSON its tests write (`--llvm-cov-json`). A
  SwiftPM package with no test target has no CRAP gate; step 3 says how to
  report that.
- **Rust:** run the setup steps of `/cc-rust`: `clippy.toml` and the deny
  attributes. With `no-comments-rust` chosen, `comment-debt` checks Rust too,
  against the entries `qg setup --go` recorded above.
- **TypeScript / JavaScript:** `cc-check --lang typescript` and
  `crap --lang typescript`, as `/cc-typescript` and `/crap` describe. CRAP
  needs Istanbul's `coverage-final.json`: Vitest with `@vitest/coverage-v8`
  and `--coverage.reporter=json`, or Jest with `--coverageReporters=json`. A
  project on `node --test` cannot yet (it writes lcov), so report CRAP as not
  done with that reason.

Done when `quality-gates.json` records the builder's answer, every offered
comment row is recorded as debt, cleaned first and then chosen, or declined,
every recorded language's chosen gates are configured, each CRAP gate step 2 or 3 says to
report as not done is reported not done with its reason, `qg-skills` has
run, and on GitHub the escape template's fourth question names every chosen
gate, or `qg-agent-docs` reported it kept.

## 3. Baselines

Record today's debt so the gates fail only on new problems. Run each command
from the repo root and commit the file it writes.

Each gate keeps one file for every language: a second language's run adds its
entries to the same `cc-baseline.json` or `crap-baseline.json` and keeps the
first's. Where that file already exists, record the second language with
`--rerecord` in place of `--update`, which refuses a new function.

- **Python:** `comment-debt --update`;
  `cc-check <source dirs> --baseline cc-baseline.json --update`; collect
  coverage (`coverage erase`, then `coverage run -m pytest` or
  `-m unittest discover`, then `coverage json`) and run
  `crap --lang python <source dirs> --coverage-json coverage.json --baseline crap-baseline.json --update`.
  Add `coverage.json` and `.coverage` to `.gitignore`. Run coverage in the
  environment the tests run in; when the tests start child processes, add
  `[tool.coverage.run] patch = ["subprocess"]` to `pyproject.toml`. If the
  update exits 1 listing `UNMEASURED` functions, coverage missed those files:
  fix the measuring or take them out of the scan, then rerun. Do not report
  them as debt.
- **Swift:** run SwiftLint. Each function already over the limit gets
  `// swiftlint:disable:next cyclomatic_complexity` above it; that line is its
  baseline entry. With `no-comments-swift` chosen, `comment-debt` counts each
  one, and any `// #lizard forgive` already in a Swift file (lizard drops the
  next function that ends from `crap`), as a silencer, so record them, and after
  a pin bump record the ones already there: run `comment-debt`. With no
  `silencer-baseline.json` it exits 2, naming the missing baseline: where the
  default branch has none either, run `comment-debt --update`, which records the
  lines. If it fails as new silencers on the lines you added, then where the
  default branch has no `silencer-baseline.json`, delete the file (step 2 wrote
  it before these lines existed) and run `comment-debt --update`; otherwise run
  `comment-debt --rerecord` and ask the builder for the `tolerated-growth`
  label. `--rerecord` rewrites `comment-debt.json` too: check its diff and
  that no count grew, and remove any comment you added, then rerun. Commit the
  files, and `comment-debt` passes. Without `no-comments-swift` the disable
  and forgive lines go uncounted and nothing records them. Then record CRAP from the project's coverage. In a SwiftPM
  package with a test target, run `swift test --enable-code-coverage`, then
  `crap --lang swift Sources/ --llvm-cov-json "$(swift test --show-codecov-path)" --baseline crap-baseline.json --update`.
  In an Xcode project with an `.xcresult`, run
  `crap --lang swift <source dirs> --xcresult <bundle> --baseline crap-baseline.json --update`.
  Run the tests in the same checkout as `crap`: it matches a report file only at
  its exact path, so a bundle made in another checkout or container leaves every
  function unmeasured, and unmeasured functions fail the gate.
  A SwiftPM package with no test target (no `.testTarget` in its
  `Package.swift`) has no coverage to record, so CRAP is not set up for it.
  Report CRAP as **not done**, with the reason (no test target, so
  `swift test --enable-code-coverage` reports no tests found) and what it takes
  (add a test target with tests, then rerun `/setup-standards`).
- **TypeScript / JavaScript:**
  `cc-check --lang typescript <source dirs> --baseline cc-baseline.json --update`;
  collect coverage as in step 2 and run
  `crap --lang typescript <source dirs> --istanbul-json coverage/coverage-final.json --baseline crap-baseline.json --update`.
  Add `coverage/` to `.gitignore`. A project on `node --test` gets no CRAP
  baseline: report CRAP as not done, as step 2 says. With `no-comments-typescript`
  chosen, `comment-debt` counts each `istanbul ignore`, `c8 ignore` and
  `v8 ignore` comment, and each `#lizard forgive` comment (lizard drops the
  next function that ends from `cc-check` and `crap`), as a silencer, so after a pin
  bump record the ones already there: run `comment-debt`. With no `silencer-baseline.json` it exits 2, naming
  the missing baseline: where the default branch has none either, run
  `comment-debt --update`, which records the markers. If the file exists and the
  run fails as new silencers, run `comment-debt --rerecord` and ask the builder
  for the `tolerated-growth` label. `--rerecord` rewrites `comment-debt.json` too: check
  its diff and that no count grew, then rerun. Add no marker to make CRAP pass:
  a new one fails the gate, so test the code it would hide.
- **Rust:** run `cargo clippy --all-targets`. Each function it fails gets
  `#[allow(clippy::cognitive_complexity)]` or `#[allow(clippy::too_many_lines)]`;
  that attribute is its baseline entry. Its comments were recorded in step 2.
  With `no-comments-rust` chosen, `comment-debt` counts each attribute as a
  silencer, so record them: run `comment-debt`. If it fails as new silencers on
  the lines you added, then where the default branch has no
  `silencer-baseline.json`, delete the file (step 2 wrote it before these lines
  existed) and run `comment-debt --update`; otherwise run
  `comment-debt --rerecord` and ask the builder for the `tolerated-growth`
  label. `--rerecord` rewrites `comment-debt.json` too: check its diff and that
  no count grew, and remove any comment you added, then rerun. Commit the
  files, and `comment-debt` passes. Without `no-comments-rust` the attributes
  go uncounted and nothing records them.

A project in any language with no tests has no coverage for `crap` to read, so
CRAP is not set up for it. Report CRAP as **not done**, with the reason (no
tests, so no coverage) and what it takes (write tests, then rerun
`/setup-standards`). Its other gates are set up as usual.

Report each baseline with its count: "12 functions over the complexity limit,
recorded; new ones will fail". Done when each gate passes on today's tree,
except a CRAP gate step 2 or 3 says to report as not done, which is reported
not done with its reason.

On an upgrade, a baseline that fails after the bump is re-recorded as the
release's CHANGELOG says under *On bumping the pin* (*When you bump the pin* in
0.13.0 and older). From 0.15.0,
re-record with the gate's `--rerecord` in place of deleting the baseline and
running `--update`; the pull request then needs the builder's
`tolerated-growth` label.

## 4. Hooks

1. `.githooks/pre-commit` runs every fast gate, stopping at the first failure:
   `comment-debt` once, with any comment row chosen (`no-comments` for Python, or any `no-comments-<language>`);
   `cc-check <source dirs> --baseline cc-baseline.json` for Python;
   `cc-check --lang typescript <source dirs> --baseline cc-baseline.json`
   for TypeScript or JavaScript; `swiftlint` for Swift where installed. Keep any lines the project
   already had. Make it executable. If the project has a `.venv`, the hook's
   first line after the shebang is `[ -d .venv/bin ] && PATH="$PWD/.venv/bin:$PATH"`:
   VS Code and cloud shells run the hook without the venv activated.
2. Run `git config core.hooksPath .githooks`.
3. Add a `SessionStart` hook to `.claude/settings.json` that runs
   `git config core.hooksPath .githooks`, so cloud sessions get the hook too.
   Merge into the existing settings; leave other hooks alone.
4. The stage guard and the no-background hook came with `qg-skills` in step 2.
   Prove they work: pipe `{"tool_input":{"command":"git add -A"}}` to
   `python3 .claude/hooks/stage_guard.py` and see exit code 2, then pipe
   `{"tool_input":{"command":"true","run_in_background":true}}` to
   `python3 .claude/hooks/no_background.py` and see exit code 2. The second
   proves the script refuses; the agents run it only in a trusted project folder.

Done when a commit runs the fast gates, the stage guard blocks `git add -A`,
the no-background script refuses a background call, and the hook path is set
for local and cloud sessions.

## 5. CI

Make CI enforce what the hooks enforce, plus the slow gates.

- **Python:** add the test file in [ci-python.md](ci-python.md) to the test
  suite, and the CRAP step from the same file to the CI workflow after the
  tests.
- **Comment gate:** `comment-debt` once, with any comment row chosen (`no-comments` for Python, or any
  `no-comments-<language>`). The Python test file from [ci-python.md](ci-python.md) already runs it;
  without that file, add:

  ```yaml
      - run: comment-debt
  ```
- **Rust:** a CI step running `cargo clippy --all-targets`.
- **TypeScript / JavaScript:** the steps in [ci-typescript.md](ci-typescript.md).
- **Swift:** a CI step running SwiftLint, on a macOS runner. If the project has
  no macOS CI job, report this as not done and say what it would cost. A
  SwiftPM package with a test target also gets a CRAP step, which runs on Linux
  or macOS. Put it on the one the baseline was recorded on, and run both
  commands in the same job:

  ```bash
  swift test --enable-code-coverage
  crap --lang swift Sources/ --llvm-cov-json "$(swift test --show-codecov-path)" --baseline crap-baseline.json
  ```

  A function under `#if os(macOS)` or `canImport(UIKit)` has no coverage
  record on Linux, so it is unmeasured there and fails the gate. A report made
  in another checkout or container leaves every function unmeasured, because
  `crap` matches a report file only at its exact path.

  A SwiftPM package with no test target gets no CRAP step: report CRAP as
  **not done**, as step 3 says.
- If the project has no CI workflow, add `.github/workflows/tests.yml` that
  installs the project, runs the tests and the steps above, on pull requests
  and pushes to the default branch. A SwiftPM package with no test target has
  no tests to run (`swift test` exits 1 there), so the Swift part of its
  workflow runs SwiftLint only.
- **The tolerated list:** paste the step in
  [ci-tolerated.md](ci-tolerated.md) at the end of the steps of the job that
  runs the gates, in a workflow that runs on pull requests, and give that
  workflow's `pull_request` trigger the types the file names. `qg setup`
  never edits a workflow; it prints the same step when the project has a
  `.github/workflows/` folder and none runs it. A project with no such folder
  (another CI, or none) gets a plain note instead: run
  `qg tolerated --against <base branch>` in CI on each pull or merge request,
  with the request's labels, comma-separated, in `QG_PR_LABELS`.

A project with no tests gets no CRAP step: report CRAP as **not done**, as
step 3 says.

Done when the test suite, where the project has one, passes locally with the
new tests, every gate the hooks run also runs in CI, and `qg setup` prints no
`qg tolerated` step to paste.

## 6. The asking rule

`qg-skills` added the line in step 2. Run `qg-skills --check`; it exits 0 only
when the skills, the stage guard, its registration, the no-background hook and
the asking-rule line are all current. If the line sits under an unrelated heading, move it to just
below the file's opening paragraph; `qg-skills` keeps it where it is from then
on.

Done when `qg-skills --check` exits 0.

## 7. Report

Write the report for the builder, in plain words, as a table with one row per
step above (and per language in steps 2, 3 and 5): **done**, **already in
place**, or **not done** with the reason and what it would take. Below it, list
each choice you made on the builder's behalf, each `CLAUDE.md` line you
replaced (before and after), and each template change `qg-agent-docs` showed.

Then two blocks:

- **Your components:** from `qg status`, which components are on, which are
  off, which were offered and declined, and any language added by hand before
  it had code. If `qg status` warns about code in a language the file does not
  record, say so here.
- **Next:** at most three actions for the builder, most useful first, each in
  one line they can act on, then the line *Ask me about any row, or run
  `qg explain <name>`.*

Then commit the changes, staging files by name.

Done when every step in this skill has a row, the report has *Your components*
and *Next*, and every row says what the builder would notice.
