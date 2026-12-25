# Git worktree

Один запущенный Atlas отвечает и по основной папке проекта, и по связанным worktree (`git worktree add`). Без указания worktree ответ всегда описывает основную папку.

## Настройка

1. Задайте в ENV Compose абсолютный путь проекта и пересоздайте контейнер:

   ```dotenv
   ATLAS_HOST_PROJECT_ROOT=/home/me/projects/app
   ```

   Git и агенты называют worktree путём хоста, а контейнер видит проект как `/project`. Переменная позволяет сопоставить их. В Compose, скопированном раньше, добавьте её и в `environment` сервиса `atlas`: `ATLAS_HOST_PROJECT_ROOT: ${ATLAS_HOST_PROJECT_ROOT:-.}`. При запуске без контейнера она не нужна.

2. Worktree внутри проекта (`.claude/worktrees/…`, `.worktrees/…`) уже доступны. Папки снаружи (`../app-feature`, Orca, Cursor) смонтируйте только для чтения **по тому же пути, что на хосте**; удобно монтировать общую папку:

   ```yaml
   services:
     atlas:
       volumes:
         - type: bind
           source: /home/me/worktrees
           target: /home/me/worktrees
           read_only: true
   ```

3. Claude Code: подключите хук `atlas-worktree.py` ([examples/README.md](../examples/README.md)). Он сам добавляет текущий worktree в вызовы Atlas.

## Как указать worktree

| Способ | Для чего |
| --- | --- |
| Хук `atlas-worktree.py` | Claude Code; агенту ничего передавать не нужно |
| Аргумент `worktree` | Любой клиент: имя папки записи Git, ветка или абсолютный путь внутри worktree. В `atlas_batch` — рядом с `calls` |
| Заголовок `X-Atlas-Worktree` | Клиент, который всегда работает в одном worktree |

Аргумент важнее заголовка; `worktree: main` выбирает основную папку. Неизвестное имя — ошибка с перечнем доступных worktree. В ответе по графу видно, к чему он относится: `# index state=completed worktree=feature`.

`atlas-grep.py` определяет worktree отдельно для каждого пути поиска, а без путей — по текущей папке. С `--nodes` узлы нескольких папок выводятся под заголовками `# atlas nodes worktree=…`. Папки `.atlas` в worktree обычно нет, поэтому вызывайте скрипт из основной папки:

```sh
"$(git rev-parse --path-format=absolute --git-common-dir)/../.atlas/atlas-grep.py" -rn 'createOrder' app
```

Скрипт из собственной `.atlas` worktree тоже работает: он передаёт Atlas абсолютный путь своей папки. Если Atlas запущен в контейнере, для этого нужен `ATLAS_HOST_PROJECT_ROOT`.

## Что происходит при первом обращении

Atlas копирует граф основной папки и анализирует отличающиеся файлы worktree. До готовности `atlas_grep` и `atlas_read` по пути работают по файлам worktree, а остальные инструменты возвращают ошибку с ходом подготовки. Ответ основной папки вместо графа worktree не выдаётся.

На проекте с 635 тыс. вершин и 1,13 млн рёбер подготовка заняла 93–106 с при пике памяти Atlas около 3 ГБ, правка файла появлялась в графе через 7–9 с, копия занимала около 2,2 ГБ на диске PostgreSQL. Ваши числа зависят от размера проекта и `index.debounce_ms`.

После 10 минут без обращений слежение за файлами останавливается; следующее обращение его возобновляет. До окончания сверки ответы помечены состоянием, отличным от `completed`.

## Когда граф удаляется

- Worktree удалён: `git worktree remove` или `git worktree prune`. Если папку удалили вручную, граф остаётся до `prune`.
- Не хватает места в пределе `worktrees.max_graphs` (по умолчанию 3, допустимо 0–32): удаляется граф, к которому дольше всего не обращались. Граф, используемый в последние 10 минут, не удаляется — новый worktree получит ошибку.
- Выполнена ручная переиндексация или сброс: графы создаются заново при следующем обращении.

`worktrees: { max_graphs: 0 }` в `.atlas/setup.yaml` отключает графы worktree; поиск и чтение файлов остаются. После уменьшения `max_graphs` перезапустите Atlas: лишние графы удаляются при запуске, их место на диске освобождается.

## Ограничения

- Настройки анализа берутся из `.atlas/setup.yaml` основной папки.
- `atlas_correct` в worktree отклоняется: исправление исчезло бы вместе с графом.
- Транспорт stdio worktree не поддерживает: используйте HTTP.
- Веб-интерфейс показывает граф основной папки.
- Основная папка и worktree анализируются по очереди.

## Ошибки

| Сообщение | Что сделать |
| --- | --- |
| `unknown worktree …; available: …` | Проверьте имя. Для абсолютного пути проверьте `ATLAS_HOST_PROJECT_ROOT` |
| `… Git does not know a linked worktree at this place` | Папку переместили без Git: выполните в ней `git worktree repair` |
| `folder … is not available to Atlas` | Задайте `ATLAS_HOST_PROJECT_ROOT`; внешнюю папку смонтируйте по пути хоста |
| `its outdated graph is not removed yet: …` | Удаление повторяется само; если ошибка не проходит, проверьте PostgreSQL |
| `it is being prepared (…)` | Повторите позже; пока используйте `atlas_grep` и `atlas_read` |
| `… worktree graphs are in use (…)` | Увеличьте `worktrees.max_graphs` или дождитесь, пока один из графов не будет использоваться 10 минут |
