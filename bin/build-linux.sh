#!/usr/bin/env bash
# Builds the atc-tower server binary (e.g. for the Windows launcher's --server-file).
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: bin/build-linux.sh [-o OUTPUT] [-t TARGET]

Builds a release server binary and writes atc-tower-linux-amd64 (or OUTPUT).
TARGET is a Rust target triple (default: the host), e.g. aarch64-unknown-linux-gnu;
install it first with `rustup target add TARGET` (and a linker for it).
Use the result with:
  python launcher/atc_tower_win.py --server-file atc-tower-linux-amd64
USAGE
}

out=atc-tower-linux-amd64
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
ATC_TOWER_VERSION=$(git describe --tags --always 2>/dev/null || echo "dev")
ATC_TOWER_COMMIT=$(git rev-parse --short HEAD 2>/dev/null || echo "unknown")
ATC_TOWER_BRANCH=$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo "unknown")
export ATC_TOWER_VERSION ATC_TOWER_COMMIT ATC_TOWER_BRANCH
cargo build --release --locked ${target:+--target "$target"}
cp "target/${target:+$target/}release/atc-tower" "$out"
echo "built $out"
