#!/usr/bin/env bash
# Linux (WSL) smoke test for the Rust gha.
#
# Runs the CLI modes and one full engine cycle with a throw-away HOME, so the
# `git config --global` calls the PAC path makes cannot touch the real user
# config. Everything the run produces stays under /tmp/gha-smoke*.
set -u

REPO_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${1:-${CARGO_TARGET_DIR:-$REPO_DIR/target}/debug/gha}"
ROOT=/tmp/gha-smoke
export GHX_HOME="$ROOT/state"
export HOME="$ROOT/home"
rm -rf "$ROOT"
mkdir -p "$GHX_HOME" "$HOME"

echo "=== binary: $BIN"
"$BIN" --help | head -4
echo
echo "=== --check"
"$BIN" --check
echo
echo "=== --pac (first lines)"
"$BIN" --pac | head -4
echo
echo "=== --run for 20s, then SIGINT"
timeout -s INT 20 "$BIN" --run 2>&1 | head -40
echo "exit=$?"
echo
echo "=== state dir after the run"
ls -1 "$GHX_HOME"
echo
echo "=== git config left behind?"
if [ -f "$HOME/.gitconfig" ]; then
    grep -i proxy "$HOME/.gitconfig" || echo "(none)"
else
    echo "(no .gitconfig)"
fi
echo
echo "=== cacert"
ls -1 "$GHX_HOME/cacert" 2>/dev/null || echo "(no cacert)"
ls -1 "$GHX_HOME/cacert/leaf" 2>/dev/null | head -5
