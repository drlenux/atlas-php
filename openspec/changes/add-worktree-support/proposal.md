# Proposal

## Why

Агенты работают в linked worktree: в slotor это `.claude/worktrees/<ветка>`, отличие от основной ветки — 57–115 PHP-файлов. Atlas обслуживает одну папку, поэтому:

- MCP отвечает агенту из worktree по графу и файлам основной ветки и никак этого не показывает;
- `atlas-grep.py --nodes` в worktree не работает, а обычный поиск уходит в системный grep без области из `setup.yaml`;
- Markdown из `.claude/worktrees/` попадает в индекс документов основной ветки копиями; при `index.watch: ["."]` то же случается с PHP из worktree, который лежит в обычной папке проекта (`.worktrees/`).

Владелец 2026-12-16 запросил поддержку worktree с учётом slotor и других способов использования. WORKTREE-01 — требование владельца, остальные — инженерные решения этого изменения.

## What Changes

1. Инструменты MCP принимают `worktree`; вместо него можно передать HTTP-заголовок `X-Atlas-Worktree`.
2. У каждого используемого worktree свой граф: копия графа основной ветки, достроенная по отличающимся файлам. Он создаётся при первом обращении и удаляется вместе с worktree.
3. Поддержаны worktree внутри проекта и снаружи (`git worktree add ../x`, Orca, Cursor), с относительными и абсолютными путями Git.
4. `atlas-grep.py`, запущенный в worktree, ищет в нём и берёт узлы его графа.
5. Основной индекс и индекс документов не заходят во вложенные worktree.

## Capabilities

### New Capabilities

- `worktrees`: WORKTREE-01 … WORKTREE-07.

### Modified Capabilities

- `project-indexing`: INDEX-12, вложенные worktree вне основного индекса.

## Impact

- Новые модули `src/worktree.rs`, `src/worktree_graphs.rs`; изменения в `postgres.rs`, `http.rs`, `project.rs`, `docs.rs`, `main.rs`, `setup.rs`.
- PostgreSQL: отдельная схема на worktree, около 2,2 ГБ для slotor. Таблицы основной ветки не меняются.
- Compose: переменная `ATLAS_HOST_PROJECT_ROOT` передаётся в контейнер; для внешних worktree нужен ещё один read-only mount.
- Не входит: исправления знаний (`atlas_correct`) в worktree, выбор worktree в веб-интерфейсе, режим stdio.
