#!/bin/sh
# Check (or clippy) the whole workspace for another OS from this machine:
#   lab/probes/xcheck/xcheck.sh x86_64-pc-windows-msvc [check|clippy]
#   lab/probes/xcheck/xcheck.sh x86_64-unknown-linux-gnu clippy
# Copies the workspace and turns off ureq's crypto there (the workspace's ureq): that crate
# compiles C for the target, which needs that OS's C toolchain. Everything
# else in Cube is pure Rust. Needs `rustup target add <target>`.
set -e
SRC=$(cd "$(dirname "$0")/../../.." && pwd)
TARGET=${1:-x86_64-pc-windows-msvc}
TOOL=${2:-check}
DST=${TMPDIR:-/tmp}/cube-xcheck
mkdir -p "$DST"
rsync -a --delete --exclude target --exclude .git --exclude lab "$SRC/" "$DST/src/"
sed -i.bak 's/^ureq = { version = "\([^"]*\)", features = \[\(.*\)\] }/ureq = { version = "\1", default-features = false, features = [\2, "rustls-no-provider"] }/' "$DST/src/Cargo.toml"
grep -q '^ureq = .*default-features = false' "$DST/src/Cargo.toml" || { echo "could not turn off ureq's crypto"; exit 1; }
cd "$DST/src"
CARGO_TARGET_DIR="$DST/target" cargo "$TOOL" --target "$TARGET" --workspace --all-targets
