# Data Model

## Storage

The index is one SQLite file, `.codekurve/index.db` by default, in WAL mode with
`foreign_keys` on, `synchronous = NORMAL` and a 5 s busy timeout. Full-text
search uses FTS5. The file is disposable: it can always be rebuilt from the
source tree, and it never stores source text. Source is read from disk at query
time (see [ADR 0006](adr/0006-source-not-stored-by-default.md)).

Schema version 7 is applied by forward-only migrations in
`crates/codekurve-store/src/migrations.rs`.

## Tables

| Table | Holds |
|---|---|
| `projects` | One row per indexed root, with a config hash |
| `files` | Relative path, language, size, parse status and error, `content_hash` (BLAKE3) and `modified_ns` |
| `symbols` | Name, qualified name, kind, language, byte and line span, provenance, confidence. `symbol_key` is unique per project |
| `symbols_fts` | FTS5 index over name, qualified name, kind and relative path |
| `relationships` | Source and target symbol (or external name), kind, provenance, confidence, reason and source location |
| `unresolved_references` | References the analyzer declined to resolve: relationship kind, target text, candidate count and reason |
| `index_state` | Pending file count and last verification time, used for the staleness warning |

## Identity and change detection

- A file's `content_hash` (BLAKE3 of its bytes) decides whether it changed.
  Modification time is recorded but is not the source of truth.
- A symbol's `symbol_key` is a deterministic key unique within a project. It
  includes the signature fingerprint, so an edit that changes a signature
  produces a new key.

## Domain types

- `Provenance`: `Extracted`, `Resolved`, `Heuristic`.
- `Confidence`: `Exact`, `High`, `Medium`, `Low`, `Unresolved`.

Every relationship carries both values. A `Heuristic` edge never becomes
`Extracted` or `Resolved` during resolution. Framework edges and their confidence
ceilings are described in [FRAMEWORKS.md](FRAMEWORKS.md).
