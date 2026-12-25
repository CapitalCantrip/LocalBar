---
name: implement
description: "Implement a piece of work based on a spec or set of tickets."
disable-model-invocation: true
---

Implement the work described by the user in the spec or tickets.

Before the first test, check the issue or issues you are given against the *Boundary check: spec agreed* in the `standards` skill's `workflow.md`, yourself.

Use /tdd where possible, at pre-agreed seams.

Run typechecking regularly, single test files regularly, and the full test suite once at the end.

When the project has a `CODING_STANDARDS.md`, read it whole once and check your whole diff from the base branch against every rule in `CODING_STANDARDS.md`. Fix each rule the diff breaks, then run the full test suite and the project's gates again, and fix what fails before the review starts. When the project has no `CODING_STANDARDS.md`, skip this step and ask nothing.

Once done, use /review-against-spec to review the work.

Commit your work to the current branch.
