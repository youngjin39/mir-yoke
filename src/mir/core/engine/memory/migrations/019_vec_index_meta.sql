-- Migration 019 — vector index metadata for encoder lifecycle checks.

CREATE TABLE IF NOT EXISTS vec_index_meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
