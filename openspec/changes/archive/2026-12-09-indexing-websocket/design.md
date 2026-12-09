# Design: indexing WebSocket

## Architecture

```
indexer threads ──► IndexingProgress.change() ──► Notify
                                                    │
browser ◄── WS /api/indexing/ws ◄── push task ◄─────┘
   │                                      ▲
   └── fallback GET /api/indexing ────────┘ (poll if WS fails)
```

- Service Layer already owns `IndexingProgress` independent of DB lock.
- HTTP adapter adds WS upgrade; push loop holds only `progress` + socket.
- Auth: same reviewer token as `/api/*`. Browsers cannot set `Authorization` on WS → also accept `?token=` **only** on `/api/indexing/ws`. Token never logged.

## Push cadence

1. On connect: send current snapshot JSON text frame.
2. On `Notify`: send snapshot (coalesce bursts: max ~20 msg/s by skipping if identical serialized body).
3. Every 1s: resend if `elapsed_ms`/`eta_seconds` advanced even without structural change (so the UI clock moves).
4. Client ping/pong: rely on axum/tungstenite; client reconnects with backoff 0.5s→8s.

## Frontend

- `createIndexingSocket({ url, token, update, WebSocket, schedule })` mirrors poller API (`start`/`stop`).
- `app.js` prefers WS; on hard failure (401) stop; on network error retry WS then fall back to poller until WS recovers.
- Connection chip: «Живой поток» / «Переподключение…» / offline.
- `indexingView`: map new details (`yii2_*`, `checkpoint_restored`), units, optional `pending` summary.

## UI composition

Keep existing card layout; enhance:

- 5-step stage rail under the heading.
- Live chip next to stage.
- Collapse pending paths (max 8 shown).

No dashboard clutter; one job for the indexing section.

## Compatibility

- `GET /api/indexing` unchanged (incl. `poll_interval_ms`).
- CSP `connect-src 'self'` already allows same-origin WS.
