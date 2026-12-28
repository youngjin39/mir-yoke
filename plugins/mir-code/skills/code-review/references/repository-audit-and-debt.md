# Repository audit and shortcut debt

Inspired by DietrichGebert/ponytail at 09c434a.

## Audit

Use for an owner-requested audit of a whole repository. For a diff, apply points 2 and 3 to the changed paths
and their callers only.

1. Map entrypoints, dependencies, storage and the flows with the highest impact. In a large repository
   sample by risk.
2. State the load assumptions (users, input sizes, concurrency, deployment) and check hot-path work, repeated
   queries, unbounded growth and shared-state races against them. Keep measured slowness apart from a hypothesis.
3. Look for less code: work to remove, project code or built-ins to reuse. Before you call code unused,
   search the whole tree, including tests, config, fixtures and dynamic or string references; otherwise
   label it unproven.
4. Rank correctness, security and data safety before lean suggestions, each with the smallest remedy and the
   consequence of deferral. End with **Not checked:** unread paths, unrun checks and unknown load limits,
   even when no findings remain.

## The `shortcut:` comment

For an authorized, deliberate limitation:
`shortcut: <what is simplified>; ceiling: <supported limit>; upgrade trigger: <observable condition and next change>`.
Example: `shortcut: linear lookup; ceiling: 100 items; upgrade trigger: above 100 items, add an index`.
Never use it to waive security, protection of data, accessibility or an explicit requirement. A known limit is
no defect unless required use exceeds it.

To review the debt, search source comments for `shortcut:` and the older `ponytail:`. For each, record file and
line, limitation, ceiling, trigger and proposed change in the repository's existing debt record when writing is
authorized, otherwise in the review. Warn with **missing-trigger** when no observable trigger is given, report
a missing ceiling separately, and invent neither. Compare the ceilings with the expected load.
