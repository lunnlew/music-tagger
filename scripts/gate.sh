#!/bin/sh
set -e
rustup component add clippy 2>&1 | tail -1
rustup component add rustfmt 2>&1 | tail -1 || true
if cargo fmt --version >/dev/null 2>&1; then
  cargo fmt --all
  echo "FMT_APPLIED"
else
  echo "FMT_SKIPPED (rustfmt 组件不可用)"
fi
cargo clippy -p mt-server --all-targets -- -D warnings -D clippy::unwrap_used
echo "CLIPPY_OK"
cargo clippy --workspace --exclude mt-app --all-targets -- -D warnings -D clippy::unwrap_used
echo "WORKSPACE_CLIPPY_OK"
