#!/usr/bin/env bash
# Usage: install-shortcut.sh [OPTIONS]
#
# Creates an aitc-tower shortcut on the Windows desktop (and Start menu) from WSL.
#
# Creates .lnk files through powershell.exe that point directly at the launcher
# in this checkout (via its \\wsl.localhost\<distro>\... path, nothing is copied,
# so a git pull updates the launcher). Needs no admin rights.
# By default the Python launcher is used with pythonw.exe (no console).
#
# OPTIONS:
#   -h, --help         Show this help message
#   --python PATH      Windows path to pythonw.exe (default: auto-detected, then
#                      C:\Program Files\Python312\pythonw.exe)
#   --exe PATH         Use a built aitc-tower-win.exe (WSL path) instead of Python
#   --no-menu          Do not create the Start menu shortcut
#   --no-desktop       Do not create the desktop shortcut
#   --keep-server      Pass --keep-server to the launcher
#
# EXAMPLES:
#   install-shortcut.sh
#   install-shortcut.sh --python 'C:\Python313\pythonw.exe'
#   install-shortcut.sh --exe ./aitc-tower-win.exe --no-menu
#
# NOTES:
#   - Re-running overwrites the shortcuts. Moving the checkout requires re-running it.
#   - The shortcut works only while WSL is running/startable and \\wsl.localhost is reachable.
#   - The Python launcher needs pywebview: python -m pip install pywebview
set -euo pipefail

usage() { sed -n '2,/^set -/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; }

python=""; exe=""; menu=1; desktop=1; extra=""
while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --python) python="${2:?missing PATH}"; shift 2 ;;
    --exe) exe="${2:?missing PATH}"; shift 2 ;;
    --no-menu) menu=0; shift ;;
    --no-desktop) desktop=0; shift ;;
    --keep-server) extra=" --keep-server"; shift ;;
    *) usage >&2; exit 2 ;;
  esac
done

command -v powershell.exe >/dev/null || { echo "powershell.exe not found (not running in WSL?)" >&2; exit 1; }
root="$(cd "$(dirname "$0")/.." && pwd)"
ps() { powershell.exe -NoProfile -NonInteractive -Command "$1" | tr -d '\r'; }

if [ -n "$exe" ]; then
  [ -f "$exe" ] || { echo "no such file: $exe" >&2; exit 1; }
  exe="$(realpath "$exe")"
  target="$(wslpath -w "$exe")"
  args="${extra# }"
else
  if [ -z "$python" ]; then
    python="$(ps '(Get-Command pythonw.exe -ErrorAction SilentlyContinue).Source')"
    [ -n "$python" ] || python='C:\Program Files\Python312\pythonw.exe'
  fi
  target="$python"
  args="\"$(wslpath -w "$root/launcher/aitc_tower_win.py")\"$extra"
fi
workdir="$(ps '[Environment]::GetFolderPath("UserProfile")')"

make_lnk() { # $1 = folder special name
  ps "\$d=[Environment]::GetFolderPath('$1'); \$s=(New-Object -ComObject WScript.Shell).CreateShortcut(\"\$d\\aitc-tower.lnk\"); \$s.TargetPath='${target//\'/\'\'}'; \$s.Arguments='${args//\'/\'\'}'; \$s.WorkingDirectory='${workdir//\'/\'\'}'; \$s.Description='aitc-tower'; \$s.Save(); \"\$d\\aitc-tower.lnk\""
}

[ "$desktop" = 1 ] && echo "created $(make_lnk Desktop)"
[ "$menu" = 1 ] && echo "created $(make_lnk Programs)"
exit 0
