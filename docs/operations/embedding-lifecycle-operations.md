# Embeddings: enable, fill, change

Vectors are optional and off by default. Text search with SQLite and FTS5 works without them. This
guide is for the owner of a project that turns them on. The [upgrade guide](harness-engineering-upgrade.md#4-add-embeddings-only-when-retrieval-evidence-justifies-them)
says when that is worth its cost.

The project owns the settings, the runs, the evidence and the way back. Nobody runs a step for it, and
a control plane that wants to know the state gets aggregates, never access.

## Identity rules

1. A vector is valid only with the complete fingerprint of its encoder: model and revision, runtime and
   quantization, dimension, normalization, pooling, and the instructions for a query and a document. A
   model name is not an identity.
2. Cache and skip decisions use the fingerprint together with the hash of the content.
3. A query and a document can need different instructions.
4. Vectors and raw distances of two fingerprints are never compared. Two models are compared by their
   rankings, for example with RRF.
5. One index is active. A change and a way back switch a pointer, and the way back embeds nothing again.
   Removal of an old index is a step of its own and comes last.

The console has one vector table for one encoder. It stores the fingerprint and refuses another one
while vectors exist.

## Runbooks

### R1 — Enable on a fresh environment
1. Probe the endpoint (any OpenAI-compatible `/v1/embeddings` server).
2. Get explicit user consent before installing any server or model.
3. Validate with one test call: the response dimension must be 1024 and the
   L2 norm must be approximately 1.0. The current physical vector table
   supports 1024 dimensions only; another configured dimension fails before
   indexing.
4. Fill `[memory.embedding]` in `harness_a.toml`, then `mir context sync`.
   `fingerprint` is required when embeddings are enabled and must encode the complete identity
   above, not only the model name.
5. A service that wants a key gets the value of the variable in `api_key_env`. Without
   that variable, `api_key_settings_path` can name the settings file of the service: JSON
   with the key at `auth.api_key`, as an absolute path or one after `~/`, which is the home
   of the account whatever `HOME` says. The console reads it only when `base_url` is
   `http://127.0.0.1:<port>` with an optional path and `auth_scheme` is `Bearer`. The file
   must be a regular file of the account (no link) with at most 64 KiB, and the key
   printable ASCII without blanks. A refusal names the rule, never a value. Where a scan
   review stands, its `embedding` section must name the setting too.

### R2 — Enable late (embedding arrived after content)
Chunks indexed without vectors are **not auto-backfilled**. After enabling,
ensure sqlite-vec is available, then run:

```sh
mir context sync --reindex-missing-vectors
```

`mir context backfill-vectors` makes the same repair without a sync, in parts:
it sends only the chunks that have no vector. `--dry-run` prints what is missing and asks no service, `--limit N` stops after
N documents, `--batch-size N` splits the texts of a document into requests of
at most N (default: 32, also for `mir context sync --embed-batch-size N`). Facts have their own index: `mir memory backfill-vec [--dry-run]
[--limit LIMIT]` gives each active fact its vector.

Neither repair falls back to FTS. The first reports
`vector_coverage=indexed/eligible` per archive, leaves fully covered documents
untouched, and writes each document with a missing vector in its own SQLite transaction.
If a later document fails, fix the backend and rerun the command; successful
documents remain covered. The shared vector table persists the active encoder fingerprint and
rejects a different fingerprint before another vector is written or used for hybrid retrieval.
Verify coverage reaches 100% of eligible chunks
before trusting hybrid retrieval. Ordinary `mir context sync` does not
backfill vectors.

After an edit a chunk keeps its vector as long as its text stands, wherever it moved in the
document. Only new chunks go to the service, and one encoder made all vectors of the table.
When the service does not answer in time or embeddings are switched off, the new chunks are
stored for the text search alone. The sync then ends with one line, and the edit hook shows
it. It counts the vectors whose text is gone:

```text
[degraded] documents without vectors: 1 (guide.md); stored vectors removed: 2; repair: mir context backfill-vectors
```

An older program may have stored the folder of an archive as a relative path. It is the same
folder when the configuration names it: the next sync writes the full path and indexes only
what changed.

`mir memory doctor` asks the embedding service for one vector and reports what it found:
`embedding` (`ready`, `unavailable` with the reason, or `disabled`), and with the mode
`required` also `documents_missing_vectors` and `chunk_rows`. With embeddings enabled
`chunks_missing_vectors` counts the chunks without a vector in every mode, and
`facts_missing_vectors` and `fact_index` speak about the facts. `chunk_index` says whether the chunk vectors
are from the encoder of the configuration; the sync refuses them when they are not. The report shows no user name, password or query of an
address.

### R3 — Another model or runtime

A new model, or the same model with another runtime or quantization, is a new fingerprint. The console
has no versioned index, no automatic change of the model and no destructive rebuild. A project that
needs a second model builds it beside the active index, with tools of its own:

1. Build the candidate index and fill it in parts that can be resumed.
2. Compare its rankings with the active index over the whole corpus. This gate carries the load: a
   process that ran out of GPU memory can write wrong vectors that pass every single check.
3. Switch the pointer, and keep the former index as it is.

A table layout for this is in the
[archived shape](../_archive/architecture/embedding-index-lifecycle-shape-historical.md).

A small project that accepts text search alone for a while can empty the one index and fill it
again. This has no way back but the same steps with the old encoder. A sync
with the new encoder refuses while an old vector exists, also the sync that would remove it, so the
embedding is off for the first run:

1. Set `enabled = false` in `[memory.embedding]` and `glob_include = ["no-such-file"]` in every archive,
   then `mir context sync`. It removes the documents of the index with their vectors, never a file.
2. Put the real settings back with the new fingerprint, then `mir context sync`.
3. `mir memory doctor --json` says `chunk_index: ready` and `chunks_missing_vectors: 0`.

Facts need none of this: `mir memory backfill-vec` replaces vectors of another encoder.

### R4 — Way back

Point to the former index again. Nothing is embedded again. Keep at most a candidate, the active and the
former index, and remove older ones in a step of its own.

### R5 — Another computer

Start a fresh index and embed again. Never copy a vector database that another runtime or quantization
made.

## Numbers to record

| Gate | Expected |
|---|---|
| Test call | dimension 1024, L2 norm about 1.0 |
| Coverage | every eligible chunk has a vector |
| Agreement | same model: about 1.0; another model: overlap of the rankings, never raw distances |
| Without embeddings | the search still answers |

Record for each run the date, the fingerprints, the number of chunks, the coverage, the agreement and
the decision, in the project's own evidence log.
