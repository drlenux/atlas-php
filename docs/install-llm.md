# Установка Code Atlas в чужой проект: инструкция для LLM

Ставь Atlas в каталог исследуемого PHP/Yii-проекта. Образ приложения бери готовым (`docker compose pull`). В проекте потребителя образ не собирай и PHP не запускай.

Сначала задай вопросы одним сообщением. В каждом пункте напиши, что уже видно по дереву, и спроси подтверждение. Пока нет ответа на пункты 1–6, 8, 10, 14 и 18, файлы не пиши. Остальные пункты имеют значение по умолчанию: если пользователь сказал «ставь как есть», подставь default и перечисли его в том же сообщении.

После записи файлов выполни команды из раздела «Запуск» и проверь ответ `initialize`. Токены в чат не повторяй.

## Куда что относится

| Что | Файл |
| --- | --- |
| Секреты, образ, порт, CPU, память, корень на хосте, URL Ollama | `.env` рядом с Compose-файлом |
| Каталоги, исключения, PHP, Yii, vendor, areas, Markdown | `<корень PHP>/.atlas/setup.yaml` |
| Сервисы `atlas-db`, `atlas`, volume | Compose-файл проекта |
| Сервис `ollama` и volume `atlas-ollama` | Тот же Compose, только если Markdown включён |
| Клиент MCP | Файл клиента из раздела «MCP», без литерала токена |

При существующем `.atlas/setup.yaml` эти переменные в окружение не записывай. Старт перечислит их и остановится:

`ATLAS_WATCH_DIRS`, `ATLAS_EXCLUDE`, `ATLAS_INCLUDE_VENDOR`, `ATLAS_DECLARATION_PATHS`, `ATLAS_LANGUAGE_PLUGINS`, `ATLAS_FRAMEWORK_PLUGINS`, `ATLAS_PHP_VERSION`, `ATLAS_MAX_FILE_BYTES`, `ATLAS_MAX_ANALYSIS_BYTES`, `ATLAS_MAX_GRAPH_ELEMENTS`, `ATLAS_ANALYSIS_TIMEOUT_SECS`, `ATLAS_DEBOUNCE_MS`, `ATLAS_POLL_MS`, `ATLAS_GREP_MAX_FILE_BYTES`, `ATLAS_TEST_PATHS`, `ATLAS_MAX_CONTEXT_NODES`, `ATLAS_MAX_CONTEXT_DEPTH`, `ATLAS_MAX_REQUEST_BYTES`.

Ключи `ATLAS_PHP_BINARY`, `ATLAS_PHP_PLUGIN`, `ATLAS_PHP_LINT`, `ATLAS_YII`, `ATLAS_MAX_PLUGIN_OUTPUT_BYTES`, `ATLAS_PLUGIN_TIMEOUT_SECS` удалены. Если они уже есть в `.env`, удали их.

Неизвестный ключ в `setup.yaml` останавливает старт. `version` всегда `1`.

## Вопросы

