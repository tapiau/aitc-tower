import { api, enc, streamSend, ConnectionLostError } from './api.js';
import { state, bus, drafts, readJSON } from './state.js';
import { h, $, toast } from './dom.js';
import { initMention } from './mention.js';
import { startPending, refreshDetailNow } from './detail.js';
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
  $('#chat-stop').addEventListener('click', () => stop(state.selectedId));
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
    if (e.key === 'Escape' && editingOf(state.selectedId)) {
      e.preventDefault();
      cancelEdit(state.selectedId);
      return;
    }
    if (editingOf(state.selectedId)) {
      const v = input.value;
      if (e.key === 'ArrowUp' && !v.slice(0, input.selectionStart).includes('\n')) {
        e.preventDefault();
        moveEdit(state.selectedId, -1);
        return;
      }
      if (e.key === 'ArrowDown' && !v.slice(input.selectionEnd).includes('\n')) {
        e.preventDefault();
        moveEdit(state.selectedId, 1);
        return;
      }
    } else if (e.key === 'ArrowUp' && !input.value && queueOf(state.selectedId).length) {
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
  bus.on('sessions', resumeQueues);

  // Keep the history's bottom in place when the composer (queue, input) grows or shrinks.
  const scroll = $('#detail-scroll');
  let height = scroll.clientHeight;
  new ResizeObserver(() => {
    const d = height - scroll.clientHeight;
    // growing at the bottom: the browser already clamped scrollTop
    const clamped = d < 0 && scroll.scrollTop + scroll.clientHeight >= scroll.scrollHeight - 1;
    if (height && scroll.clientHeight && !clamped) scroll.scrollTop += d;
    height = scroll.clientHeight;
  }).observe(scroll);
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
  renderQueue();
}

// Prompts typed while the session's agent works; sent in order when it finishes.
// Each item is { body, stash? }; `stash` marks the item being edited and holds the input text it replaced.
// Saved in localStorage (bodies only, an edit in progress is not), so it survives a reload or restart.
const QUEUES_KEY = 'aitc-tower-queues';
const queues = new Map(Object.entries(readJSON(QUEUES_KEY, {})).map(([id, bodies]) => [id, bodies.map((body) => ({ body }))]));
const queueOf = (id) => queues.get(id) || [];
// Sessions whose finished reply is not shown yet; the next queued prompt waits for it.
const settling = new Set();
// Stop aborts the send stream (the server then kills the CLI) and pauses the session's queue until Resume.
const controllers = new Map();
const paused = new Set();
function stop(id) {
  paused.add(id);
  controllers.get(id)?.abort();
  renderQueue();
}
function resume(id) {
  paused.delete(id);
  renderQueue();
  sendNextQueued(id);
}
// prefs.js mirrors the key to the server, so write only on change.
function saveQueues() {
  const json = JSON.stringify(Object.fromEntries([...queues].map(([id, items]) => [id, items.map((q) => q.body)])));
  if (json !== (localStorage.getItem(QUEUES_KEY) ?? '{}')) localStorage.setItem(QUEUES_KEY, json);
}

// After a reload nothing streams, so resume a queue once its session's CLI is no longer running.
// ponytail: an interactive CLI left open on the session also holds the queue; add a manual "Run" if that bites.
function resumeQueues() {
  for (const id of [...queues.keys()]) if (state.sessions.find((s) => s.id === id)?.status !== 'active') sendNextQueued(id);
}
const editingOf = (id) => queueOf(id).find((q) => q.stash !== undefined);

