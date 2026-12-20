import test from 'node:test';
import assert from 'node:assert/strict';
import { streamSend, ConnectionLostError } from '../public/js/api.js';

test('send reports CLI failures and tolerates stderr warnings on success', async (t) => {
  const send = (...events) => {
    globalThis.fetch = async () => new Response(events.map(e => `data: ${JSON.stringify(e)}\n\n`).join(''));
    return streamSend({}, () => {});
  };
  const original = globalThis.fetch;
  t.after(() => { globalThis.fetch = original; });
  const exit = code => ({ type: 'process.exit', data: { code } });
  const error = { type: 'error', data: { message: 'Unsupported reasoning effort' } };
  await assert.rejects(send(error, exit(1)), /Unsupported reasoning effort/);
  await assert.rejects(send(exit(2)), /code 2/);
  await assert.rejects(send({ ...error, type: 'session.error' }, exit(0)), /Unsupported reasoning effort/);
  await assert.rejects(send(), ConnectionLostError);
  await send(error, exit(0));
});

test('send reports a dropped stream as a lost connection, not a CLI failure', async (t) => {
  const original = globalThis.fetch;
  t.after(() => { globalThis.fetch = original; });
  const body = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode('data: {"type":"assistant.message"}\n\n')); c.error(new TypeError('network error')); } });
  globalThis.fetch = async () => new Response(body);
  await assert.rejects(streamSend({}, () => {}), ConnectionLostError);
});