1. **Корень PHP.** Абсолютный путь каталога, который надо анализировать. Это каталог с `composer.json` / `vendor`, а не каталог репозитория Atlas.
2. **Compose.** Куда вливать сервисы: существующий `docker-compose.yml` / `compose.yaml` приложения или отдельный файл? Каталог, из которого пользователь запускает `docker compose`, — это project directory. Относительный `ATLAS_HOST_PROJECT_ROOT` считается от него.
3. **Занятые имена.** Есть ли уже сервисы `atlas`, `atlas-db`, `ollama` или volumes `atlas-postgres`, `atlas-ollama`? Базу приложения (`application-db` и любую другую) не заменяй и не переименовывай.
4. **Образ.** Какой тег `ATLAS_IMAGE` реально опубликован? Тег в этом репозитории публикацию не доказывает. Если пользователь не знает, возьми значение по умолчанию из `examples/compose.atlas.yml` и остановись, если `docker compose pull atlas` не скачал образ.
5. **Порт.** `ATLAS_HOST_PORT`. По умолчанию `8080`, публикация только на `127.0.0.1`. Если порт занят, спроси другой.
6. **Доступ снаружи.** Atlas только на localhost или за reverse proxy? Для localhost `ATLAS_ALLOWED_ORIGINS` не задавай: Compose подставит `http://localhost:<порт>` и `http://127.0.0.1:<порт>`. Для прокси спроси точный origin (`https://atlas.example.com`) и запиши JSON-массив.
7. **Ресурсы.** `ATLAS_CPU_LIMIT` (по умолчанию `1`), `ATLAS_MEMORY_LIMIT_MB` (для большого Yii `4096`), `ATLAS_DB_MEMORY_LIMIT_MB` (по умолчанию `1024`), `ATLAS_INDEX_WORKERS` (по умолчанию `0` = `ceil(CPU)` в пределах 1..32).
8. **Версия PHP.** Одна из `5.6`, `7.0`, `7.1`, `7.2`, `7.3`, `7.4`, `8.0`, `8.1`, `8.2`, `8.3`, `8.4`, `8.5`. Прочитай `composer.json` (`config.platform.php` или `require.php`) и подтверди. В YAML значение в кавычках: `"8.2"`.
9. **Yii2.** Если в дереве есть `vendor/yiisoft/yii2`, предложи `frameworks: [yii2]`. Иначе `frameworks: []`. Пустой список выключает плагин Yii2.
10. **Каталоги анализа** (`index.watch`). Относительные пути без `..`, без ведущего `/`. Предложи каталоги с PHP, которые реально есть: для advanced template это `common`, `frontend`, `backend`, `console`. `vendor`, `runtime`, `node_modules`, `.git` в `watch` не клади.
11. **Общие исключения** (`exclude`). Не индексируются, не ищутся и не читаются. Предложи то, что есть в дереве: `runtime`, `*/web/assets`. Уже всегда пропускаются `.git`, `.idea`, `.vscode`, `.agents`, `.codex`, `.claude`, `.atlas`, `node_modules`, `target`, файлы `.env` и `.env.*`.
12. **Исключения только графа** (`index.exclude`). Текст по ним всё ещё ищется. Типичный ответ: `*-local.php`.
13. **Vendor.** Полный разбор `vendor/` (`index.include_vendor: true`) медленный. По умолчанию `false`. Тогда спроси префиксы библиотек, от которых наследуются модели приложения (`index.declaration_paths`). Посмотри `extends` у классов приложения и `composer.json`. Одного `vendor/yiisoft` мало, если модели наследуют другие пакеты (например `vendor/2amigos`).
14. **Приложения** (`areas`). Для каждой зоны: префикс, список папок, общая ли она. Префикс соответствует `[a-z][a-z0-9_]*` (`frontend`, не `Frontend`). Пути относительные, без `..`, папка должна существовать. `shared: true` ставь на общий код (`common`). Если приложений нет, секцию `areas` не пиши.
15. **Тесты.** Глобы `tests.paths`. По умолчанию `tests/*`, `*/tests/*`, `*Test.php`, `*Cest.php`. Эти файлы скрыты от агента, пока он не передаст `include_tests`.
16. **SQL-файлы.** Нужно ли индексировать `.sql` / `.pgsql`? Да: `languages: [php, pgsql]`. Нет: `languages: [php]`. SQL внутри `createCommand` / `findBySql` разбирается и при одном `php`.
17. **Markdown.** Включать эмбеддинги всех `*.md`, включая `vendor`? По умолчанию нет (`ollama.enabled: false`). Да включай только после явного согласия: это отдельный сервис и скачивание модели.
18. **Клиент MCP.** Claude Code, Codex, Cursor или несколько. Транспорт по умолчанию HTTP. stdio выбирай, только если пользователь просит процесс без порта.
19. **Подсказки агенту.** Копировать хук и skill (`examples/install-agent-hints.sh`) только после явного «да». Скрипт пишет `.claude/settings.json` и `.cursor/hooks.json`, если этих файлов ещё нет.
20. **Поиск по синтаксису** (только при «да» в пункте 19). Рядом с `.atlas/atlas-grep.py` скрипт кладёт `.atlas/grep.local` — symlink на бэкенд. Предложи выбор:
    - `grep` (по умолчанию): ссылка на системный `grep`, ничего не ставится. Резервный grep для `atlas-grep.py` берётся из этой ссылки.
    - `ast-grep`: установить ast-grep и искать PHP по форме кода, а не по строке: `.atlas/atlas-grep.py --ast '$M->save(false)' -n .` (многострочные вызовы, без комментариев и строк) или `--rule rule.yml`. Обычный текстовый поиск остаётся на системном `grep`.

    Ставь ast-grep только после явного «да»: `brew install ast-grep` (macOS) или `cargo install ast-grep --locked`. Проверь `ast-grep --version`: вывод начинается с `ast-grep`. На Linux `/usr/bin/sg` — другая программа (shadow-utils), по имени `sg` не проверяй.

    Команда: `examples/install-agent-hints.sh --search=grep <корень PHP>` или `--search=ast-grep`. Без `--search` повторный запуск сохраняет существующую ссылку. Если ast-grep не найден, скрипт останавливается до копирования файлов.

