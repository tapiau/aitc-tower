import { api, get, enc } from './api.js';
import { state, bus } from './state.js';
import { h, $, toast, trustedHtml } from './dom.js';
import { renderMarkdown } from './markdown.js';
import { timeAgo, debounce, clockTime, duration } from './util.js';
import { loadSessions } from './data.js';
import { withFailures, sessionName, stripSystemTags, truncate, formatTimer, sessionInProject, composeNewSessionPrompt } from './logic.js';

const scroller = () => $('#detail-scroll');
const chrono = () => $('#detail-chrono');
let inflight = null; // the running refresh, so callers can await it
let queued = false;
let editor = 'idea';
const EDITORS = { idea: 'IntelliJ', vscode: 'VS Code' };
// The new session prompt when settings hide it from the conversation; "" shows all.
let hiddenPrompt = '';

async function loadEditor(d) {
  const p = state.projects.find((x) => sessionInProject(d, x));
  try {
    const r = await get('/api/settings/resolved' + (p ? '?project=' + enc(p.project_key || p.main_repo_path) : ''));
    const e = r?.launchers?.editor ?? r?.['launchers.editor'];
    editor = EDITORS[e] ? e : 'idea';
    const hide = (r?.new_session?.hide_prompt ?? r?.['new_session.hide_prompt']) === 'hide';
    const next = hide ? composeNewSessionPrompt(r, d.provider || 'copilot') : '';
    if (next !== hiddenPrompt) {
      hiddenPrompt = next;
      if (state.selectedId === d.id && state.detail) keepScroll(() => renderChrono(state.detail));
    }
  } catch {
    editor = 'idea';
  }
  const btn = $('#detail-actions .open-editor');
  if (btn && state.selectedId === d.id) btn.textContent = 'Open in ' + EDITORS[editor];
}

export const fetchDetail = (id, { cursor, limit, signal } = {}) => {
  const q = new URLSearchParams();
  if (cursor != null) q.set('cursor', cursor);
  if (limit) q.set('limit', limit);
  const qs = q.toString();
  return get(`/api/sessions/${enc(id)}${qs ? `?${qs}` : ''}`, { signal });
};

// Pages through the whole conversation so a long session is shown in full.
export async function fetchAllDetail(id, { signal } = {}) {
  let d = await fetchDetail(id, { signal });
  while (d.has_more && d.next_cursor != null) {
    const next = await fetchDetail(id, { cursor: d.next_cursor, signal });
    d = { ...d, chronology: d.chronology.concat(next.chronology || []), has_more: next.has_more, next_cursor: next.next_cursor };
  }
  return d;
}

function keepScroll(fn, { toBottom = false } = {}) {
  const el = scroller();
  const top = el.scrollTop;
  const atBottom = el.scrollHeight - top - el.clientHeight < 40;
  fn();
  el.scrollTop = toBottom || atBottom ? el.scrollHeight : top;
}

export function showEmpty() {
  $('#detail-empty').hidden = false;
  for (const id of ['header', 'actions', 'worktree', 'checkpoints', 'chrono']) $(`#detail-${id}`).replaceChildren();
}

export function showLoading() {
  $('#detail-empty').hidden = true;
  for (const id of ['header', 'actions', 'worktree', 'checkpoints']) $(`#detail-${id}`).replaceChildren();
  chrono().replaceChildren(h('div', { class: 'muted pad' }, 'Loading session…'));
}

export function showError(msg) {
  chrono().replaceChildren(h('div', { class: 'form-error pad' }, msg));
}

export function renderDetail(d, { reset = false } = {}) {
  $('#detail-empty').hidden = true;
  keepScroll(
    () => {
      renderHeader(d);
      renderCheckpoints(d.checkpoints || []);
      renderChrono(d);
    },
    { toBottom: reset },
  );
}

let renaming = false;

function startRename(span, d) {
  renaming = true;
  const input = h('input', { type: 'text', class: 'rename-input', value: sessionName(d), maxlength: 200 });
  let done = false;
  const finish = async (save) => {
    if (done) return;
    done = true;
    renaming = false;
    const name = input.value.trim();
    if (save && name !== sessionName(d)) {
      try {
        await api('PUT', `/api/sessions/${enc(d.id)}/name`, { name });
        await loadSessions();
      } catch (e) {
        toast(e.message, 'error');
      }
    }
    await runRefresh();
    if (state.detail && state.detail.id === d.id) renderHeader(state.detail);
  };
  input.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') finish(true);
    else if (e.key === 'Escape') finish(false);
  });
  input.addEventListener('blur', () => finish(true));
  span.replaceWith(input);
  input.focus();
  input.select();
}

