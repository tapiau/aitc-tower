const KEY = 'aitc-tower-layout';
const NAMES = { sidebar: 'Projects', main: 'Session list', detail: 'Session' };
const PANELS = Object.keys(NAMES);

const permutations = (xs) => (xs.length < 2 ? [xs] : xs.flatMap((x, i) => permutations([...xs.slice(0, i), ...xs.slice(i + 1)]).map((p) => [x, ...p])));

export const DEFAULT_LAYOUT = 'sidebar,detail,main';
export const LAYOUTS = permutations(PANELS).map((p) => [p.join(','), p.map((k) => NAMES[k]).join(' · ')]);

export const getLayout = () => {
  const l = localStorage.getItem(KEY);
  return LAYOUTS.some(([id]) => id === l) ? l : DEFAULT_LAYOUT;
};

// The middle panel is fluid, the outer ones keep their fixed widths.
export function applyLayout() {
  const app = document.querySelector('.app');
  if (!app) return;
  const order = getLayout().split(',');
  const cols = order.map((k, i) => (i === 1 ? 'minmax(0, 1fr)' : `var(--cw-${k})`)).join(' ');
  app.style.setProperty('--cols', cols);
  order.forEach((k, i) => {
    app.style.setProperty(`--o-${k}`, String(i));
    document.getElementById(k)?.setAttribute('data-pos', String(i));
  });
}

export function setLayout(id) {
  localStorage.setItem(KEY, id);
  applyLayout();
}
