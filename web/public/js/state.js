import { api, enc } from './api.js';
import { createDrafts } from './logic.js';

const handlers = {};
export const bus = {
  on(name, fn) {
    (handlers[name] ||= []).push(fn);
  },
  emit(name, data) {
    for (const fn of handlers[name] || []) fn(data);
  },
};

export const drafts = createDrafts({
  save: (id, text) => api('PUT', `/api/drafts/${enc(id)}`, { text }).catch((e) => console.error('draft save failed', e)),
  saveKeepalive: (id, text) => api('PUT', `/api/drafts/${enc(id)}`, { text }, { keepalive: true }).catch(() => {}),
});

const DEFAULT_FILTERS = { query: '', project: '', status: 'all', sort: 'updated', hasRefs: false, content: false };

export function readJSON(key, fallback) {
  try {
    return JSON.parse(localStorage.getItem(key)) ?? fallback;
  } catch {
    return fallback;
  }
}

// Copilot options applied to every prompt sent from the UI (new sessions included).
const DEFAULT_RUN = { model: '', reasoningEffort: '', mode: '', disabledMcpServers: [] };

export const state = {
  run: { ...DEFAULT_RUN, ...readJSON('aitc-tower-run-options', {}) },
  copilot: { models: [], efforts: [], modes: [], mcpServers: [] },
  stats: null,
  projects: [],
  sessions: [],
  providers: [], // [{ name, available, options }] from /api/providers
  defaultProvider: 'copilot',
  agents: [],
  pins: new Set(),
  searchAvailable: false,
  contentResults: null, // Map id -> search card (with snippet) or null
  filters: { ...DEFAULT_FILTERS, ...readJSON('aitc-tower-filters', {}) },
  seen: readJSON('aitc-tower-seen-turns', {}),
  selectedId: localStorage.getItem('aitc-tower-selected') || null,
  detail: null,
  detailAbort: null,
  streaming: new Map(), // sessionId (or new-<ms>) -> cwd
  isStreaming: false,
  pending: new Map(), // sessionId → optimistic prompt + working line
  dragging: false,
};

export const saveFilters = () => localStorage.setItem('aitc-tower-filters', JSON.stringify(state.filters));
export const saveRun = () => localStorage.setItem('aitc-tower-run-options', JSON.stringify(state.run));
export const saveSeen = () => localStorage.setItem('aitc-tower-seen-turns', JSON.stringify(state.seen));
export function saveSelected() {
  if (state.selectedId) localStorage.setItem('aitc-tower-selected', state.selectedId);
}

export const projectKey = (p) => p.project_key || p.main_repo_path;
