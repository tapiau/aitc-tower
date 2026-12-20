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
  const lock = !on || selectedBusy();
  input.disabled = lock;
  sendBtn.disabled = lock;
  sendBtn.textContent = on && selectedBusy() ? 'Sending…' : 'Send';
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
  $('#new-start').disabled = state.streaming.size > 0;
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
  }
}

async function send() {
  const id = state.selectedId;
  const prompt = input.value.trim();
  if (!id || !prompt || state.streaming.has(id)) return;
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
  await runStream(body, { key: id, cwd, optimistic: true });
}
