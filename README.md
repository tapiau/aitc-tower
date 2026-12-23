<p align="center"><img src="epgd.svg" alt="AiTC Tower logo" width="160"></p>

# AiTC Tower

Local web dashboard for AI coding agent sessions, written in Rust. It supports [GitHub Copilot CLI](https://docs.github.com/copilot/concepts/agents/about-copilot-cli), [Claude Code](https://docs.anthropic.com/en/docs/claude-code) and [Codex CLI](https://github.com/openai/codex) out of the box. It reads their session history (read-only), lists sessions of all agents per project in one view, shows their history, lets you send prompts, start new sessions in any of the CLIs, open an editor or a terminal, and manage git worktrees.

Each agent CLI is a provider plugin in the backend (`src/provider/`). To support another agent, add one more provider (see [Adding a provider](#adding-a-provider)).

The server listens on `127.0.0.1` only and rejects foreign `Host` and `Origin` headers.

## Requirements

- Rust 1.85+ (edition 2024) and a C compiler (SQLite is built in)
- `git` on `PATH` (projects, branches, worktrees)
- `copilot`, `claude` or `codex` CLI on `PATH` (needed only to send prompts and list MCP servers)
- Node.js 18+ (only for the frontend tests)

## Run

```sh
cargo run --release -- --no-open
# or
make build && ./aitc-tower-linux-amd64
```

Open <http://127.0.0.1:3901> (default port).

| Option | Env | Meaning |
|---|---|---|
| `--port N` | `PORT` | port to listen on (default 3901) |
| `--no-open` | `AITC_TOWER_NO_OPEN` | do not open the browser |
| `-v` | | print the version |
| `-h` | | show the help |

Other env: `AITC_TOWER_TERMINAL` (terminal binary and optional args, default `-e` style).
AiTC Tower keeps its own state (projects, pins, drafts, settings) in JSON files under `~/.aitc-tower`; it never writes to the agents' own directories (`~/.copilot`, `~/.claude`, `~/.codex`).

## Providers

AiTC Tower shows the sessions of several agent CLIs in one list. Each CLI is a provider:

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
worktree as its own cwd, so AiTC Tower remembers the original in `~/.aitc-tower/session-homes.json`
and passes `-C` on the next resume. **Create worktree** uses the branch `aitc-tower/<session-id-prefix>`;
if an earlier **Remove worktree** kept that branch, the new worktree checks it out again.
A new session can start in its own worktree (**In new worktree** next to **Start**): AiTC Tower
creates the branch `aitc-tower/<random>` (`aitc-tower/<name-slug>-<random>` for a named session) and its worktree, runs the CLI there and binds the worktree
to the session it created. The requested directory becomes the session's home. If no session
appears, AiTC Tower removes the worktree, unless it has changes or commits.
History is read from files, so it shows even when a CLI is not installed; sending needs the CLI on `PATH`.
Copilot sessions that were never used (no `events.jsonl`, no turns, not running) are hidden.
Copilot custom agents are read from `.github/agents/` (in the directory AiTC Tower runs in), `~/.copilot/agents/`
and `agents/` of enabled plugins in `~/.copilot/installed-plugins/`; organization agents are not listed.

Differences from Copilot:
- Claude and Codex sessions have no file events, checkpoints or PR/issue refs.
- Search matches their name and first prompt only (Copilot has a full-text index).
- Run options apply where the CLI has them: Claude takes effort and plan mode; Codex takes none;
  agents, models and MCP servers are Copilot's. The UI hides the options a session's CLI ignores.
- Claude runs with `--permission-mode bypassPermissions`, Codex with
  `--dangerously-bypass-approvals-and-sandbox`, like Copilot's `--allow-all`: nobody is there to approve.

Session metadata of Claude and Codex is cached in `~/.aitc-tower/{claude,codex}-sessions-cache.json`
and re-read only for files whose size or mtime changed.

### Configuration

`~/.aitc-tower/config.json` (optional):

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

### Adding a provider

Providers are plugins behind one Rust trait, `Provider` in `src/provider/mod.rs`. The rest of the
backend (projects, search, stats, live updates, prompts, terminal, worktrees, project import) works
only through this trait, so a new agent CLI needs no changes there:

```rust
pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;                  // "copilot", "claude", "codex", ...
    fn is_available(&self) -> bool;                  // default: the CLI `name()` is on PATH
    fn list_sessions(&self, cwd_prefix: &str, limit: i64, offset: i64) -> Result<Vec<Session>>;
    fn get_session(&self, id: &str) -> Result<Session>;
    fn get_turns(&self, id: &str, limit: i64, offset: i64) -> Result<Vec<Turn>>;
    fn prompt_command(&self, o: &cli::Options) -> Result<cli::Command>;  // send a prompt / start a session
    fn resume_command(&self, id: &str, cwd: &str) -> Result<cli::Command>; // resume in a terminal
}
```

To add one:

1. Write `src/provider/<name>.rs` with a struct that implements `Provider`: read the CLI's session
   files into `Session` and `Turn`, and build the commands that send a prompt and resume a session.
   `claude.rs` (JSONL files) and `codex.rs` (JSONL, optionally zstd) are good templates;
   `metacache.rs` caches session metadata by file size and mtime.
2. Register it in `src/main.rs` behind `cfg.is_provider_enabled("<name>")`. Push its session
   directory to `session_dirs` to get live updates.
3. Add the name to the default `enabled` list in `src/config.rs`.
4. Optional: list the run options the CLI honours in `run_options` (`src/api/state.rs`; the UI hides
   the others), add its new-session prompt settings (the provider loop in `src/jsonstore.rs`) and
   its display name (`AGENT_NAMES` in `web/public/js/detail.js`).

The frontend gets the providers from `/api/providers`, so the new CLI appears in the new-session
picker, in Settings and in the project import without other frontend changes.

## Docker

```sh
docker build -t aitc-tower .
docker run --rm --network host \
  -v "$HOME/.copilot:/home/node/.copilot" \
  -v "$HOME/.claude:/home/node/.claude" \
  -v "$HOME/.codex:/home/node/.codex" \
  -v "$HOME/.aitc-tower:/home/node/.aitc-tower" \
  aitc-tower
```

`--network host` is required because the server binds to `127.0.0.1` (Linux hosts). Mount additional provider directories as needed. The image includes the Copilot CLI; to send prompts from the container, authenticate it (for example pass `-e COPILOT_GITHUB_TOKEN=...`). Opening VS Code, terminals and worktree actions happen on the host and are not available from the container. Use a different port with `-e PORT=...`.

## Windows launcher (WSL)

`aitc-tower-win.exe` opens the UI in a WebView2 window and runs the server inside WSL. The linux server is embedded in the `.exe` and copied to `~/.aitc-tower/bin/` in WSL (only when its hash changed). The server is started detached with its pid in `~/.aitc-tower/server.pid` and its output in `~/.aitc-tower/server.log`; the launcher logs to `%TEMP%\aitc-tower-win.log`.

```bash
rustup target add x86_64-pc-windows-gnu   # once; also needs MinGW-w64 (gcc-mingw-w64-x86-64)
make build-windows                        # writes aitc-tower-win.exe (sources in win/)
```

Flags: `--port 3901`, `--distro <name>`, `--bin <path in WSL>` (use your own server binary instead of the embedded one), `--keep-server`.

### Python launcher

Flags: `--port 3901`, `--distro <name>`, `--bin <path in WSL>`, `--keep-server`, `--server-file`.

- If a server already answers on the port (e.g. started earlier in WSL), it is reused and never stopped.
- A server started by the launcher is stopped when the window closes, unless `--keep-server` is given.

```bash
pip install pywebview
python launcher/aitc_tower_win.py --server-file aitc-tower-linux-amd64
```

`--server-file` is a linux server binary (e.g. `aitc-tower-linux-amd64` from `make build`) that is copied into WSL; without it `--bin` (default `aitc-tower`) must exist in WSL.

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

   It creates shortcuts pointing straight at the launcher in your WSL checkout (`\\wsl.localhost\<distro>\...`, nothing is copied, so `git pull` updates it) and creates **desktop** and **Start menu** shortcuts (`pythonw.exe`, no console window). Useful options (see `--help`): `--python PATH` (custom `pythonw.exe`), `--exe PATH` (use `aitc-tower-win.exe` instead of Python), `--no-menu`, `--no-desktop`, `--keep-server`. Re-run it if you move the checkout.

The `aitc-tower` server binary must exist in WSL (`--bin`, default `aitc-tower` on `PATH`), or be installed by the launcher via `--server-file`. If it is missing and `--server-file` is not given, the launcher asks whether to install it (it uses `aitc-tower-linux-amd64` found next to the launcher/in the current directory, otherwise it shows a file picker; build it with `bin/build-linux.sh`).

#### Run directly in WSL (no Windows launcher)

If the Windows launcher cannot run (Windows binaries disabled, no pywebview, WSL-only setup):

1. In WSL, build and install the server:

   ```bash
   make build && make install
   ```

   This builds `aitc-tower-linux-amd64` and copies it to `~/.aitc-tower/bin/aitc-tower`.

2. Run it:

   ```bash
   ~/.aitc-tower/bin/aitc-tower --no-open
   ```

   Open <http://127.0.0.1:3901> in your Windows browser. All editing, terminals and worktree actions run in WSL (unchanged).

#### Manual setup (what the script does)

Use this if the script cannot be run or you want to customise the shortcut.

1. Install Python and `pywebview` as above.
2. Check that the launcher starts (a console window stays open, errors are visible):

   ```
   "C:\Program Files\Python312\python.exe" "\\wsl.localhost\Debian\home\<user>\...\aitc-tower\launcher\aitc_tower_win.py" --server-file "\\wsl.localhost\Debian\home\<user>\...\aitc-tower-linux-amd64"
   ```

3. Create a desktop shortcut: right-click the desktop, **New → Shortcut**, and as the location enter the command with `pythonw.exe` (no console window):

   ```
   "C:\Program Files\Python312\pythonw.exe" "\\wsl.localhost\Debian\home\<user>\...\aitc-tower\launcher\aitc_tower_win.py"
   ```

   Append flags after the script path if needed (e.g. `--server-file "\\wsl.localhost\Debian\...\aitc-tower-linux-amd64"`). Name it "aitc-tower"; optionally set an icon in the shortcut's properties.

   Replace `Debian` with your distro name (`wsl -l` lists them) and the path with your checkout location. With `pythonw.exe` errors are invisible; if the window does not appear, run the command from step 2.

Front-end preferences (theme, panel order, widths, filters, visited sessions) are mirrored to `~/.aitc-tower/ui-prefs.json`, so they survive clearing the browser or webview storage.

## Development

```sh
cargo build && cargo clippy && cargo test
node --test web/test/*.test.mjs
make test   # both
```

The frontend (`web/public`, vanilla JS, shared unchanged with the Go version) is embedded into the binary with `rust-embed`, so rebuild and restart after changing it.

Code map: `src/store.rs` (Copilot SQLite store), `src/provider/` (provider plugins: Copilot, Claude, Codex), `src/jsonstore.rs` (`~/.aitc-tower` state), `src/watch.rs` (live events), `src/gitx.rs`, `src/launch.rs` (editors, terminals, restart), `src/cli.rs` (Copilot CLI), `src/api/` (axum routes). Specs live in `doc/todo/`, plans in `doc/done/`.

## UI tips

- ? (or the ? button): help with features and keyboard shortcuts
- Settings → Projects → "Import from agent sessions…" adds folders used in your agent sessions as projects; checkboxes choose which tools (Copilot, Claude, Codex) to import from (optionally into nested folders built from their paths)
- Prompt box options: model, reasoning effort, mode (interactive/plan/autopilot) and per-run MCP server toggles; they apply to every prompt and new session, where the session's CLI supports them. Slash commands typed in the prompt box change them: `/model <id>`, `/effort <level>`, `/mode <mode>`, `/mcp [enable|disable <server>]`, `/help`
- 💬 / Alt+R: replies in visited sessions
- 📜 / Alt+L: technical event history
- Ctrl+R / Ctrl+Shift+R (in the prompt): search your past prompts in this session / in all sessions of every CLI; type to filter, ↑↓ to choose, Enter to insert, Esc to close
- Prompts sent while the agent works are queued below the conversation and run in order. Edit (or ↑ in an empty prompt) loads a row back into the prompt, ↑ ↓ move to the previous/next row; Enter saves it in place, Esc cancels. The queue pauses when it reaches a row being edited. The queue is saved (like other UI settings) and resumes after a reload once the session's CLI is no longer running. Stop (next to Send) ends the running agent and pauses the queue; Resume continues it.
- Settings (⚙, Ctrl+,): theme, palette, panel order, per-project options
