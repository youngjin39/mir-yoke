# Settings of a project for `mir executor`

Reference for a project that changes how [`mir executor`](mir-executor-sync.md) treats its jobs. A
project that sets nothing gets the defaults and needs none of this.

What this page says about Python hooks, dispatch, finalization and a Python command is about a project
that still holds its own copy of `tools/mir_executor/`. Mir Yoke no longer has that package, and
`mir executor` of an account refuses a project whose `local.py` is active.

| Place | Holds |
|---|---|
| `config/mir-executor.local.json` | data: verifiers, limits, retention, environment, and the section `native_policy` |
| `tools/mir_executor/local.py` | Python hooks of a project that carries the Python executor |

The keys of the JSON file are `verifiers` (an ID for each argv list), `codex_sandbox_default`,
`require_review`, `max_codex_attempts_cap`, `artifact_retention_days`, `child_env_filter`,
`child_env_extra_keys`, `input_limit_bytes`, `timeout_seconds_range`, `verifier_env`,
`python_local_hooks` and `native_policy`. A verifier runs its registered argv, never a shell string from
a brief.

`python_local_hooks: false` turns `local.py` off for the routing of native hooks, for the Python API and
for the choice of the status facade. The key takes a boolean and needs the file to be there. Any other
value ends the command as a configuration error.

## Declared policy: `native_policy`

`native_policy` is an optional section of the local JSON. Its closed
version 1 schema is validated eagerly; keys outside this section retain their
legacy semantics. Absence preserves the Python bridge path. For example:

```json
{"native_policy":{"version":1,"target_admission":{"family":{"mode":"reject","failure":{"kind":"ValueError","message":"Family selection is unavailable"}}}}}
```

Declaring `native_policy` requires a pinned native executor that supports the
declared version and sections. The Python command entry points refuse execute
(including background and dispatch) and resume with exit 1 before local imports,
hooks, writer leases, worktrees, job writes or provider launch. This applies to
explicit targets, restored resume targets, and an invoking Git home whose
cross-repository authorization would otherwise run. Declaration presence is
sufficient; empty or invalid declarations do not enable Python fallback. A
missing pin, Python implementation selector, or native decline before ownership
therefore ends in a clear native-required refusal; malformed arguments and
`--help` are reported by the common argument parser first (exit 2 or 0, no
effect, local options not loaded). Once native execution claims
ownership, its result is final and is never retried in Python.

Same-repository status, result and list-jobs remain available, as do cancel,
common help and the sweep of the project's own copy (dry-run or apply): they do
not use native-owned command hooks. Python skips local option registration for
these native-policy targets.
Cross-repository commands still refuse when their invoking Git home declares
native policy, because they would consult that home's authorization hook.
Native policy-resolve remains a common read-only policy query. The guard belongs
only to Python command entry points; configuration readers, the persistent
local bridge and native Python helpers remain usable for uncovered hooks.

A pinned binary that is older than this section runs a command without the declared policy. Pin a
supporting program before you declare it.

Version 1 also accepts optional `verifier_aliases`:
`{"configuration_root":"initial"}` reads the original pre_execute root's
`verifiers`; `{"configuration_root":"target"}` reads the resolved family
target's configuration. Mapping runs after target admission and before later
verifier validation. IDs remain unchanged; only exact POSIX Python shlex argv
matches (comments disabled) map to IDs. Malformed or unknown text is preserved.
Duplicate argv entries select the last ID in JSON insertion order. An absent
section does not map commands. Both sections own `pre_execute`; retaining that
hook in local Python fails closed before import. Other consumer hook behavior
still needs its own native replacement before adoption.

Version 1 also accepts finite brief and result sections:

```json
{"native_policy":{"version":1,"brief_profile":{"name":"closed_verifier_v2","input_limit_bytes":1048576},"brief_controls":{"mode":"brief_owned"},"result_policy":{"provider_output":"sanitize_persisted_text","attempt_artifact":"result_json"}}}
```

