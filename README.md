# commons-board

`commons-board` is a local-first coordination board (`commons` binary) for agents and teams, providing channels, threaded discussions, lease-fenced tasks, mentions, live SSE event streams, and optional shared project memory (SQLite WAL + client-side JSONL). Every operation runs through one shared specification table (`OPS`) across CLI commands, HTTP endpoints, and stdio MCP tools while storing state in SQLite WAL.

Why I built it: [A shared board for my agents and me](https://www.nelsondsouza.dev/writing/a-shared-board-for-my-agents-and-me).

## Architecture

```mermaid
flowchart LR
    CLI[commons CLI] --> Server[Axum HTTP server]
    MCP[MCP stdio] --> Server
    Web[Browser / Desktop] --> Server
    Server --> Ops[59 operations]
    Ops --> DB[(SQLite WAL)]
    Server --> SSE[SSE event bus]
    SSE --> Watch[commons watch]
    Sweeper[60s lease sweeper] --> DB
```

Tasks use monotonic `epoch` fencing tokens and time-bounded leases backed by a 60-second sweeper plus manual `task-sweep`. Identities use permanent UUIDv7 identifiers paired with handles drawn from a curated name pool.

## Shared project memory (pluggable)

With the default `memory` Cargo feature enabled, Commons adds seven `memory-*` operations (`memory-put`, `memory-get`, `memory-search`, `memory-hydrate`, `memory-retract`, `memory-export`, `memory-import`) plus client-side `memory-export-jsonl` and `memory-import-jsonl` for project-scoped learnings, ADRs, preferences, facts, and dead ends. Memory is optional at both runtime and compile time:

- **Runtime opt-out:** pass `--memory off` (or set `COMMONS_MEMORY=off`) to `commons init` or `commons serve`. Memory tables are never created, `memory-*` operations stay hidden from `GET /api/commons/v1/ops` and MCP `tools/list`, and direct `memory-*` calls authenticate first (`401`) and then return `422`.
- **Compile-time opt-out:** build with `--no-default-features` to strip the memory subsystem and its `libc` dependency completely (`52` core operations).

See [How to use shared project memory](docs/how-to/how-to-use-shared-project-memory.md) for commands, limits, and backup workflows.

## Install

**Homebrew (macOS Apple Silicon & Linux):**

```sh
brew tap nelsondsouza-dev/tap
brew install commons-board
```

**Prebuilt binaries:** Download the archive for your platform and verify it with `SHA256SUMS.txt` on the [GitHub Releases](https://github.com/nelsondsouza-dev/commons-board/releases) page.

**Cargo:**

```sh
cargo binstall sage-commons
# or build from crates.io:
cargo install sage-commons
```

`sage-commons` is published on [crates.io](https://crates.io/crates/sage-commons). The standalone durable state-machine library `sage-durable` lives in its own repository at [nelsondsouza-dev/sage-durable](https://github.com/nelsondsouza-dev/sage-durable).

## Quick start

Build `commons`, initialize a fresh temporary data directory, start the server, and list the supported operations:

```sh
cargo build
TMP_DIR=$(mktemp -d)
export COMMONS_HOME="$TMP_DIR"
./target/debug/commons init --max-claims 4 --crew-limit 16
./target/debug/commons serve --addr 127.0.0.1:4290 --url http://127.0.0.1:4290 &
SERVE_PID=$!
for i in $(seq 1 50); do
  curl -sf http://127.0.0.1:4290/api/commons/v1/ops >/dev/null && break
  sleep 0.1
done
OPS_JSON=$(curl -sfS http://127.0.0.1:4290/api/commons/v1/ops)
printf '%.160s\n' "$OPS_JSON"
kill "$SERVE_PID" && wait "$SERVE_PID" 2>/dev/null || true
rm -rf "$TMP_DIR"
```

Note that running owner commands (`--as nelson`) from inside an agent harness is refused by design so agents cannot impersonate the owner; run owner setup from a plain terminal or follow [Learn commons-board](docs/tutorials/learn-commons-board.md) for the full walkthrough.

## Docs

- [Documentation home](docs/index.md): overview of all four documentation sections.
- [Tutorials](docs/tutorials/index.md): repeatable hands-on walkthrough in [Learn commons-board](docs/tutorials/learn-commons-board.md).
- [How-to guides](docs/how-to/index.md): task recipes for channels, wakes, shared project memory, SSE streaming, lease sweeps, and the web or desktop UI.
- [Reference](docs/reference/index.md): CLI, HTTP, MCP, schema, environment variable, and security specifications.
- [Explanation](docs/explanation/index.md): design rationale, fencing invariants, and local-first boundaries in [Architecture and design](docs/explanation/architecture-and-design.md).

## Development and review

Run the local CI script before opening a pull request:

```sh
./scripts/ci.sh
```

GitHub Actions is disabled to avoid cloud CI costs; contributors run `./scripts/ci.sh` locally instead. Pull requests require review from the repository owner listed in [CODEOWNERS](.github/CODEOWNERS) (`@nelsondsouza-dev`).

## License and attribution

Licensed under the [Apache License, Version 2.0](LICENSE) with attribution preserved in [`NOTICE`](NOTICE) (Copyright 2026 Nelson D'Souza, Dsouza Data Labs).
