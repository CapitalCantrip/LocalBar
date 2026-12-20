# Fix order

When a function fails `cc-check` or `crap`, try the fixes in this order and
stop at the first that clears the gate.

**Why:** A split lowers each piece's score and leaves the branches where they
were: two untested branches fail CRAP in one function and pass in two
functions of one branch each. The gate goes green, a rule written in several
places stays that way, and the reader follows a call per piece.

**The order:**
1. **Delete branches.** Remove dead paths, replace an if/elif chain with a
   lookup table, return early in place of nesting.
2. **One rule, one home.** A check written in several places becomes one
   function that each place calls. Copies drift: three split-out number checks
   once disagreed about `True`.
3. **Check input once, where it enters.** Inner code takes the checked value
   and stops re-checking it.
4. **For CRAP, write the missing test.** Coverage is the driver when CC is
   moderate and the function is untested.
5. **Split along a real idea, by the deletion test.** Keep the new function
   only if inlining it would make the caller harder to read.

**Signs of a split made to pass the gate:**
- a name like `_handle_rest` or `_step_two`;
- one caller;
- a long argument list passed straight through;
- pieces that only make sense read in order.

A piece with a sign goes back into its caller, and the fix returns to step 1.

**Stop:** the gate passes and every function you added or kept passes the
deletion test.

**Enforced by:** nothing yet; a judgement call. `cc-check` and `crap` see the
score and cannot see why a function was split.

Source: the AgenticOS review of its four files with the most single-caller
helpers (2026-11-24), quality-gates #228.
