# Lessons

- Per-session UI state (e.g. optimistic pending prompt) must be keyed by session id, otherwise it leaks across selections.
- Go 1.22+ ServeMux: `"GET /"` conflicts with method-less subtree patterns such as `"/api/"`; register the catch-all as `"/"`.
- Delegated agents can vanish without a report; verify their output (tests present, build green) before relying on it.
- Write files with create/edit only, also in delegated prompts (no bash heredocs).
- After every meaningful change (feature, fix, build/tooling), add a `doc/blog/` entry in the same turn, before committing; do not wait for the user to ask. One entry per topic, not one summary at the end.
- Never run `git checkout -- <path>` to undo your own edits: the working tree can hold the user's uncommitted work. Revert only your own hunks.
- Keyboard shortcuts with Shift: `e.key` is `'R'`, not `'r'`. Match `e.code === 'KeyR'`.
- The UI is embedded in the binary: after `make install` the running server serves the old UI until a restart. Test a new build on a separate port (`--no-open --port 3999`).
- "All sessions" means every provider (Copilot, Claude, Codex), not only the Copilot store.
- pywebview blocks text selection and downloads by default: use `create_window(text_select=True)` and `webview.settings["ALLOW_DOWNLOADS"] = True`.
