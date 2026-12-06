# 0008. SQLite writes are serialized through a single coordinated writer

## Context

Indexing is parallelized (parsing, hashing) but must not corrupt the index
or degenerate into per-symbol commits. The writer is a serialized-transaction
component, separate from the Rayon parsing pool.

## Decision

All SQLite mutations go through one coordinated writer component. Parsing
and hashing run in parallel (Rayon), but produce results that are batched
and handed to the single writer for transactional persistence. Read queries
may use a small connection pool under WAL, but writes are never issued
concurrently from multiple workers.

## Alternatives

- **One write connection per worker thread**: SQLite serializes writers
  internally anyway (`busy_timeout`), so this only adds lock contention and
  retry complexity for no throughput gain.
- **Per-symbol/per-file commits**: guarantees are weaker (a failed index run
  must not leave a file partially updated) and is far slower than batched
  transactions.

## Consequences

- Backpressure between parsing and writing is handled via bounded channels,
  not by fanning out DB connections.
- Each batch is written in one transaction. A staging scheme
  (`index_generation`) is not implemented; if added, it must preserve the
  single-writer invariant.
- Implemented in `codekurve-store`.

## Status

Accepted (2026-07-22)
