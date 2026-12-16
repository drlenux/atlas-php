# Verification

2026-12-16, macOS, образ `0.5.3-local` собран локально и не публиковался.

## TDD

- Красный: `sign_after_an_operator_belongs_to_the_operand` и `nested_else_does_not_end_the_colon_branch` — `missing expression after operator`. `colon_chain_keeps_its_own_branches` проходил и до изменения (охранный).
- Зелёный: `tests/php_operators.rs` 3/3; `cargo test --locked` — 461 passed, 0 failed, 12 ignored (включая PostgreSQL, не запускались); `fmt` и `clippy` без замечаний.

## slotor (5745 файлов, исходники между прогонами не менялись)

| | `0.5.2-local` | `0.5.3-local` |
| --- | --- | --- |
| Файлы с прерванным разбором | 3 | 0 |
| Вершины / рёбра | 631 842 / 1 124 720 | 632 255 / 1 125 447 |

- Добавлено 479 вершин: 464 в трёх ранее прерванных файлах, 15 — ветки с исправленными условиями.
- Удалено 66: 15 веток с прежними неверными условиями и 51 повторная occurrence (номер `:2` и выше). Ветка `else` обходилась дважды. Для `partner/views/shared/_alert.php` сверено с исходником: пять вызовов, каждый в графе один раз.
