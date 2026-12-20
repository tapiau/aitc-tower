import { get } from './api.js';
import { state, saveRun } from './state.js';
import { h, $, toast } from './dom.js';
import { parseSlashCommand, runOptionsBody } from './logic.js';

const HELP = '/model <id> · /effort <level> · /mode <interactive|plan|autopilot> · /mcp [enable|disable <server>] · /help';

function fillSelect(select, values, label, selected) {
  select.replaceChildren(h('option', { value: '' }, label), ...values.map((v) => h('option', { value: v }, v)));
  select.value = selected || '';
}

function renderMcp() {
  const off = new Set(state.run.disabledMcpServers);
  const servers = state.copilot.mcpServers;
  $('#run-mcp-summary').textContent = servers.length ? `MCP ${servers.length - servers.filter((s) => off.has(s.name)).length}/${servers.length}` : 'MCP';
  $('#run-mcp-list').replaceChildren(
    ...(servers.length ? servers : [{ name: '', source: '' }]).map((s) => (s.name
      ? h('label', { title: `${s.source} · ${s.type}` },
        h('input', { type: 'checkbox', checked: !off.has(s.name), onchange: (e) => setMcp(s.name, e.target.checked) }), s.name)
      : h('span', { class: 'muted' }, 'No MCP servers found')),
    ),
  );
}

function setMcp(name, enabled) {
  const off = new Set(state.run.disabledMcpServers);
  if (enabled) off.delete(name);
  else off.add(name);
  state.run.disabledMcpServers = [...off];
  saveRun();
  renderMcp();
}

function render() {
  $('#run-model').value = state.run.model;
  $('#model-list').replaceChildren(...state.copilot.models.map((m) => h('option', { value: m })));
  fillSelect($('#run-effort'), state.copilot.efforts, 'Effort (default)', state.run.reasoningEffort);
  fillSelect($('#run-mode'), state.copilot.modes, 'Mode (default)', state.run.mode);
  renderMcp();
}

export async function initRunOptions() {
  $('#run-model').addEventListener('change', (e) => {
    state.run.model = e.target.value.trim();
    saveRun();
  });
  $('#run-effort').addEventListener('change', (e) => {
    state.run.reasoningEffort = e.target.value;
    saveRun();
  });
  $('#run-mode').addEventListener('change', (e) => {
    state.run.mode = e.target.value;
    saveRun();
  });
  render();
  try {
    state.copilot = await get('/api/copilot/options');
  } catch (e) {
    console.error('copilot options', e);
  }
  render();
}

// Run controls by the option name /api/providers reports for each CLI.
const CONTROLS = { agent: ['#chat-agent', 'label[for="chat-agent"]'], model: ['#run-model'], effort: ['#run-effort'], mode: ['#run-mode'], mcp: ['#run-mcp'] };

// providerOptions returns the run options a provider honours; all while unknown.
export function providerOptions(name) {
  const p = state.providers.find((x) => x.name === (name || 'copilot'));
  return p ? p.options : Object.keys(CONTROLS);
}

// applyRunCaps hides the run controls the session's CLI ignores.
export function applyRunCaps(provider) {
  const opts = providerOptions(provider);
  for (const [opt, sels] of Object.entries(CONTROLS)) {
    for (const sel of sels) document.querySelector(sel).hidden = !opts.includes(opt);
  }
}

export const currentRunOptions = () => runOptionsBody(state.run, state.copilot.mcpServers.map((s) => s.name));

function pick(key, value, allowed, label) {
  if (value && allowed.length && !allowed.includes(value)) return toast(`Unknown ${label} "${value}" (${allowed.join(', ')})`, 'error');
  state.run[key] = value === 'default' ? '' : value || '';
  saveRun();
  render();
  toast(`${label}: ${state.run[key] || 'default'}`);
}

// Runs a slash command locally; returns true when the text was a command (and must not be sent).
export function handleSlash(text) {
  const parsed = parseSlashCommand(text);
  if (!parsed) return false;
  const [first, second] = parsed.args;
  switch (parsed.cmd) {
    case 'model': {
      const { models } = state.copilot;
      if (!first) toast(`Model: ${state.run.model || 'default'}. Known: ${models.join(', ') || 'none'}`);
      else pick('model', first, [], 'model');
      break;
    }
    case 'effort': pick('reasoningEffort', first, state.copilot.efforts.concat('default'), 'effort'); break;
    case 'mode': pick('mode', first, state.copilot.modes.concat('default'), 'mode'); break;
    case 'mcp': {
      const names = state.copilot.mcpServers.map((s) => s.name);
      if ((first === 'enable' || first === 'disable') && names.includes(second)) {
        setMcp(second, first === 'enable');
      } else if (first) {
        toast('Usage: /mcp enable|disable <server>', 'error');
      } else {
        $('#run-mcp').open = true;
      }
      break;
    }
    default: toast(HELP);
  }
  return true;
}
