# 0010. Static analyzer registry, no dynamic plugin system

## Context

CodeKurve supports more than one language analyzer. No generic plugin engine
should exist until at least two analyzers exist and work.

## Decision

Language analyzers implement the `LanguageAnalyzer` trait and are selected
at compile time (`analyzer_for` in `codekurve-analysis`). No dynamic loading
(shared libraries, WASM plugins, external process plugins) is implemented.

## Alternatives

- **Dynamic plugin system (dylib/WASM)**: adds a stable ABI/versioning
  surface, sandboxing, and loader complexity with zero current demand. Deferred
  until at least two analyzers exist and a real need for third-party
  extensibility appears.
- **Config-driven analyzer selection with reflection-like dispatch**: no
  benefit over a static registry in a compiled language; adds indirection
  without solving a real problem.

## Consequences

- Adding a language means adding a crate/module implementing
  `LanguageAnalyzer` and registering it statically — a compile-time change,
  not a runtime plugin install.
- A future dynamic plugin system, if ever needed, requires its own ADR
  superseding this one, once a concrete third-party extensibility need
  exists.
- Implemented in `codekurve-analysis` (`languages/mod.rs`).

## Status

Accepted (2026-07-22)
