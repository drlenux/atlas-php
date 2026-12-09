# agent-hints Specification

## Purpose
Определить локальные инструменты навигации агента, выбор grep-бэкенда и структурный поиск PHP.

## Requirements

### Requirement: HINT-01 Бэкенд grep.local

`atlas-grep.py` SHALL вызывать `.atlas/grep.local` как резервный grep, если ссылка указывает не на ast-grep, и системный `grep` в остальных случаях.

#### Scenario: grep.local указывает на grep

- **WHEN** `.atlas/grep.local` ведёт на исполняемый файл grep, а вызов содержит опцию, которую Atlas передаёт grep (`-v`)
- **THEN** вызов выполняет `.atlas/grep.local`

#### Scenario: grep.local указывает на ast-grep

- **WHEN** `.atlas/grep.local` ведёт на ast-grep, а вызов содержит `-v`
- **THEN** вызов выполняет системный `grep`

### Requirement: HINT-02 Структурный поиск PHP

`atlas-grep.py --ast PATTERN` SHALL искать шаблон ast-grep в PHP-файлах области `.atlas/setup.yaml` и печатать совпадения в раскладке grep. `--rule FILE` SHALL делать то же для YAML-правила ast-grep.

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

### Requirement: HINT-03 Отказ без ast-grep

Если `.atlas/grep.local` не ast-grep, `--ast` и `--rule` SHALL завершаться с кодом 2 и сообщением, как подключить ast-grep, без вызова grep.

#### Scenario: Ссылка на grep

- **WHEN** `.atlas/grep.local` ведёт на grep, а агент вызывает `--ast '$M->save(false)' .`
- **THEN** код выхода 2, stderr упоминает `install-agent-hints.sh --search=ast-grep`

#### Scenario: Неподдерживаемая опция

- **WHEN** агент вызывает `--ast '$M->save(false)' -i .`
- **THEN** код выхода 2, stderr называет опцию `-i`