function renderHeader(d) {
  const s = state.sessions.find((x) => x.id === d.id) || {};
  const refs = (d.refs || s.refs || []).map((r) => {
    const type = r.ref_type || r.type || '';
    const val = r.ref_value ?? r.number ?? r.value ?? r.id ?? '';
    return h('span', { class: 'chip' }, `${type === 'pr' ? 'PR' : type === 'issue' ? 'Issue' : type} ${val}`);
  });
  const meta = [
    ['repository', d.repository],
    ['agent', d.agent],
  ].filter(([, v]) => v);
  const footMeta = [
    ['cwd', d.cwd],
    ['branch', d.branch],
    ['updated', timeAgo(d.updated_at)],
  ].filter(([, v]) => v);
  $('#detail-header').replaceChildren(
    h(
      'div',
      { class: 'detail-head' },
      h('div', { class: 'detail-title' }, h('span', { class: 'detail-name' }, sessionName(d)), h('button', { class: 'turn-dl', title: 'Rename session', onclick: (e) => startRename(e.currentTarget.previousElementSibling, d) }, '✎')),
      h('div', { class: 'detail-meta' }, ...meta.map(([k, v]) => h('div', null, h('span', { class: 'muted' }, `${k}: `), v)), refs.length ? h('div', null, ...refs) : null),
    ),
  );
  $('#detail-actions').replaceChildren(
    h('div', { class: 'detail-meta foot-meta' }, ...footMeta.map(([k, v]) => h('div', null, h('span', { class: 'muted' }, `${k}: `), v))),
    h(
      'div',
      { class: 'detail-actions' },
      h('button', { class: 'btn open-editor', onclick: () => launch(d.id, editor) }, 'Open in ' + EDITORS[editor]),
      h('button', { class: 'btn', onclick: () => launch(d.id, 'terminal') }, 'Open in terminal'),
    ),
  );
  loadEditor(d);
}

async function launch(id, kind, file) {
  try {
    const r = await api('POST', `/api/sessions/${enc(id)}/launch/${kind}`, file ? { path: file, file } : {});
    if (r && r.ok === false) toast(`${r.error || 'Launch failed'}${r.hint ? ` — ${r.hint}` : ''}`, 'error', 7000);
    else if (r && r.focused === false && r.hint) toast(r.hint, 'info', 6000);
  } catch (e) {
    toast(e.payload?.hint ? `${e.message} — ${e.payload.hint}` : e.message, 'error', 7000);
  }
}

function renderCheckpoints(cps) {
  $('#detail-checkpoints').replaceChildren(
    cps.length
      ? h(
          'details',
          { class: 'checkpoints' },
          h('summary', null, `Checkpoints (${cps.length})`),
          ...cps.map((c, i) =>
            h('div', { class: 'checkpoint' }, h('strong', null, `${c.checkpoint_number ?? i + 1}. ${c.title || ''}`), c.overview ? h('div', { class: 'muted' }, truncate(String(c.overview), 600)) : null),
          ),
        )
      : '',
  );
}

function userTurn(text, ts) {
  const msg = truncate(stripSystemTags(text), 500);
  return h('div', { class: 'turn user' }, h('div', { class: 'turn-meta' }, 'You', ts ? h('span', { class: 'muted', title: ts }, ` · ${clockTime(ts)}`) : null), h('div', { class: 'turn-text' }, msg));
}

const AGENT_NAMES = { copilot: 'Copilot', claude: 'Claude', codex: 'Codex' };
const agentName = () => AGENT_NAMES[state.detail?.provider] || 'Copilot';

