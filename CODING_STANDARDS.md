# Coding standards

A project keeps the rules its reviews check in `CODING_STANDARDS.md` at its
root. Its format: short judgement rules, each numbered, with its **Reason** and
its **Source**; headings may group them. A rule keeps its number when others
are added or removed, so a citation stays true. A rule a script can check is a
gate and leaves the file, by the promotion path.

1. **A change to how a value is read covers every place that reads it.** Search
   for each reader of the value before changing one of them, and change them
   together or say why one stays as it is.
   **Reason:** two readers that disagree make LocalBar report something untrue.
   In the review of #159, accepting `[::1]` as this Mac in `is_this_machine` but
   not in `net::port_is_open` made `stop` report success while the port was
   still served.
   **Source:** the final review of #138, recorded in #176.