// Every queue change ends here (directly or via enableChat), so it also saves.
function renderQueue() {
  saveQueues();
  const id = state.selectedId;
  const box = $('#chat-queue');
  const items = queueOf(id);
  const editing = editingOf(id);
  box.hidden = !items.length;
  box.replaceChildren(
    ...(paused.has(id) && items.length
      ? [h('div', { class: 'queued' }, h('span', null, 'Queue paused'), h('button', { class: 'btn', onclick: () => resume(id) }, 'Resume'))]
      : []),
    ...items.map((q, i) =>
      h('div', { class: q === editing ? 'queued editing' : 'queued', title: q.body.prompt },
        h('span', null, `${q === editing ? 'Editing' : 'Queued'}: ${q.body.prompt}`),
        h('button', { class: 'btn', disabled: !!editing, onclick: () => editQueued(id, i) }, 'Edit'),
        h('button', { class: 'btn', onclick: () => removeQueued(id, i) }, 'Delete'),
      ),
    ),
  );
  $('#chat-stop').hidden = !controllers.has(id);
  sendBtn.textContent = editing ? 'Save' : selectedBusy() || items.length ? 'Queue' : 'Send';
}

function removeQueued(id, i) {
  const items = queueOf(id);
  const [q] = items.splice(i, 1);
  if (!items.length) queues.delete(id);
  if (q?.stash !== undefined && id === state.selectedId) setInput(q.stash);
  renderQueue();
  sendNextQueued(id);
}

// Loads a queued prompt into the input; it keeps its place and blocks the queue until saved.
function editQueued(id, i) {
  const q = queueOf(id)[i];
  if (!q || editingOf(id)) return;
  q.stash = input.value;
  setInput(q.body.prompt);
  renderQueue();
  input.focus();
}

function finishEdit(id, prompt) {
  const q = editingOf(id);
  q.body.prompt = prompt;
  setInput(q.stash);
  delete q.stash;
  renderQueue();
  sendNextQueued(id);
}

// Saves the edited row in place and edits its neighbour; past the last row the edit ends.
function moveEdit(id, dir) {
  const items = queueOf(id);
  const i = items.findIndex((q) => q.stash !== undefined);
  const q = items[i];
  const j = i + dir;
  if (j < 0) return;
  const prompt = input.value.trim() || q.body.prompt;
  if (j >= items.length) return finishEdit(id, prompt);
  q.body.prompt = prompt;
  items[j].stash = q.stash;
  delete q.stash;
  setInput(items[j].body.prompt);
  renderQueue();
  sendNextQueued(id);
}

const cancelEdit = (id) => finishEdit(id, editingOf(id).body.prompt);

function setInput(text) {
  input.value = text;
  onInput();
}

function sendNextQueued(id) {
  const q = queueOf(id)[0];
  if (!q || q.stash !== undefined || state.streaming.has(id) || settling.has(id) || paused.has(id)) return;
  queueOf(id).shift();
  if (!queueOf(id).length) queues.delete(id);
  const cwd = (state.detail?.id === id && state.detail.cwd) || state.sessions.find((s) => s.id === id)?.cwd;
  runStream(q.body, { key: id, cwd, optimistic: true });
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
  const ctrl = new AbortController();
  controllers.set(key, ctrl);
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
    }, ctrl.signal);
  } catch (err) {
    const e = ctrl.signal.aborted ? new Error('Stopped by user') : err;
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
    // the CLI needs a moment to commit the turn to SQLite; a refresh skips streaming
    // sessions, so the next queued prompt starts only after the reply is shown
    const sid = body.sessionId;
    if (sid) settling.add(sid);
    pending?.stop();
    controllers.delete(key);
    state.streaming.delete(key);
    state.isStreaming = state.streaming.size > 0;
    setBusy();
    focusInput();
    bus.emit('sessions');
    setTimeout(async () => {
      bus.emit('after-send');
      if (!sid) return;
      await refreshDetailNow();
      settling.delete(sid);
      sendNextQueued(sid);
    }, 2000);
  }
}

async function send() {
  const id = state.selectedId;
  const prompt = input.value.trim();
  if (!id || !prompt) return;
  if (editingOf(id)) {
    finishEdit(id, prompt);
    return;
  }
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
  if (state.streaming.has(id) || queueOf(id).length) {
    queues.set(id, [...queueOf(id), { body }]);
    renderQueue();
    return;
  }
  paused.delete(id);
  await runStream(body, { key: id, cwd, optimistic: true });
}
