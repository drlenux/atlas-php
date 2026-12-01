// Live indexing feed: WebSocket first, HTTP poll as fallback.

export function createIndexingPoller({ request, update, schedule = setTimeout, cancel = clearTimeout }) {
  let generation = 0;
  let next;
  let active;
  function stop() {
    generation++;
    cancel(next);
    active?.abort();
    active = null;
  }
  async function poll(current) {
    const controller = new AbortController();
    active = controller;
    const timeout = schedule(() => controller.abort(), 10000);
    let interval = 1000;
    let retry = true;
    try {
      const data = await request(controller.signal);
      if (current !== generation) return;
      interval = Math.max(250, Number(data.poll_interval_ms) || 1000);
      update(data, null, { transport: 'http' });
    } catch (error) {
      if (current !== generation) return;
      retry = error.status !== 401;
      update(null, error, { transport: 'http' });
    } finally {
      cancel(timeout);
      if (active === controller) active = null;
      if (current === generation && retry) next = schedule(() => poll(current), interval);
    }
  }
  return { stop, start() { stop(); return poll(generation); } };
}

/** Prefer WebSocket push; fall back to HTTP poll until the socket recovers. */
export function createIndexingFeed({
  socketUrl,
  request,
  update,
  WebSocketImpl = globalThis.WebSocket,
  schedule = setTimeout,
  cancel = clearTimeout,
}) {
  let generation = 0;
  let socket;
  let poller;
  let reconnect;
  let delay = 500;

  function stop() {
    generation++;
    cancel(reconnect);
    reconnect = null;
    if (socket) {
      socket.onopen = socket.onmessage = socket.onerror = socket.onclose = null;
      try { socket.close(); } catch {}
      socket = null;
    }
    poller?.stop();
    poller = null;
  }

  function startPoll(current) {
    if (poller || current !== generation) return;
    poller = createIndexingPoller({ request, update, schedule, cancel });
    poller.start();
  }

  function stopPoll() {
    poller?.stop();
    poller = null;
  }

  function open(current) {
    if (current !== generation || typeof WebSocketImpl !== 'function') {
      startPoll(current);
      return;
    }
    let opened = false;
    let ws;
    try {
      ws = new WebSocketImpl(socketUrl());
    } catch {
      startPoll(current);
      return;
    }
    socket = ws;
    ws.onopen = () => {
      if (current !== generation) return;
      opened = true;
      delay = 500;
      stopPoll();
      update(null, null, { transport: 'ws', live: true });
    };
    ws.onmessage = (event) => {
      if (current !== generation) return;
      try {
        const data = JSON.parse(event.data);
        update(data, null, { transport: 'ws', live: true });
      } catch (error) {
        update(null, error, { transport: 'ws', live: false });
      }
    };
    ws.onerror = () => {
      // onclose handles retry; surface offline only if we never opened.
      if (!opened && current === generation) {
        update(null, new Error('websocket error'), { transport: 'ws', live: false });
      }
    };
    ws.onclose = (event) => {
      if (current !== generation) return;
      socket = null;
      const unauthorized = event.code === 1008 || event.code === 4401;
      if (unauthorized) {
        update(null, Object.assign(new Error('Токен не принят. Используйте токен разработчика для веб-интерфейса.'), { status: 401 }), { transport: 'ws', live: false });
        return;
      }
      update(null, new Error('websocket closed'), { transport: 'ws', live: false });
      startPoll(current);
      const wait = delay;
      delay = Math.min(8000, delay * 2);
      reconnect = schedule(() => {
        if (current !== generation) return;
        stopPoll();
        open(current);
      }, wait);
    };
  }

  return {
    stop,
    start() {
      stop();
      const current = generation;
      open(current);
    },
  };
}
