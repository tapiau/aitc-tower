import { api, get, enc } from './api.js';
import { $, h, toast, modal } from './dom.js';
import { getPath, setPath } from './util.js';
import { PALETTES, getMode, getPalette, setMode, setPalette } from './theme.js';
import { LAYOUTS, getLayout, setLayout } from './layout.js';
import { openProjectImport } from './import.js';
import { projectKey } from './state.js';
import { composeNewSessionPrompt } from './logic.js';

let schema = [];
let globalValues = {};
let projects = [];
let providers = [];

const asList = (r) => (Array.isArray(r) ? r : r?.schema || r?.keys || r?.settings || []);
const choices = (d) => d.enum || d.options || d.values || null;
const labelOf = (d) => d.label || d.key;

const OPTION_LABELS = { idea: 'IntelliJ IDEA', vscode: 'VS Code', add: 'Add to the general prompt', override: 'Replace the general prompt', show: 'Show', hide: 'Hide' };
const GROUPS = [
  ['sessions', 'Sessions'],
  ['editor', 'Editor'],
  ['worktrees', 'Worktrees'],
];
const title = (name) => name.charAt(0).toUpperCase() + name.slice(1);
const groupTitle = (g) => GROUPS.find(([id]) => id === g)?.[1] ?? title(g);
const inGroup = (g) => schema.filter((d) => (d.group || 'sessions') === g);

// A radio group exposing value/disabled like a single input, so the save logic stays generic.
function radioGroup(d, opts, current) {
  const name = 'radio-' + d.key + '-' + Math.random().toString(36).slice(2);
  const radios = opts.map((o) => h('input', { type: 'radio', name, value: String(o), checked: String(o) === current }));
  const el = h('div', { class: 'radio-group' }, ...radios.map((r) => h('label', { class: 'check' }, r, ' ' + (OPTION_LABELS[r.value] ?? r.value))));
  Object.defineProperty(el, 'value', { get: () => radios.find((r) => r.checked)?.value ?? '' });
  Object.defineProperty(el, 'disabled', { set: (v) => radios.forEach((r) => (r.disabled = v)) });
  return el;
}

function control(d, value) {
  const opts = choices(d);
  let el;
  if (d.widget === 'radio' && opts) {
    el = radioGroup(d, opts, String(value ?? d.default ?? ''));
  } else if (opts) {
    el = h('select', null, ...opts.map((o) => h('option', { value: String(o.value ?? o) }, String(o.label ?? o.value ?? o))));
    el.value = String(value ?? d.default ?? '');
  } else if (d.widget === 'textarea') {
    el = h('textarea', { rows: 4, spellcheck: 'false' });
    el.value = value ?? d.default ?? '';
  } else if (d.type === 'number' || d.type === 'integer') {
    el = h('input', { type: 'number', value: value ?? d.default ?? '' });
  } else {
    el = h('input', { type: 'text', value: value ?? d.default ?? '', autocomplete: 'off', list: d.key === 'defaults.agent' ? 'agent-list' : null });
  }
  el.dataset.key = d.key;
  if (d.key === 'launchers.idea') showDetectedIdea(el);
  return el;
}

function showDetectedIdea(el) {
  get('/api/launch/idea')
    .then(({ path }) => {
      el.placeholder = path ? `Detected: ${path}` : 'Not found automatically';
      el.title = el.placeholder;
    })
    .catch(() => {});
}

const readValue = (d, el) => ((d.type === 'number' || d.type === 'integer') && el.value !== '' ? Number(el.value) : el.value);

function field(d, el, extra) {
  return h(
    'div',
    { class: 'field', dataset: { key: d.key } },
    h('label', null, labelOf(d)),
    h('div', { class: 'field-input' }, extra, el),
    d.help ? h('div', { class: 'muted help' }, d.help) : null,
    h('div', { class: 'form-error field-error' }),
  );
}

function showErrors(form, e) {
  form.querySelectorAll('.field-error').forEach((n) => (n.textContent = ''));
  const errors = e.payload?.errors;
  if (e.status === 400 && Array.isArray(errors)) {
    for (const { key, message } of errors) {
      const f = [...form.querySelectorAll('.field')].find((n) => key === n.dataset.key || key.endsWith(`.${n.dataset.key}`));
      (f ? f.querySelector('.field-error') : form.querySelector('.form-error.general')).textContent = message;
    }
    const first = [...form.querySelectorAll('.field-error')].find((n) => n.textContent);
    const panel = first?.closest('.tab-panel');
    if (panel) selectTab(panel.dataset.tab);
  } else toast(e.status === 409 ? 'Settings file is read-only' : e.message, 'error', 6000);
}