## `.env`

Допиши ключи в `.env` каталога Compose. Чужие переменные не удаляй и не перезаписывай. Файл в git не добавляй.

Сгенерируй три разных секрета, каждый своей командой `openssl rand -hex 32`: пароль БД, agent-токен, reviewer-токен. Одинаковые токены не проходят проверку.

```dotenv
ATLAS_IMAGE=<тег из ответа 4>
ATLAS_DB_IMAGE=pgvector/pgvector:pg17
ATLAS_POSTGRES_DB=atlas
ATLAS_POSTGRES_USER=atlas
ATLAS_POSTGRES_PASSWORD=<секрет 1>
ATLAS_AGENT_TOKEN=<секрет 2>
ATLAS_REVIEW_TOKEN=<секрет 3>
ATLAS_HOST_PROJECT_ROOT=<путь корня PHP от каталога Compose, обычно .>
ATLAS_HOST_PORT=<порт из ответа 5>
ATLAS_DATABASE_URL=host=atlas-db connect_timeout=5
ATLAS_CPU_LIMIT=<из ответа 7>
ATLAS_INDEX_WORKERS=0
ATLAS_MEMORY_LIMIT_MB=<из ответа 7>
ATLAS_DB_MEMORY_LIMIT_MB=<из ответа 7>
```

`ATLAS_DATABASE_URL` оставь `host=atlas-db`. Это имя сервиса в сети Compose, не localhost.

`ATLAS_ALLOWED_ORIGINS` пиши только для прокси, одной строкой JSON:

```dotenv
ATLAS_ALLOWED_ORIGINS=["https://atlas.example.com"]
```

`ATLAS_OLLAMA_URL` пиши только вместе с включённым Markdown. В Compose по умолчанию уже `http://ollama:11434`.

## `.atlas/setup.yaml`

Путь: `<корень PHP>/.atlas/setup.yaml`. Каталог `.atlas` создай до `docker compose up`: mount корня проекта не создаёт отсутствующий каталог сам (`create_host_path: false`), отдельный mount `.atlas` создаёт только сам `.atlas`.

Пиши подтверждённые значения. Шаблон `examples/setup.yaml` с `frontend` / `backend` / `console` / `common` не копируй в проект, где этих папок нет. Секреты, CPU и порт сюда не клади.

Каркас (секции без ответа опусти; числа ниже — дефолты, их можно не писать):

```yaml
version: 1

exclude:
  - runtime
  - "*/web/assets"

index:
  watch: [common, frontend, backend, console]
  exclude:
    - "*-local.php"
  include_vendor: false
  declaration_paths: [vendor/yiisoft]
  languages: [php]
  frameworks: [yii2]
  php_version: "8.2"
  analysis_timeout_secs: 900

areas:
  frontend: { paths: [frontend] }
  backend: { paths: [backend] }
  console: { paths: [console] }
  common: { paths: [common], shared: true }

ollama:
  enabled: false
  model: nomic-embed-text
```

`ollama` пиши только при согласии на Markdown, и тогда `enabled: true`. Модель `nomic-embed-text` (768 измерений). Другой размер индекс отвергнет.

После правки этого файла сервис нужно пересоздать: он читает YAML на старте.

## Compose

Влей в Compose проекта сервисы `atlas-db` и `atlas` и volume `atlas-postgres` из `examples/compose.atlas.yml`. Сервис `ollama` и volume `atlas-ollama` вливай только при `ollama.enabled: true`.

Оставь у `atlas` зависимость только от `atlas-db`. Сервис `ollama` в `depends_on` не добавляй: `docker compose up -d atlas` его не поднимает.

Базу приложения не трогай. Postgres Atlas наружу не публикуй. Ключ `build:` у `atlas` не добавляй.

Если имя `atlas` или `atlas-db` занято, остановись и спроси новое имя. После переименования вместе поменяй `depends_on`, `ATLAS_DATABASE_URL` (`host=<новое имя БД>`) и имя volume только если пользователь просит отдельный volume.

Если volume `atlas-postgres` уже создан образом `postgres:17` без pgvector, скажи пользователю, что volume нужно удалить и создать заново. В старом томе нет расширения `vector`, миграция на нём падает. Удаление стирает граф Atlas. Базу приложения это не трогает. Без согласия volume не удаляй.

## MCP

