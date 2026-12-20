// Pure UI logic (no DOM) so it can be unit-tested with node:test.

export const sessionName = (s) => s.name || s.summary || String(s.id ?? '').slice(0, 8);
export const sessionLabel = (sessions, id) => {
  const s = sessions.find((x) => x.id === id);
  return s ? sessionName(s) : String(id ?? '').slice(0, 8);
};

const winLike = (p) => /^[a-zA-Z]:[\\/]/.test(p) || p.includes('\\');

function normPath(p, win) {
  let r = win ? p.replace(/\\/g, '/').toLowerCase() : p;
  if (r.length > 1) r = r.replace(/\/+$/, '');
  return r;
}

export function pathWithin(cwd, base) {
  if (!cwd || !base) return false;
  const win = winLike(cwd) || winLike(base);
  const c = normPath(cwd, win);
  const b = normPath(base, win);
  return c === b || c.startsWith(b === '/' ? '/' : b + '/');
}

export function sessionInProject(session, project) {
  if (project.project_key && session.project_key && project.project_key === session.project_key) return true;
  return pathWithin(session.cwd, project.main_repo_path);
}

// Unread tracking: unseen sessions are baselined, the open session is always seen.
export function syncSeen(sessions, seen, openId) {
  const next = { ...seen };
  let changed = false;
  for (const s of sessions) {
    const count = s.turn_count || 0;
    if (!(s.id in next) || (s.id === openId && next[s.id] !== count)) {
      next[s.id] = count;
      changed = true;
    }
  }
  return { seen: changed ? next : seen, changed };
}

export const isUnread = (s, seen) => s.id in seen && (s.turn_count || 0) > seen[s.id];

// streaming: Map sessionId -> cwd (new sessions use a synthetic id)
export function projectIndicators(project, sessions, seen, streaming) {
  let working = false;
  let unread = 0;
  for (const s of sessions) {
    if (!sessionInProject(s, project)) continue;
    if (s.status === 'active' || streaming.has(s.id)) working = true;
    if (isUnread(s, seen)) unread++;
  }
  if (!working) {
    for (const cwd of streaming.values()) if (cwd && pathWithin(cwd, project.main_repo_path)) working = true;
  }
  return { working, unread };
}

export const latestByUpdatedAt = (sessions) =>
  sessions.reduce((best, s) => (!best || Date.parse(s.updated_at) > Date.parse(best.updated_at) ? s : best), null);

export function filterSessions(sessions, f, ctx = {}) {
  const { projects = [], contentIds = null } = ctx;
  const project = f.project ? projects.find((p) => p.main_repo_path === f.project) : null;
  const q = (f.query || '').trim().toLowerCase();
  return sessions.filter((s) => {
    if (contentIds) {
      if (!contentIds.has(s.id)) return false;
    } else if (q) {
      const hay = [sessionName(s), s.repository, s.branch, s.summary].filter(Boolean).join('\n').toLowerCase();
      if (!hay.includes(q)) return false;
    }
    if (project && !sessionInProject(s, project)) return false;
    if (f.status && f.status !== 'all' && s.status !== f.status) return false;
    if (f.hasRefs && !(s.has_refs || (s.refs && s.refs.length))) return false;
    return true;
  });
}

export function sortSessions(list, sort) {
  const t = (v) => Date.parse(v) || 0;
  const by = {
    updated: (a, b) => t(b.updated_at) - t(a.updated_at),
    created: (a, b) => t(b.created_at) - t(a.created_at),
    stalled: (a, b) => t(a.updated_at) - t(b.updated_at),
    turns: (a, b) => (b.turn_count || 0) - (a.turn_count || 0),
  };
  return [...list].sort(by[sort] || by.updated);
}

export function reorderPaths(paths, dragPath, targetPath, after) {
  if (dragPath === targetPath) return paths;
  const rest = paths.filter((p) => p !== dragPath);
  const idx = rest.indexOf(targetPath);
  if (idx < 0) return paths;
  rest.splice(after ? idx + 1 : idx, 0, dragPath);
  return rest;
}

export const mentionContext = (text, caret) => {
  const m = /(^|\s)@([^\s@]*)$/.exec(text.slice(0, caret));
  return m ? { start: caret - m[2].length - 1, end: caret, query: m[2] } : null;
};

export function applyMention(text, ctx, path) {
  const before = `${text.slice(0, ctx.start)}@${path} `;
  const rest = text.slice(ctx.end);
  const after = rest.startsWith(' ') ? rest.slice(1) : rest;
  return { text: before + after, caret: before.length };
}

