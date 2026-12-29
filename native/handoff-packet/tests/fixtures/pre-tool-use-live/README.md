# Live PreToolUse fixtures

Each case runs the direct entry against a disposable POSIX project. The reference
is the shipped `.claude/hooks/pre-tool-use.sh` run by Bash with its shipped
`_lib` and pre-commit helper copied into the project. Bootstrap and staged-file
fixtures use synthetic receipts and bounded Git responses. The Git stand-in
answers only the read-only queries the hooks need. Event command strings are
stdin data. The pre-commit worker's fixture commands print markers or exit.

## Provenance

- The shell guard SHA-256 is `09cd14a0b0b0eeb276aae5fe8ba77f8f7c455c2ebf39843fa1f9c7bd719848a3`.
- The shipped deny list SHA-256 is `4f949f8f18f4d8f6a9bc7d1f0a1e9f07b111dff0a41cce903c1805e7bf7688ce`.

The hashes are also stored in `sources` and checked by the shell lane. Each
`shell` object comes from a live shell capture with the case's setup, stdout
and stderr captured as UTF-8 bytes, and a project-tree snapshot before and
after execution. Capture used macOS Bash 3.2.57 and the system jq and grep.
An explicit `native_differs` explains each observed divergence. The `native`
object overrides only the differing fields for native replay.

## Format

Each case gives its `id`, `family`, root (the value of
`CLAUDE_PROJECT_DIR`), process `cwd`, environment additions, and stdin. The
event's own `cwd` is encoded in stdin. Stdin is literal text or the
concatenation `prefix + unit * count + suffix`. `@TMP@` stands for that
case's scratch directory.

Setup paths are relative to scratch. Entries are text files or explicit
directories with numeric POSIX modes, symlinks with a `link` target, or
copies of `shipped_deny_list` and the just-built `project_hooks` executable.
`omit` removes named shell helpers or tools from the default fixture. The
shell's project-local Python link resolves at replay time. A missing or
failing tool inside a case is distinct from a host that lacks the tool.

Expected effects include status, exact ordered streams, and added, changed
or deleted project paths. The delta records file bytes and modes, directory
modes and symlink targets. Binary file bytes are represented by SHA-256.
Only scratch path prefixes, generated log timestamps and generated
invocation durations are substituted. Pre-existing log rows must survive
byte for byte. Replay uses a standard 022 umask.

The native guard adds the keys `use` and `reason` to its log line and ends a
refusal of the policy with the line that names `mir problem`. The native lane
takes both off before it compares (`support/guard_answer.rs`), and
`tests/invocation_log.rs` tests them.

## Decision coverage

