# worktrees Specification Delta

## ADDED Requirements

### Requirement: WORKTREE-12 Пути из разных рабочих папок

`atlas-grep.py` SHALL определять рабочую папку отдельно для каждого пути и искать в ней по области `setup.yaml`. Порядок путей SHALL NOT влиять на найденные строки. `--nodes` SHALL запрашивать граф каждой рабочей папки и показывать, к какой относятся узлы, если их несколько.

#### Scenario: Основная папка и worktree в одном вызове

- **WHEN** выполнен `atlas-grep.py -rn X app .worktrees/feature` или те же пути в обратном порядке
- **THEN** выводятся совпадения из обеих папок, а исключения `setup.yaml` действуют в каждой

#### Scenario: Граф одной папки не готов

- **WHEN** с `--nodes` запрошены две папки, а граф одной ещё готовится
- **THEN** выводятся узлы другой и сообщение об ошибке первой

### Requirement: WORKTREE-13 Скрипт внутри worktree

Если `atlas-grep.py` установлен в `.atlas` самого worktree, `--nodes` SHALL запрашивать граф этого worktree, а не основной папки.

#### Scenario: Папка .atlas хранится в Git

- **WHEN** скрипт запущен из `.atlas` worktree с `--nodes`
- **THEN** запрос к Atlas указывает папку этого worktree
