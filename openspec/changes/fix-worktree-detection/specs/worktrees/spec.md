# worktrees Specification Delta

## ADDED Requirements

### Requirement: WORKTREE-08 Перемещённый worktree

Путь внутри связанного worktree, который не зарегистрирован в Git на этом месте, SHALL возвращать ошибку с перечнем доступных worktree и способом восстановить запись. Ответ по основной папке или по другому worktree SHALL NOT выдаваться.

#### Scenario: Папка перемещена без Git

- **WHEN** worktree внутри проекта перемещён командой `mv`, а агент передаёт путь внутри новой папки
- **THEN** инструмент возвращает ошибку, в которой названы путь и `git worktree repair`

#### Scenario: Запись восстановлена

- **WHEN** после перемещения выполнен `git worktree repair`
- **THEN** тот же путь выбирает этот worktree

### Requirement: WORKTREE-09 Подмодуль в папке worktrees

Подмодуль SHALL считаться частью проекта независимо от имени своей папки. Индексация, поиск, `atlas-grep` и хук worktree SHALL NOT принимать его за связанный worktree.

#### Scenario: Подмодуль worktrees/billing

- **WHEN** подмодуль расположен в `worktrees/billing`
- **THEN** его файлы индексируются и находятся поиском
- **AND** вызов из его папки относится к основной папке проекта
