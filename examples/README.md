# Подключение Code Atlas к агенту (Claude Code / Cursor)

Проблема: агент «без указаний» берёт `grep`/`rg` по `*.php` и не вызывает Atlas, даже когда
в `CLAUDE.md` написано «mandatory». Текст не работает — нужна конфигурация. Четыре слоя,
ни один не блокирует работу по умолчанию:

| Слой | Где | Что делает |
|---|---|---|
| MCP `instructions` + описания `atlas_search/outline/grep` | сервер Atlas (`src/http.rs`) | Клиент без `CLAUDE.md` получает правило «Atlas вместо shell grep по PHP» при `initialize` и в `tools/list` |
| Soft-хук `hooks/php-search-hint.sh` | проект, `.atlas/hooks/` | На Bash/Grep по PHP добавляет подсказку агенту; режим `block` включается явно |
| Хук `hooks/atlas-worktree.py` | проект, `.atlas/hooks/` | Claude Code в git worktree: добавляет его папку в вызовы Atlas ([docs/worktrees.md](../docs/worktrees.md)) |
| Skill `skills/atlas-navigation/` | проект, `.claude/skills/` | Чеклисты: `called_by` с аргументами и `guards`, чтение тела экшена |

## Одной командой (slotor)

```bash
examples/install-agent-hints.sh /path/to/slotor                     # grep.local -> системный grep
examples/install-agent-hints.sh --search=ast-grep /path/to/slotor   # grep.local -> ast-grep
```

Скрипт копирует хук и skill, создаёт `.claude/settings.json` и `.cursor/hooks.json`
**только если их нет** (иначе печатает, что слить вручную). Код slotor не трогает.
Дальше нужен только MCP-сервер: [mcp.json.example](mcp.json.example) → `.mcp.json`
проекта (токен `ATLAS_AGENT_TOKEN` из `.env`); для Codex и Cursor — [docs/mcp-clients.md](../docs/mcp-clients.md). Новые `instructions`/описания появятся
после пересборки и перезапуска образа Atlas.

## Вручную

1. `cp examples/hooks/{php-search-hint.sh,atlas-worktree.py} <slotor>/.atlas/hooks/ && chmod +x <slotor>/.atlas/hooks/*`
2. `cp examples/atlas-grep.py <slotor>/.atlas/ && chmod +x <slotor>/.atlas/atlas-grep.py` —
   grep-совместимый CLI: локальный обход по `.atlas/setup.yaml` (быстро); MCP только для
   `--nodes` или `ATLAS_GREP_REMOTE=1`. Неподдерживаемые флаги → system grep.
   Опции Atlas: `--area`, `--include-vendor`, `--nodes`.
3. Claude Code: слить [claude-settings.hooks.json](claude-settings.hooks.json) в
   `<slotor>/.claude/settings.json` (ключ `hooks.PreToolUse`).
   `additionalContext` у PreToolUse нужен Claude Code ≥ 2.1.9; на старых версиях подсказка
   агенту не видна — используйте `ATLAS_HOOK_MODE=block`.
4. Cursor: [cursor-hooks.json](cursor-hooks.json) → `<slotor>/.cursor/hooks.json`
   (событие `beforeShellExecution`; формат ответа Cursor проверен только по документации).
5. `cp -R examples/skills/atlas-navigation <slotor>/.claude/skills/`

`.atlas/` уже исключён из индексации и grep, поэтому хук и `atlas-grep.py` не попадут в граф.

## grep.local и структурный поиск (`--ast`, `--rule`)

`.atlas/grep.local` — symlink, который создаёт `install-agent-hints.sh`: на системный `grep`
(по умолчанию) или на ast-grep (`--search=ast-grep`). Если ссылка ведёт на grep, `atlas-grep.py`
отдаёт ей неподдерживаемые вызовы; если на ast-grep — резервным остаётся системный `grep`.
Запускается сама цель ссылки под своим именем, поэтому подходит и `grep` из BusyBox (Alpine).
Если `grep` в PATH — `atlas-grep.py` или оболочка над ним, установщик и скрипт берут следующий
настоящий `grep`.

С ast-grep доступен поиск PHP по форме кода в той же области `setup.yaml` (watch, exclude,
`--area`, `--include-vendor`, `--include/--exclude`), `-r` подразумевается:

