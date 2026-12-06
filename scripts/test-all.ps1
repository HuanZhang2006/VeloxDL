$ErrorActionPreference = "Stop"

Write-Host "==> [1/7] Checking Rust formatting..." -ForegroundColor Cyan
cargo fmt --all -- --check

Write-Host "==> [2/7] Running Cargo Clippy (-D warnings)..." -ForegroundColor Cyan
cargo clippy --workspace --all-targets -- -D warnings

Write-Host "==> [3/7] Running Rust workspace test suite..." -ForegroundColor Cyan
cargo test --workspace

Write-Host "==> [4/7] Typechecking, testing, and building Desktop frontend..." -ForegroundColor Cyan
pnpm --dir apps/desktop exec tsc --noEmit
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build

Write-Host "==> [5/7] Typechecking, testing, and building Browser Extension..." -ForegroundColor Cyan
pnpm --dir apps/extension exec tsc --noEmit
pnpm --dir apps/extension test
pnpm --dir apps/extension build

Write-Host "==> [6/7] Building optimized Release CLI/Daemon binary..." -ForegroundColor Cyan
cargo build --release -p velox-cli

Write-Host "==> [7/7] All VeloxDL checks passed!" -ForegroundColor Green
