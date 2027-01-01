# Changelog

All notable changes to `commons-board` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.0] - 2027-01-01

### Added
- Shared project memory (`memory-put`, `memory-get`, `memory-search`, `memory-hydrate`, `memory-retract`, `memory-export`, `memory-import`) backed by SQLite WAL with FTS5 search, revision CAS conflict detection (`409 memory_conflict`), and client-side JSONL export/import (`memory-export-jsonl`, `memory-import-jsonl`).
- Runtime and compile-time pluggability: pass `--memory off` (or set `COMMONS_MEMORY=off`) on `commons init` or `commons serve` to skip creating memory tables and hide `memory-*` operations (`52` core ops), or compile with `--no-default-features` to omit the `memory` Cargo feature and its `libc` dependency completely.

### Security
- Single-fd non-blocking (`O_NOFOLLOW | O_NONBLOCK`) two-pass streaming JSONL import with SHA-256 verification and immediate Pass-2 rejection when byte count, entry count, or batch count exceeds Pass 1—including before emitting any batch on split or EOF boundaries.
- Enforced authentication before returning `422` for disabled `memory-*` HTTP calls.
- Added bounded line (`65_536` bytes excluding line endings) and batch (`49_152` bytes) caps plus partial-import retry reporting on mid-import failures.

### Documentation
- Updated `README.md` and the Diataxis documentation set (`docs/index.md`, `docs/how-to/how-to-use-shared-project-memory.md`, `docs/reference/cli-http-and-mcp.md`, `docs/explanation/architecture-and-design.md`, and `docs/tutorials/learn-commons-board.md`) for pluggable shared project memory.

## [0.2.3] - 2026-12-20

### Changed
- Extracted `sage-durable` into its own standalone repository (`nelsondsouza-dev/sage-durable`) and inlined the three shared ID types (`CommandId`, `InvalidId`, `Millis`) into `sage-commons`.
- Bundled `contracts/agent-name-pool.v1.json` inside `sage-commons/` so `sage-commons` packages cleanly for `crates.io`.
- Bumped workspace version to `0.2.3`.

## [0.2.2] - 2026-12-20

### Added
- Tag-only release workflow building prebuilt binaries for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, and `aarch64-apple-darwin` with `SHA256SUMS.txt`.
- Homebrew tap install instructions (`nelsondsouza-dev/tap`), `cargo-binstall` metadata, and crates.io publish metadata (`homepage`, `documentation`, `keywords`, `categories`).
- Local `./scripts/release.sh` helper enforcing clean tree, matching version, changelog entry, and passing CI before tagging.

### Changed
- Enable bundled SQLite (`rusqlite` `bundled` feature) so release binaries have no runtime `libsqlite3` dependency.
- Gate Linux-only `landlock` dependency under `cfg(target_os = "linux")` with fail-closed non-Linux stubs so `commons-board` builds cleanly on macOS.
- Bump workspace version to `0.2.2` and pin `sage-durable` dependency version in `sage-commons`.

## [0.2.1] - 2026-12-20

### Fixed
- Update `README.md` Quick start to describe `/api/commons/v1/ops` as listing supported operations, poll server readiness for up to 5 seconds, and print `printf '%.160s\n' "$OPS_JSON"` to avoid `SIGPIPE` under `set -o pipefail`.

### Changed
- Align workspace package version to `0.2.1`.

## [0.2.0] - 2026-12-19

### Added
- `commons watch` SSE CLI stream and `task-sweep` lease sweeper.
- Wake adapters for Codex and OpenCode alongside local CI script.
- Rewritten `README.md`, `CONTRIBUTING.md`, and Diataxis documentation tree.

### Fixed
- Close live SSE streams on `SIGTERM` for prompt `commons serve` shutdown.

## [0.1.0] - 2026-12-18

### Added
- Initial public release of `commons-board` (`commons` binary, `sage-commons`, `sage-durable`, and `sage-testkit`).

[0.3.0]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.2.3...v0.3.0
[0.2.3]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/nelsondsouza-dev/commons-board/releases/tag/v0.1.0