`brief_profile` owns `validate_brief`. Named profiles `base_v1` and
`closed_verifier_v2` retain their respective DispatchBrief version, required
field, extra-field, verifier, source plan and derived resume path rules.
The latter permits v1 diagnostic loading. An optional positive
`input_limit_bytes` bounds UTF-8 file input before parsing. Plain prompt text
passes through by default. Optional `input_bound: "expanded_goal"` (base_v1
only) checks the validated goal or plain prompt against the top-level
`input_limit_bytes`, with the exact UTF-8 size in the refusal. Schema
validation precedes this bound; the raw-file cap remains independent. Dispatch
file inputs are checked during preparation; dispatch text is checked again
after job insertion, before worktree/provider creation. Plain text preparation
only validates when a Python `render_brief` is advertised. Background execute
does not invoke brief validation. The existing positive-integer raw Codex
argument/file cap still runs before these hooks and can refuse plain inputs
earlier. No executable validators are accepted.

`brief_profile: {"name":"development_packet_v1"}` owns `validate_brief`
and `render_brief` for typed development packets. File inputs first use the
`base_v1` DispatchBrief loader; the validated `expanded_goal` must contain a
`mir.development-packet/1` object. Plain inputs carry that object directly.
Closed fields, nested duplicate keys, bounded printable task text, kind,
reference count, verifier IDs and optional agent names follow the captured
packet contract. `development_packet.ref_prefixes` and `verifiers` come from
the target's `config/mir-executor.local.json`. References use lexical prefix
and symbol checks, Git tracked-path checks and regular-file metadata; reference
bodies are never read. Direct symlinks fail; ancestor symlinks retain the
captured behavior. File input fills an absent `target_agent` from the outer
brief, preserving explicit null or conflicting values. Rendering sorts keys,
preserves Unicode, uses Python's default JSON separators and adds no newline.
This profile does not own `pre_execute`: retain the target's complete Python
argv fence, family/backend decisions and verifier mapping. Duplicate Python
validation/render exports fail closed. Undeclared targets keep their hooks.
Task printability uses the captured CPython Unicode 15.0.0 table; the packet
contract does not casefold text. Lone surrogate
escapes, nonfinite or out-of-range JSON numbers and JSON nesting beyond the
native parser limit decline to Python before importing target hooks or claiming
command ownership. Execute checks shell-extracted prompts, raw input files and
both the outer brief and its packet text. Resume checks saved argv and the
effective saved brief using the read-only registry path before authorization.

Optional `job_identity: {"name":"codex_mcp_v1","package":"owner-package",
"package_version":"owner-supplied-version"}` owns `job_identity` for dispatch
and background execute. It records the exact prompt UTF-8 SHA-256, the explicit
package/version, `codex-mcp:tools/codex`, `none-v1-usage-alerting-only`, and the
supplied model (including an empty string). A null model uses
`codex-config-default` for dispatch or `policy-or-config-default` otherwise.
The identity string uses sorted keys and Python's default ASCII JSON encoding
and separators. The owner must supply the version matching its Python package
metadata, or explicitly `unknown` for a missing distribution. Without
`package_version`, native does not own this hook: retain the Python export.
Native never infers a consumer package version from its own binary.

`brief_controls: {"mode":"brief_owned"}` requires `brief_profile` and owns
`pre_execute`. Repository
admission precedes brief validation, v1 refusal, prompt argument refusal,
allowlist refusal and verifier refusal, in that order, before job/worktree
creation. The brief supplies merge paths and verifier IDs. Resume accepts
restored lists only when they equal the brief exactly, including order;
explicitly empty lists are checked too. Successful validation is cached for
the invocation by resolved path and SHA-256.

