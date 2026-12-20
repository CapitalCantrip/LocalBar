# Stop and report when a loop runs on

After an hour of work without a commit, stop and report to the builder before
continuing.

Count review rounds from the first review as round 1; each re-check of fixes
adds one. A finding's effect, not its `code-review` label, decides whether it
blocks: the `implement-spec` skill's *Review rounds* bullet
(`.claude/skills/implement-spec/SKILL.md`) sorts every finding into five kinds,
and only a hard finding, or a disagreement awaiting the builder, blocks. In
every round, a fix round fixes hard findings only and files each judgement call
as an issue. In every round, a round with no blocking
finding is clean once each of its findings is filed.

After round 4, with a hard finding still open, stop. Leave the pull request in
draft (or the ticket paused) and ask the builder, in the form *ask the builder*
sets out, whether to merge with the remaining findings filed and listed in the
pull request body, or to keep going. Say what the open findings risk and which
you recommend.

When two review rounds in a row end with hard findings, commits or not, run
the step-back check in that round's report:

1. Where did each hard finding come from: the original change, a fix made in an
   earlier round, or a gap in the agreed spec?
2. Is any paragraph, or in code any function, being reworked for the second time?
3. Would a different approach end it: going back to the agreed sentence,
   splitting off part of the change, or asking the builder about the spec?

When most hard findings came from earlier fixes or a spec gap, or a paragraph
or function is being reworked again, stop: leave the pull request in draft (or
the ticket paused) and ask the builder, in the form *ask the builder* sets out,
recommending one of those approaches. Otherwise carry on without waiting. `/retro` is the builder's to start after the pull request,
never a step in the loop.

**Why:** An agent in a loop of fix, review, fix looks busy and productive from
outside. The builder can't tell polish nobody agreed to from progress, and the
loop rarely ends on its own. A fix round always commits, so the commit count
alone never catches a review, fix, review loop. On one build every hard finding in
rounds 3 to 6 came from fixing an earlier judgement call.

**The report, for the hour stop, the round-4 stop and a step-back check that stops:**
- what is done;
- what is left, and your estimate of it;
- what you decided along the way that nobody asked for.

Then ask whether to continue, in the form *ask the builder* sets out. A commit
of a working step resets the hour; so does the builder's answer. A commit does
not reset the two-rounds count or the review round count.

**Enforced by:** nothing yet; a judgement call.

Source: [lessons from use](../references/principles-from-use.md), ADR-002.
