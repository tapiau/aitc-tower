<p align="center"><img src="epgd.svg" alt="ATC Tower logo" width="160"></p>

# ATC Tower

Local web dashboard for [GitHub Copilot CLI](https://docs.github.com/copilot/concepts/agents/about-copilot-cli), Claude Code and Codex CLI sessions, written in Rust. It reads `~/.copilot` (read-only), lists sessions per project, shows their history, lets you send prompts, open VS Code or a terminal, and manage git worktrees.

The server listens on `127.0.0.1` only and rejects foreign `Host` and `Origin` headers.

## Requirements

- Rust 1.85+ (edition 2024) and a C compiler (SQLite is built in)
- `git` on `PATH` (projects, branches, worktrees)
- `copilot`, `claude` or `codex` CLI on `PATH` (needed only to send prompts and list agents)
- Node.js 18+ (only for the frontend tests)

## Run

```sh
cargo run --release -- --no-open
# or
make build && ./atc-tower-linux-amd64
```

Open <http://127.0.0.1:3901> (default port).

| Option | Env | Meaning |
|---|---|---|
| `--port N` | `PORT` | port to listen on (default 3901) |
| `--no-open` | `ATC_TOWER_NO_OPEN` | do not open the browser |
| `-v` | | print the version |
| `-h` | | show the help |

Other env: `ATC_TOWER_TERMINAL` (terminal binary and optional args, default `-e` style).
ATC Tower keeps its own state (projects, pins, drafts, settings) in JSON files under `~/.atc-tower`; it never writes to `~/.copilot`.

## Multi-Provider Sessions

ATC Tower shows the sessions of several agent CLIs in one list:

| Provider | History | Active when |
|----------|---------|-------------|
| **Copilot** | `~/.copilot/session-store.db` + `session-state/` | its session lock is held |
| **Claude** | `~/.claude/projects/<dir>/<id>.jsonl` | a running process is recorded in `~/.claude/sessions/<pid>.json` |
| **Codex** | `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl[.zst]` | a `codex` process holds the rollout open (Linux only) |

Sessions of every provider appear in projects, search, stats and live updates, and work with the
session actions (prompt, terminal, editors, worktree, @-mentions). A prompt goes to the CLI that owns
the session (`copilot`, `claude -p`, `codex exec`); the terminal button resumes it in that CLI.
A session with a worktree (**Create worktree**) runs there: prompts, terminal and editors use the
worktree path. After **Remove worktree** it goes back to its original directory. Copilot saves the
worktree as its own cwd, so ATC Tower remembers the original in `~/.atc-tower/session-homes.json`
and passes `-C` on the next resume.
A new session can start in its own worktree (**In new worktree** next to **Start**): ATC Tower
creates the branch `atc-tower/<random>` (`atc-tower/<name-slug>-<random>` for a named session) and its worktree, runs the CLI there and binds the worktree
to the session it created. The requested directory becomes the session's home. If no session
appears, ATC Tower removes the worktree, unless it has changes or commits.
History is read from files, so it shows even when a CLI is not installed; sending needs the CLI on `PATH`.

Differences from Copilot:
- Claude and Codex sessions have no file events, checkpoints or PR/issue refs.
- Search matches their name and first prompt only (Copilot has a full-text index).
- Run options apply where the CLI has them: Claude takes effort and plan mode; Codex takes none;
  agents, models and MCP servers are Copilot's. The UI hides the options a session's CLI ignores.
- Claude runs with `--permission-mode bypassPermissions`, Codex with
  `--dangerously-bypass-approvals-and-sandbox`, like Copilot's `--allow-all`: nobody is there to approve.

Session metadata of Claude and Codex is cached in `~/.atc-tower/{claude,codex}-sessions-cache.json`
and re-read only for files whose size or mtime changed.

### Configuration

`~/.atc-tower/config.json` (optional):

```json
{
  "providers": {
    "enabled": ["copilot", "claude", "codex"],
    "default": "copilot"
  }
}
```

- **enabled**: providers to load (default: all)
- **default**: provider preselected for new sessions (default: `copilot`)

## Docker

```sh
docker build -t atc-tower .
docker run --rm --network host \
  -v "$HOME/.copilot:/home/node/.copilot" \
  -v "$HOME/.claude:/home/node/.claude" \
  -v "$HOME/.codex:/home/node/.codex" \
  -v "$HOME/.atc-tower:/home/node/.atc-tower" \
  atc-tower
```

`--network host` is required because the server binds to `127.0.0.1` (Linux hosts). Mount additional provider directories as needed. The image includes the Copilot CLI; to send prompts from the container, authenticate it (for example pass `-e COPILOT_GITHUB_TOKEN=...`). Opening VS Code, terminals and worktree actions happen on the host and are not available from the container. Use a different port with `-e PORT=...`.

## Windows launcher (WSL)

`atc-tower-win.exe` opens the UI in a WebView2 window and runs the server inside WSL. The linux server is embedded in the `.exe` and copied to `~/.atc-tower/bin/` in WSL (only when its hash changed). The server is started detached with its pid in `~/.atc-tower/server.pid` and its output in `~/.atc-tower/server.log`; the launcher logs to `%TEMP%\atc-tower-win.log`.

```bash
rustup target add x86_64-pc-windows-gnu   # once; also needs MinGW-w64 (gcc-mingw-w64-x86-64)
make build-windows                        # writes atc-tower-win.exe (sources in win/)
```

Flags: `--port 3901`, `--distro <name>`, `--bin <path in WSL>` (use your own server binary instead of the embedded one), `--keep-server`.

### Python launcher

Flags: `--port 3901`, `--distro <name>`, `--bin <path in WSL>`, `--keep-server`, `--server-file`.

- If a server already answers on the port (e.g. started earlier in WSL), it is reused and never stopped.
- A server started by the launcher is stopped when the window closes, unless `--keep-server` is given.

```bash
pip install pywebview
python launcher/atc_tower_win.py --server-file atc-tower-linux-amd64
```

`--server-file` is a linux server binary (e.g. `atc-tower-linux-amd64` from `make build`) that is copied into WSL; without it `--bin` (default `atc-tower`) must exist in WSL.

#### Quick setup (recommended): install the shortcut with a script

1. Install Python 3.12 from the **Company Portal** (it lands in `C:\Program Files\Python312\`).
2. In a Windows console (cmd or PowerShell, not WSL) install the only dependency:

   ```
   "C:\Program Files\Python312\python.exe" -m pip install pywebview
   ```

   Use `--user` if `Program Files` is not writable.
3. In WSL, from the checkout, run:

   ```bash
   bin/install-shortcut.sh
   ```

   It creates shortcuts pointing straight at the launcher in your WSL checkout (`\\wsl.localhost\<distro>\...`, nothing is copied, so `git pull` updates it) and creates **desktop** and **Start menu** shortcuts (`pythonw.exe`, no console window). Useful options (see `--help`): `--python PATH` (custom `pythonw.exe`), `--exe PATH` (use `atc-tower-win.exe` instead of Python), `--no-menu`, `--no-desktop`, `--keep-server`. Re-run it if you move the checkout.

The `atc-tower` server binary must exist in WSL (`--bin`, default `atc-tower` on `PATH`), or be installed by the launcher via `--server-file`. If it is missing and `--server-file` is not given, the launcher asks whether to install it (it uses `atc-tower-linux-amd64` found next to the launcher/in the current directory, otherwise it shows a file picker; build it with `bin/build-linux.sh`).

#### Manual setup (what the script does)

Use this if the script cannot be run or you want to customise the shortcut.

1. Install Python and `pywebview` as above.
2. Check that the launcher starts (a console window stays open, errors are visible):

   ```
   "C:\Program Files\Python312\python.exe" "\\wsl.localhost\Debian\home\<user>\...\atc-tower\launcher\atc_tower_win.py" --server-file "\\wsl.localhost\Debian\home\<user>\...\atc-tower-linux-amd64"
   ```

3. Create a desktop shortcut: right-click the desktop, **New → Shortcut**, and as the location enter the command with `pythonw.exe` (no console window):

   ```
   "C:\Program Files\Python312\pythonw.exe" "\\wsl.localhost\Debian\home\<user>\...\atc-tower\launcher\atc_tower_win.py"
   ```

   Append flags after the script path if needed (e.g. `--server-file "\\wsl.localhost\Debian\...\atc-tower-linux-amd64"`). Name it "atc-tower"; optionally set an icon in the shortcut's properties.

   Replace `Debian` with your distro name (`wsl -l` lists them) and the path with your checkout location. With `pythonw.exe` errors are invisible; if the window does not appear, run the command from step 2.

Front-end preferences (theme, panel order, widths, filters, visited sessions) are mirrored to `~/.atc-tower/ui-prefs.json`, so they survive clearing the browser or webview storage.

## Development

```sh
cargo build && cargo clippy && cargo test
node --test web/test/*.test.mjs
make test   # both
```

The frontend (`web/public`, vanilla JS, shared unchanged with the Go version) is embedded into the binary with `rust-embed`, so rebuild and restart after changing it.

Code map: `src/store.rs` (Copilot SQLite store), `src/provider/` (Copilot, Claude, Codex), `src/jsonstore.rs` (`~/.atc-tower` state), `src/watch.rs` (live events), `src/gitx.rs`, `src/launch.rs` (editors, terminals, restart), `src/cli.rs` (Copilot CLI), `src/api/` (axum routes). Specs live in `doc/todo/`, plans in `doc/done/`.

## UI tips

- ? (or the ? button): help with features and keyboard shortcuts
- Settings → Projects → "Import from Copilot sessions…" adds folders used in your Copilot sessions as projects (optionally into nested folders built from their paths)
- Prompt box options: model, reasoning effort, mode (interactive/plan/autopilot) and per-run MCP server toggles; they apply to every prompt and new session. Slash commands typed in the prompt box change them: `/model <id>`, `/effort <level>`, `/mode <mode>`, `/mcp [enable|disable <server>]`, `/help`
- 💬 / Alt+R: replies in visited sessions
- 📜 / Alt+L: technical event history
- Ctrl+R / Ctrl+Shift+R (in the prompt): search your past prompts in this session / in all sessions of every CLI; type to filter, ↑↓ to choose, Enter to insert, Esc to close
- Settings (⚙, Ctrl+,): theme, palette, panel order, per-project options
