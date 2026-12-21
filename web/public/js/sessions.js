import { api, get, enc } from './api.js';
import { state, bus, saveFilters, saveSeen, saveSelected, projectKey } from './state.js';
import { h, $, toast, trustedHtml } from './dom.js';
import { timeAgo, basename, debounce } from './util.js';
import { renderProjects } from './sidebar.js';
import { fetchAllDetail, renderDetail, showLoading, showError, showEmpty, loadWorktree } from './detail.js';
import { enableChat, swapDraft, focusInput, setAgentFor, runStream, fillAgents } from './chat.js';
import { currentRunOptions, applyRunCaps, providerOptions } from './run-options.js';
import { markVisited } from './replies.js';
import { loadSessions } from './data.js';
import { setView, expandPanel } from './panel.js';
import { sessionName, filterSessions, sortSessions, isUnread, syncSeen, latestByUpdatedAt, pathWithin, sessionInProject, composeNewSessionPrompt } from './logic.js';

export function initFilters() {
  const f = state.filters;
  $('#filter-search').value = f.query;
  $('#filter-status').value = f.status;
  $('#filter-sort').value = f.sort;
  $('#filter-refs').checked = f.hasRefs;
  $('#filter-content').checked = f.content;

  const changed = () => {
    saveFilters();
    renderSessions();
  };
  const search = debounce(runContentSearch, 300);
  $('#filter-search').addEventListener('input', (e) => {
    f.query = e.target.value;
    saveFilters();
    if (f.content) search();
    else renderSessions();
  });
  $('#filter-status').addEventListener('change', (e) => ((f.status = e.target.value), changed()));
  $('#filter-sort').addEventListener('change', (e) => ((f.sort = e.target.value), changed()));
  $('#filter-refs').addEventListener('change', (e) => ((f.hasRefs = e.target.checked), changed()));
  $('#filter-content').addEventListener('change', (e) => {
    f.content = e.target.checked;
    saveFilters();
    runContentSearch();
  });
  bus.on('filters-changed', () => {
    saveFilters();
    renderSessions();
  });

  initNewSession();
}

export function syncContentToggle() {
  $('#content-label').hidden = !state.searchAvailable;
}

async function runContentSearch() {
  const f = state.filters;
  const q = f.query.trim();
  if (!f.content || !q || !state.searchAvailable) {
    state.contentResults = null;
    renderSessions();
    return;
  }
  try {
    const res = await get(`/api/sessions/search?q=${enc(q.slice(0, 200))}&limit=50`);
    if (state.filters.query.trim() !== q) return;
    state.contentResults = new Map((res || []).map((s) => [s.id, s]));
  } catch (e) {
    state.contentResults = new Map();
    if (e.status !== 400) toast(`Content search failed: ${e.message}`, 'error');
  }
  renderSessions();
}

export const runContentSearchNow = runContentSearch;

export function visibleSessions() {
  const results = state.contentResults;
  const base = results ? state.sessions.map((s) => ({ ...s, snippet: results.get(s.id)?.snippet })) : state.sessions;
  const filtered = filterSessions(base, state.filters, { projects: state.projects, contentIds: results ? new Set(results.keys()) : null });
  return sortSessions(filtered, state.filters.sort);
}

export function renderSessions() {
  const sync = syncSeen(state.sessions, state.seen, state.selectedId);
  if (sync.changed) {
    state.seen = sync.seen;
    saveSeen();
  }
  renderProjects();
  const list = visibleSessions();
  const project = state.projects.find((p) => p.main_repo_path === state.filters.project);
  $('#main-title').textContent = project ? project.name || project.main_repo_path : 'Sessions';
  $('#session-list').replaceChildren(...(list.length ? list.map(card) : [h('div', { class: 'muted pad' }, 'No sessions match')]));
}

function card(s) {
  const unread = isUnread(s, state.seen);
  const pinned = state.pins.has(s.id);
  const refs = (s.refs || []).map((r) => {
    const type = r.ref_type || r.type || '';
    return h('span', { class: 'chip' }, `${type === 'pr' ? 'PR' : type === 'issue' ? 'Issue' : type} ${r.ref_value ?? r.number ?? r.value ?? ''}`);
  });
  const snippet = s.snippet ? trustedHtml(h('div', { class: 'snippet' }), s.snippet) : null;
  return h(
    'div',
    { class: `session-card${s.id === state.selectedId ? ' selected' : ''}${unread ? ' unread' : ''}`, dataset: { id: s.id }, onclick: () => selectSession(s.id) },
    h(
      'div',
      { class: 'card-top' },
      h('span', { class: `status-dot status-${s.status}`, title: s.status }),
      h('span', { class: 'card-name' }, sessionName(s)),
      unread ? h('span', { class: 'session-unread-badge' }, 'New') : null,
      h('button', { class: 'pin-btn', title: 'Rename', 'aria-label': 'Rename', onclick: (e) => (e.stopPropagation(), renameSession(s.id)) }, '✎'),
      h('button', { class: `pin-btn${pinned ? ' pinned' : ''}`, title: pinned ? 'Unpin' : 'Pin', 'aria-label': 'Pin', onclick: (e) => (e.stopPropagation(), togglePin(s.id)) }, '📌'),
    ),
    h(
      'div',
      { class: 'card-meta muted' },
      s.cwd ? h('span', { title: s.cwd }, basename(s.cwd)) : null,
      s.branch ? h('span', null, `⎇ ${s.branch}`) : null,
      h('span', null, `${s.turn_count ?? 0} turns`),
      h('span', null, timeAgo(s.updated_at)),
      s.provider ? h('span', { class: `badge provider-${s.provider}` }, s.provider) : null,
      s.status && s.status !== 'inactive' ? h('span', { class: `badge status-${s.status}` }, s.status) : null,
    ),
    refs.length ? h('div', { class: 'card-refs' }, ...refs) : null,
    snippet || (s.last_assistant_preview ? h('div', { class: 'card-preview' }, s.last_assistant_preview) : null),
  );
}

