import { api, enc, streamSend, ConnectionLostError } from './api.js';
import { state, bus, drafts } from './state.js';
import { h, $, toast } from './dom.js';
import { initMention } from './mention.js';
import { startPending } from './detail.js';
import { resolvedAgent } from './data.js';
import { sessionInProject, sessionLabel } from './logic.js';
import { logEvent } from './eventlog.js';
import { handleSlash, currentRunOptions } from './run-options.js';
import { initHistory } from './history.js';

let input;
let sendBtn;
let agentSel;
let mention;
let recall;

const MAX_HEIGHT = 120;

function autosize() {
  input.style.height = 'auto';
  input.style.height = `${Math.min(input.scrollHeight, MAX_HEIGHT)}px`;
}

export function fillAgents(select, selected = '') {
  select.replaceChildren(h('option', { value: '' }, 'Default'), ...state.agents.map((a) => h('option', { value: a }, a)));
  setSelect(select, selected);
}

function setSelect(select, value) {
  if (value && ![...select.options].some((o) => o.value === value)) select.append(h('option', { value }, value));
  select.value = value || '';
}

export function initChat() {
  input = $('#chat-input');
  sendBtn = $('#chat-send');
  agentSel = $('#chat-agent');
  mention = initMention($('#chat-input'), $('#mention-popup'), () => state.selectedId, onInput);
  recall = initHistory(input, $('#history-popup'), sessionPrompts, onInput);

  input.addEventListener('input', () => {
    onInput();
    mention.update();
    recall.update();
  });
  input.addEventListener('keydown', (e) => {
    if (mention.handleKey(e)) return;
    if (recall.handleKey(e)) return;
    if (e.key === 'ArrowUp' && !input.value && queueOf(state.selectedId).length) {
      e.preventDefault();
      editQueued(state.selectedId, queueOf(state.selectedId).length - 1);
      return;
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      send();
    }
  });
  input.addEventListener('blur', () => {
    mention.close();
    recall.close();
  });
  document.addEventListener('keydown', (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.code !== 'KeyR' || input.disabled) return;
    e.preventDefault();
    input.focus();
    mention.close();
    recall.open(e.shiftKey ? 'all' : 'session');
  });
  input.addEventListener('click', () => mention.update());
  sendBtn.addEventListener('click', send);
  window.addEventListener('pagehide', () => drafts.flushAll());
  bus.on('agents', () => fillAgents(agentSel, agentSel.value));
}

const sessionPrompts = () =>
  state.detail?.id === state.selectedId
    ? (state.detail.chronology || []).filter((c) => c.kind === 'turn').map((c) => c.user_message).reverse()
    : [];

function onInput() {
  autosize();
  if (state.selectedId) drafts.set(state.selectedId, input.value);
}

const selectedBusy = () => state.streaming.has(state.selectedId);

export function enableChat(on) {
  input.disabled = !on;
  sendBtn.disabled = !on;
  sendBtn.textContent = on && selectedBusy() ? 'Queue' : 'Send';
  renderQueue();
}

// Prompts typed while the session's agent works; sent in order when it finishes.
// ponytail: in memory only, a page reload drops the queue; persist like drafts if that hurts.
const queues = new Map();
const queueOf = (id) => queues.get(id) || [];

function renderQueue() {
  const id = state.selectedId;
  const box = $('#chat-queue');
  const items = queueOf(id);
  box.hidden = !items.length;
  box.replaceChildren(
    ...items.map((body, i) =>
      h('div', { class: 'queued', title: body.prompt },
        h('span', null, `Queued: ${body.prompt}`),
        h('button', { class: 'btn', onclick: () => editQueued(id, i) }, 'Edit'),
        h('button', { class: 'btn', onclick: () => removeQueued(id, i) }, 'Delete'),
      ),
    ),
  );
}

function removeQueued(id, i) {
  const items = queueOf(id);
  const [body] = items.splice(i, 1);
  if (!items.length) queues.delete(id);
  renderQueue();
  return body;
}

