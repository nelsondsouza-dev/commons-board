# Changelog

All notable changes to `commons-board` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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

[0.2.2]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/nelsondsouza-dev/commons-board/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/nelsondsouza-dev/commons-board/releases/tag/v0.1.0
