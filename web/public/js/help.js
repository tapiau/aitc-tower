import { $, h, modal } from './dom.js';

const SHORTCUTS = [
  ['Anywhere', [
    [['?'], 'Show this help'],
    [['Ctrl/⌘', ','], 'Open settings'],
    [['Alt', 'R'], 'Replies in visited sessions'],
    [['Alt', 'L'], 'Event history (when Debug is on in settings)'],
    [['Esc'], 'Close a panel, popup or this help'],
  ]],
  ['Prompt box', [
    [['Enter'], 'Send the prompt, or queue it while the agent works'],
    [['↑ ↓'], 'Edit queued prompts: ↑ in an empty prompt box edits the last one, ↑ ↓ move between them; Enter saves in place, Esc cancels'],
    [['Shift', 'Enter'], 'New line'],
    [['@'], 'Mention a file: ↑ ↓ to choose, Enter or Tab to insert'],
    [['Ctrl', 'R'], 'Search your past prompts in this session'],
    [['Ctrl', 'Shift', 'R'], 'Search your past prompts in all sessions'],
    [['/model', '/effort', '/mode', '/mcp'], 'Change run options; /help lists them'],
  ]],
  ['Other', [
    [['Enter'], 'Save a session name (after ✎); Esc cancels'],
    [['↑ ↓'], 'Move between tabs in settings'],
  ]],
];

const FEATURES = [
  ['Projects', 'Add a folder with +, group projects into folders with 🗀 and drag them to reorder. A green dot means an agent is working there. Settings → Projects imports folders from your Copilot, Claude and Codex sessions.'],
  ['Sessions', 'Copilot, Claude and Codex sessions in one list. Filter by text, status or PR/issue, sort them and pin (📌) the ones you need. “Search content” does a full-text search of Copilot history. A coloured left edge marks a session with replies you did not read.'],
  ['New session', '“+ New Session” starts a CLI in a folder with an optional name and agent. Tick “In new worktree” to run it in a new git worktree on its own branch (named after the session when you give a name). Settings → General and the backend tabs set the first prompt.'],
  ['Session detail', 'Shows the history and checkpoints. ⬇ .md saves an agent reply as Markdown. Use the buttons to open the session in a terminal or editor and to create or remove a git worktree; while it exists, prompts, the terminal and editors run in it. Drag the panel edge to resize it, or double-click it to collapse.'],
  ['Run options', 'Agent, model, reasoning effort, mode and MCP servers apply to every prompt and new session. AiTC Tower hides the options that a CLI does not support.'],
  ['Replies', '💬 lists the latest answers in the sessions you visited, so you can follow several agents at the same time.'],
];

const keys = (ks) => ks.flatMap((k, i) => [i && !k.startsWith('/') ? '+' : i ? ' ' : null, h('kbd', null, k)]);

export function openHelp() {
  if ($('.help-modal')) return;
  const { overlay, close } = modal(
    'help-modal',
    h('div', { class: 'help-head' }, h('h3', null, 'Help'), h('button', { class: 'icon-btn', 'aria-label': 'Close', onclick: () => close() }, '✕')),
    h('h4', null, 'Keyboard shortcuts'),
    ...SHORTCUTS.map(([title, rows]) =>
      h('table', { class: 'help-keys' }, h('caption', null, title), ...rows.map(([ks, what]) => h('tr', null, h('td', null, keys(ks)), h('td', null, what))))),
    h('h4', null, 'Features'),
    h('dl', { class: 'help-features' }, ...FEATURES.flatMap(([t, d]) => [h('dt', null, t), h('dd', null, d)])),
  );
  overlay.tabIndex = -1;
  overlay.focus();
  overlay.addEventListener('keydown', (e) => e.key === 'Escape' && close());
}

const typing = (el) => el?.closest?.('input, textarea, select, [contenteditable=""], [contenteditable=true]');

export function initHelp() {
  $('#help-btn').addEventListener('click', openHelp);
  document.addEventListener('keydown', (e) => {
    if (e.key === '?' && !e.ctrlKey && !e.metaKey && !e.altKey && !typing(e.target)) {
      e.preventDefault();
      openHelp();
    }
  });
}
