import { get, enc } from './api.js';
import { h } from './dom.js';
import { mentionContext, applyMention } from './logic.js';

// @-file mention popup for a textarea. getSessionId() supplies the current session.
export function initMention(input, popup, getSessionId, onInsert) {
  let ctx = null;
  let items = [];
  let active = 0;
  let seq = 0;
  let timer;

  const close = () => {
    ctx = null;
    items = [];
    popup.hidden = true;
    popup.replaceChildren();
  };

  const render = () => {
    popup.replaceChildren(
      ...items.map((path, i) =>
        h(
          'div',
          {
            class: `mention-item${i === active ? ' active' : ''}`,
            onmousedown: (e) => {
              e.preventDefault();
              insert(path);
            },
          },
          path,
        ),
      ),
    );
    popup.hidden = !items.length;
    popup.querySelector('.active')?.scrollIntoView({ block: 'nearest' });
  };

  function insert(path) {
    if (!ctx) return;
    const r = applyMention(input.value, ctx, path);
    input.value = r.text;
    input.setSelectionRange(r.caret, r.caret);
    close();
    onInsert();
  }

  async function fetchItems(query, my) {
    const id = getSessionId();
    if (!id) return;
    try {
      const r = await get(`/api/sessions/${enc(id)}/files?q=${enc(query)}`);
      if (my !== seq || !ctx) return;
      items = (r.files || []).slice(0, 30);
      active = 0;
      render();
    } catch {
      if (my === seq) close();
    }
  }

  return {
    update() {
      ctx = mentionContext(input.value, input.selectionStart ?? input.value.length);
      if (!ctx) {
        seq++;
        clearTimeout(timer);
        close();
        return;
      }
      const my = ++seq;
      const q = ctx.query;
      clearTimeout(timer);
      timer = setTimeout(() => fetchItems(q, my), 120);
    },
    // Returns true when the key was consumed by the popup.
    handleKey(e) {
      if (popup.hidden || !items.length) return false;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        active = (active + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length;
        render();
      } else if (e.key === 'Enter' || e.key === 'Tab') insert(items[active]);
      else if (e.key === 'Escape') close();
      else return false;
      e.preventDefault();
      return true;
    },
    close,
  };
}
