# Contributing to commons-board

Before opening a pull request against `commons-board`, check the workspace expectations below.

## Local verification

GitHub Actions workflows are disabled to avoid cloud CI costs. Run the local verification script on your workstation before requesting review:

```sh
./scripts/ci.sh
```

That script runs `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` with `CARGO_BUILD_JOBS=1`, the single-threaded Rust workspace test suite (`CARGO_BUILD_JOBS=1 cargo test --workspace -- --test-threads=1`), the web frontend suite (`node --test sage-commons/web/*.test.mjs`), and the desktop shell security tests (`npm --prefix desktop test`). Behavioral fixes need real tests exercising actual code paths rather than mocks.

## Ownership and code rules

Changes require approval from `@nelsondsouza-dev`, as configured in [`CODEOWNERS`](.github/CODEOWNERS). Keep each pull request scoped to one logical change. Never introduce `unsafe` code (`#![forbid(unsafe_code)]`), `.unwrap()` calls in non-test code (`#![deny(clippy::unwrap_used)]`), hardcoded local paths, hostnames, or credentials.

## License and attribution

By submitting a pull request or patch, you license your contribution under the [Apache License, Version 2.0](LICENSE) and preserve the attribution notices in [`NOTICE`](NOTICE) per Apache-2.0 Section 4(d) and Section 5.