Alternatively, `brief_controls: {"mode":"resume_fill"}` requires
`brief_profile: {"name":"base_v1"}` and
`verifier_aliases: {"configuration_root":"initial"}`.
It owns the complete `pre_execute` hook. Only resume with a brief loads it,
including when both controls are supplied. Missing or empty merge paths are
filled first, then missing or empty verification commands. Supplied paths are
preserved. Scope entries are stripped, terminal `/**` becomes `/`, and safe
relative POSIX prefixes are deduplicated in order. Absolute paths, Windows
drives/UNC/backslashes, parent segments and `*?[` globs are refused. Empty or
unspecified scope and empty/blank commands are refused. OSError/ValueError
failures (including schema/JSON errors) during loading and filling
emit `[mir_executor] resume brief error: {message}\n` and exit with status 1.
Verifier alias mapping follows filling, including for supplied commands.
TypeError from a non-object JSON brief propagates without that wrapper.
Initial execution only maps verifiers. For requested/restored backend routing,
compose with `agent_route.requested_backend: true`; admission retains that
backend for the existing native route resolver. Remove native-owned Python
exports before declaring these fields. Audit and budget callbacks remain owned
by the consumer's Python adapter.

`brief_profile: {"name":"execution_v1"}` owns `validate_brief` and
`render_brief`. It preserves bounded ASCII identifiers, nullable `phase_id`,
ordered tuple duplicate/blank diagnostics, confined POSIX references and TDD
fragments. Plain text passes through. Rendering uses schema field order,
two-space indentation and literal Unicode in the complete typed contract.

`brief_controls: {"mode":"execution_subset"}` requires `execution_v1` and
`verifier_aliases: {"configuration_root":"target"}` and an explicit
`target_admission.family` resolution policy (an empty alias map is valid).
It owns `pre_execute`: family resolution precedes verifier mapping,
then dispatch brief loading, resolved resume-path equality, agent-profile
existence, optional TDD-change membership, subset scope and declared command
or registered argv checks, in that order. Loading/binding OSError/ValueError
diagnostics receive the `DispatchBrief error: ` prefix. Controls are preserved
apart from verifier aliases. No brief is loaded outside brief dispatch.

Preparation explicitly supplies the active instruction to the invocation's
hook session, replacing the Python rendering cache. Initial execution selects
the prompt from argv or the input file; resume selects persisted job argv.
Empty prompts use the goal. Rendering consumes that instruction once for the
resolved resume path; subsequent rendering falls back to the goal. Native
ownership rejects duplicate Python exports before importing them. Durable
dispatch logging and other consumer callbacks remain Python-owned.

`brief_profile: {"name":"capability_v1"}` owns `validate_brief` and
`render_brief`. It extends `base_v1` with nonempty canonical capability slugs
(default `bounded_review`), rejects blank goals, and authorizes file briefs
against `.mir/repo-profile.toml`. Required lists are `paths.code_paths` and
`execution.codex_allowed_modes`; optional lists are `paths.protected_paths`
and `execution.codex_blocked_modes`. Safe relative patterns use static-prefix
containment/intersection; slash-free protected names match at any depth.
Blocked capabilities are reported before unknown capabilities with
`DispatchBriefPolicyError`. Plain prompts pass through. Markdown preserves
Unicode, empty sections, declared order and the final newline.

Compose with `brief_controls: {"mode":"authorized_exact"}` and initial
`verifier_aliases` to own the complete `pre_execute` hook. Supplied verifiers
are mapped first, then dispatch briefs are loaded and authorized again.
Nonempty explicit scope must equal the ordered brief scope; brief commands
are mapped, unregistered IDs refused, then nonempty explicit verifiers must
equal that ordered list. Success sets paths, verifier IDs and
`dispatch_capabilities`, on both initial and resumed dispatch.
`job_identity: {"name":"scope_capabilities_v1"}` owns `job_identity`,
returning null outside brief dispatch and otherwise ordered `owned_scope`,
`capabilities` JSON with ASCII escaping and Python default separators.
Remove all four corresponding Python exports when declaring all three
selectors. Consumer run-ledger event and attempt callbacks remain Python.

`result_policy` accepts the two optional selectors shown above, owning
`after_provider_call` and `after_run`, respectively. Provider sanitization
applies to CodexAttempt only, shares registry redaction and its 16384-character
bound, and replaces the result only when stdout or stderr changes. The fixed
result.json artifact contains ordered exit_code, error_sig, stdout, stderr,
lane_unavailable, retryable and nullable blocked_reason fields. It uses UTF-8,
two-space indentation, a trailing newline and POSIX mode 0600.

