# Security

## Posture

CodeKurve is designed local-first and network-free:

- No network access, no telemetry, no external service calls.
- Never executes analyzed code, package-manager scripts, or repository
  config as code.
- Respects `.gitignore` plus configurable additional exclusions.
- Does not follow symlinks by default; cannot escape the project root.
- Enforces file-size and total-file limits, parse and query time limits, and
  traversal caps.

Full threat model and controls: `docs/SECURITY_MODEL.md`.

## Reporting a vulnerability

Do not open a public issue for a suspected vulnerability. Contact the project
maintainer privately first. This repository does not yet list a dedicated
security contact.