| Family | Allows or continues | Blocks and advisories |
| --- | --- | --- |
| bootstrap | `bootstrap-ready`, `bootstrap-setup`, `bootstrap-verification`, `bootstrap-declared-edit`, `bootstrap-patch-evidence`, `bootstrap-invalid-restore`, `bootstrap-provider`, `bootstrap-project-path-slashes`, `bootstrap-project-path-dot` | `bootstrap-missing-before-policy`, `bootstrap-pending`, `bootstrap-workdir`, `bootstrap-invalid`, `bootstrap-invalid-adoption`, `bootstrap-helper-missing`, `bootstrap-helper-broken`, `bootstrap-helper-unexpected`, `bootstrap-engine-unsupported`, `bootstrap-no-jq`, `bootstrap-project-path-sibling` |
| invocation log | `log-allow`, `log-no-helper`, `log-append`, `log-unwritable-allow` | `log-block`, `log-bootstrap-refusal`, `log-unwritable-directory` |
| payload extraction | `parse-read`, `parse-stream`, `parse-nonstring-tool`, `parse-relative-root-explicit-cwd`, `parse-empty-tool` | `parse-invalid`, `parse-missing-tool`, `parse-empty-input`, `parse-no-jq`, `parse-relative-root-absent-cwd`, `parse-dot-root-absent-cwd`, `parse-null-document`, `parse-array-document`, `parse-false-tool`, `parse-stream-last-missing` |
| delegated cursor | `cursor-main-write`, `cursor-delegate-read` | `cursor-delegate-write`, `cursor-delegate-bash`, `cursor-delegate-patch` |
| Bash input and matcher failure | `bash-valid`, `bash-nonstring-command`, `bash-large-allow` | `bash-missing-command`, `bash-empty-command`, `bash-matcher-failure`, `bash-false-command` |
| destructive removal | `removal-allow` | `removal-block`, `removal-before-sudo`, `removal-home` |
| protected force push | `force-push-allow`, `force-push-compound-allow`, `force-push-separated-allow`, `force-push-flag-elsewhere-allow`, `force-push-branch-prefix-allow` | `force-push-block`, `force-push-plus`, `force-push-topic-warn`, `force-push-lease`, `force-push-refspec` |
| hook and signing flags | `hook-flag-allow` | `hook-flag-block`, `signing-flag-block` |
| shared history rewrite | `history-allow`, `history-reset-local-allow` | `history-block`, `history-reset-shared`, `history-rebase-shared`, `history-filter-repo` |
| piped remote install | `remote-pipe-allow`, `remote-file-allow` | `remote-pipe-block` |
| sudo | `sudo-allow` | `sudo-block`, `sudo-large-late-block`, `sudo-after-separator` |
| Bash token screening | `token-allow`, `token-ansi-quote` | `token-block`, `token-invalid`, `token-launcher-missing`, `token-shell-text` |
| pre-commit worker | `commit-off`, `commit-no-code`, `commit-success`, `commit-tdd-success`, `commit-no-git` | `commit-lint-failure`, `commit-typecheck-failure`, `commit-test-failure`, `commit-build-failure`, `commit-test-bypass`, `commit-tdd-missing`, `commit-native-tdd-unavailable`, `commit-tdd-failure`, `commit-helper-missing`, `commit-before-deny`, `commit-before-contract` |
| file path screening | `file-write-allow`, `file-edit-path-alias`, `file-notebook-alias`, `file-notebook-no-root-screen`, `file-memory-write`, `file-memory-edit-config-dir`, `file-memory-tilde`, `file-scratchpad-write`, `file-scratchpad-tmp-alias`, `file-traversal-allow` | `file-missing`, `file-empty`, `file-raw-outside-system`, `file-raw-secret`, `file-raw-git`, `file-root-git`, `file-root-outside`, `file-root-secret-link`, `file-path-resolution-fails`, `file-root-inspection-fails`, `file-cwd-relative-deny`, `file-memory-folder-itself`, `file-memory-sibling`, `file-memory-nested-project`, `file-memory-lookalike`, `file-memory-parent-step`, `file-memory-relative`, `file-memory-config-dir-replaces-home`, `file-memory-relative-config-dir`, `file-memory-trailing-newline`, `file-memory-secret`, `file-memory-git`, `file-memory-deny-row`, `file-scratchpad-folder-itself`, `file-scratchpad-session-sibling`, `file-scratchpad-lookalike`, `file-scratchpad-parent-escape`, `file-scratchpad-parent-step`, `file-scratchpad-secret`, `file-scratchpad-trailing-newline`, `file-scratchpad-notebook`, `file-secret-env-suffix`, `file-secret-credentials`, `file-traversal-git`, `file-link-outside`, `file-link-git`, `file-home-repeated-slash`, `file-home-empty` |
| patch screening | `patch-allow-aliases`, `patch-multidoc`, `patch-lf-only` | `patch-missing`, `patch-nonstring`, `patch-empty`, `patch-outside`, `patch-git`, `patch-secret`, `patch-extraction-fails`, `patch-inspection-fails`, `patch-nul-target`, `patch-large-late-block`, `patch-memory-outside`, `patch-scratchpad-outside`, `patch-traversal-outside` |
| deny list | `deny-absent`, `deny-no-match`, `deny-unknown-tier`, `deny-omitted-tier`, `deny-empty-pattern`, `deny-patch-empty-subject`, `deny-escape-space-miss`, `deny-escape-word-miss`, `deny-escape-word-start-miss`, `deny-escape-word-end-miss`, `deny-escape-boundary-miss` | `deny-shipped-bash`, `deny-shipped-path`, `deny-parse-failure`, `deny-invalid-regex`, `deny-match-failure`, `deny-suggest`, `deny-suggest-no-helper`, `deny-warn-then-block`, `deny-patch-raw`, `deny-escape-space-match`, `deny-escape-word-match`, `deny-escape-word-start-match`, `deny-escape-word-end-match`, `deny-escape-boundary-match`, `deny-refuses-digit`, `deny-refuses-boundary`, `deny-refuses-quantifier`, `deny-first-block-before-invalid`, `deny-escaped-backslash`, `deny-path-dot`, `deny-path-absolute-root` |
| bluebrick advisory | `bluebrick-no-match`, `bluebrick-empty`, `bluebrick-not-file-tool` | `bluebrick-first-prefix`, `bluebrick-pwd-match`, `bluebrick-pwd-slash`, `bluebrick-invalid` |
| enabled phases | `phase-off`, `phase-enabled`, `phase-no-config`, `phase-empty` | `phase-disabled`, `phase-invalid`, `phase-default-family` |
| tool contract | `contract-required-valid`, `contract-required-other-tool`, `contract-advisory-present` | `contract-required-missing-field`, `contract-required-wrong-shape`, `contract-required-missing-leaf`, `contract-required-linked-leaf`, `contract-required-outdated`, `contract-required-call-unavailable`, `contract-advisory-missing`, `contract-advisory-error`, `contract-order-after-advisories`, `contract-advisory-stream` |