Retained local Python exports for owned hooks fail closed. Python CLI and API
entry points continue refusing these sections; hooks-only API support does
not enable brief or result policies.

Version 1 accepts optional `agent_route` for native local route selection:

```json
{"native_policy":{"version":1,"agent_route":{"source":"codex","criteria":"declared","backend":"policy","sandbox":"read_only","invalid_lock":"empty","requested_backend":true}}}
```

Required fields are `source` (`claude` Markdown or `codex` TOML), `criteria`
(`defer` to the common resolver when the lock names the agent, `declared` to
select a category only when declared, or `default` to use `implementation`
when absent), `backend` (`policy` or `codex`), `sandbox`, and `invalid_lock`
(`empty` or `error`). Optional `names` is an exact allowlist; optional
`name_filter: true` accepts `[a-z0-9][a-z0-9-]*`. Optional
`requested_backend: true` includes the explicit or restored resume backend in
policy precedence; its default is false. Policy resolution reuses the common
loader, including project declarations and force modes.

Claude profiles use the common dispatch instructions, raw definition bytes for
the hash, and `sandbox: "unset"`. Codex profiles use their developer instructions
and `sandbox: "read_only"` to preserve raw bytes/instructions and narrow only
read-only declarations, or `sandbox: "double_opt_in"` to require and trim the
instructions, hash normalized text, and default to workspace-write. Widening
requires both the definition and `codex_sandbox_default` to declare
danger-full-access. Common read-only constraints still apply after selection.
Unknown fields, invalid values, and incompatible source/sandbox pairs fail
closed. A retained Python `resolve_agent_route` also fails closed before import.
Agent-only policies may omit `target_admission`; this preserves existing
Python `pre_execute`. A present `target_admission` retains its ownership of
`pre_execute`, including an empty object. Omitting `agent_route` preserves the
existing route resolver. These options do not register CLI flags or replace
other local hook state or brief validation.

Version 1 accepts optional `hooks` for an explicitly pinned native hook host:

```json
{"native_policy":{"version":1,"hooks":{"executable":"tools/hook-host","argv":[],"sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","hooks":["writer_scope","on_job_event"]}}}
```

The section requires exactly `executable`, `argv`, `sha256`, and `hooks`.
`executable` is a nonempty repository-relative path without NUL or `.`/`..`
components or platform path anchors. `argv` is an array of strings without
NUL, including an empty array. `sha256`
contains exactly 64 hexadecimal characters. `hooks` is a nonempty list of
unique names drawn from `writer_scope` and `on_job_event`. Unknown fields,
unsupported hook names, duplicate names, and invalid types fail closed.
Hooks-only policies may omit `target_admission`, preserving Python
`pre_execute`. Declared hook names become native-owned; a retained Python
definition or reference fails closed before import. Omitting `hooks` preserves
existing behavior. The Python configuration reader validates this declaration
but does not implement the native host transport.

After an alias selects another repository, that target's `hooks` declaration
and `local.py` alone determine writer/event ownership. The initial repository's
hook host is not started. Target Python hooks remain available when only the
initial repository declares them native; a target native declaration rejects
duplicate Python exports, including computed exports revealed by bridge hello,
before starting its native host or invoking a hook. The initial declarative
admission, verifier-alias and route-policy coverage retains its cross-root
duplicate-ownership checks.

`family` supports `reject`, `alias_map`, and `require_current`. Alias maps are
explicit slug-to-path objects; relative paths resolve against the configuration
repository. Normalization is `exact` (default), `strip_lower`, or
`lower_underscores`. An explicit `unavailable` failure preserves a missing
resolver without discovering a registry. `unknown` and `unknown_key_error`
preserve lookup diagnostics. `root_conflict` restricts an alias to the requested
root or invoking cwd; `require_current` requires the family root to equal the
configuration root. `repository_local` checks equality with the invoking cwd's
Git root. `authorize_target: true` applies guards to cross-target admission.
Failures declare `kind`, `message`, and optional emitted `stderr`; diagnostic
templates cannot execute code. Successful aliases resolve before writer scope
and trigger target reauthorization. Covered hook names referenced in `local.py`
are conservatively rejected before import, including aliases and conditional
definitions. Remove Python admission hooks when adopting this section;
unrelated hooks continue through the bridge.

