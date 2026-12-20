# Review checks

When reviewing a change, make every check on this page and put each check's
output line in the report. The review is done when each check has its line.
This page is the whole review baseline: the checks below, the reviewable
principles and the project's own rules.

## A test got weaker

A change can keep the suite green by making a test check less.

**Compare:** each test the diff changes or deletes with its previous version
at the fixed point (`git diff <fixed point>...HEAD -- <test files>`, old and
new side by side). Flag a test that now checks less:
- an exact value replaced by a type check;
- an assertion removed;
- a case dropped, from a table, a loop or the file.

Check also each accepted planted bug (equivalent mutant) in the change, where
a commit message or report says breaking the code left a test green and gives
a reason no input could tell the two apart: look for an input on which the
planted code and the real code differ. When one exists, the reason does not
hold and a test needs writing.

**Output line:** "no test got weaker", or which test got weaker and why, one
line each.

## Split to pass a gate

A split can clear a `cc-check` or `crap` failure without changing the code's
shape. [Fix order](principles/fix-order.md) names its signs.

**Compare:** each new function with one caller, added in the change that
cleared a CC or CRAP failure, with the function it was split from. Apply the
*deletion test* from the fix order: would inlining it make the caller harder
to read? When not, flag it. This is a judgement call, never hard.

**Output line:** "no split to pass a gate", or each function flagged and why.

## The reviewable principles

Some principles can be judged from a finished diff.

**Compare:** the diff with each of these principles:
- [test behaviour, not implementation](principles/test-behaviour-not-implementation.md);
- [boundary discipline](principles/boundary-discipline.md);
- [subtract before you add](principles/subtract-before-you-add.md);
- [explain the number](principles/explain-the-number.md);
- [make operations idempotent](principles/make-operations-idempotent.md);
- [minimise reader load](principles/minimise-reader-load.md).

**Output line:** "no principle broken", or each finding with the principle's
name.

## The project's rules

A project keeps the rules its reviews check in `CODING_STANDARDS.md` at its
root. Its format: short judgement rules, each numbered, with its **Reason** and
its **Source**; headings may group them. A rule keeps its number when others
are added or removed, so a citation stays true. A rule a script can check is a
gate and leaves the file, by the [promotion path](references/promotion-path.md).

**Compare:** the diff with every rule in `CODING_STANDARDS.md`. Each finding
cites the rule's number ("rule 12").

**Output line:** "no rule broken", or each finding with its rule number; "no
`CODING_STANDARDS.md`" when the project has none.
