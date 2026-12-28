# Controlled experiments

Inspired by karpathy/autoresearch at 228791f.
Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
Inspired by xiaowu0162/LongMemEval-V2 at 2cc8c54.

Use for an authorized, bounded comparison, not for routine correctness checks.

1. Declare the mutable candidate, immutable evaluator and data, resource budget,
   hardware and runtime versions. Fix a finite experiment count or spending limit
   before Main dispatches any work.
2. Show that the evaluator separates an easy from a hard case, then freeze it.
   Measure an unchanged baseline first. Compare candidates using the same data,
   evaluator and conditions; record variation where repeated measurements are needed.
   Separate startup and evaluation overhead from the measured work. Equal wall time
   on different hardware does not prove comparable compute or performance.
3. Append to the target's existing evidence log: candidate identity, hypothesis,
   metric and units, resource use, conditions and outcome. Record crashes as failed
   attempts; never encode them as an apparently superior metric. If a run
   exceeds its declared budget or timeout, stop it and record a failed attempt;
   never score it.
   Change one thing in each attempt; keep it past the noise with green tests, else
   revert it in full. Try the cheapest kind first: drop the work, do it once, less
   often, later, concurrently, and only then make it faster.
4. Weigh measured gain against complexity and maintenance cost. Main recommends the
   disposition and owns dispatch under the target's authority; a metric alone does
   not select, retain or authorize a change.

Before you report a number, rule out that it measured something else:

- The work happened inside the timed part, and its output is correct. Count errors;
  rejections are fast and retries are slow.
- Every side ran with production settings. One side on defaults compares settings.
- The sides alternated, at least five runs each. Give the median and range; a gap
  smaller than the spread is no measurable difference.
- The gain is possible: removing a part that takes 10% of the time gives at most 11%.
- You can name what limits the result, from a profile or counters of a separate run.
  Without that, the verdict is inconclusive.

## Memory quality

Only when the owner asks for it, and with confirmed access to the histories. Compare a run without memory and one with the candidate memory on the same
cases, reader and context limit. Include changed facts, false premises and exceptions of one environment, with
synthetic or redacted histories. Keep answers, labels and case notes out of everything the retriever can read,
file names and alt text included. The comparison inserts, merges and deletes nothing in a live store, and
installs no adapter without authorization. Bundle no benchmark data: its rights are separate from the code licence.

Never disable a permission, go on without a limit or change the model. Outside the authorized experiment, never
commit, reset or keep a candidate on your own.
