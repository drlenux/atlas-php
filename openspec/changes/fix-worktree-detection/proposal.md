# Proposal

## Why

Atlas ошибается, когда определяет, чему принадлежит папка:

- worktree внутри проекта перемещён командой `mv`: запись Git указывает на старое место, путь новой папки не совпадает ни с одним worktree, и агент получает ответ основной папки без предупреждения. Это нарушает WORKTREE-02;
- Git-каталог подмодуля `worktrees/billing` — `.git/modules/worktrees/billing`. По имени родительской папки он принимается за запись worktree, поэтому подмодуль выпадает из индекса, поиска по Markdown и `atlas-grep`.

## What Changes

1. Путь внутри связанного worktree, которого Git не знает на этом месте, возвращает ошибку с подсказкой `git worktree repair`.
2. Запись worktree отличается от Git-каталога подмодуля по файлу `commondir`.

## Capabilities

### Modified Capabilities

- `worktrees`: добавлены WORKTREE-08 и WORKTREE-09.

## Impact

- `src/worktree.rs`, `examples/atlas-grep.py`, `examples/hooks/atlas-worktree.py`, `docs/worktrees.md`.
- Подмодули в папках `worktrees/` появятся в индексе при следующей сборке. Скрипты в проектах-потребителях нужно скопировать заново.
