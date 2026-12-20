import { api, get, enc } from './api.js';
import { state, bus, saveFilters, projectKey } from './state.js';
import { h, $, toast, modal } from './dom.js';
import { projectIndicators, sessionInProject } from './logic.js';
import { loadProjects } from './data.js';

const list = () => $('#project-list');
let dragKey = null;
let dirty = false;

// Folders form a tree stored as {tree:[{t:'f',id,name,collapsed,children:[...]},{t:'p',path}]} (mirrored by prefs.js).
const GROUPS_KEY = 'aitc-tower-groups';
const keyOf = (n) => (n.t === 'f' ? `f:${n.id}` : `p:${n.path}`);

function loadTree() {
  let tree = [];
  try {
    const g = JSON.parse(localStorage.getItem(GROUPS_KEY));
    if (g && Array.isArray(g.tree)) tree = g.tree;
  } catch {
    /* start empty */
  }
  const paths = new Set(state.projects.map((p) => p.main_repo_path));
  const seen = new Set();
  const clean = (nodes) =>
    nodes.filter((n) => {
      if (n.t === 'f') {
        n.children = clean(n.children || []);
        return true;
      }
      if (!paths.has(n.path) || seen.has(n.path)) return false;
      seen.add(n.path);
      return true;
    });
  tree = clean(tree);
  for (const p of state.projects) if (!seen.has(p.main_repo_path)) tree.push({ t: 'p', path: p.main_repo_path });
  return tree;
}
const saveTree = (tree) => localStorage.setItem(GROUPS_KEY, JSON.stringify({ tree }));

function find(nodes, key) {
  for (let i = 0; i < nodes.length; i++) {
    if (keyOf(nodes[i]) === key) return { arr: nodes, i, node: nodes[i] };
    if (nodes[i].t === 'f') {
      const r = find(nodes[i].children, key);
      if (r) return r;
    }
  }
  return null;
}

const flatPaths = (nodes) => nodes.flatMap((n) => (n.t === 'f' ? flatPaths(n.children) : [n.path]));

export function renderProjects() {
  if (state.dragging) {
    dirty = true;
    return;
  }
  dirty = false;
  const active = state.filters.project;
  $('#project-clear').hidden = !active;
  const tree = loadTree();
  const byPath = new Map(state.projects.map((p) => [p.main_repo_path, p]));
  const out = [];
  const walk = (nodes, depth) => {
    for (const n of nodes) {
      const pad = { paddingLeft: `${10 + depth * 14}px` };
      if (n.t === 'f') {
        out.push(folderRow(n, tree, pad, folderIndicators(n, byPath)));
        if (!n.collapsed) walk(n.children, depth + 1);
        continue;
      }
      const p = byPath.get(n.path);
      const ind = projectIndicators(p, state.sessions, state.seen, state.streaming);
      const count = state.sessions.filter((s) => sessionInProject(s, p)).length;
      out.push(
        h(
          'div',
          {
            class: `project-row${p.main_repo_path === active ? ' active' : ''}`,
            title: p.main_repo_path,
            style: pad,
            dataset: { key: keyOf(n), kind: 'p' },
            onclick: () => bus.emit('project-click', p.main_repo_path),
            ...dragProps,
          },
          ind.working ? h('span', { class: 'project-working', title: 'Agent is working' }) : h('span', { class: 'project-dot-off' }),
          h('span', { class: 'project-name' }, p.name || p.main_repo_path),
          p.branch ? h('span', { class: 'project-branch', title: `Current branch: ${p.branch}` }, `⎇ ${p.branch}`) : null,
          ind.unread ? h('span', { class: 'project-unread', title: `${ind.unread} unread` }, String(ind.unread)) : null,
          h('span', { class: 'project-count' }, String(count)),
          h('button', { class: 'icon-btn project-remove', title: 'Remove project from the list', onclick: (e) => (e.stopPropagation(), removeProject(p)) }, '✕'),
        ),
      );
    }
  };
  walk(tree, 0);
  list().replaceChildren(...out);
}

