# Proposal: indexing WebSocket + UI

## Why

Веб-панель опрашивает `GET /api/indexing` по HTTP раз в `poll_ms`. На длинных стадиях (`php_flow`, `yii2_*`) это даёт задержку, лишнюю нагрузку и устаревший UI. После параллельного Yii2 и checkpoint стадии в модели не подписаны, нет индикатора живого потока и списка отложенных файлов.

## What Changes

- `GET /api/indexing/ws` (reviewer): push снимков прогресса по WebSocket; auth Bearer или `?token=`.
- `IndexingProgress` будит подписчиков через `Notify`; WS шлёт сразу и при каждом изменении + тик elapsed.
- Веб: WebSocket-клиент с reconnect; HTTP-poll остаётся fallback.
- UX карточки индексации: live-статус, pipeline этапов, подписи yii2/checkpoint, pending paths, единицы classes/methods/edges.
- `GET /api/indexing` сохраняется для совместимости и fallback.

## Capabilities

### Modified

- `atlas-runtime`: live indexing status over WebSocket and updated review UI.

## Impact

- `src/progress.rs`, `src/http.rs`, `Cargo.toml` (axum `ws`), `web/*`, `tests/http.rs`, Node tests.