В конфиг клиента пиши подстановку переменной. Литерал `ATLAS_AGENT_TOKEN` в файл проекта не записывай. Для MCP нужен agent-токен. Reviewer-токен на `/mcp` даёт 401. Веб (`http://127.0.0.1:<порт>`) принимает reviewer-токен.

Имя сервера везде `atlas`.

Порт в URL равен `ATLAS_HOST_PORT`.

**Claude Code.** Файл `<корень PHP>/.mcp.json`:

```json
{
  "mcpServers": {
    "atlas": {
      "type": "http",
      "url": "http://localhost:8080/mcp",
      "headers": {
        "Authorization": "Bearer ${ATLAS_AGENT_TOKEN}"
      }
    }
  }
}
```

Если порт не 8080, подставь его в URL. Клиент читает токен из окружения процесса, не из `.env`. Напиши пользователю: `set -a; . ./.env; set +a` в том терминале, откуда запущен клиент.

**Codex.** `~/.codex/config.toml` или `.codex/config.toml` в корне проекта:

```toml
[mcp_servers.atlas]
url = "http://localhost:8080/mcp"
bearer_token_env_var = "ATLAS_AGENT_TOKEN"
```

**Cursor.** `<корень PHP>/.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "atlas": {
      "url": "http://localhost:8080/mcp",
      "headers": {
        "Authorization": "Bearer ${env:ATLAS_AGENT_TOKEN}"
      }
    }
  }
}
```

Cursor, запущенный из Dock, не видит `~/.zshrc`. Напиши пользователю запустить `cursor .` из терминала, где уже экспортирован `ATLAS_AGENT_TOKEN`, либо задать переменную через `launchctl setenv`.

**stdio**, только по просьбе. Клиент должен запускать compose из каталога, где лежит файл с сервисом `atlas`:

```json
{
  "mcpServers": {
    "atlas": {
      "command": "docker",
      "args": ["compose", "-f", "<абсолютный путь Compose-файла>", "exec", "-T", "atlas", "code-atlas", "stdio"]
    }
  }
}
```

Токен для stdio не нужен: процесс идёт внутри уже запущенного контейнера и вторую индексацию не стартует.

## Запуск

Команды из каталога Compose, после записи `.env`, `setup.yaml` и Compose:

```sh
docker compose config --quiet
docker compose pull atlas-db atlas
docker compose up -d --no-build atlas-db atlas
docker compose logs -f atlas
```

`config --quiet` должен завершиться без вывода. Ошибка про неизвестное поле YAML или про переменную, которая переехала в файл, исправляется в `.env` / `setup.yaml`, затем `docker compose up -d --no-build --force-recreate atlas`.

Healthy и открытый порт ещё не означают готовый граф. Дождись в логах окончания публикации (`100% committed`) или смотри `GET /api/indexing` с reviewer-токеном. На большом Yii при 1 CPU первый проход занимает около 10 минут.

Проверка MCP (подставь порт и agent-токен из окружения, не из чата):

```sh
curl -sS "http://127.0.0.1:${ATLAS_HOST_PORT:-8080}/mcp" \
  -H "Authorization: Bearer ${ATLAS_AGENT_TOKEN}" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'
```

| Ответ | Что сделать |
| --- | --- |
| JSON с `serverInfo` | Сервер доступен. Граф готов только после публикации в логах. |
| `401` | В заголовке не agent-токен или клиент не видит переменную. |
| `403 Origin is not allowed` | Добавь origin клиента в `ATLAS_ALLOWED_ORIGINS` и пересоздай `atlas`. |
| `Connection refused` | Контейнер не запущен или в URL другой порт. |
| В логах ошибка `CREATE EXTENSION` / `vector` | Volume от stock Postgres. Спроси разрешение удалить volume `atlas-postgres` и поднять заново. |

Markdown, если пользователь согласился:

```sh
docker compose up -d ollama
docker compose exec ollama ollama pull nomic-embed-text
docker compose up -d --no-build --force-recreate atlas
```

Пока `ollama.enabled` равен `false`, эти команды не выполняй.

## Что сказать в конце

- URL веба и URL MCP с фактическим портом.
- В браузер вводится reviewer-токен, в MCP уходит agent-токен. Сами значения не цитируй.
- `.env` в git не входит.
- Если ставились подсказки: куда ведёт `.atlas/grep.local` (`grep` или `ast-grep`) и, для ast-grep, пример `.atlas/atlas-grep.py --ast '$M->save(false)' -n .`.
- Первый граф появляется после публикации, не в момент `up`.
- Смена `setup.yaml` или `.env` требует `docker compose up -d --no-build --force-recreate atlas`.
