#!/usr/bin/env bash
# Builds aitc-tower-win.exe with the linux server binary embedded.
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: bin/build-windows.sh [-o OUTPUT]

Builds the linux server, embeds it into the Windows launcher (win/) and writes
aitc-tower-win.exe (or OUTPUT). Needs the x86_64-pc-windows-gnu Rust target
(rustup target add x86_64-pc-windows-gnu) and MinGW-w64 (gcc-mingw-w64-x86-64).
USAGE
}

out=aitc-tower-win.exe
case "${1:-}" in
  -h|--help) usage; exit 0 ;;
  -o) out="${2:?missing OUTPUT}"; [ $# -eq 2 ] || { usage >&2; exit 2; } ;;
  "") ;;
  *) usage >&2; exit 2 ;;
esac

cd "$(dirname "$0")/.."
bin/build-linux.sh -o target/server.bin
AITC_TOWER_SERVER_BIN="$PWD/target/server.bin" \
  cargo build --release --locked --manifest-path win/Cargo.toml --target x86_64-pc-windows-gnu --target-dir target ${CARGO_FLAGS:-}
cp target/x86_64-pc-windows-gnu/release/aitc-tower-win.exe "$out"
echo "built $out"