// Moves a queued prompt back into the input (after any text already there).
function editQueued(id, i) {
  const body = removeQueued(id, i);
  if (!body) return;
  input.value = input.value.trim() ? `${input.value}\n\n${body.prompt}` : body.prompt;
  onInput();
  input.focus();
}

function sendNextQueued(id) {
  if (state.streaming.has(id)) return;
  const body = removeQueued(id, 0);
  if (!body) return;
  const cwd = (state.detail?.id === id && state.detail.cwd) || state.sessions.find((s) => s.id === id)?.cwd;
  runStream(body, { key: id, cwd, optimistic: true });
}

// Swap the textarea to the session's draft only when the session changed.
export function swapDraft(id) {
  const text = drafts.swap(id, input.value);
  if (text !== null) {
    input.value = text;
    autosize();
  }
}

export function focusInput() {
  if (!input.disabled) input.focus();
}

export async function setAgentFor(detail) {
  const project = state.projects.find((p) => sessionInProject(detail, p));
  const fallback = detail.agent ? '' : await resolvedAgent(project ? project.project_key || project.main_repo_path : '');
  if (state.selectedId === detail.id) setSelect(agentSel, detail.agent || fallback);
}

function setBusy() {
  enableChat(!!state.selectedId);
}

// Streams a prompt; used for existing sessions (optimistic) and new ones.
export async function runStream(body, { key, cwd, optimistic, onEvent }) {
  state.isStreaming = true;
  state.streaming.set(key, cwd || null);
  setBusy();
  bus.emit('sessions');
  const pending = optimistic ? startPending(body.prompt, body.sessionId) : null;
  logEvent('send', `prompt sent to ${sessionLabel(state.sessions, body.sessionId) || body.cwd || 'new session'}`);
  try {
    await streamSend(body, (ev) => {
      onEvent?.(ev);
      if (ev.type === 'error') {
        console.error('cli:', ev.data?.message ?? ev);
        logEvent('error', `cli: ${ev.data?.message ?? 'error'}`);
      } else if (ev.type === 'process.exit') {
        logEvent('send', `cli exited with code ${ev.data?.code}`);
      }
    });
  } catch (e) {
    if (e instanceof ConnectionLostError) {
      toast(e.message, 'info', 10000);
      logEvent('error', `send: ${e.message}`);
      return;
    }
    if (pending) {
      pending.fail(e.message);
      try {
        await api('POST', `/api/send-failures/${enc(body.sessionId)}`, { prompt: body.prompt, message: e.message });
      } catch (saveError) {
        toast(`Could not save the send error to history: ${saveError.message}`, 'error', 10000);
      }
    } else {
      toast(`Send failed: ${e.message}`, 'error', 10000);
    }
    console.error('send failed', e);
    logEvent('error', `send failed: ${e.message}`);
  } finally {
    pending?.stop();
    state.streaming.delete(key);
    state.isStreaming = state.streaming.size > 0;
    setBusy();
    focusInput();
    bus.emit('sessions');
    // the CLI needs a moment to commit the turn to SQLite
    setTimeout(() => bus.emit('after-send'), 2000);
    if (body.sessionId) setTimeout(() => sendNextQueued(body.sessionId), 0);
  }
}

async function send() {
  const id = state.selectedId;
  const prompt = input.value.trim();
  if (!id || !prompt) return;
  if (handleSlash(prompt)) {
    input.value = '';
    autosize();
    drafts.clear(id);
    return;
  }
  const cwd = state.detail?.cwd || state.sessions.find((s) => s.id === id)?.cwd;
  const body = { prompt, sessionId: id, ...currentRunOptions() };
  if (agentSel.value) body.agent = agentSel.value;
  mention.close();
  recall.close();
  input.value = '';
  autosize();
  drafts.clear(id);
  if (state.streaming.has(id)) {
    queues.set(id, [...queueOf(id), body]);
    renderQueue();
    return;
  }
  await runStream(body, { key: id, cwd, optimistic: true });
}