async function removeProject(p) {
  const name = p.name || p.main_repo_path;
  if (!confirm(`Remove project "${name}" from the list?\nCopilot CLI data, worktrees and your repository are not touched.`)) return;
  try {
    await api('DELETE', `/api/projects/${enc(projectKey(p))}?removeWorktrees=false`);
    toast(`Removed ${name}`, 'success');
  } catch (e) {
    if (e.status === 404) toast('Project was already removed', 'info');
    else {
      toast(e.status === 409 ? `Blocked by active sessions: ${(e.payload?.sessionIds || []).join(', ')}` : e.message, 'error');
      return;
    }
  }
  if (state.filters.project === p.main_repo_path) bus.emit('project-click', p.main_repo_path);
  await loadProjects();
}

function folderIndicators(f, byPath) {
  const agg = { working: false, unread: 0 };
  for (const c of f.children) {
    const i = c.t === 'f' ? folderIndicators(c, byPath) : byPath.has(c.path) ? projectIndicators(byPath.get(c.path), state.sessions, state.seen, state.streaming) : null;
    if (!i) continue;
    agg.working ||= !!i.working;
    agg.unread += i.unread || 0;
  }
  return agg;
}

function folderRow(f, tree, pad, ind) {
  const save = () => {
    saveTree(tree);
    renderProjects();
  };
  const btn = (title, text, fn) => h('button', { class: 'icon-btn', title, onclick: (e) => (e.stopPropagation(), fn()) }, text);
  return h(
    'div',
    { class: 'group-row', style: pad, dataset: { key: keyOf(f), kind: 'f' }, onclick: () => ((f.collapsed = !f.collapsed), save()), ...dragProps },
    h('span', null, f.collapsed ? '▸ ' : '▾ '),
    ind.working ? h('span', { class: 'project-working', title: 'Agent is working inside' }) : null,
    h('span', { class: 'project-name' }, `📁 ${f.name}`),
    ind.unread ? h('span', { class: 'project-unread', title: `${ind.unread} unread in folder` }, String(ind.unread)) : null,
    btn('Rename folder', '✎', () => {
      const name = prompt('Folder name', f.name)?.trim();
      if (name) ((f.name = name), save());
    }),
    btn('Delete folder (contents move up a level)', '✕', () => {
      const n = f.children.length;
      if (!confirm(`Delete folder "${f.name}"?${n ? ` Its ${n} item${n === 1 ? '' : 's'} will move up a level.` : ''}`)) return;
      const r = find(tree, keyOf(f));
      r.arr.splice(r.i, 1, ...f.children);
      save();
    }),
  );
}

function addGroup() {
  const name = prompt('New folder name')?.trim();
  if (!name) return;
  const tree = loadTree();
  tree.unshift({ t: 'f', id: `g${Date.now().toString(36)}`, name, collapsed: false, children: [] });
  saveTree(tree);
  renderProjects();
}

function clearMarks(row) {
  row.classList.remove('drop-before', 'drop-after', 'drop-into');
}

function dropMode(row, e) {
  const r = row.getBoundingClientRect();
  const y = (e.clientY - r.top) / r.height;
  if (row.dataset.kind === 'f') return y < 0.25 ? 'before' : y > 0.75 ? 'after' : 'into';
  return y < 0.5 ? 'before' : 'after';
}

function onDragStart(e) {
  dragKey = e.currentTarget.dataset.key;
  state.dragging = true;
  e.dataTransfer.effectAllowed = 'move';
  e.dataTransfer.setData('text/plain', dragKey);
  e.currentTarget.classList.add('dragging');
}

function onDragOver(e) {
  if (!state.dragging) return;
  e.preventDefault();
  e.stopPropagation();
  const row = e.currentTarget;
  clearMarks(row);
  row.classList.add(`drop-${dropMode(row, e)}`);
}

async function moveTo(targetKey, mode) {
  const tree = loadTree();
  const src = find(tree, dragKey);
  if (!src || targetKey === dragKey) return;
  if (src.node.t === 'f' && find(src.node.children, targetKey)) return; // cannot drop a folder into itself
  src.arr.splice(src.i, 1);
  if (!targetKey) tree.push(src.node);
  else {
    const t = find(tree, targetKey);
    if (mode === 'into') {
      t.node.collapsed = false;
      t.node.children.push(src.node);
    } else t.arr.splice(t.i + (mode === 'after' ? 1 : 0), 0, src.node);
  }
  saveTree(tree);
  const byPath = new Map(state.projects.map((p) => [p.main_repo_path, p]));
  const order = flatPaths(tree);
  state.projects = order.map((p) => byPath.get(p));
  try {
    await api('PUT', '/api/projects/order', { order });
  } catch (err) {
    toast(`Could not save project order: ${err.message}`, 'error');
    loadProjects();
  }
}

