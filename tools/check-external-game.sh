#!/usr/bin/env bash
# Builds and tests tests/external-game, which uses weft as a game in its own
# repository does (ADR-0118). CI runs this too.
set -euo pipefail
cd "$(dirname "$0")/../tests/external-game"

# Starts from weft's lockfile, as AGENTS.md tells a game to, so this checks
# weft and not whatever its dependencies released today. Never committed.
cp ../../Cargo.lock Cargo.lock

# Weft's own target directory: the third-party crates are already built there.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/../../target}"

cargo fmt -- --check
cargo test
cargo clippy --all-targets -- -D warnings
