# PHP batch and callable analysis

## ADDED Requirements

### Requirement: PLUGIN-22 Тип элементов batch и each

Нативный анализатор SHALL выводить `T[][]` для `ActiveQuery<T>::batch()` и `T[]`
для `each()`, сохраняя тип модели при последовательном обходе foreach.

#### Scenario: Вложенный foreach по batch

- **WHEN** `UserBonus::find()->batch()` обходится внешним foreach, а каждая пачка — внутренним
- **THEN** запись `$bonus->status` связана с `UserBonus::$status`

#### Scenario: Одиночный foreach по each

- **WHEN** `UserBonus::find()->each()` обходится одним foreach
- **THEN** запись поля элемента связана со свойством модели UserBonus

### Requirement: PLUGIN-23 Вызов Closure через выражение

Анализатор SHALL представлять `($expr)()` как вызов `__invoke` на callee и SHALL
распознавать известный Closure как встроенную внешнюю цель. Он SHALL NOT утверждать
конкретную цель замыкания, если её нельзя установить статически.

#### Scenario: Closure в типизированном поле

- **WHEN** поле имеет тип `Closure` и вызывается как `($this->credit)($amount)`
- **THEN** граф содержит вызов `__invoke` без статуса unresolved
