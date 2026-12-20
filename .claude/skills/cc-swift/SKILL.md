---
name: cc-swift
description: >
  Swift complexity check via SwiftLint and crap --lang swift (lizard); flags functions above the threshold and proposes refactors.
---

# /cc-swift — Swift Cyclomatic Complexity Check

Runs SwiftLint (if configured) and/or `crap --lang swift` (lizard) against
Swift source files and reports functions above the complexity threshold.

## Invocation

```
/cc-swift [Sources dir]
```

## Steps

1. Locate the Swift source directory (typically `Sources/`). The tool looks only at the [files in scope](references/files-in-scope.md), the files git would commit less the choice file's exclusions, and follows symlinked folders by the [symlink rule](references/symlinked-folders.md). If source you expected is missing, check `.gitignore` and `exclude` in `quality-gates.json`. A last `Skipped N folder(s):` line names folders marked `(already scanned)`: each was scanned once and is not lost source.
2. **If a `.swiftlint.yml` is present**, run SwiftLint first:
   ```bash
   swiftlint lint --reporter emoji
   # or if Makefile has the target:
   make lint-swift
   ```
3. **Always** run lizard for raw CC numbers:
   ```bash
   crap --lang swift <Sources dir> --no-coverage
   ```
   With tests, swap `--no-coverage` for coverage so the CRAP column is a gate: `--xcresult <path>` for an Xcode project's `.xcresult` bundle, or, in a SwiftPM package, run `swift test --enable-code-coverage` and pass `--llvm-cov-json "$(swift test --show-codecov-path)"`; for either, measure coverage in the checkout where `crap` runs, since a report file counts only at the exact path `crap` scans
4. Report SwiftLint warnings (CC > 6) and errors (CC > 8). With `--no-coverage`, lizard's CRAP column is a worst-case ranking, not a gate: every function at CC 3 or above "fails" it
   Which Swift initialisers and accessors become Functions, including `init?` and `private(set)`: [how lizard reads Swift](references/swift-reading.md).
5. For each violation propose a refactor by the [fix order](../standards/principles/fix-order.md); break up long `switch` bodies; give a large `body` computed property a `@ViewBuilder` for each real view

## Thresholds

| CC  | SwiftLint rule | Action |
|-----|----------------|--------|
| ≤ 6 | ok | none |
| 7–8 | warning | note it; refactor if you are in the function anyway |
| > 8 | error — blocks build | fix now |

The project's `.swiftlint.yml` should hold:

```yaml
cyclomatic_complexity:
  warning: 6
  error: 8
  ignores_case_statements: true
```

`ignores_case_statements: true` stops an exhaustive `switch` over an enum from
counting one per case (the [complexity ceiling](references/complexity-ceiling.md)). If a project's file disagrees, report it.

## Recording existing debt

A function already over the limit gets `// swiftlint:disable:next cyclomatic_complexity` above it. With `no-comments-swift` chosen, `comment-debt` counts that line as a silencer, held in `silencer-baseline.json`; without it the line goes uncounted. `/setup-standards` step 3 gives the commands that record the lines. A disable added once the file is recorded fails the gate: fix the function.

lizard, which `crap --lang swift` runs, drops the next function that ends after a `// #lizard forgive` comment, so `crap` never scores it. Add none: with `no-comments-swift` chosen `comment-debt` counts it as a silencer too, in the same baseline, and a new one fails the gate.

A comment containing `GENERATED CODE` makes lizard stop reading the file there, so `crap --lang swift` names the file `UNMEASURED` and fails; the [complexity ceiling](references/complexity-ceiling.md) says what is scored and how to clear it.

Done when `comment-debt` passes with the disable lines in place (with `no-comments-swift` chosen) and `swiftlint lint` reports no error.

## Architectural constraints — apply when writing new Swift in this session

- Maximum CC: 8 (agent ceiling: the [complexity ceiling](references/complexity-ceiling.md))
- Write the function, then apply the [fix order](../standards/principles/fix-order.md) if it fails the gate
- Flatten control flow: guard/early return over nested `if` branches
- SwiftUI views: a large `body` computed property gets a `@ViewBuilder` for each real view, by the [fix order](../standards/principles/fix-order.md)

## Review rule

In Swift, a new or changed closure (including a trailing closure or a nested `func`) that contains a branch has a test that runs it. It is a judgement call in review, not a gate. The reason differs by kind:

- A closure: the CRAP gate does not count a closure's lines against the function that holds it, so an untested closure passes inside a tested holder (until quality-gates issue #53). A closure that no function holds (file scope, a stored property, a `lazy var`) is not scored at all.
- A nested `func`: the CRAP gate scores it on its own and fails an untested one with two or more branches. A small one (a single branch, CRAP 6) can still pass untested, which is why the rule asks for a test for it too.

## Dependencies

```bash
brew install swiftlint          # CC linting
xcode-select --install          # xcrun xccov for --xcresult coverage (optional); lizard ships with quality-gates
```

## Installing the commands

`cc-check`, `crap` and `comment-debt` come from the quality-gates Python package. If one is missing, install with the install line in `/setup-standards`.
