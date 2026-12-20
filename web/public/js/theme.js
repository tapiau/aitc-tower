export const PALETTES = [
  ['default', 'Default'],
  ['solarized', 'Solarized'],
  ['monokai-inspired', 'Monokai-inspired'],
  ['high-contrast', 'High contrast'],
  ['material', 'Material'],
  ['tokyo-night', 'Tokyo Night'],
  ['catppuccin', 'Catppuccin'],
  ['rose-pine', 'Rosé Pine'],
];

const MODES = ['system', 'light', 'dark'];
const dark = window.matchMedia('(prefers-color-scheme: dark)');

export const getMode = () => {
  const m = localStorage.getItem('atc-tower-theme');
  return MODES.includes(m) ? m : 'system';
};

export const getPalette = () => {
  const p = localStorage.getItem('atc-tower-palette');
  return PALETTES.some(([id]) => id === p) ? p : 'default';
};

export function applyTheme() {
  const mode = getMode();
  const root = document.documentElement;
  root.dataset.theme = mode === 'system' ? (dark.matches ? 'dark' : 'light') : mode;
  root.dataset.palette = getPalette();
}

export function setMode(mode) {
  localStorage.setItem('atc-tower-theme', mode);
  applyTheme();
}

export function setPalette(p) {
  localStorage.setItem('atc-tower-palette', p);
  applyTheme();
}

export const nextMode = () => MODES[(MODES.indexOf(getMode()) + 1) % MODES.length];

dark.addEventListener('change', applyTheme);
applyTheme();
