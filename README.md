# CodeKurve

CodeKurve is a local code graph for TypeScript, JavaScript and C#. It indexes a
repository's symbols and relationships (calls, imports, inheritance, framework
wiring) into a SQLite file and answers structural questions through a CLI, a
terminal explorer and an MCP server.

It answers questions such as where a symbol is defined, who calls it, what
implements an interface, and what a change could reach, without re-deriving
that structure by grepping the tree each time.

CodeKurve is not a compiler, a language server, `ripgrep` or a version control
system. It runs no server and nothing in the background, uses no embeddings or
LLM-built graph, and never executes or modifies the code it analyzes.

**Status:** experimental, version 0.3.0. Expect changes between releases.

## Install

macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/luisantonio1493/codeKurve/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/luisantonio1493/codeKurve/main/install.ps1 | iex
```

Both scripts install the latest release binary and add it to your PATH. They
verify the binary against the release's `SHA256SUMS` and refuse to install on a
mismatch. Re-run the same command to upgrade.

The prebuilt Windows binary is not code-signed, so Windows Defender or
SmartScreen may block it. To build locally instead (pinned to a release tag):

```powershell
winget install Rustlang.Rustup
cargo install --git https://github.com/luisantonio1493/codeKurve --tag v0.2.11 codekurve-bin
```

Once installed, `codekurve update` re-runs the install script after you confirm.
`codekurve uninstall --binary` removes the executable as well as the MCP client
entries. Plain `codekurve uninstall` removes only the MCP client entries.

## Quick start

```bash
cd path/to/project
codekurve init                  # create .codekurve/ with the project config
codekurve index                 # index the project (incremental, safe to re-run)
codekurve search <query>        # find symbols by name
codekurve callers --symbol-name <name>
codekurve status
```

## Commands

Every command accepts `--root <path>` (default: the current directory).

| Command | Purpose |
|---|---|
| `init [path]` | Create `.codekurve/` in the project |
| `index` | Index the project; incremental and safe to re-run |
| `watch [--debounce-ms <n>]` | Re-index on file changes |
| `status [--json]` | Counts, freshness and schema version |
| `doctor` | Diagnose the install and the project |
| `search <query>` | Full-text search over symbols |
| `symbol <name>` | Details for one symbol |
| `references`, `callers`, `callees`, `implementations` | Relationships of a symbol |
| `unresolved [<target-text>]` | References the analyzer did not resolve, and why |
| `trace <to>` | Path from a source symbol to `<to>` |
| `impact` | Symbols a change to a source symbol could reach |
| `export <out.html> [--depth N]` | Write one self-contained HTML graph of a symbol's neighbourhood |
| `tui` | Terminal code-graph explorer |
| `mcp` | Serve the query layer over MCP (stdio) |
| `install [client]`, `uninstall [client] [--binary]` | Configure or remove MCP entries for agent clients |
| `update [--yes]` | Re-run the published install script |
| `version` | Print the version |

`references`, `callers`, `callees`, `implementations`, `trace`, `impact` and
`export` take the symbol as `--symbol-name <name>` or `--symbol-id <id>`. They
also accept `--limit`, `--offset`, `--min-confidence` and `--json`. `trace`
takes its target as a positional argument, and the source comes from the flags.

**Unresolved references.** CodeKurve does not guess an edge it cannot determine,
such as an external base type or a name with no candidates. `unresolved` lists
those references and the reason each one stopped. Use it when `callers` or
`implementations` come back empty for a symbol you expect to have relationships.

**Explorer.** `codekurve tui` needs a real terminal. Type to search, use the
arrow keys to move, `Enter` to open a relationship, `i` to toggle the impact
view, `Esc` to go back and `q` to quit.

**Export.** `codekurve export` writes one HTML file with all CSS, JavaScript and
SVG inlined, so it opens offline with `file://`. Dashed edges are framework
inferences, and solid edges are parsed or resolved facts. An existing output
file is refused unless you pass `--yes`.

## Languages and frameworks

- TypeScript, JavaScript (including `.tsx`) and C#.
- Angular and .NET idioms (DI registrations, routes, controllers, minimal APIs,
  Azure Functions triggers, EF Core `DbSet` mappings) are recognized in a
  separate pass. Those edges are marked heuristic and never reported as facts.
