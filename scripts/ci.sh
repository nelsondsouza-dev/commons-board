#!/usr/bin/env bash
set -euo pipefail

cd "$(cd "$(dirname "$0")/.." && pwd)"

echo "==> cargo fmt --all --check"
cargo fmt --all --check

echo "==> cargo clippy --workspace --all-targets -- -D warnings"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" cargo clippy --workspace --all-targets -- -D warnings

echo "==> cargo test --workspace -- --test-threads=1"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" cargo test --workspace -- --test-threads=1

echo "==> node --test sage-commons/web/*.test.mjs"
node --test sage-commons/web/*.test.mjs

echo "==> npm --prefix desktop test"
npm --prefix desktop test
