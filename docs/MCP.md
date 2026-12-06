# MCP

The MCP server is implemented (`codekurve mcp`, stdio). This document
describes its tools and the response contract.

## Setup

`stdio` transport only: no open ports, no auth surface, and the client
controls the server's lifecycle.

## Tools

`codekurve_project_status`, `codekurve_search_symbols`,
`codekurve_get_symbol`, `codekurve_find_references`,
`codekurve_find_callers`, `codekurve_find_callees`,
`codekurve_find_implementations`, `codekurve_find_unresolved`,
`codekurve_find_routes`,
`codekurve_trace_path`, `codekurve_analyze_impact`,
`codekurve_project_overview`, `codekurve_doctor`, `codekurve_reindex`
(disabled by default). Clients receive the full input schemas from
`tools/list`.

`codekurve_find_unresolved` surfaces the
`unresolved_references` rows the analyzer already writes (references it
deliberately declined to resolve into edges, each with a `reason`), which
were previously only visible as `project_status`'s
`relationships_unresolved` count. CLI equivalent: `codekurve unresolved
[<target-text>]`.

## Response contract (`schema_version` 3)

Every response is one JSON envelope:

| field | meaning |
| --- | --- |
| `schema_version` | `3` |
| `project` | project name |
| `result` | the tool's data |
| `truncated` | paged lists: `true` when more rows exist than were returned. `trace_path`/`analyze_impact`: `true` only when a traversal cap stopped the search |
| `next_offset` | present when another page exists: pass it as `offset` |
| `truncated_reason` | present on `trace_path`/`analyze_impact` when truncated: `max_depth`, `max_nodes`, `max_edges` or `max_duration` |
| `total` | paginated tools only: full count of matching or reached rows, not just this page |
| `warnings` | present only when non-empty (e.g. a stale-index notice) |

**Absent means none.** Fields whose value would be `null`, and an empty
`warnings`, are omitted, not sent as `null`/`[]`.

**Lists are tables.** Any list of two or more rows is sent as
`{"cols": [...], "rows": [[...], ...]}`, so field names appear once per
response instead of once per row. A field with the same value in every row
moves to `"common"` and is not repeated in the cells, but only when the
response holds the whole result: every page of a paged result has the same
columns. A `null` cell means the field is absent from that row. A one-row
list stays a plain object list. A table under `rows` sits directly in its
parent: relationship tools return `result.anchor` beside `result.cols` and
`result.rows`.

`trace_path` returns `result.path` (only the nodes on the found path, start
first), `result.path_found` and `result.reached_count` (how many nodes the
search visited) — never the whole visited frontier. `analyze_impact` rows
carry `qualified_name`, so a node can be read without a follow-up
`get_symbol`, and a node that handles HTTP routes lists them in `routes`
(`["POST api/Register"]`), so the affected endpoints need no second query.
`analyze_impact` follows dependency edges only (calls,
references, types, inheritance, DI, routes, imports), not the structural
`contains`/`defines`/`exports`: a method's class does not change when the
method body does. Impact on a type (class, interface, struct, enum) also
starts from its own members, since code mostly uses a type through them: a
controller calling `_manager.Save()` is reached through `Save`. Unless `min_confidence`
is given, impact skips `low` edges (by-name guesses among several
candidates), so one guess does not fan out to unrelated endpoints; pass
`min_confidence: "low"` to follow them. It pages its reached rows in BFS order (nearest first)
with `limit` (default and cap from `[queries]`) and `offset`; `total` is the
full reached count and `next_offset` points at the next page. `trace_path` has no paging:
its answer is one path. `codekurve_search_symbols` sets `truncated` when
more matches exist than `limit` (which is capped at `queries.max_limit`).
`get_symbol` omits `source_truncated` unless the snippet was cut at
`queries.max_snippet_bytes`.

Derivable or constant fields are not repeated. A symbol's file is the part
of its `qualified_name` before the first `::` (the whole name for a
file-level symbol), and its short name is the last segment, so rows do not
carry `path` or `name`. Symbol rows (`search_symbols`, `get_symbol`) are
always tree-sitter provenance and high confidence, so they carry neither
field; relationship, graph and unresolved rows keep `confidence`/`provenance`
because those vary per edge. Route rows drop a `reason` that only restates
`target_external`, and fields fixed by the tool are not sent: `kind` on
`find_callers`/`find_callees`/`find_routes` rows, and `target_text` on
`find_unresolved` rows filtered by it (it is sent once as
`result.target_text`). Unresolved rows also omit `confidence` (always
`unresolved`) and `candidate_count` (already in an `ambiguous: N candidates`
reason). Relationship tools send `result.anchor` even when there are no
rows, so the resolved symbol is always confirmed. `find_unresolved` with no filter returns `result.by_target`: one row per
missing name (`target_text`, `reason`, `references`, `files`), most
referenced first, so framework and library names (`List`, `Where`) read as a
few rows and real misses are visible; filter by `target_text` to see the
references. Filtered, it groups references that agree on every stored field
into one row with an `occurrences` count (always present); `total`
counts the groups. `find_routes` with a `query` ranks exact path and path
segment matches first. A bare `symbol_name` shared by a type and only its
own constructors resolves to the type. An ambiguous `symbol_name` error lists each
candidate's id, so the retry needs no extra search. Tool input schemas are
sent without `$schema`, `format` hints or `null` type alternatives.

The CLI's `--json` output keeps `schema_version` 1 and is unchanged.

## Schemas / response design

Responses are compact, structured, bounded, and carry staleness warnings and
total counts. Result sets are never unbounded.

## Agent guidance

The rules for agents consuming CodeKurve over MCP are in
[AGENT_USAGE.md](AGENT_USAGE.md).
