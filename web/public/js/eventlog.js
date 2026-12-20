import { h, $ } from './dom.js';

const MAX_ENTRIES = 500;

export function createLog(max = MAX_ENTRIES) {
  const entries = [];
  const listeners = new Set();
  return {
    entries,
    add(kind, text, at = new Date()) {
      entries.push({ at, kind, text });
      if (entries.length > max) entries.shift();
      listeners.forEach((fn) => fn());
    },
    clear() {
      entries.length = 0;
      listeners.forEach((fn) => fn());
    },
    onChange(fn) {
      listeners.add(fn);
    },
  };
}

export const eventLog = createLog();
export const logEvent = (kind, text) => eventLog.add(kind, text);

const pad = (n) => String(n).padStart(2, '0');
const clock = (d) => `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;

export const isDebug = () => localStorage.getItem('aitc-tower-debug') === '1';

export function initEventLog() {
  const panel = $('#event-log');
  const list = $('#event-log-list');
  const toggle = $('#event-log-toggle');
  const badge = $('#event-log-count');
  let unseen = 0;
  const debug = isDebug();
  toggle.hidden = !debug;

  const isOpen = () => !panel.hidden;

  function render() {
    const stick = list.scrollTop + list.clientHeight >= list.scrollHeight - 8;
    list.replaceChildren(
      ...eventLog.entries.map((e) =>
        h('div', { class: `log-row ${e.kind}` }, h('time', {}, clock(e.at)), h('span', { class: 'log-kind' }, e.kind), h('span', {}, e.text)),
      ),
    );
    if (stick) list.scrollTop = list.scrollHeight;
  }

  function setOpen(on) {
    panel.hidden = !on;
    toggle.classList.toggle('active', on);
    if (on) {
      unseen = 0;
      render();
      list.scrollTop = list.scrollHeight;
    }
    badge.hidden = on || unseen === 0;
  }

  eventLog.onChange(() => {
    if (isOpen()) return render();
    unseen++;
    badge.textContent = unseen > 99 ? '99+' : String(unseen);
    badge.hidden = false;
  });

  toggle.addEventListener('click', () => setOpen(!isOpen()));
  $('#event-log-close').addEventListener('click', () => setOpen(false));
  $('#event-log-clear').addEventListener('click', () => {
    eventLog.clear();
  });
  document.addEventListener('keydown', (e) => {
    if (!debug) return;
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === 'l') {
      e.preventDefault();
      setOpen(!isOpen());
    } else if (e.key === 'Escape' && isOpen() && !document.querySelector('.modal-overlay')) {
      setOpen(false);
    }
  });
}