## Local Python hooks

Define only needed hooks in `local.py`. Execution hooks load from the explicit
target root. The sole admission exception is the optional home-owned guard below.

- `authorize_target(home_root, target_root, args)` belongs to the repository
  containing the running `tools/mir_executor` package. The package's resolved
  location determines home, independently of CWD; its parent must be the Git root.
  A package outside a Git root has no home guard. When home differs from the target,
  the CLI calls this hook before importing target `local.py`, registering target
  options, taking a target writer scope, inserting a job or dispatching. The first
  call receives parsed common CLI options; target-specific options are registered
  only after admission. A hook exception refuses the run with exit 1 and a clear
  stderr message. The target's `authorize_target` is never used for admission.
  Same-home execution and an absent home hook retain existing behavior.
  `pre_execute` root changes and saved resume targets are checked before their
  hooks or dispatch can run.

- `register_execute_options(parser)` adds execute flags.
- `pre_execute(args, repo_root)` validates or fills parsed options, including
  `args.repo_root`. It is loaded from the initial root (the bootstrap adapter).
  Execute resolves the selected root and checks that Git recognizes it as a working
  repository after this hook, before reading target-local input limits or dispatching.
- `writer_scope(repo_root)` returns a context manager; default is a no-op. The
  execution layer holds it for dispatch and finalization, write-capable direct
  provider runners, `MirExecutor.run_codex` / `run_codex_async` / `run_agent_async`,
  and ledger writes. Read-only direct provider routes skip acquisition. Nested
  calls share the lease through a context variable, including worker threads
  inherited from async calls, so an existing CLI lease is acquired only once.
  Independent execution contexts still acquire the local lease separately.
- `resolve_agent_route(repo_root, name)` returns an `AgentRoute` override, or `None`
  to use the common resolver. After the hook returns, common code enforces
  `read-only` when the target Markdown definition denies both `Write` and `Edit`,
  or the target is `codex-final-reviewer`. This also makes expect-changes false;
  a hook cannot widen these agents, but may narrow any other agent.
- `resolve_route_key(repo_root, key)` returns `(model, effort)`.
- `validate_brief(brief, repo_root)` accepts a JSON file Path or plain prompt text.
  A file hook may return a typed object/dict containing `expanded_goal`.
- `render_brief(validated, repo_root)` receives that validation result and returns
  a string for dispatch `brief_text`, or `None` to retain the original prompt.
  Plain-text validation is performed before rendering when this hook is present.
  Without it, the existing validation calls and prompt behavior are preserved.
- `job_identity(args, repo_root, prompt, model)` returns a JSON string or `None`.
  Its result fills `JobRecord.identity_json` at both dispatch and background inserts;
  `model` is the resolved model and `prompt` is the execution prompt.
- `on_job_event(event, payload)` observes the lifecycle described below.
- `before_run(worktree, attempt)` and `after_run(worktree, attempt, result)` wrap
  each attempt.
- `after_provider_call(result, metadata)` observes each returned provider result,
  including mapped provider errors and read-only reviewers. The result is a
  `SubprocessResult` for direct executor calls or `CodexAttempt` for dispatch.
  Return `None` to keep it, or return a replacement of the same type. A local
  budget rule can replace `exit_code` with `2` while preserving `stdout`.
  Metadata keys are `prompt_sha256`, `model`, `reasoning_effort`, `tool_version`,
  `attempt`, `elapsed_seconds` and `token_usage`. The model is provider-confirmed
  when reported, otherwise the requested model. Unknown tool versions and usage
  are `None`; reported token counts use `input_tokens`, `output_tokens` and
  `total_tokens`. App-server token-usage notifications and completion metadata
  are collected, using the last turn's counters when present. Built-in runners
  call this hook once even when invoked through `run_dispatch`; custom runners
  are observed by `run_dispatch`. Raised exceptions retain their existing API.

