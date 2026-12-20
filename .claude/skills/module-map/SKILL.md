---
name: module-map
description: Propose a build's module map as a comment on the spec issue, then update the project's module map file once the builder agrees. Use after /to-spec and before /to-tickets on a build of four or more tickets or one that runs tickets in parallel, or when the user says "module map".
---

# Module map

A **module map** is the agreed list of a project's modules, what each hides
and how they connect; new code goes where it says. This skill settles the map
for one build before `/to-tickets` cuts it, so every implementer fills in a
module that already exists instead of inventing one. When a map is required,
what the comment holds, and how `implement-spec` and the agents use it:
[shaping a build](references/shaping-a-build.md).

Call the Skill tool with `codebase-design` for the vocabulary (module,
interface, depth, seam, adapter, the deletion test) and use its terms exactly.

## Steps

1. **Find the map file.** It is the file the project's `CLAUDE.md`, `AGENTS.md`
   or decisions index names as its module map, else `docs/module-map.md`. When
   none exists, this build's map becomes its first version, holding this
   build's modules and the existing modules they touch. Read its **Outside the
   map** section and leave those folders out of everything below. Done when
   you know the file's path, its modules and its excluded folders.
2. **Read the build.** The spec issue with its comments
   (`gh issue view <n> --comments`), `GLOSSARY.md`, the ADRs the spec touches,
   and the code in the modules the spec touches. Done when you can say, for each
   behaviour the spec asks for, which existing module would hold it or that none
   does.
3. **Draft the map for this build** in the comment's sections, in the
   reference's order. Name each module with a glossary term, and note each term
   that is new to `GLOSSARY.md` for step 6. Check the draft: one module per
   behaviour or user story in the spec, a module with one caller that fails the
   deletion test, or one concept spread over two modules means the grouping is
   wrong; regroup. Done when every behaviour in the spec has one home on the
   draft.
4. **Ask only where the spec leaves a real choice,** such as two places a
   concept could live. Put each to the builder in plain words with two or three
   options and a recommendation (`standards` skill, *ask the builder*), and
   record the answer under **Choices**. Done when no open choice is left in the
   draft.
5. **Post the comment** on the spec issue, headed `## Module map`, with the
   sections from step 3 and, last, this line:

   > **Skeleton ticket:** the first ticket creates every module on this map
   > with its interface in place (empty or raising), the adapters' scripted
   > stand-ins, and one end-to-end test through the tested interface. Every
   > later ticket fills in modules the walking skeleton already holds.

   `/to-tickets` reads the comments of the issue it is given, so it picks the
   map up when it is run with the spec issue's number.
   Done when the comment is posted and you have its link.
6. **Update the map file and the glossary once the builder agrees** the
   comment. Reply on the spec issue that the builder agreed the map, with the
   date. Then add the new modules, seams and adapters to the map file and amend
   the extended ones, in the file's own format, and add the new terms from
   step 3 to `GLOSSARY.md`. A folder may join **Outside the map** only with the
   builder's approval and a one-line reason. Commit both files, staging them by
   name. Done when the agreeing reply is posted and the file matches the
   agreed comment.

When the map changes during a build, run these steps again, but edit the
comment instead of step 5's post, as the reference's § The map comment says.

Done when the agreed map is on the spec issue and in the map file, and the next
step is `/to-tickets <spec issue>` with the skeleton ticket first.
