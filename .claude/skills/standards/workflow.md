# Workflow

## Size rule

The size of the work decides which step it starts at. Judge the size, then
start there.

| The work... | Starts at | Then |
|---|---|---|
| will not fit in one agent session | `/wayfinder` | `/grill-with-docs`, `/to-spec`, `/module-map`, `/to-tickets`, `/implement-spec` |
| fits in one session but changes more than one module | `/grill-with-docs` | `/to-spec`, `/implement` |
| is smaller than that | `/tdd`, or `/diagnosing-bugs` for a defect | |

Run `/module-map` when the build needs a module map; [shaping a
build](references/shaping-a-build.md) says when, and how a build without one
runs.

Every route ends with `/review-against-spec`, then the project's gates. Run
`/improve-codebase-architecture` when a module starts resisting change.

When the size is unclear, say which row you picked and why in one line, then
start; the builder can redirect you.

These steps, except `/module-map`, are Matt Pocock's skills
(github.com/mattpocock/skills), which `qg-skills` copies into the project
beside this one, so local and cloud sessions both have them. His `code-review`
ships as `/review-against-spec`, so it does not hide Claude Code's own
`/code-review`. Why they are copied: [vendored
skills](references/vendored-skills.md).

## Boundary check: spec agreed

Before the build stage starts, check each ticket and the spec against these, and stop and ask the builder (*ask the builder*) about each one that fails, with a recommendation:

- every acceptance criterion can be checked as pass or fail;
- every term the work brings in is defined in `GLOSSARY.md` or in the issue;
- a change to a rule, a skill or other agent-facing prose has its new sentences written in the issue and agreed by the builder;
- each ticket holds one concern; a ticket that bundles several is split, or its parts are put in an order, before the build starts;
- a change to a standard names the page it edits: the decisions compendium when the project has one, else its ADRs.

When the project keeps tagged rule blocks (text between `<!-- rule:<name> -->` and `<!-- /rule:<name> -->` that `qg-references` copies into skills), write each new sentence bound for one to a file outside the working tree, such as a temporary folder, and run `qg-references --check-text <file>` before the builder agrees it. Reword each match it prints and run it again until it exits 0.

Before the builder agrees new sentences for a rule, a skill or other agent-facing prose, show the builder:

1. where each one sits: the page and section, and one line on what that section does;
2. each section as it will read after the edit, whole and under its heading, with the new words marked;
3. every clause, in each section or elsewhere in the repo, that a new sentence contradicts or leaves stale. When the issue has a scenario table, walk each scenario through the whole section, untouched clauses included.

Sentences agreed before this check are shown this way and agreed again.

For step 3's clauses elsewhere, search the repo for each term the new sentences change, and put every other place that states the same rule or uses the same term on the issue, each marked *changes* or *still true*. The build starts when the builder has agreed the sentences, seen that list and says go.

The session that runs the build does this check itself, with no subagent. The builder's answers go on the issue before the build starts.
