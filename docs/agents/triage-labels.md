# Triage Labels

The skills speak in terms of five canonical triage roles. This file maps those roles to the actual label strings used in this repo's issue tracker.

| Label in mattpocock/skills | Label in our tracker | Meaning                                  |
| -------------------------- | -------------------- | ---------------------------------------- |
| `needs-triage`             | `needs-triage`       | Maintainer needs to evaluate this issue  |
| `needs-info`               | `needs-info`         | Waiting on reporter for more information |
| `ready-for-agent`          | `ready-for-agent`    | Fully specified, ready for an AFK agent  |
| `ready-for-human`          | `ready-for-human`    | Requires human implementation            |
| `wontfix`                  | `wontfix`            | Will not be actioned                     |

When a skill mentions a role (e.g. "apply the AFK-ready triage label"), use the corresponding label string from this table.

Edit the right-hand column to match whatever vocabulary you actually use.

## Before `ready-for-agent`

A brief that borrows a rule from another step or skill says what the rule
leads to here (a draft marked ready, a merge or a stop) whenever that differs
from where it came from (quality-gates#278: a brief borrowed `implement-spec`
step 8's re-check rules for own-PR review, where a clean round merges instead of
marking a draft ready, so the regression rule became a way to merge with a hard
finding open).

A brief that changes a skill's steps, an agent's loop or a hook carries a
scenario table: one row per case with its expected outcome, covering failure
and partial states (a CI failure after a clean round, a revert, a
half-installed state, a stop after round 4) as well as the happy paths. The
reviewer's real runs confirm the table rather than discover it (#278: the
reviewer's scratch-repo runs found the design gaps in rounds 1, 2 and 4).

A brief for code that writes into a project carries one scenario row for each
odd form in the project's rule on writing into a project, giving the exit code
and what is on disk afterwards.
