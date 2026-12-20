import { state, bus, saveFilters } from './state.js';
import { $, toast } from './dom.js';
import { nextMode, setMode, getMode } from './theme.js';
import {
  loadStats, loadProjects, loadSessions, loadAgents, loadProviders, loadPins, loadDrafts, loadSearchStatus, scheduleSessionsReload,
} from './data.js';
import { loadVersion } from './version.js';
import { startEvents } from './events.js';
import { initEventLog, logEvent } from './eventlog.js';
import { initReplies } from './replies.js';
import { initHelp } from './help.js';
import { sessionLabel } from './logic.js';
import { initSidebar } from './sidebar.js';
import { initFilters, renderSessions, selectSession, syncContentToggle, runContentSearchNow, clearSelection } from './sessions.js';
import { initChat, enableChat } from './chat.js';
import { initRunOptions } from './run-options.js';
import { initPanel } from './panel.js';
import { scheduleDetailRefresh, refreshDetailNow, showEmpty } from './detail.js';

const MODE_ICON = { system: '◐', light: '☀', dark: '☾' };

function renderStats() {
  const s = state.stats;
  $('#stats').textContent = s ? `${s.totalSessions} total · ${s.activeSessions} active · ${s.recentSessions} recent` : '';
}

function renderThemeButton() {
  const m = getMode();
  const b = $('#theme-toggle');
  b.textContent = MODE_ICON[m];
  b.title = `Theme: ${m}`;
}

async function restart() {
  if (!confirm('Restart the server?')) return;
  try {
    const res = await fetch('/api/restart', { method: 'POST' });
    const { pendingSends } = await res.json();
    if (pendingSends > 0) {
      toast(`Restart waits for ${pendingSends} running prompt(s) to finish`, 'info', 10000);
      return;
    }
  } catch {
    // connection may drop immediately
  }
  toast('Restarting…', 'info', 20000);
  await new Promise((r) => setTimeout(r, 1500));
  for (let i = 0; i < 40; i++) {
    try {
      const res = await fetch('/api/stats');
      if (res.ok) return location.reload();
    } catch {
      // server still down
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  toast('Server did not come back — please start it manually', 'error', 10000);
}

function onSessionStatus(type, data, inSnapshot) {
  const s = state.sessions.find((x) => x.id === data.sessionId);
  if (s) {
    s.status = type === 'session.active' ? 'active' : 'inactive';
    s.pid = type === 'session.active' ? data.pid : null;
    renderSessions();
  }
  if (!inSnapshot) scheduleSessionsReload();
}

async function boot() {
  initPanel();
  initEventLog();
  initReplies();
  initHelp();
  initSidebar();
  initFilters();
  initChat();
  initRunOptions();
  enableChat(false);
  showEmpty();
  renderThemeButton();

  bus.on('stats', renderStats);
  bus.on('projects', renderSessions);
  bus.on('sessions', renderSessions);
  bus.on('after-send', () => {
    loadSessions();
    refreshDetailNow();
  });

  $('#theme-toggle').addEventListener('click', () => {
    setMode(nextMode());
    renderThemeButton();
  });
  $('#restart-btn').addEventListener('click', restart);
  document.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === ',') {
      e.preventDefault();
      location.href = '/settings';
    }
  });

  await Promise.all([loadStats(), loadProjects(), loadAgents(), loadProviders(), loadPins(), loadDrafts(), loadSearchStatus(), loadVersion(), loadSessions()]);
  syncContentToggle();
  setInterval(loadProjects, 30000);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) loadProjects(); });

  const f = state.filters;
  if (f.project && !state.projects.some((p) => p.main_repo_path === f.project)) {
    f.project = '';
    saveFilters();
  }
  if (f.content && !state.searchAvailable) f.content = false;
  $('#filter-content').checked = f.content;
  if (f.content && f.query.trim()) await runContentSearchNow();
  renderSessions();

  if (state.selectedId && state.sessions.some((s) => s.id === state.selectedId)) selectSession(state.selectedId);
  else clearSelection();

  startEvents({
    onLogEvent: (type, data) => logEvent(type.startsWith('session') ? 'session' : type, `${type} ${sessionLabel(state.sessions, data.sessionId)}${data.pid ? ` (pid ${data.pid})` : ''}`),
    onReady: () => {
      loadStats();
      loadSessions();
    },
    onSessionStatus,
    onSessionLifecycle: (_, __, inSnapshot) => {
      if (!inSnapshot) scheduleSessionsReload();
    },
    onActivity: () => {
      scheduleSessionsReload();
      scheduleDetailRefresh();
    },
    onPoll: () => {
      loadStats();
      loadSessions();
      scheduleDetailRefresh();
    },
  });
}

boot();
