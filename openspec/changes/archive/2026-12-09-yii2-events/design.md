# Design: yii2-events

## Архитектура

Это восстановленное описание существующей реализации; историческая red-фаза не
восстанавливается задним числом. Нативный FrameworkPlugin Yii2 обогащает PHP-граф
после разбора объявлений и вызовов; PHP CLI, bootstrap и DI приложения не запускаются.

Enrichment читает статические и instance-подписки `on/off`, класс получателя, имя
события и разрешимый handler. Создаётся event-вершина, `handles` event → handler,
`unsubscribes` для off и `calls` trigger call_site → handler. Последнее позволяет
общим outline и callers use cases показывать источники событий без логики Yii2 в HTTP.

Поддерживаются positional и named аргументы, массивные обработчики и статический
вызов обработчика в arrow closure. Имена-константы сопоставляются с литералами по
значению. Класс получателя trigger отделён от класса, объявляющего константу.
Статический Event::trigger может называть другой класс.

## Границы и решения

Граф описывает возможную связь, а не порядок runtime-регистраций. Пара on/off
сохраняет возможный handler для trigger. Неразрешимые динамические имена и callback
не становятся выдуманными достоверными целями. Используются существующие typed edges
и FrameworkPlugin; новые зависимости, паттерны и настройки не нужны.

## Проверка

### Spill-режим, дефект на Slotor 2026-12-09

Живой outline HandlePayPlace::onSuccessDeposit не содержал triggerAfterSuccessDeposit,
хотя fixture-тест проходил. PHP выгружает occurrence-граф в JSONL при большом объёме,
а Yii2 events читал только in-memory edges. Исправление сохраняет границы плагинов:
GraphSpill предоставляет потоковое чтение рёбер; Yii2 выбирает из него только trigger
calls и объединяет их с in-memory triggers. Полный граф обратно в RAM не загружается.
Для static::class при отсутствии spilled contains владелец определяется по диапазону
объявленного метода в том же файле. Новых ENV и runtime-зависимостей нет.
До реализации добавляются отдельные проверки instance и static trigger после spill.

Десять сценариев `tests/yii2_events.rs`: named/positional on, trigger, instance on,
off, off-only, литералы/константы, получатель другого класса, статический trigger
и trigger внешнего класса. Общие результаты: `docs/spec-review-2026-12-09.md`.