function selectTab(id) {
  const tabs = [...document.querySelectorAll('#settings-tabs [role=tab]')];
  if (!tabs.some((t) => t.dataset.tab === id)) id = 'general';
  for (const t of tabs) {
    t.setAttribute('aria-selected', String(t.dataset.tab === id));
    t.tabIndex = t.dataset.tab === id ? 0 : -1;
  }
  document.querySelectorAll('.tab-panel').forEach((p) => (p.hidden = p.dataset.tab !== id));
  if (location.hash.slice(1) !== id) history.replaceState(null, '', `#${id}`);
}

function renderTabs() {
  const nav = $('#settings-tabs');
  const tab = (id, label, extra) =>
    h('button', { type: 'button', role: 'tab', class: 'tab', dataset: { tab: id }, onclick: () => selectTab(id) }, label, extra);
  nav.replaceChildren(
    tab('general', 'General'),
    h('div', { class: 'tabs-label muted' }, 'Backends'),
    ...providers.map((p) =>
      tab(p.name, title(p.name), h('span', { class: `status-dot${p.available ? ' on' : ''}`, title: p.available ? 'CLI found on PATH' : 'CLI not found on PATH' })),
    ),
    h('div', { class: 'tabs-label muted' }, 'Workspace'),
    tab('projects', 'Projects'),
  );
  // Arrow keys move between tabs (WAI-ARIA tabs pattern).
  nav.onkeydown = (e) => {
    if (!['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(e.key)) return;
    const tabs = [...nav.querySelectorAll('[role=tab]')];
    const i = tabs.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    const next = tabs[(i + (e.key === 'ArrowUp' || e.key === 'ArrowLeft' ? tabs.length - 1 : 1)) % tabs.length];
    selectTab(next.dataset.tab);
    next.focus();
  };
}

function providerPanel(p, fields) {
  const preview = h('pre', { class: 'prompt-preview' });
  const panel = h(
    'section',
    { class: 'tab-panel', dataset: { tab: p.name }, role: 'tabpanel', hidden: true },
    h(
      'section',
      { class: 'card' },
      h('div', { class: 'card-head' }, h('h2', null, title(p.name)), h('span', { class: `pill${p.available ? ' ok' : ''}` }, p.available ? 'Installed' : 'Not installed')),
      h('p', { class: 'muted' }, p.available ? `The ${p.name} CLI was found on PATH.` : `The ${p.name} CLI was not found on PATH. Install it to start ${title(p.name)} sessions.`),
      h('div', null, h('button', { class: 'btn', type: 'button', onclick: () => importSessions(p.name) }, `Import ${title(p.name)} sessions`)),
    ),
    h(
      'section',
      { class: 'card' },
      h('h2', null, 'New session prompt'),
      ...fields,
      h('div', { class: 'field' }, h('label', null, 'Preview'), preview, h('div', { class: 'muted help' }, `What AiTC Tower sends as the first ${title(p.name)} prompt (global settings, without project overrides).`)),
    ),
  );
  return { panel, preview };
}

function renderGlobal() {
  const form = $('#global-form');
  const inputs = schema.map((d) => [d, control(d, getPath(globalValues, d.key))]);
  const fieldOf = new Map(inputs.map(([d, el]) => [d.key, field(d, el)]));
  const fieldsIn = (g) => inGroup(g).map((d) => fieldOf.get(d.key));

  $('#general-groups').replaceChildren(
    ...GROUPS.filter(([g]) => inGroup(g).length).map(([g, label]) => h('section', { class: 'card' }, h('h2', null, label), ...fieldsIn(g))),
  );
  const previews = providers.map((p) => ({ name: p.name, ...providerPanel(p, fieldsIn(p.name)) }));
  $('#provider-panels').replaceChildren(...previews.map((x) => x.panel));

  const current = () => {
    const values = {};
    for (const [d, el] of inputs) setPath(values, d.key, readValue(d, el));
    return values;
  };
  const refresh = () => {
    const values = current();
    for (const { name, preview } of previews) preview.textContent = composeNewSessionPrompt(values, name);
  };
  form.oninput = form.onchange = refresh;
  refresh();
  selectTab(location.hash.slice(1));

  form.save = async () => {
    const values = current();
    try {
      const doc = await api('PATCH', '/api/settings', { values });
      globalValues = doc?.values ?? values;
      form.querySelectorAll('.field-error').forEach((n) => (n.textContent = ''));
      toast('Settings saved', 'success');
      renderProject();
      return true;
    } catch (err) {
      showErrors(form, err);
      return false;
    }
  };
  form.onsubmit = (e) => (e.preventDefault(), form.save());
}

async function renderProject() {
  const form = $('#project-form');
  const p = projects.find((x) => projectKey(x) === $('#project-select').value);
  $('#danger-zone').hidden = form.hidden = !p;
  if (!p) return;
  let overrides = {};
  try {
    const doc = await get(`/api/settings/projects/${enc(projectKey(p))}`);
    overrides = doc?.overrides ?? doc ?? {};
  } catch (e) {
    toast(e.message, 'error');
  }
  const rows = schema
    .filter((d) => d.scope === 'both')
    .map((d) => {
      const has = getPath(overrides, d.key) !== undefined;
      const el = control(d, has ? getPath(overrides, d.key) : getPath(globalValues, d.key));
      const box = h('input', { type: 'checkbox', checked: has, title: 'Override for this project' });
      el.disabled = !has;
      box.addEventListener('change', () => (el.disabled = !box.checked));
      return { d, el, box };
    });
  const groups = [...new Set(rows.map(({ d }) => d.group || 'sessions'))];
  form.replaceChildren(
    ...groups.map((g) =>
      h(
        'fieldset',
        { class: 'override-group' },
        h('legend', null, groupTitle(g)),
        ...rows.filter(({ d }) => (d.group || 'sessions') === g).map(({ d, el, box }) => field(d, el, h('label', { class: 'check' }, box, ' Override'))),
      ),
    ),
    h('div', { class: 'form-error general' }),
  );
  form.save = async () => {
    const out = {};
    for (const { d, el, box } of rows) if (box.checked) setPath(out, d.key, readValue(d, el));
    try {
      await api('PUT', `/api/settings/projects/${enc(projectKey(p))}`, { overrides: out });
      toast('Project overrides saved', 'success');
      return true;
    } catch (err) {
      showErrors(form, err);
      return false;
    }
  };
  form.onsubmit = (e) => (e.preventDefault(), form.save());
}

async function importSessions(provider) {
  try {
    const r = await api('POST', `/api/providers/${provider}/import`, {});
    if (!r?.imported) {
      toast(`No new ${provider} sessions found`, 'info');
      return;
    }
    
    toast(`Found ${r.imported} ${provider} session${r.imported === 1 ? '' : 's'}`, 'success');
    
    // If there are project candidates, show import dialog
    if (r.candidates?.length) {
      const boxes = r.candidates.map((c) => ({ c, box: h('input', { type: 'checkbox', checked: true }) }));
      const toggleAll = h('input', { type: 'checkbox', checked: true });
      toggleAll.addEventListener('change', () => boxes.forEach(({ box }) => (box.checked = toggleAll.checked)));
      
      const { close } = modal(
        'import-modal',
        h('h3', null, `Import projects from ${provider} sessions`),
        h('p', { class: 'muted' }, `Found ${r.candidates.length} folder(s) used in your ${provider} sessions. Choose which to add as projects.`),
        h('label', { class: 'check' }, toggleAll, ' Select all'),
        h(
          'div',
          { class: 'import-list' },
          ...boxes.map(({ c, box }) =>
            h('label', { class: 'import-row', title: c.path }, 
              box, 
              h('strong', null, c.name), 
              h('span', { class: 'muted' }, c.path), 
              h('span', { class: 'muted' }, `${c.sessions} session${c.sessions === 1 ? '' : 's'}`)),
          ),
        ),
        h(
          'div',
          { class: 'folder-bar' },
          h('button', { class: 'btn primary', type: 'button', onclick: () => submitImport(boxes.filter(({ box }) => box.checked).map(({ c }) => c.path)) }, 'Import selected'),
          h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Cancel'),
        ),
      );
      
      async function submitImport(paths) {
        try {
          const result = await api('POST', '/api/projects/import', { paths });
          if (result?.added) {
            toast(`Imported ${result.added} project${result.added === 1 ? '' : 's'}`, 'success');
          }
          close();
        } catch (e) {
          toast(`Import failed: ${e.message}`, 'error');
        }
      }
    }
  } catch (e) {
    toast(`Import failed: ${e.message}`, 'error');
  }
}

async function removeProject() {
  const p = projects.find((x) => projectKey(x) === $('#project-select').value);
  if (!p) return;
  const key = projectKey(p);
  const name = p.name || key;
  let summary = null;
  try {
    summary = await get(`/api/projects/${enc(key)}/summary`);
  } catch (e) {
    toast(e.message, 'error');
    return;
  }
  const c = summary.counts || {};
  const typed = h('input', { type: 'text', placeholder: name, autocomplete: 'off' });
  const wt = h('input', { type: 'checkbox', checked: true });
  const error = h('div', { class: 'form-error' });
  const del = h('button', { class: 'btn danger', type: 'button', disabled: true, onclick: confirmRemove }, 'Remove project');
  typed.addEventListener('input', () => (del.disabled = typed.value !== name));
  const { close } = modal(
    'remove-modal',
    h('h3', null, `Remove project “${name}”`),
    h('p', { class: 'muted' }, `Removes ${c.projects ?? 0} project record(s), ${c.projectSettings ?? 0} settings, ${c.pins ?? 0} pin(s), ${c.sessionAgents ?? 0} agent choice(s) and ${c.worktreeBindings ?? 0} worktree binding(s). Copilot CLI data and your repository are not touched.`),
    h('label', { class: 'check' }, wt, ' Also delete worktree directories'),
    h('p', null, 'Type the project name to confirm:'),
    typed,
    error,
    h('div', { class: 'folder-bar' }, del, h('button', { class: 'btn', type: 'button', onclick: () => close() }, 'Cancel')),
  );

  async function confirmRemove() {
    try {
      await api('DELETE', `/api/projects/${enc(key)}?removeWorktrees=${wt.checked}`);
      toast(`Removed ${name}`, 'success');
    } catch (e) {
      if (e.status === 404) toast('Project was already removed', 'info');
      else if (e.status === 409) {
        error.textContent = `Blocked by active sessions: ${(e.payload?.sessionIds || []).join(', ')}`;
        return;
      } else {
        error.textContent = e.message;
        return;
      }
    }
    close();
    await loadProjects();
  }
}

async function loadProjects() {
  projects = (await get('/api/projects').catch(() => [])) || [];
  $('#project-select').replaceChildren(
    h('option', { value: '' }, '— select a project —'),
    ...projects.map((p) => h('option', { value: projectKey(p), title: p.main_repo_path }, p.name || p.main_repo_path)),
  );
  renderProject();
}

function initAppearance() {
  const theme = $('#theme-select');
  const palette = $('#palette-select');
  palette.replaceChildren(...PALETTES.map(([id, label]) => h('option', { value: id }, label)));
  theme.value = getMode();
  palette.value = getPalette();
  theme.addEventListener('change', () => setMode(theme.value));
  palette.addEventListener('change', () => setPalette(palette.value));
  const layout = $('#layout-select');
  layout.replaceChildren(...LAYOUTS.map(([id, label]) => h('option', { value: id }, label)));
  layout.value = getLayout();
  layout.addEventListener('change', () => setLayout(layout.value));
  const debug = $('#debug-toggle');
  debug.checked = localStorage.getItem('aitc-tower-debug') === '1';
  debug.addEventListener('change', () => (debug.checked ? localStorage.setItem('aitc-tower-debug', '1') : localStorage.removeItem('aitc-tower-debug')));
}

async function main() {
  initAppearance();
  $('#project-select').addEventListener('change', renderProject);
  $('#save-btn').addEventListener('click', async () => {
    for (const form of [$('#global-form'), $('#project-form')]) {
      if (form.hidden || !form.save) continue;
      if (!(await form.save())) return;
    }
    location.href = '/';
  });
  $('#import-projects-btn').addEventListener('click', () => openProjectImport(loadProjects));
  $('#remove-project-btn').addEventListener('click', removeProject);
  const agents = await get('/api/agents').catch(() => []);
  document.body.append(h('datalist', { id: 'agent-list' }, ...(agents || []).map((a) => h('option', { value: a }))));
  window.addEventListener('hashchange', () => selectTab(location.hash.slice(1)));
  providers = (await get('/api/providers').catch(() => null))?.providers ?? [];
  try {
    schema = asList(await get('/api/settings/schema'));
    const doc = await get('/api/settings');
    globalValues = doc?.values ?? doc ?? {};
  } catch (e) {
    toast(`Could not load settings: ${e.message}`, 'error', 8000);
  }
  renderTabs();
  renderGlobal();
  await loadProjects();
}

main();
