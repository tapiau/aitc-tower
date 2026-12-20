import { get, enc } from './api.js';
import { h } from './dom.js';
import { matchPrompts } from './logic.js';

// Bash-like reverse search over past prompts: mode 'session' (Ctrl+R) or 'all' (Ctrl+Shift+R).
// The textarea text is the query; sessionPrompts() returns this session's prompts, newest first.
export function initHistory(input, popup, sessionPrompts, onPick) {
  let mode = null;
  let items = [];
  let active = 0;
  let seq = 0;
  let timer;

  const close = () => {
    mode = null;
    items = [];
    seq++;
    clearTimeout(timer);
    popup.hidden = true;
    popup.replaceChildren();
  };

  const render = () => {
    const head = mode === 'all' ? 'All sessions (Ctrl+Shift+R)' : 'This session (Ctrl+R · Ctrl+Shift+R: all sessions)';
    popup.replaceChildren(
      h('div', { class: 'history-head' }, items.length ? head : `${head}: no match`),
      ...items.map((text, i) =>
        h('div', {
          class: `mention-item${i === active ? ' active' : ''}`,
          title: text,
          onmousedown: (e) => {
            e.preventDefault();
            pick(text);
          },
        }, text),
      ),
    );
    popup.hidden = false;
    popup.querySelector('.active')?.scrollIntoView({ block: 'nearest' });
  };

  function pick(text) {
    close();
    input.value = text;
    input.setSelectionRange(text.length, text.length);
    onPick();
  }

  function refresh() {
    const q = input.value;
    active = 0;
    if (mode === 'session') {
      items = matchPrompts(sessionPrompts(), q);
      render();
      return;
    }
    const my = ++seq;
    clearTimeout(timer);
    timer = setTimeout(async () => {
      try {
        const r = await get(`/api/prompts?q=${enc(q.trim())}`);
        if (my !== seq) return;
        items = matchPrompts(r.prompts || [], q);
        render();
      } catch {
        if (my === seq) close();
      }
    }, 120);
  }

  return {
    open(m) {
      if (mode === m) {
        if (items.length) active = (active + 1) % items.length;
        render();
        return;
      }
      mode = m;
      refresh();
    },
    update() {
      if (mode) refresh();
    },
    // Returns true when the key was consumed by the popup.
    handleKey(e) {
      if (!mode) return false;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        if (items.length) active = (active + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length;
        render();
      } else if ((e.key === 'Enter' || e.key === 'Tab') && items.length) pick(items[active]);
      else if (e.key === 'Escape') close();
      else return false;
      e.preventDefault();
      return true;
    },
    close,
  };
}
