---
name: no-comments
description: >
  Set up or run the no-code-comments gate (comment-debt) in a repo, or pay down
  one file's comment debt. Use when adding the gate to a project, when
  comment-debt fails, or when asked to convert or pay down comments.
---

# /no-comments — comment gate

Code carries no comments in any language the choice file switches on: Python
(`no-comments`), Rust, TypeScript, Swift and shell (`no-comments-<language>`).
Every comment counts once per line, doc comments included, and in Python
docstrings and strings used as comments too. Bare tool pragmas
(`# noqa: E402`, `eslint-disable`, `swiftlint:enable`) are exempt. Python's
`# pragma: no cover` and `# pragma: no branch` are not: they are silencers (they
switch off the coverage half of `crap`), reported as their own finding, held in
`silencer-baseline.json` and not counted as comment lines. They count wherever
they sit on a line, a string included, as coverage.py reads the line; a real
comment beside one still counts as a comment line, and so does a docstring or
bare string that holds one. Swift's
`// swiftlint:disable`, in every form and for any rule, is a silencer too (it
switches off the complexity lint): with `no-comments-swift` chosen, a `//` line
comment holding it counts, a block or doc comment does not (SwiftLint ignores
it there), and a string never does. TypeScript's `istanbul ignore`, `c8 ignore`
and `v8 ignore` comments (hints `if`, `else`, `next`, `file`, `start`, `stop`,
a reason after) are silencers too (they hide code from the coverage half of
`crap`): with `no-comments-typescript` chosen, a `//`, `/* */` or `/** */`
comment that opens with one counts, on the line its marker word sits on only, so
the reason lines of a multi-line marker stay comment lines, and a marker in a
string never does (a tool may still read it there: a known gap);
`eslint-disable`, `@ts-expect-error`, `@ts-ignore` and `prettier-ignore` stay
exempt. Rust's `#[allow(…)]` or `#[expect(…)]`
naming `clippy::cognitive_complexity` (or its old name `clippy::cyclomatic_complexity`)
or `clippy::too_many_lines` is a silencer as well (it switches off the complexity
lint), outer or inner, alone or in a list: with `no-comments-rust` chosen it is
read from the code, so a lint name in a comment or string is not one, `allow` of
any other lint is not, and a comment on its line still counts. lizard's `#lizard forgive` is a silencer too,
in TypeScript, JavaScript and Swift (lizard drops the next function that ends, so
`cc-check` and `crap` never score it): with the language's comment row chosen, a
`//` or `/* */` comment that opens with it counts, lower case, with anything
after it, on the line the marker sits on. `#lizard forgive global`,
`#lizard forgives(metric)`, `/** */` and `///` forms drop nothing and stay
comment lines. Add none to make a gate pass. A
recognised convention, such as Rust's `// SAFETY:` above `unsafe`
(`rust-safety`), counts until it is switched on in
`settings.no-comments.conventions`; `qg explain no-comments` names them.
Existing comments are debt, held by a per-file baseline that only goes down.

## Run

```bash
comment-debt            # exit 1 if any file is above or below its baseline
comment-debt --status   # remaining debt by area, rationale-flagged files first
comment-debt --update   # lower the baseline after paying debt; never raises
comment-debt --report rust   # one language's comment lines and every file with them, chosen or not
```

Option: `--baseline PATH` (default `comment-debt.json` at the repo root; the
silencer baseline stays at `silencer-baseline.json` in the repo root). It
checks the [comment gate's files](references/comment-gate-files.md), which start
from the [files in scope](references/files-in-scope.md). Before a language is
switched on, `/setup-standards` shows its report and offers two choices:
record as debt, where `qg setup --go --choose <id>` records its existing
comments, or clean first (*Clean first*, below). `--update` never adds them.
`--exclude` is refused: run `/setup-standards` to move the prefixes into the file.

## Set up in a repo

1. Install the package (see below) and add it to the project's dev
   dependencies, pinned to a tag.
2. `comment-debt --update` writes the first baselines, `comment-debt.json` and
   `silencer-baseline.json`. A new repo gets `{}` in each. On a repo that
   already has `comment-debt.json`, run it once after bumping the pin: it
   records the silencers already there, and the check fails with exit 2 until
   `silencer-baseline.json` exists.
3. Add `.githooks/pre-commit` containing `exec comment-debt` and run
   `git config core.hooksPath .githooks`. For cloud sessions, add a
   `SessionStart` hook to `.claude/settings.json` that runs that git config.
4. Add a test that calls `quality_gates.comment_debt.main([], root=<repo>)` and
   asserts 0, so the suite and CI enforce it.

## Where a comment's knowledge goes

Prefer somewhere that fails when the knowledge stops being true.

| The comment says… | It goes to |
|---|---|
| why an edge case behaves as it does | a test named as a sentence |
| why a value is what it is | a named constant, plus a test if load-bearing |
| what a caller must do first | the signature, or the function does the step itself |
| why this design and not another | the repo's ADR, as a dated addendum |
| what a domain word means | the repo's glossary |
| a known risk or deferred fix | an issue |
| `--help` text read through `__doc__` | argparse `description=` |
| what the next line plainly does | nowhere; delete it |

## Paying down one file

1. `comment-debt --status`, pick the top file.
2. Write tests for the edge cases the comments describe; they must pass first.
3. Remove the comments; run the suite.
4. `comment-debt --update`; commit the file, its tests and the baseline
   together, saying where each piece of knowledge went.

## Clean first, before a language is chosen

`/setup-standards` sends you here for a comment language the builder wants
cleaned first, once `quality-gates.json` exists. `--status` and `--update` see
only chosen languages, so `comment-debt --report <language>` takes their place
throughout.

1. Ask the builder what to pay down now: an area, a file or a kind from the
   report. Recommend the area at the top of *Areas with most rationale lines*,
   because those comments most often hide knowledge a test or ADR should
   hold. When no file has rationale lines, recommend the area at the top of
   *By area*, which has the most comment lines.
2. Pay each file in the scope down as in steps 2 and 3 of *Paying down one
   file*, without changing behaviour. Commit each paid file, or each batch,
   with only its tests as you go, saying where each piece of knowledge went.
   The comment gate does not check this language yet, so comments still left
   in it cannot block these commits. For a long run, give each batch to a
   subagent (a `debt-payer` agent where the project has one).
3. Rerun `comment-debt --report <language>`. The scope is done when its area,
   file or kind no longer shows in the report: *By area*, *Every file*,
   *By kind*.
4. Only if the builder asks, open an issue for the remainder. Its body is the
   `--report` output, which names every file left. If GitHub refuses the body
   as too long (its limit is 65,536 characters), keep the report's sections
   above *Every file* in the body and post *Every file* in comments, in parts.
5. Run `qg setup --go --choose <id>`: it records the rest as debt and switches
   the language on. Run `comment-debt`: it passes. Commit `quality-gates.json`
   and `comment-debt.json`.

Done when the scope no longer shows in the report, the language is chosen,
`comment-debt` passes and the commits are made.

## Installing the commands

If `comment-debt` is missing, install with the install line in `/setup-standards`.