`timeout_seconds_range: [min, max]` optionally bounds non-null hard timeouts,
including CLI execution, direct executor calls, dispatch/review runners,
verification, finalization locks and restored resume options. Both endpoints must
be finite positive numbers, ordered from minimum to maximum; bounds are inclusive.
`None` remains an optional timeout. Resume validates saved values and explicit
overrides before dispatch, even when its stored options skip `pre_execute`.
Without this key, each entry point retains its previous timeout validation.

A brief's `target_agent` selects the common resolver and its target-local route
hook. A non-null local route wins subject to the common read-only invariant above.
Otherwise, the common resolver reads
`.claude/agents/<target_agent>.md`: frontmatter declares `execution_backend`,
`model` and optional `effort`; the body supplies base instructions. Denying both
`Write` and `Edit` through `disallowedTools` makes the route read-only. Codex
routes use the deployed lock's `agent_criteria[<target_agent>].category`, defaulting
to `implementation`, to resolve model/effort from policy. An optional matching
`.codex/agents/<target_agent>.toml` supplies Codex instructions and sandbox;
it cannot relax the Markdown definition's read-only restriction. Definition path
and SHA256 identify the instructions used. A name without a
Markdown definition is refused, even when the local hook returns a route: no prompt
is rendered and no provider starts. A built-in operation needs no definition. The
writer scope, `pre_execute` and a configured `validate_brief` run before the refusal.
CLI dispatch forwards the route to the provider builder, honors its backend,
base instructions and sandbox, and derives `expect_changes` from the route.
A `read-only` route uses the read-only sandbox; Claude receives `--agent`.
Explicit model/effort options override route values; omitted route values retain
the policy selection. Forced modes select their backend unconditionally; the agent
backend overrides project and default backends. An explicit `--execution-backend`
overrides the agent backend only when
the policy permits user selection and its resolution order selects `user_command`;
forced modes and `per_project` ignore this flag. `MirExecutor` accepts optional `target_agent` and
`agent_route` constructor arguments, and `run_agent_async(codex_args,
timeout_seconds=None)` selects the declared Codex or Claude backend. Conflicting
agent identities fail before execution. `DispatchOutcome.stderr` preserves the
last attempt's diagnostics for programmatic callers.

For an application-specific `--route`, add the flag in `register_execute_options`.
Have `pre_execute` reject conflicting explicit route/model flags and use
`resolve_route_key` for the application's model/effort pair. Its route table stays
in the deployed policy lock; application imports stay in `local.py`. Yoke's local
hook preserves its Pydantic `DispatchBrief` schema. Common code needs no application
imports and accepts a JSON object with a nonempty `expanded_goal`.

## Lifecycle events and resume integrity

`on_job_event` is optional and called through the local-hook adapter. Payloads use
Python objects: `args` is the parsed Namespace, and repository/database paths are
Paths. A local hook owns any serialization or durable application event log.

| Event | Minimum payload |
| --- | --- |
| `job_inserted` | `job_id`, `path` (`dispatch` or `background`), `args`, `repo_root`, `jobs_db` |
| `job_resumed` | `job_id`, `path` (`resume`), `args`, `repo_root`, `jobs_db`, `dispatch_options` (stored options object, or `None` for legacy rows) |
| `dispatch_state` | `job_id`, `dispatch_id`, `state`, `evidence` |
| `dispatch_finalized` | `job_id`, `dispatch_id`, `status` (dispatch outcome), `finalize_action`, `merged_files`, `reason`, `review_evidence` |
| `dispatch_failed` | `job_id`, `dispatch_id` (possibly `None`), `error_type`, `message` |

