import test from 'node:test';
import assert from 'node:assert/strict';
import { renderMarkdown } from '../public/js/markdown.js';
import { highlight } from '../public/js/highlight.js';
import {
  composeNewSessionPrompt,
  withFailures, pathWithin, sessionInProject, syncSeen, isUnread, projectIndicators, latestByUpdatedAt, filterSessions,
  sortSessions, reorderPaths, mentionContext, applyMention, backoffDelay, formatTimer, stripSystemTags, createDrafts, parseSlashCommand, runOptionsBody, matchPrompts,
} from '../public/js/logic.js';

test('markdown escapes raw HTML', () => {
  const html = renderMarkdown('<script>alert(1)</script> <img src=x onerror=alert(1)>');
  assert.ok(!html.includes('<script'));
  assert.ok(!html.includes('<img'));
  assert.ok(html.includes('&lt;script&gt;'));
});

test('markdown links allow only http(s)/mailto', () => {
  assert.ok(renderMarkdown('[a](javascript:alert(1))').indexOf('href') < 0);
  assert.ok(renderMarkdown('[a](data:text/html,x)').indexOf('href') < 0);
  assert.match(renderMarkdown('[a](https://example.com/x)'), /<a href="https:\/\/example.com\/x"/);
  assert.match(renderMarkdown('[m](mailto:a@b.c)'), /href="mailto:a@b.c"/);
  const inj = renderMarkdown('[a](https://x"onmouseover="y)');
  assert.ok(!/onmouseover="/.test(inj));
});

test('markdown images: local paths only through imageUrl, once per reply', () => {
  const imageUrl = (p) => `/img?path=${encodeURIComponent(p)}`;
  assert.ok(!renderMarkdown('![c](out/c.png) `out/c.png`').includes('<img'));
  const html = renderMarkdown('Saved `out/c.png`, see ![chart](out/c.png) and `notes.txt`', { imageUrl });
  assert.equal(html.match(/<img /g).length, 1);
  assert.match(html, /<img src="\/img\?path=out%2Fc.png" alt="out\/c.png"/);
  assert.match(renderMarkdown('![a](https://x/y.svg)'), /<img src="https:\/\/x\/y.svg"/);
  assert.ok(!renderMarkdown('![a](javascript:alert(1).png)', { imageUrl }).includes('<img'));
  assert.ok(!/<img[^>]*"[^>]*onerror/.test(renderMarkdown('`a"onerror=x.png`', { imageUrl })));
});

test('markdown blocks', () => {
  const md = '# T\n\n- a\n- b\n  - c\n\n1. x\n2. y\n\n> q\n\n---\n\n| h1 | h2 |\n|---|:-:|\n| 1 | 2 |\n\n**b** *i* `<c>` ~~d~~';
  const html = renderMarkdown(md);
  for (const frag of ['<h1>T</h1>', '<ul><li>a</li><li>b\n<ul><li>c</li></ul></li></ul>', '<ol><li>x</li><li>y</li></ol>',
    '<blockquote><p>q</p></blockquote>', '<hr>', '<th>h1</th>', 'text-align:center', '<strong>b</strong>', '<em>i</em>',
    '<code>&lt;c&gt;</code>', '<del>d</del>']) assert.ok(html.includes(frag), frag + '\n' + html);
});

test('markdown code fences highlight and escape', () => {
  const html = renderMarkdown('```js\nconst a = "<b>"; // hi\n```');
  assert.ok(html.includes('<span class="tok-keyword">const</span>'));
  assert.ok(html.includes('&lt;b&gt;'));
  assert.ok(!html.includes('<b>'));
  assert.ok(renderMarkdown('```go\nfunc main() {').includes('<pre>'));
});

test('highlight skips huge blocks and unknown languages', () => {
  assert.equal(highlight('<a>', 'nope'), '&lt;a&gt;');
  assert.ok(!highlight('const x = 1;'.repeat(10000), 'js').includes('<span'));
  assert.ok(highlight('+ add\n- del', 'diff').includes('tok-ins'));
});

test('project membership is segment based', () => {
  assert.ok(pathWithin('/a/foo', '/a/foo'));
  assert.ok(pathWithin('/a/foo/x', '/a/foo'));
  assert.ok(!pathWithin('/a/foo-bar', '/a/foo'));
  assert.ok(pathWithin('C:\\Dev\\Foo\\x', 'c:/dev/foo'));
  assert.ok(sessionInProject({ cwd: '/wt/x', project_key: '/a/foo' }, { main_repo_path: '/a/foo', project_key: '/a/foo' }));
  assert.ok(!sessionInProject({ cwd: '/a/foo-bar' }, { main_repo_path: '/a/foo' }));
});

test('provider sessions (no project_key) join projects by cwd', () => {
  const project = { main_repo_path: '/a/foo', project_key: '/a/foo' };
  assert.ok(sessionInProject({ provider: 'claude', cwd: '/a/foo', project_key: undefined }, project));
  assert.ok(sessionInProject({ provider: 'codex', cwd: '/a/foo/sub' }, project));
  assert.ok(!sessionInProject({ provider: 'claude', cwd: '' }, project));
});

test('unread computation', () => {
  const sessions = [{ id: 'a', turn_count: 3 }, { id: 'b', turn_count: 5 }];
  let { seen } = syncSeen(sessions, { b: 2 }, 'a');
  assert.deepEqual(seen, { a: 3, b: 2 });
  assert.ok(!isUnread(sessions[0], seen));
  assert.ok(isUnread(sessions[1], seen));
  assert.ok(!isUnread({ id: 'zz', turn_count: 9 }, seen));
  ({ seen } = syncSeen([{ id: 'b', turn_count: 5 }], seen, 'b'));
  assert.equal(seen.b, 5);
});

test('project indicators', () => {
  const p = { main_repo_path: '/a/foo' };
  const ss = [{ id: 'a', cwd: '/a/foo', status: 'inactive', turn_count: 4 }, { id: 'b', cwd: '/other', status: 'active' }];
  assert.deepEqual(projectIndicators(p, ss, { a: 1 }, new Map()), { working: false, unread: 1 });
  assert.equal(projectIndicators(p, ss, {}, new Map([['a', '/a/foo']])).working, true);
  assert.equal(projectIndicators(p, ss, {}, new Map([['new-1', '/a/foo/sub']])).working, true);
});

test('filter, sort, latest', () => {
  const ss = [
    { id: '1', name: 'Alpha', cwd: '/a/foo', status: 'active', updated_at: '2026-01-02', created_at: '2026-01-01', turn_count: 1 },
    { id: '2', name: 'Beta', cwd: '/a/bar', status: 'inactive', updated_at: '2026-01-03', created_at: '2025-01-01', turn_count: 9, has_refs: true },
  ];
  const projects = [{ main_repo_path: '/a/foo' }];
  assert.equal(filterSessions(ss, { project: '/a/foo' }, { projects }).length, 1);
  assert.equal(filterSessions(ss, { query: 'bet' }).length, 1);
  assert.equal(filterSessions(ss, { hasRefs: true })[0].id, '2');
  assert.equal(filterSessions(ss, { status: 'active' })[0].id, '1');
  assert.equal(filterSessions(ss, { query: 'zzz' }, { contentIds: new Set(['2']) })[0].id, '2');
  assert.equal(sortSessions(ss, 'turns')[0].id, '2');
  assert.equal(sortSessions(ss, 'stalled')[0].id, '1');
  assert.equal(latestByUpdatedAt(ss).id, '2');
});

test('reorder paths', () => {
  assert.deepEqual(reorderPaths(['a', 'b', 'c'], 'a', 'c', true), ['b', 'c', 'a']);
  assert.deepEqual(reorderPaths(['a', 'b', 'c'], 'c', 'a', false), ['c', 'a', 'b']);
});

test('mention context and insertion', () => {
  assert.equal(mentionContext('hi a@b', 6), null);
  const t = 'look at @src/ma now';
  const ctx = mentionContext(t, 15);
  assert.deepEqual(ctx, { start: 8, end: 15, query: 'src/ma' });
  assert.deepEqual(applyMention(t, ctx, 'src/main.go'), { text: 'look at @src/main.go now', caret: 21 });
  assert.equal(mentionContext('@', 1).query, '');
});

test('backoff, timer, system tags', () => {
  assert.deepEqual([1, 2, 3, 4, 5, 6, 7].map(backoffDelay), [1, 2, 4, 8, 16, 30, 30]);
  assert.equal(formatTimer(65), '1:05');
  assert.equal(stripSystemTags('hi <current_datetime>x</current_datetime>'), 'hi');
});

test('drafts: swap, debounce, flush', () => {
  const calls = [];
  const timers = [];
  const d = createDrafts({
    save: (id, t) => calls.push(['put', id, t]),
    saveKeepalive: (id, t) => calls.push(['keepalive', id, t]),
    setTimer: (fn) => timers.push(fn) - 1,
    clearTimer: (h) => { if (h !== undefined) timers[h] = () => {}; },
  });
  d.load({ b: 'saved b' });
  assert.equal(d.swap('a', ''), '');
  assert.equal(d.swap('a', 'typing'), null);
  d.set('a', 'typing');
  assert.equal(d.swap('b', 'typing'), 'saved b');
  assert.equal(d.get('a'), 'typing');
  timers.forEach((f) => f());
  assert.deepEqual(calls, [['put', 'a', 'typing']]);
  d.set('b', 'more');
  d.flushAll();
  assert.deepEqual(calls.at(-1), ['keepalive', 'b', 'more']);
  d.clear('b');
  assert.deepEqual(calls.at(-1), ['put', 'b', '']);
  assert.equal(d.get('b'), '');
});

test('event log keeps only the newest entries and notifies', async () => {
  const { createLog } = await import('../public/js/eventlog.js');
  const log = createLog(2);
  let calls = 0;
  log.onChange(() => calls++);
  log.add('a', '1');
  log.add('b', '2');
  log.add('c', '3');
  assert.deepEqual(log.entries.map((e) => e.text), ['2', '3']);
  log.clear();
  assert.equal(log.entries.length, 0);
  assert.equal(calls, 4);
});

test('recordVisit moves a revisited session to the front without duplicates', async () => {
  const { recordVisit } = await import('../public/js/logic.js');
  let l = recordVisit([], 'a', 1, 1);
  l = recordVisit(l, 'b', 2, 2);
  l = recordVisit(l, 'a', 3, 3);
  assert.deepEqual(l.map((v) => v.id), ['a', 'b']);
  assert.equal(l[0].turns, 3);
  assert.equal(recordVisit(l, 'c', 0, 4, 2).length, 2);
});

test('slash commands are parsed, ordinary prompts are not', () => {
  assert.deepEqual(parseSlashCommand('/model gpt-5'), { cmd: 'model', args: ['gpt-5'] });
  assert.deepEqual(parseSlashCommand(' /mcp disable datadog '), { cmd: 'mcp', args: ['disable', 'datadog'] });
  assert.deepEqual(parseSlashCommand('/mcp'), { cmd: 'mcp', args: [] });
  assert.equal(parseSlashCommand('/models x'), null);
  assert.equal(parseSlashCommand('/home/me/file.go fix it'), null);
  assert.equal(parseSlashCommand('please /model x'), null);
});

test('runOptionsBody omits defaults and drops unknown MCP servers', () => {
  assert.deepEqual(runOptionsBody({ model: '', reasoningEffort: '', mode: '', disabledMcpServers: [] }), {});
  assert.deepEqual(
    runOptionsBody({ model: 'm', reasoningEffort: 'high', mode: 'plan', disabledMcpServers: ['a', 'gone'] }, ['a', 'b']),
    { model: 'm', reasoningEffort: 'high', mode: 'plan', disabledMcpServers: ['a'] },
  );
});

test('failed sends stay between the surrounding turns after refresh', () => {
  const turns = [{ timestamp: '2026-01-01' }, { timestamp: '2026-01-03' }];
  const failure = { timestamp: '2026-01-02', prompt: 'hi', message: 'invalid effort' };
  assert.deepEqual(withFailures(turns, [failure]), [turns[0], { ...failure, kind: 'failure' }, turns[1]]);
  assert.equal(withFailures([], [failure])[0].message, failure.message);
});

test('matchPrompts strips tags, dedupes, filters case-insensitively, keeps order', () => {
  const list = ['<current_datetime>x</current_datetime>Build it', 'build it', 'Build it', 'deploy', '<current_datetime>x</current_datetime>'];
  assert.deepEqual(matchPrompts(list, ' BUILD '), ['Build it', 'build it']);
  assert.deepEqual(matchPrompts(list, ''), ['Build it', 'build it', 'deploy']);
});

test('composeNewSessionPrompt: add appends, override replaces, empty falls back', () => {
  const r = { new_session: { prompt: 'Hi', claude: { mode: 'add', prompt: 'Be brief' }, codex: { mode: 'override', prompt: 'Only this' }, copilot: { mode: 'override', prompt: ' ' } } };
  assert.equal(composeNewSessionPrompt(r, 'claude'), 'Hi\n\nBe brief');
  assert.equal(composeNewSessionPrompt(r, 'codex'), 'Only this');
  assert.equal(composeNewSessionPrompt(r, 'copilot'), 'Hi');
  assert.equal(composeNewSessionPrompt(null, 'copilot'), 'Hello, starting a new session.');
});

test('clockTime shows the date only for other days; duration formats elapsed time', async () => {
  const { clockTime, duration } = await import('../public/js/util.js');
  const now = new Date(2026, 11, 21, 23, 0, 0);
  assert.equal(clockTime(new Date(2026, 11, 21, 9, 5, 7).toISOString(), now), '09:05:07');
  assert.equal(clockTime(new Date(2026, 11, 20, 22, 57, 44).toISOString(), now), '2026-12-20 22:57:44');
  assert.equal(clockTime(''), '');
  const at = (s) => new Date(Date.UTC(2026, 0, 1) + s * 1000).toISOString();
  assert.equal(duration(at(0), at(45)), '45s');
  assert.equal(duration(at(0), at(192)), '3m 12s');
  assert.equal(duration(at(0), at(3900)), '1h 05m');
  assert.equal(duration('', at(5)), '');
  assert.equal(duration(at(5), at(0)), '');
});