// Reuses the detail header's rename field.
async function renameSession(id) {
  if (state.selectedId !== id || !state.detail) await selectSession(id);
  $('#detail-header button[title="Rename session"]')?.click();
}

async function togglePin(id) {
  const was = state.pins.has(id);
  const apply = (on) => (on ? state.pins.add(id) : state.pins.delete(id));
  apply(!was);
  renderSessions();
  try {
    await api(was ? 'DELETE' : 'POST', `/api/pins/sessions/${enc(id)}`);
  } catch (e) {
    apply(was);
    renderSessions();
    toast(`Pin failed: ${e.message}`, 'error');
  }
}

export async function selectSession(id) {
  if (!id) return;
  state.detailAbort?.abort();
  const ctl = (state.detailAbort = new AbortController());
  state.selectedId = id;
  state.detail = null;
  applyRunCaps(state.sessions.find((s) => s.id === id)?.provider);
  saveSelected();
  markVisited(id);
  renderSessions();
  enableChat(true);
  swapDraft(id);
  focusInput();
  showLoading();
  expandPanel();
  setView('detail');
  try {
    const d = await fetchAllDetail(id, { signal: ctl.signal });
    if (state.selectedId !== id) return;
    state.detail = d;
    applyRunCaps(d.provider);
    renderDetail(d, { reset: true });
    loadWorktree(id);
    setAgentFor(d);
  } catch (e) {
    if (e.name === 'AbortError' || state.selectedId !== id) return;
    showError(e.status === 404 ? 'Session not found' : `Could not load session: ${e.message}`);
  }
}

export function clearSelection() {
  state.selectedId = null;
  state.detail = null;
  enableChat(false);
  showEmpty();
}

function projectClick(path) {
  state.filters.project = path;
  saveFilters();
  renderSessions();
  const project = state.projects.find((p) => p.main_repo_path === path);
  const latest = project && latestByUpdatedAt(state.sessions.filter((s) => sessionInProject(s, project)));
  if (latest) selectSession(latest.id);
  else {
    state.detailAbort?.abort();
    clearSelection();
    setView('main');
  }
}

function fillProviders() {
  const sel = $('#new-provider');
  const keep = sel.value;
  sel.replaceChildren(...state.providers.map((p) => h('option', { value: p.name, disabled: !p.available, title: p.available ? '' : `${p.name} CLI not found on PATH` },
    p.available ? p.name : `${p.name} (not installed)`)));
  sel.value = keep && state.providers.some((p) => p.name === keep && p.available) ? keep : state.defaultProvider;
  newProviderChanged();
}

// The agent picker lists Copilot agents; hide it for CLIs without agents.
function newProviderChanged() {
  $('#new-agent').hidden = !providerOptions($('#new-provider').value).includes('agent');
}

async function newSessionPrompt(provider, cwd) {
  const project = state.projects.find((p) => pathWithin(cwd, p.main_repo_path));
  const r = await get(`/api/settings/resolved${project ? `?project=${enc(projectKey(project))}` : ''}`).catch(() => null);
  return composeNewSessionPrompt(r, provider);
}

function initNewSession() {
  const bar = $('#new-session-bar');
  bus.on('providers', fillProviders);
  bus.on('providers', () => applyRunCaps(state.detail?.provider));
  $('#new-provider').addEventListener('change', newProviderChanged);
  $('#new-session-btn').addEventListener('click', () => {
    bar.hidden = !bar.hidden;
    if (bar.hidden) return;
    fillAgents($('#new-agent'));
    const project = state.projects.find((p) => p.main_repo_path === state.filters.project);
    $('#new-cwd').value = project?.main_repo_path || state.detail?.cwd || '';
    $('#new-name').value = '';
    $('#new-name').focus();
  });
  bar.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && e.target.matches('input[type=text]')) $('#new-start').click();
    if (e.key === 'Escape') bar.hidden = true;
  });
  $('#new-cancel').addEventListener('click', () => (bar.hidden = true));
  $('#new-start').addEventListener('click', async () => {
    const cwd = $('#new-cwd').value.trim();
    if (!cwd) return toast('Working directory is required', 'error');
    bar.hidden = true; // before the await: a second click must not start a second session
    const provider = $('#new-provider').value;
    const body = { prompt: await newSessionPrompt(provider, cwd), cwd, provider, ...currentRunOptions() };
    const name = $('#new-name').value.trim();
    if (name) body.name = name;
    if ($('#new-agent').value && !$('#new-agent').hidden) body.agent = $('#new-agent').value;
    if ($('#new-worktree').checked) body.worktree = true;
    const started = Date.now();
    let dir = cwd;
    const onEvent = (ev) => {
      if (ev.type === 'worktree') dir = ev.data.path;
    };
    await runStream(body, { key: `new-${started}`, cwd, optimistic: false, onEvent });
    await new Promise((r) => setTimeout(r, 2200));
    await loadSessions();
    const fresh = latestByUpdatedAt(state.sessions.filter((s) => pathWithin(s.cwd, dir) && Date.parse(s.updated_at) >= started - 5000));
    if (fresh) selectSession(fresh.id);
  });
}

bus.on('project-click', projectClick);
bus.on('select-session', selectSession);
