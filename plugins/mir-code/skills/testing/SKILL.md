---
name: testing
description: "Write tests: code test first (TDD) or scenario tests. Measure performance: compare speed, memory use or two versions in a controlled experiment; on the owner's request also memory quality."
---

# Testing

## Procedure
1. Detect test framework (package.json scripts, config files).
2. Identify the smallest existing check that can fail for the changed behavior.
3. When `tasks/tdd.json` is already repository-owned, use it and the full category matrix only when
   breadth, risk, release, or restartability warrants it. Otherwise use the repository's existing
   ledger, if any.
4. Reuse existing coverage; add or extend tests only when the changed behavior lacks evidence.
5. Follow local test patterns and add only meaningful edge or boundary cases.
6. Run the selected commands. On failure, inspect the cause before deciding whether to fix, change approach, or return control.

## Test first (TDD)

For a bug, a rule, and each scenario row whose outcome is known beforehand. Settle the shape of the solution
first, then take one scenario at a time, not one line.

1. **Red.** Write the test, run it, and see it fail because the behaviour is missing, not because of an import or the setup.
2. **Green.** Write the least code that passes. Do not weaken, skip or delete the test, and do not write its
   values into the code. An expected value changes only when the requirement does; then say so in the report.
3. **Clean up while it is green:** names, repetition, and whether each part still has one purpose.
4. Before you trust the green, read the diff of the test files, and compare the number of tests that ran with the red run.

Not for a throwaway experiment, a matter of taste on the screen or thin glue to another program: check those
by a run after the change.

## Behaviour scenarios

When behaviour scenarios exist, map each row to a test through the production
route or a named platform check. Assert the expected visible and durable outcome,
and cover the opposite or neighbouring state. Use controlled completion order for
async rows. Where a producer is mocked, add one real-boundary check to confirm the
mock agrees with its real producer.

## Rules
- Test names: Follow the repository's established test-naming convention; only when none exists, use `should_return_X_when_Y`.
- Do not call a live external service from a test without authority. Where you mock one, add one real-boundary check or report that boundary as not checked.
- `planned` TDD categories may be used in a ledger but are not completion evidence.
- `not_applicable` requires a concrete reason.
- `pass` and `covered_existing` require runnable commands.
- A scenario row not executed at its boundary stays open and is reported in the request matrix.
- Judge a test by two imagined edits. Break the behaviour: it must fail. Change only the internals: it
  must pass. Rewrite or delete a test that does otherwise.
- Take the expected value from the requirement, never from the code under test or the reported defect.
  Pair "this never happens" with a case in which it does happen.

## Running the real app
Only when the change reaches what a person or another program uses: drive the changed flow in the running
app. For a GUI use a computer-use tool, when there is one, and attach a screenshot of each anomaly.
- Ready means usable, not only that a process answers.
- Take the route of a user, not internal setters or test-only endpoints. Record the action, the state after
  it and its side effects: files, rows, messages.
- Observe what a dry run or test mode really skips; its name is no evidence.
- Stop only what you started, and keep the evidence.
- When a stand-in replaced the real target, list what stays unverified.

## Output
Fill Coverage only from a coverage tool's output; otherwise write "not measured".
Report test totals and outcomes by file. For each failure, name the test, root cause and fix applied.

For an authorized comparison of performance or memory quality, read [controlled experiments](references/controlled-experiments.md).

Inspired by cursor/plugins at 3f7f415 (MIT, pstack by Lauren Tan).