export const backoffDelay = (failures) => Math.min(30, 2 ** Math.max(0, failures - 1));

export const formatTimer = (sec) => `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, '0')}`;

const SYSTEM_TAG = /<([a-z][a-z0-9]*(?:[_-][a-z0-9]+)+|reminder|attachment)>[\s\S]*?<\/\1>/g;

export const stripSystemTags = (s) => String(s ?? '').replace(SYSTEM_TAG, '').trim();

export const truncate = (s, n) => (s.length > n ? `${s.slice(0, n)}…` : s);

// Drafts: memory mirror + per-session debounce; timers/saves are injected for testing.
export function createDrafts({ save, saveKeepalive, setTimer = setTimeout, clearTimer = clearTimeout, delay = 400 }) {
  const drafts = {};
  const timers = new Map();
  let activeId = null;

  const push = (id, keepalive) => {
    clearTimer(timers.get(id));
    timers.delete(id);
    (keepalive ? saveKeepalive : save)(id, drafts[id] ?? '');
  };

  return {
    load(obj) {
      for (const k of Object.keys(drafts)) delete drafts[k];
      Object.assign(drafts, obj || {});
    },
    get: (id) => drafts[id] ?? '',
    set(id, text) {
      if (text) drafts[id] = text;
      else delete drafts[id];
      clearTimer(timers.get(id));
      timers.set(id, setTimer(() => push(id, false), delay));
    },
    // Returns the text to put into the input, or null when the session did not change.
    swap(newId, currentText) {
      if (newId === activeId) return null;
      if (activeId && currentText !== (drafts[activeId] ?? '')) this.set(activeId, currentText);
      activeId = newId;
      return drafts[newId] ?? '';
    },
    clear(id) {
      delete drafts[id];
      push(id, false);
    },
    flushAll() {
      for (const id of [...timers.keys()]) push(id, true);
    },
    pending: () => [...timers.keys()],
  };
}

// Most recently visited first; keeps the turn count seen at visit time to flag newer replies.
export function recordVisit(list, id, turns, at, max = 50) {
  return [{ id, turns, at }, ...list.filter((v) => v.id !== id)].slice(0, max);
}

const SLASH_RE = /^\/(model|effort|mode|mcp|help)(?:\s+(.*))?$/s;

// Parses a Copilot-CLI-style slash command typed in the prompt box; returns null for ordinary prompts.
export function parseSlashCommand(text) {
  const m = SLASH_RE.exec(text.trim());
  if (!m) return null;
  const args = (m[2] || '').trim().split(/\s+/).filter(Boolean);
  return { cmd: m[1], args };
}

// Request fields for the chosen run options; unset ones are omitted so the CLI defaults apply.
export function runOptionsBody(run, knownMcp = []) {
  const body = {};
  if (run.model) body.model = run.model;
  if (run.reasoningEffort) body.reasoningEffort = run.reasoningEffort;
  if (run.mode) body.mode = run.mode;
  const off = (run.disabledMcpServers || []).filter((n) => !knownMcp.length || knownMcp.includes(n));
  if (off.length) body.disabledMcpServers = off;
  return body;
}

// Keep provider file events in their original order alongside their turns.
export function withFailures(chronology = [], failures = []) {
  if (!failures.length) return chronology;
  const items = [];
  let i = 0;
  for (const item of chronology) {
    while (i < failures.length && Date.parse(failures[i].timestamp) < Date.parse(item.timestamp)) {
      items.push({ ...failures[i++], kind: 'failure' });
    }
    items.push(item);
  }
  for (; i < failures.length; i++) items.push({ ...failures[i], kind: 'failure' });
  return items;
}

// Distinct prompts (system tags stripped) containing q, case-insensitively; keeps input order.
export function matchPrompts(prompts, q) {
  const needle = q.trim().toLowerCase();
  const seen = new Set();
  return prompts.map(stripSystemTags).filter((p) => p && !seen.has(p) && seen.add(p) && p.toLowerCase().includes(needle));
}

const DEFAULT_NEW_SESSION_PROMPT = 'Hello, starting a new session.';

// A backend prompt is added after the general one (mode "add") or replaces it ("override"); empty text keeps the general prompt.
export function composeNewSessionPrompt(resolved, provider) {
  const ns = resolved?.new_session ?? {};
  const general = ns.prompt?.trim() ?? '';
  const own = ns[provider]?.prompt?.trim() ?? '';
  const text = own && ns[provider]?.mode === 'override' ? own : [general, own].filter(Boolean).join('\n\n');
  return text || DEFAULT_NEW_SESSION_PROMPT;
}
