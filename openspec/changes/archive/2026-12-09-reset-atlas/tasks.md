# Tasks

- [x] 1 Сверить архитектуру reset: HTTP → Service Layer → Repository, одна транзакция.
- [x] 2 Проверить подтверждение и роли в `reviewer_reset_requires_confirmation_and_queues_a_reindex`.
- [x] 3 Проверить очистку таблиц на одноразовой PostgreSQL через `postgres_reset_clears_every_atlas_table`.
- [x] 4 Проверить reset/reindex через изолированный runtime и выполнить валидацию.

2026-12-09: Linux runtime 8098 на одноразовой БД: agent reset → 401, запрос без confirm → 400; подтверждение в браузере запустило новый полный прогон run_id=2, завершение за 10 ms. PostgreSQL reset-проверка прошла отдельно.