Insertion events fire after each new row is inserted and before dispatch/background
execution. A resume reuses the original row and does not emit `job_inserted`.
It emits `job_resumed` before re-dispatching, after the brief-digest check passes.
A refused resume emits no `job_resumed`.
Dispatch state reaches local code only as `on_job_event("dispatch_state", ...)`. The job context associates resumed
attempts with the original job ID and the new dispatch ID. Direct dispatch calls
without a registered job use `job_id=None`. The observer also receives
`started` after worktree creation and `running` before each attempt; these events are
extra. Finalized events fire after
`finalize_dispatch`; durable reviewer JSON is included when available, otherwise
`review_evidence=None`. Dispatch exceptions, including worktree-creation failures,
emit `dispatch_failed`.

An exception in `job_inserted` or `job_resumed` aborts before execution and marks the job
failed. Exceptions in subsequent `on_job_event` calls are printed on stderr and
appended to the job's reason (`JobRecord.stderr`). They do not change an already
successful merge or its completed job status. An exception in the failure observer
is also recorded alongside the original dispatch error. Other existing local-hook
error behavior is unchanged.

New dispatch rows persist one nullable `dispatch_options_json` column. Opening an
existing database for writes adds it without rewriting old rows; read-only legacy
reads remain supported. The JSON stores the absolute brief path and SHA256, allow
paths, verifier IDs, expect-changes, the original change ID (including `None`),
category, resolved model/effort/backend, requested timeout (including `None`), and
retry, artifact, finalize-lock and stall-timeout options. Existing row fields retain
the advisory monitoring threshold and harness permissions.

Resume checks the stored brief digest before hooks or execution and refuses a
changed or missing file without incrementing the resume counter or changing job
status. It restores saved options, including verifier IDs, before re-dispatching.
Resume restores the saved requested timeout exactly: omitting `--timeout` at the
original dispatch keeps no hard limit on resume. An explicit resume `--timeout`
overrides that value. A legacy row with no stored timeout retains the previous
resume behavior. Resume does not turn a synthetic dispatch change ID into a ledger ID.

Job persistence redacts and bounds each Codex argument as well as stdout/stderr,
including entire PEM private-key blocks. Writable registry opens restrict the
database and existing SQLite `-wal`, `-shm` and `-journal` files to mode `0600`;
new databases are created with that mode. Read-only opens do not change permissions.
Ledger updates preserve verifier IDs in `command` and store the actual executed
argument list separately as `executed_argv`, alongside result status and notes.
Background provider exceptions and ledger-validation failures persist status
`failed`, `exit_code=1`, redacted stderr and `completed_at` before the CLI exits.

## Verifier environment

Local JSON `verifier_env` defaults to `"inherit"`, retaining the current verifier
environment and credential filtering. Set it to `"isolated"` to give each verifier
invocation a fresh temporary HOME and a temporary `UV_CACHE_DIR` inside that HOME.
Both directories are removed after success, failure, timeout or a process exception.
Other values are refused.

The isolated environment retains only inherited PATH, LANG, all `LC_*` variables,
TMPDIR and names explicitly listed in `child_env_extra_keys`. HOME and UV_CACHE_DIR
always use the temporary paths, even if listed as extra keys. Provider credentials,
Codex configuration and event destinations are absent unless explicitly allowlisted.
This setting applies to merge-gate verifiers only; provider environments are unchanged.

## Native command hooks (`mir-executor.hooks@1`)

The optional `native_policy.hooks` host is consumer-owned. Yoke supplies the
transport and owns neither its state nor its lease implementation. The executor
resolves admission configuration, the target and invoking-home authorization
before starting the executable. After an alias resolves, command-hook ownership
comes from the selected target's configuration; initial declarative admission
retains its existing scope. It checks the executable's SHA-256 before spawn,
rejects symlink path components, passes argv directly, and preserves the invoking
cwd and explicit executor environment. No shell or interpreter is selected by
this transport. One host remains alive for the command, including paired writer
operations and ordered job events. Existing ownership receipts are final: a hook
failure after ownership never retries the command through Python.

The child first writes one hello line:

```json
{"version":"mir-executor.hooks@1","hooks":["writer_scope","on_job_event"]}
```

