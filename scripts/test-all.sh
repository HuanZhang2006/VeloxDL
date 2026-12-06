#!/usr/bin/env bash
set -euo pipefail

echo "==> [1/7] Checking Rust formatting..."
cargo fmt --all -- --check

echo "==> [2/7] Running Cargo Clippy (-D warnings)..."
cargo clippy --workspace --all-targets -- -D warnings

echo "==> [3/7] Running Rust workspace test suite..."
cargo test --workspace

echo "==> [4/7] Typechecking, testing, and building Desktop frontend..."
pnpm --dir apps/desktop exec tsc --noEmit
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build

echo "==> [5/7] Typechecking, testing, and building Browser Extension..."
pnpm --dir apps/extension exec tsc --noEmit
pnpm --dir apps/extension test
pnpm --dir apps/extension build

echo "==> [6/7] Building optimized Release CLI/Daemon binary..."
cargo build --release -p velox-cli

echo "==> [7/7] All VeloxDL checks passed!"
