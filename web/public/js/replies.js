import { h, $ } from './dom.js';
import { state, bus, projectKey } from './state.js';
import { timeAgo, basename } from './util.js';
import { sessionName, recordVisit } from './logic.js';

const KEY = 'aitc-tower-visited';

const load = () => {
  try {
    const v = JSON.parse(localStorage.getItem(KEY));
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
};

export function markVisited(id) {
  const s = state.sessions.find((x) => x.id === id);
  localStorage.setItem(KEY, JSON.stringify(recordVisit(load(), id, s?.turn_count ?? 0, Date.now())));
  bus.emit('visited');
}

const projectName = (s) => {
  const p = state.projects.find((x) => projectKey(x) === s.project_key);
  return p?.name || basename(p?.main_repo_path || s.cwd || '') || '—';
};

export function initReplies() {
  const panel = $('#replies');
  const list = $('#replies-list');
  const toggle = $('#replies-toggle');
  const search = $('#replies-search');
  const isOpen = () => !panel.hidden;

  function render() {
    const q = search.value.trim().toLowerCase();
    const rows = load()
      .map((v) => ({ v, s: state.sessions.find((x) => x.id === v.id) }))
      .filter(({ s }) => s)
      .filter(({ s }) => !q || `${projectName(s)} ${sessionName(s)} ${s.last_assistant_preview || ''}`.toLowerCase().includes(q));
    list.replaceChildren(
      ...(rows.length
        ? rows.map(({ v, s }) =>
            h(
              'button',
              { class: `reply-row${s.id === state.selectedId ? ' selected' : ''}`, onclick: () => { setOpen(false); bus.emit('select-session', s.id); } },
              h('div', { class: 'reply-meta' },
                h('strong', {}, projectName(s)),
                h('span', {}, sessionName(s)),
                s.turn_count > v.turns ? h('span', { class: 'reply-new' }, 'new reply') : null,
                h('time', {}, timeAgo(s.updated_at))),
              h('div', { class: 'reply-text' }, s.last_assistant_preview || 'No reply yet'),
            ),
          )
        : [h('div', { class: 'muted', style: 'padding:12px' }, 'No visited sessions yet')]),
    );
  }

  function setOpen(on) {
    panel.hidden = !on;
    toggle.classList.toggle('active', on);
    if (on) {
      render();
      search.focus();
    }
  }

  bus.on('sessions', () => isOpen() && render());
  bus.on('visited', () => isOpen() && render());
  search.addEventListener('input', render);
  toggle.addEventListener('click', () => setOpen(!isOpen()));
  $('#replies-close').addEventListener('click', () => setOpen(false));
  document.addEventListener('keydown', (e) => {
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === 'r') {
      e.preventDefault();
      setOpen(!isOpen());
    } else if (e.key === 'Escape' && isOpen() && !document.querySelector('.modal-overlay')) {
      setOpen(false);
    }
  });
}
