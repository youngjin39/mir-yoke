# Host release approval fixtures

The approval files hold exact ASCII JSON bytes with sorted object keys, compact
separators and one final LF. SHA-256 of those bytes is the record identifier.
The Mac export and native build have different commits. The Windows record uses
a SID, executable suffixes and a retained row from an older native build.
Use the same canonical provider spelling on both sides. The canonical form includes the .git
suffix in https://github.com/<owner>/<repo>.git.

In cases.json, records pair each ID with independent account and candidate facts.
Byte cases replace one literal sequence or repeat ASCII 'x'. Hash the resulting
bytes unless the case supplies an ID. JSON permits at most 127 nested containers,
including the outer object. Candidate mutations use dotted paths and zero-based
array indices. Python tests malformed candidates separately because Rust's types
exclude those inputs. A candidate size of zero is missing and any other size that
differs from the record is a mismatch, in both readers.
For nested_precedence, apply the byte replacement, hash the result, and replace
only the candidate's assets with candidate_assets.

For each POSIX ledger case, start in fresh scratch with an account-owned state
directory (0700). Use the Mac tuple, adapt its UID to the scratch owner, and
canonically re-encode and hash the record with that UID. Create any ledger
parents needed for setup at 0700 and valid files at 0600 unless the setup says
otherwise. The entries state, host and record select the state root, the host's
ledger directory and the final record. Modes and masks in setup are decimal.

- For symlink or hard_link, put the valid entry at a sibling scratch path and
  link to it from the designated entry. For mode, change only that entry's mode.
- For context_owner, supply different_uid as the caller's account. For
  uppercase_input_id and uppercase_filename, uppercase the ID or filename
  computed for scratch. The fixture strings show the spelling before UID
  substitution. For wrong_content_id, store valid bytes at the supplied ID.
  For repeated_byte, replace the payload with size repeats of byte.
- For decoy, put valid bytes directly in root or at its full ledger suffix as
  instructed by full_suffix, leaving the real ledger path absent.
- For fifo, create the pipe at the record and attempt both load and write.
  For destination_collision, place contents at the requested record name and
  verify the write refusal preserves those bytes.
- For creation_umask, start without ledger directories for each mask, write
  under that mask in isolation, restore it, and check the requested modes.
- For retry_and_conflict, write the record, add .pending with pending_contents,
  retry the exact record, then try the changed approved_at. Check the first
  bytes and file identity and verify that .pending is gone.
- For synthetic_windows, use the specified record and platform path. For
  windows_invalid_inputs, apply the supplied invalid path, host, ID and schema
  version to the Windows I/O calls. They report invalid record on real Windows.

The caller is responsible for ancestors of the canonical state root. Exact-name checks run from the state root down.
Extended ACLs are outside the same-user trust boundary and are not inspected.

Check path and ID before schema, then report the first differing complete
candidate member name in byte order. The decision reference and time are
approval metadata. The fixed refusal member vocabulary is below.

- Top-level members. account_id, approved_at, assets, export_commit, host_id,
  owner_decision_ref, plugin_trees, provider, registration_union, release_kind,
  release_tag, schema_version, source_commit, target.
- Asset rows. assets.<name> and assets.<name>.<field>, with field from asset_name,
  build_commit, install_path, name, native_tag, plugin, sha256, size.
- Tree digests. plugin_trees.<name>.
- Registration union. registration_union for the entire array.
- Path and byte checks. approval_id, state_root, record.

Only schema-valid asset or tree names may fill a name template. Unknown or
duplicate keys and byte-level defects report record.
