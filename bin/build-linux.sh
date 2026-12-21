#!/usr/bin/env bash
# Builds the aitc-tower server binary (e.g. for the Windows launcher's --server-file).
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: bin/build-linux.sh [-o OUTPUT] [-t TARGET]

Builds a release server binary and writes aitc-tower-linux-amd64 (or OUTPUT).
TARGET is a Rust target triple (default: the host), e.g. aarch64-unknown-linux-gnu;
install it first with `rustup target add TARGET` (and a linker for it).
Use the result with:
  python launcher/aitc_tower_win.py --server-file aitc-tower-linux-amd64
USAGE
}

out=aitc-tower-linux-amd64
target=
while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    -o) out="${2:?missing OUTPUT}"; shift 2 ;;
    -t) target="${2:?missing TARGET}"; shift 2 ;;
    *) usage >&2; exit 2 ;;
  esac
done

cd "$(dirname "$0")/.."
AITC_TOWER_VERSION=$(git describe --tags --always 2>/dev/null || echo "dev")
AITC_TOWER_COMMIT=$(git rev-parse --short HEAD 2>/dev/null || echo "unknown")
AITC_TOWER_BRANCH=$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo "unknown")
export AITC_TOWER_VERSION AITC_TOWER_COMMIT AITC_TOWER_BRANCH
cargo build --release --locked ${target:+--target "$target"} ${CARGO_FLAGS:-}
cp "target/${target:+$target/}release/aitc-tower" "$out"
echo "built $out"
