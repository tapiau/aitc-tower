export class ApiError extends Error {
  constructor(status, payload) {
    super((payload && payload.error) || `HTTP ${status}`);
    this.status = status;
    this.payload = payload;
  }
}

// The send stream broke after the server accepted the prompt, so the CLI may still be running.
export class ConnectionLostError extends Error {
  constructor() {
    super('Lost connection to AiTC Tower. The CLI may still be running; the session updates when it finishes.');
  }
}

export const enc = encodeURIComponent;

export async function api(method, path, body, opts = {}) {
  const res = await fetch(path, {
    method,
    headers: body !== undefined ? { 'Content-Type': 'application/json' } : undefined,
    body: body !== undefined ? JSON.stringify(body) : undefined,
    signal: opts.signal,
    keepalive: opts.keepalive,
  });
  const text = res.status === 204 ? '' : await res.text();
  let data = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  if (!res.ok) throw new ApiError(res.status, data);
  return data;
}

export const get = (path, opts) => api('GET', path, undefined, opts);

// POSTs a prompt and relays each SSE `data:` frame (parsed JSON) to onEvent.
export async function streamSend(body, onEvent, signal) {
  const res = await fetch('/api/sessions/send', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal,
  });
  if (!res.ok) {
    let payload = null;
    try {
      payload = await res.json();
    } catch {
      payload = null;
    }
    throw new ApiError(res.status, payload);
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buf = '';
  let exitCode;
  let stderr = '';
  let sessionError = '';
  const flush = (frame) => {
    const data = frame.split('\n').filter((l) => l.startsWith('data:')).map((l) => l.slice(5).trimStart()).join('\n');
    if (!data) return;
    let event;
    try {
      event = JSON.parse(data);
    } catch {
      return;
    }
    if (!event?.type) return;
    // The server also wraps stderr warnings in error frames.
    if (event.type === 'error') stderr = (stderr + (event.data?.message || event.message || '')).slice(-2000);
    if (event.type === 'session.error') sessionError = event.data?.message || 'Session failed';
    if (event.type === 'process.exit') exitCode = event.data.code;
    onEvent(event);
  };
  for (;;) {
    let chunk;
    try {
      chunk = await reader.read();
    } catch (e) {
      if (signal?.aborted) throw e;
      throw new ConnectionLostError();
    }
    const { value, done } = chunk;
    if (done) break;
    buf += decoder.decode(value, { stream: true }).replace(/\r\n/g, '\n');
    let i;
    while ((i = buf.indexOf('\n\n')) >= 0) {
      flush(buf.slice(0, i));
      buf = buf.slice(i + 2);
    }
  }
  if (buf.trim()) flush(buf);
  if (sessionError) throw new Error(sessionError);
  if (exitCode === undefined) throw new ConnectionLostError();
  if (exitCode !== 0) throw new Error(stderr.trim() || `CLI exited with code ${exitCode}`);
}
