#!/usr/bin/env bash
# Run clippy on every target we care about. Nothing here touches the network.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/gha-rs-target}"

fail=0

echo "=== clippy (host / linux) ==="
cargo clippy --all-targets -- -D warnings || fail=1

echo
echo "=== clippy (x86_64-pc-windows-gnu) ==="
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings || fail=1

exit "$fail"