```bash
.atlas/atlas-grep.py --ast '$M->save(false)' -n .            # и многострочные вызовы
.atlas/atlas-grep.py --ast 'Yii::$app->db->createCommand($$$A)' -l --area=admin
.atlas/atlas-grep.py --rule rules/save-in-loop.yml -n -C2 .   # YAML-правило ast-grep
```

Поддерживаются `-n -H -h -l -c -q -A/-B/-C --color`; `-c` считает совпадения, а не строки.
`-i -w -x -o -m -v -E/-F/-P` и `--nodes` — ошибка с кодом 2: grep шаблон ast-grep не поймёт,
поэтому делегирования нет. Без ast-grep в `grep.local` `--ast` тоже завершается с кодом 2.
Каталог вне области (`runtime`, путь вне проекта), названный операндом явно, обходится целиком:
вместе со скрытыми файлами и файлами из `.gitignore`; `--include/--exclude/--exclude-dir` действуют и там.
Файлы печатаются в порядке операндов и путей, каждый один раз.
Чтобы найти сам текст `--ast`, передай его значением: `-rn -e --ast common`.
Проверка: `ATLAS_TEST_AST_GREP=$(command -v ast-grep) python3 examples/atlas-grep_ast_test.py`.

## atlas-grep.py: где ещё отличается от grep

По умолчанию скрипт **не вызывает** MCP: обходит файлы локально по `.atlas/setup.yaml`
(`index.watch` / `exclude`) и матчит у себя — по скорости близко к system grep на watched-дереве.
`ATLAS_GREP_REMOTE=1` возвращает старый путь через `atlas_grep` (~1,6 с/вызов). `--nodes` ходит
в `atlas_search`.

- `-r PAT .` ищет только в `index.watch`, без `vendor/`, `.env` и `*-local.php`. Внутри указанного
  пути тоже пропускаются исключения Atlas (`runtime`, `web/assets`, `*.min.js`, …). Чтобы поискать
  в таком месте, укажи его путём явно (или `--include-vendor` для vendor при корневом операнде).
- `-c` по папке не выводит файлы с нулём совпадений.
- С `-r` и одним файлом имя файла выводится, как у BSD grep и ugrep. GNU grep 3.8 его не выводит.

Сверка: [atlas-grep-compare.py](atlas-grep-compare.py) из корня проекта с установленным
`.atlas/atlas-grep.py` (пути `WATCH`/`EXCLUDED` подстройте под свой `setup.yaml`).

## Поведение хука

Срабатывает, когда:

- Bash/Shell: `grep|egrep|fgrep|rg|ag|ack|git grep` с `*.php`/`--type php`, либо рекурсивный
  поиск (`rg …`, `grep -r …`) без указания не-PHP файла (`.js`, `.json`, `.md` …); а также
  `sed|awk|cat|head|tail|less|find|xargs` с явным `*.php`.
- Grep-инструмент: `glob`/`type`/путь указывают на PHP, либо поиск без `glob`/`type`.

Не срабатывает на `git log/blame`, поиск по JS/CSS/переводам, `Read`.

| ENV (в команде хука) | Значение |
|---|---|
| `ATLAS_HOOK_MODE=hint` | по умолчанию: подсказка, команда выполняется |
| `ATLAS_HOOK_MODE=block` | отказ (Claude: exit 2; Cursor: `deny`); обход — `atlas-skip` в команде |
| `ATLAS_HOOK_MODE=off` | хук выключен |
| `ATLAS_MCP_PREFIX` | префикс MCP-инструментов в тексте подсказки, по умолчанию `mcp__atlas__` |

Включить блокировку: в `settings.json` заменить `command` на
`ATLAS_HOOK_MODE=block "$CLAUDE_PROJECT_DIR"/.atlas/hooks/php-search-hint.sh`.

## Проверка

```bash
printf '%s' '{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"rg createFreeSpin api/"}}' \
  | .atlas/hooks/php-search-hint.sh      # → JSON с additionalContext
printf '%s' '{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}' \
  | .atlas/hooks/php-search-hint.sh      # → пусто
```

Метрика успеха — число вызовов `atlas_*` в повторном бенчмарке «без указаний»
(`scripts/agent_benchmark.py`, [docs/benchmark-agent.md](../docs/benchmark-agent.md)).
