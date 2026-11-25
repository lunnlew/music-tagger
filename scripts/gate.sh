#!/bin/sh
set -e
rustup component add clippy 2>&1 | tail -1
cargo clippy -p mt-server --all-targets -- -D warnings -D clippy::unwrap_used
echo "CLIPPY_OK"
