# agent-hints Specification

## Purpose
Определить локальные инструменты навигации агента, выбор grep-бэкенда и структурный поиск PHP.

## Requirements

### Requirement: HINT-01 Бэкенд grep.local

`atlas-grep.py` SHALL использовать как резервный grep программу, на которую указывает `.atlas/grep.local`, если это не ast-grep и не сам `atlas-grep.py`, и системный `grep` из PATH в остальных случаях. Программа SHALL запускаться под именем, на которое указывает ссылка, а не под именем `grep.local`. Резервный вызов SHALL завершаться, даже если `grep` в PATH — оболочка над `atlas-grep.py`. `install-agent-hints.sh` SHALL NOT связывать `.atlas/grep.local` с `atlas-grep.py` или оболочкой над ним.

#### Scenario: grep.local указывает на grep

- **WHEN** `.atlas/grep.local` ведёт на исполняемый файл grep, а вызов содержит опцию, которую Atlas передаёт grep (`-v`)
- **THEN** вызов выполняет программу, на которую ведёт `.atlas/grep.local`

#### Scenario: grep.local указывает на ast-grep

- **WHEN** `.atlas/grep.local` ведёт на ast-grep, а вызов содержит `-v`
- **THEN** вызов выполняет системный `grep`

#### Scenario: grep.local указывает на atlas-grep.py

- **WHEN** `.atlas/grep.local` ведёт на `atlas-grep.py`, а вызов содержит `-v`
- **THEN** вызов выполняет системный `grep` из PATH и завершается

#### Scenario: grep в PATH — оболочка над atlas-grep.py

- **WHEN** первый `grep` в PATH — скрипт, который запускает `.atlas/atlas-grep.py`, а за ним в PATH есть настоящий grep
- **THEN** вызов с `-v` выполняет настоящий grep и завершается

#### Scenario: Многофункциональный бинарник

- **WHEN** `.atlas/grep.local` ведёт на `grep`, который выбирает команду по имени запуска, как BusyBox
- **THEN** программа запущена под именем `grep`, и вызов с `-v` возвращает её результат

#### Scenario: Установка при grep-оболочке

- **WHEN** первый `grep` в PATH — `atlas-grep.py` или скрипт, который его запускает, а пользователь запускает `install-agent-hints.sh <проект>`
- **THEN** `.atlas/grep.local` ведёт на следующий в PATH настоящий grep

### Requirement: HINT-02 Структурный поиск PHP

`atlas-grep.py --ast PATTERN` SHALL искать шаблон ast-grep в PHP-файлах области `.atlas/setup.yaml` и печатать совпадения в раскладке grep. `--rule FILE` SHALL делать то же для YAML-правила ast-grep. Явно названный операнд вне области SHALL обходиться целиком, включая скрытые файлы и файлы из `.gitignore`. `--include`, `--exclude` и `--exclude-dir` SHALL действовать на все операнды. Файлы SHALL печататься в порядке операндов, внутри каталога — по пути. Файл, который входит в несколько операндов, SHALL обрабатываться один раз.

#### Scenario: Многострочный вызов

- **WHEN** в `common/M.php` есть `$m->save(false)` на строке 4 и `$m->save(` / `false` / `)` на строках 5–7, а агент вызывает `atlas-grep.py --ast '$M->save(false)' -n .`
- **THEN** вывод содержит `common/M.php:4:`, `common/M.php:5:`, `common/M.php:6:` и `common/M.php:7:`
- **AND** код выхода 0

#### Scenario: Исключённые файлы

- **WHEN** совпадение есть только в каталоге из `exclude` setup.yaml, а операнд — корень проекта
- **THEN** вывод пуст и код выхода 1

#### Scenario: Подсчёт

- **WHEN** агент вызывает `--ast '$M->save(false)' -c .` для файла с двумя совпадениями
- **THEN** вывод `./common/M.php:2` (операнд `.` сохраняет префикс, как у grep)

#### Scenario: Правило

- **WHEN** правило ищет `$M->save(false)` внутри `method_declaration`, а агент вызывает `--rule rule.yml -l .`
- **THEN** вывод — `./common/M.php`

#### Scenario: Фильтры вне области

- **WHEN** `runtime` исключён в setup.yaml и содержит совпадения в `A.php`, `B.php` и `old/A.php`, а агент вызывает `--ast '$M->save(false)' -l --include=A.php --exclude-dir=old runtime`
- **THEN** вывод — только `runtime/A.php`

#### Scenario: Игнорируемые Git файлы вне области

- **WHEN** `runtime/.gitignore` содержит `*`, совпадения есть в `runtime/A.php` и `runtime/.cache/B.php`, а агент вызывает `--ast '$M->save(false)' -l runtime`
- **THEN** вывод содержит оба файла

#### Scenario: Юникодный разделитель строк

- **WHEN** совпавший код содержит U+2028, U+2029 или U+0085 внутри строки PHP
- **THEN** совпадение напечатано и код выхода 0

#### Scenario: Порядок файлов

- **WHEN** совпадения есть в 40 файлах каталога
- **THEN** каждый запуск печатает файлы в порядке пути

#### Scenario: Пересекающиеся операнды

- **WHEN** в `common/M.php` два совпадения, а агент вызывает `--ast '$M->save(false)' -c common common/M.php`
- **THEN** вывод — одна строка `common/M.php:2`

### Requirement: HINT-03 Отказ без ast-grep

Если `.atlas/grep.local` не ast-grep, `--ast` и `--rule` SHALL завершаться с кодом 2 и сообщением, как подключить ast-grep, без вызова grep.

#### Scenario: Ссылка на grep

- **WHEN** `.atlas/grep.local` ведёт на grep, а агент вызывает `--ast '$M->save(false)' .`
- **THEN** код выхода 2, stderr упоминает `install-agent-hints.sh --search=ast-grep`

#### Scenario: Неподдерживаемая опция

- **WHEN** агент вызывает `--ast '$M->save(false)' -i .`
- **THEN** код выхода 2, stderr называет опцию `-i`

### Requirement: HINT-04 Значения опций grep

`atlas-grep.py` SHALL считать опцией Atlas (`--ast`, `--rule`, `--area`, `--nodes`, `--include-vendor`) только самостоятельный аргумент до `--`. Аргумент, который служит значением предыдущей опции grep, SHALL передаваться без изменений.

#### Scenario: Поиск текста --ast

- **WHEN** агент вызывает `atlas-grep.py -rn -e --ast common`, а `common/flags.php` содержит текст `--ast`
- **THEN** вывод содержит `common/flags.php` и код выхода 0

#### Scenario: Группа коротких опций

- **WHEN** агент вызывает `atlas-grep.py -rne --nodes common`
- **THEN** ищется текст `--nodes`

#### Scenario: Опция Atlas после значения

- **WHEN** агент вызывает `atlas-grep.py -A 1 --ast '$M->save()' common`
- **THEN** выполняется структурный поиск
