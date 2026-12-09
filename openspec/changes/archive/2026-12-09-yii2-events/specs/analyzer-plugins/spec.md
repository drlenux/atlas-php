# Yii2 event graph

## ADDED Requirements

### Requirement: PLUGIN-24 Подписки и события Yii2

Yii2 plugin SHALL создавать event-вершины для статически разрешимых подписок
`Event::on` и `$obj->on`, связывать их с разрешимыми обработчиками через `handles`
и учитывать positional и named аргументы. Имена из констант и строк SHALL
сопоставляться по известному значению.

#### Scenario: Named подписка и handler

- **WHEN** Event::on получает class, name и handler именованными аргументами
- **THEN** граф содержит событие и handles на соответствующий метод обработчика

#### Scenario: Литерал и константа

- **WHEN** подписка использует строку, а trigger — константу с той же строкой
- **THEN** они сопоставляются как одно событие получателя

### Requirement: PLUGIN-25 Источники trigger в callers

Yii2 plugin SHALL связывать разрешимый instance или static trigger с возможными
обработчиками рёбрами calls с framework=yii2. Владельцем события SHALL быть класс
получателя, а не обязательно класс константы.

#### Scenario: Instance trigger

- **WHEN** `$this->on` подписывает метод и `$this->trigger` вызывает это событие
- **THEN** место trigger связано calls с обработчиком

#### Scenario: Статический trigger другого класса

- **WHEN** Event::trigger называет класс Payment из другого класса
- **THEN** вызов связан с обработчиком, зарегистрированным для Payment

#### Scenario: Trigger после выгрузки occurrence на диск

- **WHEN** PHP occurrence-рёбра выгружены в spill и instance или static trigger имеет известного обработчика
- **THEN** Yii2 сохраняет связь calls trigger → handler, как в in-memory режиме

### Requirement: PLUGIN-26 Снятие подписки без имитации runtime

Yii2 plugin SHALL создавать unsubscribes для разрешимого off, включая off без on.
Наличие off SHALL NOT удалять возможную связь trigger с зарегистрированным handler:
порядок и условия выполнения подписок статически не гарантируются.

#### Scenario: Register и unregister

- **WHEN** код содержит on и off для одной пары события и обработчика
- **THEN** граф содержит handles и unsubscribes и сохраняет возможный calls от trigger

#### Scenario: Только off

- **WHEN** известен off без соответствующего on
- **THEN** event-вершина существует и ребро unsubscribes не имеет отсутствующего источника
