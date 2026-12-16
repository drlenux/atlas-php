# Подключение MCP к Claude Code, Codex и Cursor

Atlas отдаёт MCP двумя способами:

- **HTTP** (рекомендуется): `http://localhost:${ATLAS_HOST_PORT:-8080}/mcp`, заголовок `Authorization: Bearer <ATLAS_AGENT_TOKEN>`. Подходит, когда контейнер `atlas` уже запущен (`docker compose up -d atlas-db atlas`).
- **stdio**: `docker compose exec -T atlas code-atlas stdio`. Подключается к той же PostgreSQL и не запускает второй watcher; токен не нужен, доступ определяется тем, кто запускает процесс.

Протокол, инструменты и аргументы описаны в [README.md](../README.md#подключение-mcp).

## Общие правила

- Назовите сервер `atlas`. Тогда инструменты в Claude Code называются `mcp__atlas__atlas_search` и т. д., и это совпадает с префиксом по умолчанию у хука подсказок (`ATLAS_MCP_PREFIX=mcp__atlas__`, см. [examples/README.md](../examples/README.md)).
- Клиенты **не читают** `.env` проекта. `ATLAS_AGENT_TOKEN` (и `ATLAS_HOST_PORT`, если порт не 8080) должен быть в окружении процесса клиента:

  ```sh
  # один раз в сессии терминала, из каталога с .env
  set -a; . ./.env; set +a
  # или постоянно — в ~/.zshrc / ~/.bashrc
  export ATLAS_AGENT_TOKEN='<значение из .env>'
  ```

- В терминалах VS Code этот экспорт делает [расширение](../editors/vscode/README.md): оно берёт значения из `.atlas/.env` и заодно подключает MCP-сервер к агентам самого VS Code.
- Работаете в git worktree — укажите его в вызовах: [worktrees.md](worktrees.md).
- Не коммитьте токен. В конфигах проекта используйте подстановку переменной окружения, а не литерал.
- Используется agent-токен (`ATLAS_AGENT_TOKEN`), а не reviewer-токен. С reviewer-токеном `/mcp` ответит 401.
- Для stdio команда `docker compose` должна найти Compose-файл с сервисом `atlas`. Если клиент запускает процесс не из этого каталога, добавьте `-f /абсолютный/путь/docker-compose.yml`.

## Claude Code

### HTTP, на уровне проекта

Скопируйте [examples/mcp.json.example](../examples/mcp.json.example) в корень исследуемого проекта как `.mcp.json`:

```json
{
  "mcpServers": {
    "atlas": {
      "type": "http",
      "url": "http://localhost:${ATLAS_HOST_PORT:-8080}/mcp",
      "headers": {
        "Authorization": "Bearer ${ATLAS_AGENT_TOKEN}"
      }
    }
  }
}
```

Claude Code подставляет `${VAR}` и `${VAR:-default}` из окружения, поэтому файл можно коммитить. При первом запуске в проекте Claude Code попросит одобрить сервер из `.mcp.json`.

### HTTP, через CLI (только для себя)

```sh
claude mcp add --transport http atlas "http://localhost:8080/mcp" \
  --header "Authorization: Bearer ${ATLAS_AGENT_TOKEN}"
```

По умолчанию (`--scope local`) сервер сохраняется в `~/.claude.json` только для текущего проекта; токен записывается туда уже раскрытым. `--scope user` делает сервер доступным во всех проектах. Не используйте `--scope project` с этой командой: литеральный токен попадёт в `.mcp.json`.

### stdio

```sh
claude mcp add atlas -- docker compose -f /path/to/docker-compose.yml exec -T atlas code-atlas stdio
```

### Проверка

```sh
claude mcp list          # atlas: ... - ✓ Connected
```

В сессии: `/mcp` показывает статус и список инструментов `atlas_*`.

## Codex

Конфигурация — `~/.codex/config.toml` (для доверенного проекта также `.codex/config.toml` в его корне).

### HTTP

```toml
[mcp_servers.atlas]
url = "http://localhost:8080/mcp"
bearer_token_env_var = "ATLAS_AGENT_TOKEN"
```

Codex сам читает токен из переменной окружения `ATLAS_AGENT_TOKEN` и ставит заголовок `Authorization: Bearer ...`; литерала в файле нет. То же через CLI:

```sh
codex mcp add atlas --url http://localhost:8080/mcp --bearer-token-env-var ATLAS_AGENT_TOKEN
```

На старых версиях Codex streamable HTTP включался флагом `experimental_use_rmcp_client = true` в корне `config.toml`; если сервер не подключается по HTTP, обновите Codex или используйте stdio.

### stdio

```toml
[mcp_servers.atlas]
command = "docker"
args = ["compose", "-f", "/path/to/docker-compose.yml", "exec", "-T", "atlas", "code-atlas", "stdio"]
```

### Проверка

```sh
codex mcp list
```

В TUI: `/mcp` показывает подключённые серверы и инструменты.

Skill навигации для Codex можно положить в `.agents/skills/atlas-navigation/` проекта (копия [examples/skills/atlas-navigation/](../examples/skills/atlas-navigation/)).

## Cursor

Конфигурация — `.cursor/mcp.json` в корне проекта или `~/.cursor/mcp.json` для всех проектов.

### HTTP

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

Cursor подставляет `${env:NAME}` из своего окружения. На macOS приложение, запущенное из Dock/Spotlight, не видит переменные из `~/.zshrc`: запускайте Cursor из терминала (`cursor .`) после `export`, либо задайте переменную через `launchctl setenv ATLAS_AGENT_TOKEN ...` и перезапустите Cursor.

### stdio

```json
{
  "mcpServers": {
    "atlas": {
      "command": "docker",
      "args": ["compose", "-f", "${workspaceFolder}/docker-compose.yml", "exec", "-T", "atlas", "code-atlas", "stdio"]
    }
  }
}
```

`${workspaceFolder}` подходит, если сервис `atlas` добавлен в Compose самого проекта; иначе укажите абсолютный путь.

### Проверка

Settings → **Tools & MCP**: у `atlas` зелёный индикатор и список инструментов `atlas_*`. Ошибки подключения — в Output → **MCP Logs**. Хук подсказок для Cursor — [examples/cursor-hooks.json](../examples/cursor-hooks.json).

## Проверка сервера без клиента

Если клиент не подключается, проверьте сам endpoint:

```sh
curl -sS http://localhost:8080/mcp \
  -H "Authorization: Bearer $ATLAS_AGENT_TOKEN" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'
```

| Ответ | Причина |
| --- | --- |
| JSON с `serverInfo` и `instructions` | Сервер в порядке, проблема в конфигурации клиента. |
| `401` | Пустой или неверный токен; переменная не попала в окружение клиента или взят reviewer-токен. |
| `403 Origin is not allowed` | Клиент прислал `Origin`, которого нет в `ATLAS_ALLOWED_ORIGINS`. |
| `Connection refused` | Контейнер не запущен или другой `ATLAS_HOST_PORT`. |

Доступность MCP не означает готовность графа: до `100% committed` в `docker compose logs atlas` ответы будут неполными.
