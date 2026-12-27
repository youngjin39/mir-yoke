# Repair a bug, reshape code

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).

## A bug whose cause is not known

1. Reproduce it on the surface where it was seen. When it does not come, tighten the conditions or
   add logging until it does.
2. List the possible causes. Each run is the one that rules out the most of them; read the actual
   state instead of guessing. Confirm the mechanism that is left before you change code.
3. Ask whether the state behind the symptom is legitimate. If it is, handle it where the code broke.
   If it should never exist, repair what produced it: a guard, a retry, a swallowed error or a
   clamped value there hides the bug.
4. Revert each change whose reason was refuted. "It might help" does not ship.
5. Look for the same fault in other places. When finding the cause took long, propose the cheap,
   lasting signal that would have shown it at once.

## A change of structure

When it is open what each part is for, settle that first: responsibilities, in `mir-core:design`.

1. Pin the behaviour first: a test, a snapshot or a comparison of old and new output that passes
   before anything moves. Type check and lint are no pin.
2. Remove what is dead or only forwards, then bring in the new shape, in steps that keep the pin green.
3. Without outside users, move every caller and delete the old path in the same change. With them,
   follow the compatibility rule of the repository.
4. After a rename or move, search strings, configuration, fixtures and prose as well as symbols, and
   run every test that names the old path.
5. A bug or a missing feature that shows up is a change of its own.
6. Keep the result only if a reader has fewer layers or less state to follow; otherwise revert it.