async function onDrop(e) {
  e.preventDefault();
  e.stopPropagation();
  const row = e.currentTarget;
  const mode = dropMode(row, e);
  const key = row.dataset.key;
  onDragEnd();
  await moveTo(key, mode);
  renderProjects();
}

function onDragEnd() {
  state.dragging = false;
  list().querySelectorAll('.dragging, .drop-before, .drop-after, .drop-into').forEach((r) => r.classList.remove('dragging', 'drop-before', 'drop-after', 'drop-into'));
  if (dirty) renderProjects();
}

const dragProps = {
  draggable: 'true',
  ondragstart: onDragStart,
  ondragover: onDragOver,
  ondragleave: (e) => clearMarks(e.currentTarget),
  ondrop: onDrop,
  ondragend: onDragEnd,
};

export function initSidebar() {
  $('#project-clear').addEventListener('click', () => {
    state.filters.project = '';
    saveFilters();
    bus.emit('filters-changed');
  });
  $('#project-add').addEventListener('click', openFolderModal);
  // Dropping on the empty area moves the item to the end of the root.
  list().addEventListener('dragover', (e) => state.dragging && e.preventDefault());
  list().addEventListener('drop', async (e) => {
    e.preventDefault();
    onDragEnd();
    await moveTo('', 'after');
    renderProjects();
  });
  const addBtn = $('#project-add');
  addBtn.before(h('button', { class: addBtn.className, id: 'group-add', type: 'button', title: 'New folder', onclick: addGroup }, '🗀'));
}

const joinPath = (dir, name) => {
  const sep = dir.includes('\\') && !dir.includes('/') ? '\\' : '/';
  return dir.endsWith(sep) ? dir + name : dir + sep + name;
};

function openFolderModal() {
  let current = '';
  let parent = null;
  const pathInput = h('input', { type: 'text', class: 'folder-path', placeholder: 'Absolute folder path', autocomplete: 'off' });
  const nameInput = h('input', { type: 'text', placeholder: 'Project name (optional)', autocomplete: 'off' });
  const up = h('button', { class: 'btn', type: 'button', title: 'Parent folder', onclick: () => parent && load(parent) }, '↑');
  const go = h('button', { class: 'btn', type: 'button', onclick: () => load(pathInput.value.trim()) }, 'Go');
  const rows = h('div', { class: 'folder-list' });
  const error = h('div', { class: 'form-error' });
  const add = h('button', { class: 'btn primary', type: 'button', onclick: addFolder }, 'Add this folder');
  const { close } = modal(
    'folder-modal',
    h('h3', null, 'Add project'),
    h('div', { class: 'folder-bar' }, up, pathInput, go),
    rows,
    error,
    h('div', { class: 'folder-bar' }, nameInput, add, h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Cancel')),
  );
  pathInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') load(pathInput.value.trim());
  });

  async function load(path) {
    error.textContent = '';
    try {
      const d = await get(`/api/fs/dirs${path ? `?path=${enc(path)}` : ''}`);
      current = d.path;
      parent = d.parent || null;
      pathInput.value = current;
      up.disabled = !parent;
      rows.replaceChildren(
        ...(d.dirs || []).map((name) =>
          h('div', { class: `folder-row${name.startsWith('.') ? ' dot' : ''}`, onclick: () => load(joinPath(current, name)) }, '📁 ', name),
        ),
      );
      if (!(d.dirs || []).length) rows.append(h('div', { class: 'muted pad' }, 'No subfolders'));
    } catch (e) {
      error.textContent = e.message;
    }
  }

  async function addFolder() {
    error.textContent = '';
    const body = { folderPath: current };
    if (nameInput.value.trim()) body.name = nameInput.value.trim();
    try {
      const p = await api('POST', '/api/projects/add', body);
      close();
      toast(`Added project ${p?.name || current}`, 'success');
      await loadProjects();
    } catch (e) {
      error.textContent = e.status === 409 ? 'Project already exists' : e.message;
    }
  }

  load(state.filters.project || '');
}
