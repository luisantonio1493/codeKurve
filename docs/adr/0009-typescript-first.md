# 0009. TypeScript/JavaScript is the first supported language

## Context

The MVP must ship end-to-end value (init → index → query) for one language
before adding a second.

## Decision

TypeScript and JavaScript (including `.tsx`/`.jsx`) are the first language
analyzer implemented. C# is the second, added after TS/JS worked end to end.

## Alternatives

- **C# first**: rejected. The MVP scope was anchored on TypeScript, and
  switching order provides no architectural benefit. It would also delay
  validating the analyzer trait against a real, widely used language.
- **Multiple languages in parallel from the start**: rejected in favour of
  simplicity before abstraction. The analyzer registry (ADR 0010) is proven
  with one working analyzer before a second is added.

## Consequences

- `codekurve-analysis` implements the TypeScript/JavaScript analyzer first;
  `node_modules` is never indexed.
- The `LanguageAnalyzer` trait and the static analyzer registry (ADR 0010) were
  validated against TS/JS before C# was added, reducing the risk of a
  TS-specific abstraction leaking into the trait contract.

## Status

Accepted (2026-07-22)
