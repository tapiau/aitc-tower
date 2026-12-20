import { backoffDelay } from './logic.js';
import { logEvent } from './eventlog.js';

const POLL_MS = 30000;
const POLL_AFTER_FAILURES = 3;

// handlers: onLogEvent(type, data), onReady, onSnapshotEnd, onSessionStatus(type, data), onSessionLifecycle(type, data), onActivity, onPoll
export function startEvents(handlers) {
  let es = null;
  let failures = 0;
  let pollTimer = null;
  let inSnapshot = false;

  const startPolling = () => {
    if (!pollTimer) pollTimer = setInterval(() => handlers.onPoll(), POLL_MS);
  };
  const stopPolling = () => {
    clearInterval(pollTimer);
    pollTimer = null;
  };

  const parse = (e) => {
    try {
      return JSON.parse(e.data);
    } catch {
      return {};
    }
  };

  function connect() {
    es = new EventSource('/api/events');
    es.addEventListener('ready', () => {
      failures = 0;
      inSnapshot = true;
      logEvent('connection', 'connected to event stream');
      stopPolling();
      handlers.onReady();
    });
    es.addEventListener('state.snapshot.end', () => {
      inSnapshot = false;
      handlers.onSnapshotEnd?.();
    });
    for (const type of ['session.active', 'session.inactive']) {
      es.addEventListener(type, (e) => {
        const data = parse(e);
        if (!inSnapshot) handlers.onLogEvent?.(type, data);
        handlers.onSessionStatus(type, data, inSnapshot);
      });
    }
    for (const type of ['session.created', 'session.ended']) {
      es.addEventListener(type, (e) => {
        const data = parse(e);
        if (!inSnapshot) handlers.onLogEvent?.(type, data);
        handlers.onSessionLifecycle(type, data, inSnapshot);
      });
    }
    es.addEventListener('db.activity', () => {
      logEvent('db.activity', 'session store updated');
      handlers.onActivity();
    });
    es.onerror = () => {
      es.close();
      failures++;
      logEvent('error', `event stream lost (retry ${failures})`);
      if (failures >= POLL_AFTER_FAILURES) startPolling();
      setTimeout(connect, backoffDelay(failures) * 1000);
    };
  }

  if (typeof EventSource === 'undefined') startPolling();
  else connect();
}
