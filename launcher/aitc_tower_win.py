#!/usr/bin/env python3
"""Opens the aitc-tower UI in a pywebview window and runs the server inside WSL.

Requires: pip install pywebview
Usage:    python aitc_tower_win.py [--port 3901] [--distro NAME] [--bin PATH_IN_WSL]
                                  [--server-file LOCAL_LINUX_BINARY] [--keep-server]
"""
import argparse
import hashlib
import os
import shlex
import subprocess
import sys
import time
import traceback
import urllib.request

PID_FILE = '"$HOME/.aitc-tower/server.pid"'
BIN_DIR = '"$HOME/.aitc-tower/bin"'
LOG_FILE = '"$HOME/.aitc-tower/server.log"'
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def alive(url):
    try:
        with urllib.request.urlopen(url + "/api/projects", timeout=1) as r:
            return r.status == 200
    except Exception:
        return False


def wsl(distro, script, **kw):
    cmd = ["wsl.exe"] + (["-d", distro] if distro else []) + ["-e", "bash", "-lc", script]
    return subprocess.run(cmd, creationflags=NO_WINDOW, **kw)


def install_server(distro, path):
    """Copies a linux server binary into WSL unless the same build is already there."""
    with open(path, "rb") as f:
        data = f.read()
    digest = hashlib.sha256(data).hexdigest()
    cur = wsl(distro, f"cat {BIN_DIR}/aitc-tower.sha256 2>/dev/null", capture_output=True, text=True)
    if cur.stdout.strip() == digest:
        return
    script = (
        f"mkdir -p {BIN_DIR} && cat > {BIN_DIR}/aitc-tower.new && chmod +x {BIN_DIR}/aitc-tower.new"
        f" && mv -f {BIN_DIR}/aitc-tower.new {BIN_DIR}/aitc-tower && echo {digest} > {BIN_DIR}/aitc-tower.sha256"
    )
    wsl(distro, script, input=data, check=True)


def binary_exists(distro, binary):
    return wsl(distro, f"command -v {quote(binary)} >/dev/null 2>&1").returncode == 0


def find_local_binary():
    here = os.path.dirname(os.path.abspath(__file__))
    for d in (here, os.path.dirname(here), os.getcwd()):
        p = os.path.join(d, "aitc-tower-linux-amd64")
        if os.path.isfile(p):
            return p
    return None


def offer_install(distro):
    """Asks (GUI, works under pythonw) whether to install the server into WSL; returns the local binary path or None."""
    import tkinter
    from tkinter import filedialog, messagebox

    root = tkinter.Tk()
    root.withdraw()
    root.attributes("-topmost", True)
    try:
        if not messagebox.askyesno("aitc-tower", "The aitc-tower server was not found in WSL.\nInstall it now?", parent=root):
            return None
        path = find_local_binary() or filedialog.askopenfilename(
            parent=root, title="Select the linux server binary (aitc-tower-linux-amd64)")
        return path or None
    finally:
        root.destroy()


def quote(v):
    if v.startswith("$HOME/"):
        return '"$HOME"/' + shlex.quote(v[len("$HOME/"):])
    return shlex.quote(v)


def start_server(distro, binary, port):
    # setsid -f forks and returns at once; a trailing "&" races with wsl.exe tearing the session down.
    script = (
        f'mkdir -p "$HOME/.aitc-tower" && setsid -f bash -c \'echo $$ > {PID_FILE}; exec "$@"\' _ '
        f"{quote(binary)} --no-open --port {port} >{LOG_FILE} 2>&1 </dev/null"
    )
    wsl(distro, script, check=True)


def show_error(msg):
    """Shows the error in a dialog (pythonw has no console) and on stderr."""
    print(msg, file=sys.stderr)
    try:
        import tkinter
        from tkinter import messagebox

        root = tkinter.Tk()
        root.withdraw()
        root.attributes("-topmost", True)
        messagebox.showerror("aitc-tower", msg, parent=root)
        root.destroy()
    except Exception:
        pass


def server_log(distro):
    r = wsl(distro, f"tail -n 20 {LOG_FILE} 2>&1", capture_output=True, text=True)
    return (r.stdout or "").strip() or "(empty log)"


def stop_server(distro):
    wsl(distro, f'kill "$(cat {PID_FILE})" 2>/dev/null; rm -f {PID_FILE}')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=3901)
    ap.add_argument("--distro", default="")
    ap.add_argument("--bin", default="aitc-tower", help="server binary inside WSL")
    ap.add_argument("--server-file", help="local linux server binary to install into WSL (overrides --bin)")
    ap.add_argument("--keep-server", action="store_true", help="leave a server started by this launcher running")
    a = ap.parse_args()

    import webview  # imported late so --help works without pywebview

    url = f"http://127.0.0.1:{a.port}"
    started = False
    if alive(url):
        print("server already running, reusing it")
    else:
        binary = a.bin
        installed = "$HOME/.aitc-tower/bin/aitc-tower"
        if not a.server_file:
            if binary_exists(a.distro, binary):
                pass
            elif binary_exists(a.distro, installed):
                binary = installed
            else:
                a.server_file = offer_install(a.distro)
                if not a.server_file:
                    sys.exit("the aitc-tower server is not installed in WSL")
        if a.server_file:
            install_server(a.distro, a.server_file)
            binary = installed
        start_server(a.distro, binary, a.port)
        started = True
        deadline = time.time() + 30
        while time.time() < deadline and not alive(url):
            time.sleep(0.3)
        if not alive(url):
            log = server_log(a.distro)
            stop_server(a.distro)
            sys.exit(f"the server did not become ready in WSL.\n\nServer output (~/.aitc-tower/server.log):\n{log}")

    webview.settings["ALLOW_DOWNLOADS"] = True
    webview.create_window("aitc-tower", url, width=1400, height=900, text_select=True)
    # pywebview defaults to private mode, which drops localStorage (UI settings) on every exit.
    webview.start(private_mode=False, storage_path=os.path.join(os.path.expanduser("~"), ".aitc-tower-webview"))

    # A server we did not start is never stopped.
    if started and not a.keep_server:
        stop_server(a.distro)


if __name__ == "__main__":
    try:
        main()
    except SystemExit as e:
        if isinstance(e.code, str):
            show_error(e.code)
        raise
    except Exception:
        show_error(traceback.format_exc())
        sys.exit(1)