The advertised set must equal the configured set, without duplicates. The parent
then sends sequential requests and waits for exactly one response per request:

```json
{"version":"mir-executor.hooks@1","id":1,"hook":"writer_enter","params":{"repo_root":"/repository","cwd":"/repository","invocation_id":"invocation","job_id":null,"attempt_id":null}}
{"version":"mir-executor.hooks@1","id":1,"ok":true,"result":{"token":"opaque-token"}}
{"version":"mir-executor.hooks@1","id":2,"hook":"writer_exit","params":{"repo_root":"/repository","cwd":"/repository","invocation_id":"invocation","job_id":null,"attempt_id":null,"token":"opaque-token","outcome":"clean"}}
{"version":"mir-executor.hooks@1","id":2,"ok":true,"result":null}
```

Advertising `writer_scope` serves both `writer_enter` and `writer_exit`. Enter
must return a nonempty opaque string token. The child retains the lease until
exit; a token never denotes a Python object. Exit carries `clean` after a zero
command result, `unclean` after a nonzero result or controlled early failure, and
`uncertain` during unwinding or abandonment. Transport loss cannot acknowledge
release: the executor closes the host's process tree and the consumer must retain
its own crash or uncertain-teardown evidence as appropriate.

`on_job_event` uses the same envelope, with `params.event` (a string) and
`params.payload` (a JSON object), plus the roots/cwd/invocation context above.
Its job and attempt identifiers are taken from the payload, or are null when
unavailable. Paths are strings and argument namespaces are plain objects; Python
bridge object tags do not cross this transport. Successful events return null.
Errors use this response shape:

```json
{"version":"mir-executor.hooks@1","id":3,"ok":false,"error":{"type":"RuntimeError","message":"hook refused"}}
```

Errors in `job_inserted` and `job_resumed` abort preparation. Later event errors
produce diagnostics and are recorded by the existing event-error path; they
cannot roll back execution. Hook responses preserve the distinction between an
application error and a broken transport. Other hooks remain on the existing
`mir-executor.local@1` bridge, except hooks already owned by declarative admission
or agent-route policy. No other executable hook name is supported.

stdin and stdout carry UTF-8 JSON Lines only. stderr is inherited for diagnostics.
Each frame is at most 1,048,576 bytes including its newline. JSON nesting is
bounded to 64 containers and numbers must be finite. Request IDs are increasing
unsigned integers; the response ID and version must match. Unknown envelope
fields are tolerated for diagnostics; required fields and types are validated.
The ten-second exchange deadline includes blocked stdin writes and hello. Invalid
hello, malformed/oversized/deep/nonfinite frames, mismatched versions or IDs,
timeout, EOF and crashes close the session and reap its owned process tree.
Timed-out requests are never retried. Unix uses a dedicated process group;
Windows assigns the suspended child to a kill-on-close Job Object before resuming
it, so descendants cannot escape ownership before the first hook runs.

Python API callers also honour a version-1 `native_policy` containing only
`version` and `hooks`. With explicit `python_local_hooks: false`, they also support
exactly `brief_profile: {"name":"base_v1"}` through the existing typed file loader;
ordinary text passes through and the retained local module is not imported. Other
profiles, profile options and unsupported sections (including unknown keys) fail closed
for the target and the invoking home whose authorization applies. The Python CLI
continues to refuse declared native policy on execute/resume; it does not bypass
that command boundary. A covering executable hook and a same-name `local.py`
export are conflicting owners and are refused before guarded work.

The Python stdlib hooks client uses one host per outermost writer scope, including
nested API calls and ordered events. Normal context exit sends `clean`, an ordinary
exception sends `unclean`, and cancellation or other `BaseException` unwinding
sends `uncertain`. A transport fault cannot acknowledge release. Unix cleanup
kills the dedicated process group. On Windows, the Python client uses a new
process group and best-effort `taskkill /T /F`, followed by direct-child kill and
wait. This is weaker than the Rust Job Object: descendants can escape before
cleanup, and Python cannot guarantee tree ownership before the first hook runs.
