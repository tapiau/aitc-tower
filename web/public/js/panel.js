import { $ } from './dom.js';
import { applyLayout } from './layout.js';

const WIDTH_KEY = 'aitc-tower-panel-width';
const MIN = 300;
const MAX_RATIO = 0.7;

export function setView(view) {
  document.body.dataset.view = view;
  document.querySelectorAll('#bottom-nav button').forEach((b) => b.classList.toggle('active', b.dataset.view === view));
  if (view === 'detail') $('#detail').classList.add('open');
}

export function expandPanel() {
  const detail = $('#detail');
  detail.classList.remove('collapsed');
  detail.classList.add('open');
}

const PANELS = {
  sidebar: { cssVar: '--sidebar-w', key: 'aitc-tower-sidebar-width', min: 160 },
  main: { cssVar: '--list-w', key: 'aitc-tower-list-width', min: 260 },
  detail: { cssVar: '--detail-w', key: WIDTH_KEY, min: MIN },
};

function makeResizable(id, cfg) {
  const el = $(`#${id}`);
  const apply = (w) => document.documentElement.style.setProperty(cfg.cssVar, `${w}px`);
  const saved = parseInt(localStorage.getItem(cfg.key), 10);
  if (saved >= cfg.min) apply(saved);
  let resizer = el.querySelector(':scope > .resizer');
  if (!resizer) {
    resizer = document.createElement('div');
    resizer.className = 'resizer';
    resizer.title = 'Drag to resize';
    el.prepend(resizer);
  }
  if (id === 'detail') resizer.addEventListener('dblclick', () => el.classList.toggle('collapsed'));
  resizer.addEventListener('pointerdown', (e) => {
    if (el.classList.contains('collapsed') || el.dataset.pos === '1') return;
    e.preventDefault();
    resizer.setPointerCapture(e.pointerId);
    el.classList.add('resizing');
    const move = (ev) => {
      const w = Math.min(window.innerWidth * MAX_RATIO, Math.max(cfg.min, el.dataset.pos === '0' ? ev.clientX : window.innerWidth - ev.clientX));
      apply(Math.round(w));
    };
    const up = () => {
      resizer.removeEventListener('pointermove', move);
      resizer.removeEventListener('pointerup', up);
      el.classList.remove('resizing');
      localStorage.setItem(cfg.key, String(Math.round(el.getBoundingClientRect().width)));
    };
    resizer.addEventListener('pointermove', move);
    resizer.addEventListener('pointerup', up);
  });
}

export function initPanel() {
  applyLayout();
  const detail = $('#detail');
  for (const [id, cfg] of Object.entries(PANELS)) makeResizable(id, cfg);

  $('#bottom-nav').addEventListener('click', (e) => {
    const b = e.target.closest('button[data-view]');
    if (b) setView(b.dataset.view);
  });
  $('#detail-close').addEventListener('click', () => {
    detail.classList.remove('open');
    if (window.innerWidth <= 768) setView('main');
  });

  setView(document.body.dataset.view || 'main');
}
