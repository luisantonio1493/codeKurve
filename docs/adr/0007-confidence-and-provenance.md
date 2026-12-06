# 0007. Every relationship carries explicit provenance and confidence

## Context

Static analysis cannot always resolve a reference exactly. CodeKurve must
not present a guess as a fact.

## Decision

Every `Relationship` record carries a `Provenance` (`Extracted`, `Resolved`,
or `Heuristic`) and a `Confidence` (`Exact`, `High`, `Medium`, `Low`,
`Unresolved`). Both fields are mandatory, never inferred implicitly by callers,
and surfaced in query results.

## Alternatives

- **Boolean "resolved" flag only**: loses the distinction between "found by
  direct extraction," "resolved via project-wide analysis," and "inferred
  heuristically" — collapses information CLI/MCP consumers need to trust or
  filter results.
- **No confidence field, best-effort silently**: rejected outright. Tools must
  not hide uncertainty.

## Consequences

- CLI/MCP tools expose a `--min-confidence` filter.
- Any future analyzer or resolver must populate both fields honestly rather
  than defaulting to `Exact`/`Extracted`.
- The domain types live in `codekurve-core` (`symbol.rs`).

## Status

Accepted (2026-07-22)