function assistantTurn(text, ts, took = '') {
  const body = h('div', { class: 'turn-text md' });
  const id = state.detail?.id;
  const imageUrl = id ? (p) => `/api/sessions/${enc(id)}/image?path=${encodeURIComponent(p)}` : null;
  trustedHtml(body, renderMarkdown(truncate(String(text), 3000), { imageUrl }));
  // a mentioned image that does not exist (or no longer does) shows nothing
  body.addEventListener('error', (e) => e.target.closest?.('.md-img')?.remove(), true);
  const dl = h('button', { class: 'turn-dl', title: 'Download as Markdown', onclick: () => downloadMarkdown(text, ts) }, '⬇ .md');
  return h('div', { class: 'turn assistant' }, h('div', { class: 'turn-meta' }, agentName(), ts ? h('span', { class: 'muted' }, ` · ${timeAgo(ts)}`) : null, took ? h('span', { class: 'muted', title: 'Time to reply' }, ` · ⏱ ${took}`) : null, dl), body);
}

function downloadMarkdown(text, ts) {
  const stamp = (ts ? new Date(ts) : new Date()).toISOString().replace(/[:T]/g, '-').slice(0, 19);
  const url = URL.createObjectURL(new Blob([String(text)], { type: 'text/markdown;charset=utf-8' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = `reply-${stamp}.md`;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function fileEvent(item, cwd) {
  return h(
    'div',
    { class: 'file-event', title: cwd ? 'Open in ' + EDITORS[editor] : item.file_path, onclick: cwd ? () => launch(state.selectedId, editor, item.file_path) : null },
    h('span', { class: `badge file-${item.tool_name}` }, item.tool_name),
    h('span', { class: 'file-path' }, item.file_path),
  );
}

function failureTurn(message) {
  return h('div', { class: 'turn form-error' }, `Send failed: ${message}`);
}

function renderChrono(d) {
  const items = [];
  for (const c of withFailures(d.chronology, d.failures)) {
    if (c.kind === 'failure') items.push(userTurn(c.prompt, c.timestamp), failureTurn(c.message));
    if (c.kind === 'turn') {
      const text = stripSystemTags(c.user_message);
      if (text && text !== hiddenPrompt) items.push(userTurn(c.user_message, c.started_at || c.timestamp));
      if (c.assistant_response) items.push(assistantTurn(c.assistant_response, c.ended_at || c.timestamp, duration(c.started_at, c.ended_at)));
    } else if (c.kind === 'file') items.push(fileEvent(c, d.cwd));
  }
  if (!items.length) items.push(h('div', { class: 'muted pad' }, 'No conversation yet'));
  if (d.has_more) {
    items.push(h('button', { class: 'btn load-more', onclick: loadMore }, 'Load more'));
  }
  chrono().replaceChildren(...items);
  const p = state.pending.get(d.id);
  if (p) chrono().append(p.user, p.working);
}

async function loadMore(e) {
  const d = state.detail;
  if (!d || !d.has_more) return;
  const id = d.id;
  e.currentTarget.disabled = true;
  try {
    const next = await fetchDetail(id, { cursor: d.next_cursor });
    if (state.selectedId !== id) return;
    state.detail = { ...d, chronology: d.chronology.concat(next.chronology || []), has_more: next.has_more, next_cursor: next.next_cursor };
    renderDetail(state.detail);
  } catch (err) {
    toast(err.message, 'error');
    e.currentTarget.disabled = false;
  }
}

// Re-rendering replaces the DOM and would drop the user's text selection.
function selectingInDetail() {
  const sel = window.getSelection();
  return !!sel && !sel.isCollapsed && scroller().contains(sel.anchorNode);
}

function runRefresh() {
  if (!state.selectedId || state.streaming.has(state.selectedId)) return Promise.resolve();
  if (inflight) {
    queued = true;
    // the running fetch may predate the caller's change; wait for the follow-up run too
    return inflight.then(() => inflight);
  }
  inflight = doRefresh().finally(() => {
    inflight = null;
    if (queued) {
      queued = false;
      runRefresh();
    }
  });
  return inflight;
}

async function doRefresh() {
  const id = state.selectedId;
  try {
    const d = await fetchAllDetail(id);
    if (id === state.selectedId && !state.streaming.has(id) && !renaming && !selectingInDetail() && JSON.stringify(d) !== JSON.stringify(state.detail)) {
      state.detail = d;
      renderDetail(d);
    }
  } catch (e) {
    console.error('detail refresh', e);
  }
}

export const scheduleDetailRefresh = debounce(runRefresh, 500);
export const refreshDetailNow = runRefresh;

// Optimistic prompt + "<Agent> is working… m:ss" line
export function startPending(prompt, sessionId) {
  const name = agentName();
  const text = h('span', null, `${name} is working… 0:00`);
  const working = h('div', { class: 'turn-working' }, h('span', { class: 'project-working' }), text);
  const user = userTurn(prompt, new Date().toISOString());
  const t0 = Date.now();
  const timer = setInterval(() => {
    text.textContent = `${name} is working… ${formatTimer(Math.floor((Date.now() - t0) / 1000))}`;
  }, 1000);
  const p = {
    sessionId,
    user,
    working,
    fail(message) {
      const error = failureTurn(message);
      error.setAttribute('role', 'alert');
      working.replaceWith(error);
      if (state.selectedId === sessionId) scroller().scrollTop = scroller().scrollHeight;
    },
    stop() {
      clearInterval(timer);
      working.remove();
      if (state.pending.get(sessionId) === p) state.pending.delete(sessionId);
    },
  };
  state.pending.set(sessionId, p);
  $('#detail-empty').hidden = true;
  chrono().querySelectorAll('.muted.pad').forEach((n) => n.remove());
  chrono().append(user, working);
  scroller().scrollTop = scroller().scrollHeight;
  return p;
}

// ---- worktree section ----

export async function loadWorktree(id) {
  const box = $('#detail-worktree');
  box.replaceChildren();
  try {
    const w = await get(`/api/sessions/${enc(id)}/worktree`);
    if (state.selectedId !== id) return;
    renderWorktree(id, w);
  } catch (e) {
    if (state.selectedId === id) box.replaceChildren(h('div', { class: 'worktree muted' }, `Worktree unavailable: ${e.message}`));
  }
}

function renderWorktree(id, w) {
  const box = $('#detail-worktree');
  if (!w.bound) {
    box.replaceChildren(
      h(
        'div',
        { class: 'worktree' },
        h('strong', null, 'Worktree'),
        h('span', { class: 'muted' }, ' not created'),
        h('button', { class: 'btn', onclick: () => bindWorktree(id) }, 'Create worktree'),
      ),
    );
    return;
  }
  const force = h('input', { type: 'checkbox' });
  const delBranch = h('input', { type: 'checkbox' });
  box.replaceChildren(
    h(
      'div',
      { class: 'worktree' },
      h('strong', null, 'Worktree'),
      w.dirty ? h('span', { class: 'badge warn' }, 'dirty') : h('span', { class: 'badge ok' }, 'clean'),
      h('div', { class: 'detail-meta' }, h('div', null, h('span', { class: 'muted' }, 'path: '), w.worktreePath), h('div', null, h('span', { class: 'muted' }, 'branch: '), w.branchName)),
      w.dirty ? h('label', { class: 'check' }, force, ' Force remove (uncommitted changes)') : null,
      w.canDeleteBranch ? h('label', { class: 'check' }, delBranch, ' Also delete branch') : null,
      h('button', { class: 'btn danger', onclick: () => removeWorktree(id, w, force.checked, delBranch.checked) }, 'Remove worktree'),
    ),
  );
}

async function bindWorktree(id) {
  try {
    await api('POST', `/api/sessions/${enc(id)}/worktree`, {});
    toast('Worktree ready', 'success');
  } catch (e) {
    const p = e.payload || {};
    if (e.status === 409 && p.boundSessionId) {
      if (confirm('That worktree is bound to another session. Focus it?')) bus.emit('select-session', p.boundSessionId);
    } else toast(p.error === 'branch-exists' ? 'Branch already exists' : e.message, 'error', 6000);
  }
  loadWorktree(id);
}

async function removeWorktree(id, w, force, deleteBranch) {
  if (!confirm(`Remove worktree ${w.worktreePath}?`)) return;
  try {
    await api('DELETE', `/api/sessions/${enc(id)}/worktree`, { force, deleteBranch });
    toast('Worktree removed', 'success');
  } catch (e) {
    const dirty = e.status === 409 && e.payload?.error === 'dirty';
    toast(dirty ? 'Worktree has uncommitted changes — tick "Force remove"' : e.message, 'error', 6000);
  }
  loadWorktree(id);
}
