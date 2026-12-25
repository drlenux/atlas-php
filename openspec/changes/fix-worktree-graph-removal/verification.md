# Verification

2026-12-25, macOS, одноразовая база `pgvector/pgvector:0.8.7-pg17-bookworm`. Образ не собирался и не публиковался.

## Прежний код

- `a_graph_that_could_not_be_removed_is_silent_until_it_is`: прежний граф ответил после сброса.
- `a_lower_limit_removes_stored_graphs_at_the_start`, `a_zero_limit_turns_off_stored_graphs_too`: остались все три графа.

## После исправления

- `cargo test --locked` — 534 теста; rustfmt, Clippy и строгая проверка OpenSpec проходят.
- Запущенный сервер, три worktree. Удаление схем запрещено триггером базы, выполнен сброс: запрос к worktree возвращает ошибку с причиной; после снятия запрета графы созданы заново и отвечают.
- Перезапуск с `max_graphs: 1` — осталась одна схема, с `max_graphs: 0` — ни одной, запрос возвращает ошибку.
