import { get, enc } from './api.js';
import { state, bus, drafts } from './state.js';
import { debounce } from './util.js';

export async function loadStats() {
  try {
    state.stats = await get('/api/stats');
    bus.emit('stats');
  } catch (e) {
    console.error('stats', e);
  }
}

export async function loadProjects() {
  try {
    state.projects = (await get('/api/projects')) || [];
    bus.emit('projects');
  } catch (e) {
    console.error('projects', e);
  }
}

export async function loadSessions() {
  try {
    state.sessions = (await get('/api/sessions?limit=200&all_providers=true')) || [];
    bus.emit('sessions');
  } catch (e) {
    console.error('sessions', e);
  }
}

export async function loadProviders() {
  try {
    const r = await get('/api/providers');
    state.providers = r.providers || [];
    state.defaultProvider = r.default || 'copilot';
  } catch {
    state.providers = [];
  }
  bus.emit('providers');
}

export async function loadAgents() {
  try {
    state.agents = (await get('/api/agents')) || [];
    bus.emit('agents');
  } catch {
    state.agents = [];
  }
}

export async function loadPins() {
  try {
    state.pins = new Set(((await get('/api/pins')) || {}).sessions || []);
  } catch {
    state.pins = new Set();
  }
}

export async function loadDrafts() {
  try {
    drafts.load(await get('/api/drafts'));
  } catch {
    drafts.load({});
  }
}

export async function loadSearchStatus() {
  try {
    state.searchAvailable = !!(await get('/api/sessions/search/status')).available;
  } catch {
    state.searchAvailable = false;
  }
}

export const scheduleSessionsReload = debounce(() => {
  loadSessions();
  loadStats();
}, 500);

const agentCache = new Map();

// Effective default agent for a project (settings resolution), memoised.
export async function resolvedAgent(project) {
  if (agentCache.has(project)) return agentCache.get(project);
  let agent = '';
  try {
    const r = await get(`/api/settings/resolved${project ? `?project=${enc(project)}` : ''}`);
    agent = r?.defaults?.agent ?? r?.['defaults.agent'] ?? '';
  } catch {
    agent = '';
  }
  agentCache.set(project, agent);
  return agent;
}
