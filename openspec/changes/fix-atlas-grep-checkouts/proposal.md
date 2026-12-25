# Proposal

## Why

`atlas-grep.py` выбирает одну рабочую папку на весь вызов, по первому пути:

- `atlas-grep.py -rn X app .worktrees/feature` молча пропускает worktree: вторая папка считается частью основной и отбрасывается как чужая копия кода. В обратном порядке `app` ищется без области `setup.yaml`;
- скрипт из `.atlas` самого worktree считает эту папку основной и не передаёт её в `--nodes`. Строки выводятся из worktree, а узлы — из графа основной папки.

## What Changes

1. Рабочая папка определяется отдельно для каждого пути. `--nodes` запрашивает граф каждой из них.
2. Скрипт, установленный в worktree, передаёт в `--nodes` путь этого worktree.

## Capabilities

### Modified Capabilities

- `worktrees`: добавлены WORKTREE-12 и WORKTREE-13.

## Impact

- `examples/atlas-grep.py`, `docs/worktrees.md`. Сервер не меняется.
- Скрипт в проектах-потребителях нужно скопировать заново.
