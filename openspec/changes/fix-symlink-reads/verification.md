# Verification

2026-12-25, macOS. Образ не собирался и не публиковался. PostgreSQL не затронут, тесты на нём не запускались.

## Прежний код

- `atlas_read` вернул `LINK_MARKER outside` по ссылке `app/file.php` на файл вне проекта: красный тест.
- `atlas_grep` с `path_prefix` `app/out/secret.php` нашёл строку вне проекта, с `app/closed/keys.php` — строку из `exclude`. Проверено отдельным запуском прежнего `src/service.rs` в копии: красный тест останавливался раньше, на чтении.

## После исправления

- `symbolic_links_do_not_widen_the_readable_scope` проходит; `cargo test --locked` — 529 тестов.
- rustfmt, Clippy и строгая проверка OpenSpec проходят.
