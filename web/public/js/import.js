import { api, get } from './api.js';
import { h, modal, toast } from './dom.js';
import { timeAgo } from './util.js';

const GROUPS_KEY = 'aitc-tower-groups';

// Adds the paths to the saved folder tree, nesting them in folders named after their directories
// relative to the deepest directory shared by all of them. Existing folders with the same name are reused.
function placeInFolders(paths) {
  let tree = [];
  try {
    const g = JSON.parse(localStorage.getItem(GROUPS_KEY));
    if (g && Array.isArray(g.tree)) tree = g.tree;
  } catch {
    /* start empty */
  }
  const parts = paths.map((p) => p.split('/').filter(Boolean));
  const dirs = parts.map((a) => a.slice(0, -1));
  let common = dirs[0] || [];
  for (const d of dirs) {
    let i = 0;
    while (i < common.length && i < d.length && common[i] === d[i]) i++;
    common = common.slice(0, i);
  }
  const seen = new Set();
  const collect = (nodes) => nodes.forEach((n) => (n.t === 'f' ? collect(n.children || []) : seen.add(n.path)));
  collect(tree);
  paths.forEach((path, k) => {
    if (seen.has(path)) return;
    let level = tree;
    for (const name of dirs[k].slice(common.length)) {
      let f = level.find((n) => n.t === 'f' && n.name === name);
      if (!f) {
        f = { t: 'f', id: `g${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`, name, collapsed: false, children: [] };
        level.push(f);
      }
      f.children ||= [];
      level = f.children;
    }
    level.push({ t: 'p', path });
  });
  localStorage.setItem(GROUPS_KEY, JSON.stringify({ tree }));
}

// Lists project folders found in Copilot, Claude and Codex sessions that are not registered yet and lets the user import them.
export async function openProjectImport(onDone) {
  let info;
  try {
    info = await get('/api/projects/import?force=1');
  } catch (e) {
    toast(`Import failed: ${e.message}`, 'error');
    return;
  }
  if (!info.candidates?.length) {
    toast('No new projects found in agent sessions', 'info');
    return;
  }

  const title = (n) => n.charAt(0).toUpperCase() + n.slice(1);
  const tools = [...new Set(info.candidates.flatMap((c) => Object.keys(c.providers || {})))].sort();
  const toolBoxes = tools.map((name) => ({ name, box: h('input', { type: 'checkbox', checked: true }) }));
  const chosen = () => toolBoxes.filter(({ box }) => box.checked).map(({ name }) => name);
  const count = h('span');
  const boxes = info.candidates.map((c) => {
    const box = h('input', { type: 'checkbox', checked: true });
    const sessions = h('span', { class: 'muted' });
    const row = h('label', { class: 'import-row', title: c.path }, box, h('strong', null, c.name), h('span', { class: 'muted' }, c.path), sessions);
    return { c, box, row, sessions };
  });
  const toggleAll = h('input', { type: 'checkbox', checked: true });
  // Shows only folders with sessions of the chosen tools; hidden ones are not imported.
  const refresh = () => {
    const on = chosen();
    let shown = 0;
    for (const b of boxes) {
      const n = on.reduce((sum, t) => sum + (b.c.providers?.[t] || 0), 0);
      b.row.hidden = !n;
      if (n) shown++;
      const per = Object.entries(b.c.providers || {}).filter(([t]) => on.includes(t)).map(([t, k]) => `${title(t)} ${k}`).join(', ');
      b.sessions.textContent = `${n} session${n === 1 ? '' : 's'} (${per}) · ${timeAgo(b.c.last_used)}`;
    }
    count.textContent = `Found ${shown} folder(s) used in your agent sessions. Choose which to add as projects.`;
  };
  toolBoxes.forEach(({ box }) => box.addEventListener('change', refresh));
  toggleAll.addEventListener('change', () => boxes.forEach(({ box, row }) => !row.hidden && (box.checked = toggleAll.checked)));
  refresh();
  const byFolder = h('input', { type: 'checkbox' });
  const submit = async (paths) => {
    try {
      const r = await api('POST', '/api/projects/import', { paths });
      if (byFolder.checked && paths.length) placeInFolders(paths);
      close();
      if (r?.added) toast(`Imported ${r.added} project${r.added === 1 ? '' : 's'}`, 'success');
      await onDone?.();
    } catch (e) {
      toast(`Import failed: ${e.message}`, 'error');
    }
  };
  const { close } = modal(
    'import-modal',
    h('h3', null, 'Import projects from agent sessions'),
    h('div', { style: { display: 'flex', gap: '16px', alignItems: 'center' } }, 'Tools:', ...toolBoxes.map(({ name, box }) => h('label', { class: 'check' }, box, ` ${title(name)}`))),
    h('p', { class: 'muted' }, count),
    h('label', { class: 'check' }, toggleAll, ' Select all'),
    h('div', { class: 'import-list' }, ...boxes.map(({ row }) => row)),
    h('label', { class: 'check', title: 'Creates nested folders from the directory structure' }, byFolder, ' Put into folders based on paths'),
    h(
      'div',
      { class: 'folder-bar' },
      h('button', { class: 'btn primary', type: 'button', onclick: () => submit(boxes.filter(({ box, row }) => box.checked && !row.hidden).map(({ c }) => c.path)) }, 'Import selected'),
      h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Cancel'),
    ),
  );
}
