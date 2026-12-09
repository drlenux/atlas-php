# Proposal

## Why

`atlas_grep` и `.atlas/atlas-grep.py` ищут строки, а граф отвечает на «кто вызывает» и «где пишется». Найти произвольную синтаксическую форму PHP (`$m->save(false)` с переносами строк, `try` без `catch (\Throwable …)`) сейчас нечем. Владелец выбрал ast-grep как локальный бинарник рядом с `atlas-grep.py`, а не зависимость сервиса.

## What Changes

- Рядом с `.atlas/atlas-grep.py` лежит `.atlas/grep.local`: symlink на системный `grep` или на `ast-grep`.
- Обычные вызовы `atlas-grep.py` не меняются. Резервный grep берётся из `.atlas/grep.local`, если он не ast-grep; иначе системный `grep`.
- Новые опции `atlas-grep.py`: `--ast PATTERN` (шаблон ast-grep для PHP) и `--rule FILE` (YAML-правило ast-grep). Файлы выбираются по `.atlas/setup.yaml` так же, как для текстового поиска, вывод в раскладке grep.
- `examples/install-agent-hints.sh --search=grep|ast-grep` создаёт ссылку.
- `docs/install-llm.md`: вопрос «grep или установить ast-grep».

## Capabilities

### New Capabilities

- `agent-hints`: структурный поиск через `atlas-grep.py` и выбор бэкенда `grep.local`.

## Impact

- `examples/atlas-grep.py`, `examples/install-agent-hints.sh`, `examples/README.md`, `examples/skills/atlas-navigation/`, `docs/install-llm.md`.
- Сервис, MCP, Docker-образ и Cargo-зависимости не меняются. ast-grep нужен только на машине агента и только при выборе `ast-grep`.
