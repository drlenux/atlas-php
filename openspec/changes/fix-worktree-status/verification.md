# Verification

2026-12-25, macOS, одноразовые базы `pgvector/pgvector:0.8.7-pg17-bookworm`. Образ не собирался и не публиковался.

## Прежний код

- `a_request_stays_queued_while_a_worktree_graph_is_being_built`: запрос пропал из статуса до начала сборки. Для проверки прежний порядок сначала без изменений вынесен в `main_build_turn`.
- `a_request_made_while_an_update_waits_turns_it_into_a_full_rebuild`: ждущее обновление не стало полной сборкой.
- `a_request_after_a_pause_waits_instead_of_repeating_an_old_error`: вернулась ошибка, полученная до паузы.
- `compose_distribution.py`: версия отличалась в пяти файлах.

## После исправления

- `cargo test --locked` — 537 тестов; rustfmt, Clippy и строгая проверка OpenSpec проходят.
- Тесты с PostgreSQL: `recovery_postgres` — 4, `worktree_postgres` — 2. `core_postgres` не запускался: хранилище не менялось.
- `compose_distribution.py` — 9 тестов.
- Запущенный сервер, worktree с 2500 новыми файлами: переиндексация, запрошенная во время его сборки, оставалась в очереди не меньше 30 секунд и началась сразу после неё.
- Образ `0.7.0` есть в Docker Hub, только для `linux/arm64`, как и `0.3.6`.

## Не проверено

- WORKTREE-14 на запущенном сервере: пауза длится 10 минут. Проверено тестом с короткой паузой.