- Analysis is syntactic. There is no compiler, so overloads, generics and dynamic
  dispatch are matched by name, and ambiguous references are reported as
  unresolved.

Details: [docs/LANGUAGES.md](docs/LANGUAGES.md) and
[docs/FRAMEWORKS.md](docs/FRAMEWORKS.md).

## MCP server

`codekurve mcp --root <path>` serves the query layer over MCP on stdio. There is
no port and no auth surface; the client starts and stops the process.

`codekurve install` detects the MCP clients installed on the machine (Claude
Code, Cursor, Codex CLI, GitHub Copilot in VS Code and OpenCode), then writes
their config after backing up any existing file. It shows a checkbox picker in
a terminal. You can also name one client: `codekurve install claude-code`.
`codekurve uninstall [client]` removes only the `codekurve` entry.

To configure a client by hand, add this to `.mcp.json`:

```json
{
  "mcpServers": {
    "codekurve": {
      "command": "codekurve",
      "args": ["mcp", "--root", "/absolute/path/to/project"],
      "type": "stdio"
    }
  }
}
```

Tools:

- `codekurve_project_status`: index freshness, counts and staleness.
- `codekurve_project_overview`: project-wide counts, language breakdown and route entry points.
- `codekurve_search_symbols`: search by name or qualified name.
- `codekurve_get_symbol`: one symbol by id. Source is read from disk on each call, and drift from the indexed span is flagged.
- `codekurve_find_references`, `codekurve_find_callers`, `codekurve_find_callees`, `codekurve_find_implementations`: relationships of a symbol.
- `codekurve_find_unresolved`: references the analyzer did not resolve, with reasons.
- `codekurve_find_routes`: framework-recognized HTTP route bindings.
- `codekurve_trace_path`: bounded path from one symbol to another.
- `codekurve_analyze_impact`: bounded reverse traversal of what could depend on a symbol.
- `codekurve_doctor`: the same checks as `codekurve doctor`.
- `codekurve_reindex`: runs an index. Listed only when `[mcp] allow_reindex = true` is set in the project config.

Responses are JSON envelopes with `schema_version` 2, a `truncated` flag and
total counts. See [docs/MCP.md](docs/MCP.md). Rules for agents, such as
querying before broad exploration and re-reading files before editing, are in
[docs/AGENT_USAGE.md](docs/AGENT_USAGE.md).

## Security model

- **Local only.** The binary has no HTTP client dependency. Indexing, querying,
  watching and the MCP server make no network requests and spawn no subprocesses.
- **One exception.** `codekurve update` and `codekurve uninstall --binary` run the
  published install script, which performs the download or removal. You must type
  the command yourself. It prints the exact command, asks for `[y/N]`, and refuses
  without a terminal unless you pass `--yes`.
- **No execution.** Analyzed code, package-manager scripts and repository config
  are never executed.
- **Scoped reads.** Indexing respects `.gitignore` and default exclusions for
  dependency folders, build output and secret files. Symlinks are not followed by
  default, and source reads stay under the project root.
- **Bounded work.** File size, file count, syntax depth, parse time and graph
  traversal are all capped, and capped results report truncation.
- **Owner-only files on Unix.** The index database is created `0600` and
  `.codekurve/` as `0700`.
- **Verified downloads, not verified scripts.** The installers check the binary's
  SHA-256. The install script itself is not verified, and binaries are not
  code-signed.

Full model: [docs/SECURITY_MODEL.md](docs/SECURITY_MODEL.md). Reporting: [SECURITY.md](SECURITY.md).

## Documentation

- [Architecture](docs/ARCHITECTURE.md) and [data model](docs/DATA_MODEL.md)
- [MCP tools](docs/MCP.md) and [agent usage](docs/AGENT_USAGE.md)
- [Languages](docs/LANGUAGES.md) and [framework awareness](docs/FRAMEWORKS.md)
- [Security model](docs/SECURITY_MODEL.md) and [performance](docs/PERFORMANCE.md)
- [Architecture decision records](docs/adr/)
- [Contributing](CONTRIBUTING.md), [changelog](CHANGELOG.md) and [security policy](SECURITY.md)

## License

MIT. See [LICENSE](LICENSE) and [docs/LICENSING.md](docs/LICENSING.md).
