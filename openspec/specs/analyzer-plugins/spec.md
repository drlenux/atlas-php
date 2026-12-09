# analyzer-plugins Specification

## Purpose
Определить наблюдаемое поведение нативных языковых и фреймворковых плагинов, вывод типов и границы статического анализа.

## Requirements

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

### Requirement: PHP-FINE-01 Эмиссия мелких вершин

Нативный PHP-плагин SHALL при анализе тела функции/метода создавать вершины `branch` и occurrence (`call_site`, `write_site`, `read_site`, `return_site`) согласно `code-graph`, и SHALL NOT помещать полный текст тела в metadata method/function.

#### Scenario: Fixture с веткой и вызовом

- **WHEN** анализируется метод с `if` и вызовом внутри ветки
- **THEN** снимок содержит `branch` и `call_site`
- **AND** method-нода не содержит ключей `body` и `source`

### Requirement: PHP-FINE-02 Комментарии как источник нод

Нативный PHP-плагин SHALL сохранять spans комментариев при лексическом разборе и SHALL пытаться извлечь из них объявления и occurrence при наличии PHP-сигналов (`$`, `->`, `::`, `function`, `class`, `return`). Извлечённые вершины SHALL иметь `commented: true`. Ошибка разбора отдельного комментария SHALL NOT срывать индексацию файла.

#### Scenario: Строчный комментарий с вызовом

- **WHEN** в теле метода есть строка `// $wallet->charge(1);`
- **THEN** создаётся occurrence с `commented: true`
- **AND** остальной анализ файла завершается успешно

### Requirement: PLUGIN-08 Типы из PHPDoc с отметкой происхождения

PHP-анализатор SHALL использовать типы и члены из PHPDoc (`@var`, `@param`, `@return`, `@property`, `@property-read`, `@property-write`, `@method`, `@template`), если код не даёт информативного типа или аннотация уточняет тот же класс. Каждая связь, найденная через тип, зависящий от аннотации, SHALL иметь `resolution` `annotated` и `type_source` `annotation`. Связь, найденная только через типы из кода, SHALL иметь `resolution` `resolved` и `type_source` `code`. Если тип из кода противоречит аннотации, SHALL использоваться тип из кода.

#### Scenario: Локальная аннотация переменной

- **WHEN** в методе стоит `/** @var UserBonus $userBonus */`, затем `$userBonus = $freespin->userBonus;` и `$userBonus->updateWagerByTime();`, а тип `$freespin->userBonus` из кода неизвестен
- **THEN** ребро `calls` ведёт к `UserBonus::updateWagerByTime`
- **AND** у ребра `resolution` равно `annotated`, а `type_source` — `annotation`

#### Scenario: Свойство из докблока класса

- **WHEN** у класса `Freespin` есть `@property MaxWinUserBonus $maxWinUserBonus` и код вызывает `$freespin->maxWinUserBonus->getAllowedAmountToDep()`
- **THEN** существует вершина `property:Freespin::$maxWinUserBonus` с `magic: true` и `type_source: annotation`
- **AND** вызов распознан к `MaxWinUserBonus::getAllowedAmountToDep` с `resolution` `annotated`

#### Scenario: Метод из докблока класса

- **WHEN** у класса `yii\redis\Connection` есть `@method mixed exists($key, ...$keys)`, но нет объявленного метода `exists`, и код вызывает `$redis->exists('k')` на получателе этого класса
- **THEN** существует вершина `method:yii\redis\Connection::exists` с `magic: true` и `type_source: annotation`
- **AND** вызов распознан к ней с `resolution` `annotated`
- **AND** объявленный в PHP метод с тем же именем заменяет тег `@method`

#### Scenario: Код важнее аннотации

- **WHEN** переменной присвоено `new A()`, а аннотация говорит `@var B $x`
- **THEN** вызов `$x->run()` распознан к `A::run` с `resolution` `resolved`

#### Scenario: Тип из кода без аннотаций

- **WHEN** параметр объявлен как `A $a` и вызывается `$a->run()`
- **THEN** у ребра `resolution` равно `resolved`, а `type_source` — `code`

### Requirement: PLUGIN-09 Объединения, массивы и обобщения

Поиск метода и свойства SHALL рассматривать каждый класс из объединения типов, без `null`, `false` и скаляров. Тип элемента массива `X[]` SHALL передаваться переменной `foreach`. Возврат `static` и `$this` SHALL заменяться типом получателя, параметр `@template` — аргументом обобщения получателя.

#### Scenario: Цепочка ActiveQuery

- **WHEN** `ActiveRecord::find()` возвращает `ActiveQuery<static>`, `Query::where()` — `$this`, `ActiveQuery::one()` с `@template T` — `T|null`, а код пишет `$w = Wallet::find()->where([])->one(); $w->deposit(1);`
- **THEN** вызов `deposit` распознан к `Wallet::deposit` с `resolution` `annotated`

#### Scenario: Тип с null

- **WHEN** параметр объявлен `?A $a` и вызывается `$a->run()`
- **THEN** вызов распознан к `A::run` с `resolution` `resolved`

#### Scenario: Перебор массива объектов

- **WHEN** параметр аннотирован `@param A[] $items` и в `foreach ($items as $item)` вызывается `$item->run()`
- **THEN** вызов распознан к `A::run` с `resolution` `annotated`

### Requirement: PLUGIN-10 Члены фреймворка в выводе типов

Framework-плагин SHALL иметь возможность до анализа тел функций добавить классам свойства, тип которых он устанавливает по коду или конфигурации. Языковой плагин SHALL использовать их при выводе типов переменных и цепочек. Такие свойства SHALL иметь `type_source` `framework`, признак фреймворка и вид доказательства. Объявленное в языке свойство SHALL быть важнее члена фреймворка, а член фреймворка — важнее аннотации.

#### Scenario: Связь hasOne через переменную

- **WHEN** у ActiveRecord-класса `Freespin` есть `getMaxWin()` с `return $this->hasOne(MaxWin::class, ['freespin_id' => 'id']);` и код пишет `$m = $freespin->maxWin; $m->getAllowed();`
- **THEN** существует свойство `Freespin::$maxWin` с типом `MaxWin|null`, `type_source` `framework`, `framework_evidence` `relation` и ребром `implemented_by` к `getMaxWin`
- **AND** вызов `getAllowed` распознан к `MaxWin::getAllowed` с `resolution` `resolved`

#### Scenario: Связь hasMany в foreach

- **WHEN** `getBonuses()` возвращает `$this->hasMany(UserBonus::class, [...])->inverseOf('freespin')` и код перебирает `foreach ($freespin->bonuses as $b) { $b->update(); }`
- **THEN** вызов `update` распознан к `UserBonus::update`

#### Scenario: Условный геттер

- **WHEN** геттер содержит `if` или возвращает `hasOne($class, …)` с переменной
- **THEN** свойство связи не создаётся

#### Scenario: Компонент приложения через переменную

- **WHEN** конфиг содержит `'components' => ['redis' => ['class' => 'yii\redis\Connection']]` и код пишет `$redis = Yii::$app->redis; $redis->get('k');`
- **THEN** существует свойство `yii\base\Application::$redis` с `framework_evidence` `component`
- **AND** вызов `get` распознан к `yii\redis\Connection::get`

#### Scenario: Неустановленная конфигурация компонента

- **WHEN** хотя бы один конфиг задаёт `components` динамически
- **THEN** свойства компонентов не создаются, и прежняя диагностика `ambiguous_component` сохраняется
- **AND** диагностика `dynamic_component_map` указывает файл и строку динамической карты

#### Scenario: Локальный конфиг без class

- **WHEN** `main.php` задаёт `redis` с `class`, а `main-local.php` задаёт `redis` только с `hostname` и `port`
- **THEN** свойство `redis` имеет класс из `main.php`

#### Scenario: Компонент с разными классами

- **WHEN** два конфига задают компоненту `mailer` разные классы с методом `send`
- **THEN** вызов `$mailer->send()` после `$mailer = Yii::$app->mailer` имеет `resolution` `candidate` и обе цели в кандидатах

### Requirement: PLUGIN-11 Захваченные переменные замыканий

Замыкание SHALL получать типы переменных `use (...)` (для стрелочной функции — всех переменных области) из места определения.

#### Scenario: Кошелёк в замыкании

- **WHEN** метод принимает `Wallet $wallet` и определяет `function (int $x) use ($wallet) { $wallet->deposit($x); }`
- **THEN** вызов `deposit` распознан к `Wallet::deposit` с `resolution` `resolved`

### Requirement: PLUGIN-12 Константы классов

Константы классов, интерфейсов и `case` перечислений SHALL быть вершинами `constant`. Обращение `X::NAME` SHALL давать `reads` к константе с учётом родителей и интерфейсов или `constant_access` без цели, если константа не найдена. Обращение `X::class` SHALL NOT создавать рёбер доступа.

#### Scenario: Статус бонуса

- **WHEN** код читает `UserBonus::STATUS_END`, а класс объявляет `const STATUS_END = 3`
- **THEN** ребро `reads` ведёт к `constant:…UserBonus::STATUS_END` со значением `3`
- **AND** рёбер `property_access` для этого выражения нет

### Requirement: PLUGIN-13 Постановка задачи в очередь Yii2

Вызов `push($job)` метода очереди `yii\queue\Queue` (единственной цели или всех кандидатов) SHALL связываться ребром `dispatches` с методом `execute` класса первого аргумента, с именем компонента очереди. Ребро `calls` SHALL хранить типы аргументов с происхождением.

#### Scenario: Игровая транзакция

- **WHEN** код вызывает `Yii::$app->queueGame->push(new GameProcess([...]))`
- **THEN** у `GameProcess::execute` есть входящее ребро `dispatches` с `queue` `queueGame`

#### Scenario: Неизвестная задача

- **WHEN** в `push` передана переменная без известного класса
- **THEN** ребро `dispatches` не создаётся

### Requirement: PLUGIN-14 Класс запроса модели Yii

Вызов `X::find()` для ActiveRecord-модели `X` SHALL давать точный тип `Q<X>`, где `Q` — класс запроса из `find()` модели или её предков (по умолчанию `yii\db\ActiveQuery`). Цель вызова SHALL оставаться настоящим методом `find`. Методы, возвращающие `$this`/`static`, SHALL сохранять точность, поэтому вызовы на результате не получают кандидатов из других классов запросов.

#### Scenario: Модель с запросом по умолчанию

- **WHEN** в проекте есть классы запросов, переопределяющие `one()`, а код пишет `$g = Game::find()->where([])->one(); $g->play();`
- **THEN** `one()` распознан к `yii\db\ActiveQuery::one` без кандидатов
- **AND** `play()` распознан к `Game::play`

#### Scenario: Модель со своим классом запроса из библиотеки

- **WHEN** `User` наследует библиотечную модель, чей `find()` возвращает `UserQuery` без параметра модели, а код пишет `$u = User::find()->where([])->one(); $u->getWallet()->deposit(1);`
- **THEN** `getWallet()` и `deposit()` распознаны

### Requirement: PLUGIN-15 Встроенные классы PHP

Вызов метода встроенного класса PHP из таблицы (в том числе через наследника из индекса) SHALL получать `resolution` `external`, имя встроенного метода и его тип возврата и SHALL NOT давать диагностику `unresolved_call`.

#### Scenario: Сообщение исключения

- **WHEN** код пишет `catch (\yii\base\Exception $ex) { $m = $ex->getMessage(); }`, а `yii\base\Exception` наследует `\Exception`
- **THEN** вызов `getMessage` имеет `resolution` `external` и `builtin` `Exception::getMessage`
- **AND** `$m` имеет тип `string`

### Requirement: PLUGIN-16 Вывод типа возврата из тела для вызывающих

Если у метода нет informative declared/`@return` типа, анализатор SHALL вывести тип возврата из его body-returns и SHALL использовать его при разрешении вызовов в других функциях того же анализа.

#### Scenario: Фабрика без PHPDoc

- **WHEN** `Wallet::findOrCreate` не объявляет тип возврата и не имеет `@return`, а тело возвращает `Wallet`, и код пишет `$w = Wallet::findOrCreate(1, 'CP'); $w->deposit(1);`
- **THEN** вызов `deposit` распознан к `Wallet::deposit`

#### Scenario: Геттер с бесполезным `@return object`

- **WHEN** `User::getWallet` имеет `@return object` (или `@return object Wallet`), тело возвращает результат `getWallets()->…->one()`, а `getWallets` — relation `hasMany(Wallet::class)`, и код пишет `$w = $user->getWallet('CP'); $w->deposit(1);`
- **THEN** вызов `deposit` распознан к `Wallet::deposit`

### Requirement: PLUGIN-17 Тип возврата relation-геттера Yii

Для метода `getX`, из которого фреймворк вывел связь `hasOne`/`hasMany` к классу `Related`, вызов `$model->getX()` SHALL давать точный тип `yii\db\ActiveQuery<Related>` (цель вызова остаётся настоящим методом). Цепочка `->one()` / `->all()` SHALL получать модель / массив моделей.

#### Scenario: hasMany затем one

- **WHEN** `User::getWallets` возвращает `$this->hasMany(Wallet::class, …)`, а код пишет `$w = $user->getWallets()->andWhere([])->one(); $w->deposit(1);`
- **THEN** `getWallets()` уточнён к `ActiveQuery<Wallet>`
- **AND** `deposit` распознан к `Wallet::deposit`

### Requirement: PLUGIN-18 Return замыкания через mixed/callable-обёртку

Если вызов метода имеет не informative declared/`@return` (например `mixed`) и среди аргументов есть замыкание, анализатор SHALL типизировать результат вызова типом возврата этого замыкания.

#### Scenario: useMaster с use ($id)

- **WHEN** `Connection::useMaster` имеет `@return mixed`, а код пишет `$withdraw = $db->useMaster(function () use ($id) { return Withdraw::findOne($id); }); $withdraw->status = 1;`
- **THEN** запись распознана как `writes` к `property:…Withdraw::$status` (не `property_access` с `unknown`)

### Requirement: PLUGIN-19 class-string и динамический new

`@return class-string<T>` SHALL сохранять T (не схлопываться в `string`). `new $var` при типе переменной `class-string<T>` SHALL типизировать экземпляр как T. Чтения `Other::CONST` в RHS class-const SHALL попадать в граф как `reads`.

#### Scenario: gaminatorFamilyClass затем initGame

- **WHEN** резолвер возвращает `class-string<Gaminator>`, а код пишет `$c = Resolver::family(); $a = new $c([]); $a->initGame($game);`
- **THEN** вызов связан с `Gaminator::initGame` (не `unresolved` с receiver `…\$c`)

#### Scenario: MAP ключи-константы

- **WHEN** `private const MAP = [Keys::AGGREGATORUA => …]`
- **THEN** существует `reads` с `constant:…::MAP` на `constant:…Keys::AGGREGATORUA`

### Requirement: PLUGIN-20 Class-const MAP keys as read_site

Чтение `Other::CONST` в RHS `private const MAP = […]` SHALL публиковать `read_site` (и `reads` на целевую константу), чтобы поиск по `kinds:["read_site"]` находил строку инициализатора.

#### Scenario: KeeperKey in MAP

- **WHEN** `private const MAP = [KeeperKey::AGGREGATORUA => Foo::class]`
- **THEN** существует `read_site` со span на `KeeperKey::AGGREGATORUA` и `reads` к `constant:…KeeperKey::AGGREGATORUA`

### Requirement: PLUGIN-21 new from MAP class-string values

Значения `Foo::class` в class-const MAP SHALL сохраняться как `class_string_values`; присваивание `$c = self::MAP[$k]` SHALL давать union `class-string<…>`; `new $c` SHALL резолвить конструкторы этих классов.

#### Scenario: Factory forProvider

- **WHEN** MAP содержит `AggregatoruaFreespinProvider::class` и код делает `$class = self::MAP[$a]; return new $class($p);`
- **THEN** есть `calls` к `…AggregatoruaFreespinProvider::__construct` (как candidate среди значений карты)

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

### Requirement: PLUGIN-01 Расширяемый анализ

Механизм анализа SHALL поддерживать плагины для добавления других языков и расширений фреймворков. Первым плагином SHALL быть анализ PHP, вторым — расширяющий его плагин Yii 2. Плагины SHALL исполняться как нативные расширения Atlas, не как программы на исследуемом языке. Языковой и фреймворковый плагины SHALL регистрироваться отдельно; Yii 2 SHALL иметь явную зависимость от PHP. Будущие языки JavaScript, Go, Rust и Python добавляются через общий контракт без изменения Service Layer.

#### Scenario: Добавление поддержки языка или фреймворка

- **WHEN** требуется добавить анализ ещё одного языка или механизма фреймворка
- **THEN** система предоставляет плагинный механизм такого расширения

#### Scenario: Первые два плагина

- **WHEN** используется предусмотренный первоначальный набор анализаторов
- **THEN** PHP анализируется языковым плагином, а Yii 2 — плагином, расширяющим анализ PHP

#### Scenario: Независимое включение Yii 2

- **WHEN** включён PHP-плагин, а Yii 2 отключён через ENV
- **THEN** базовый PHP-граф строится без дополнительных выводов Yii 2

#### Scenario: Неизвестный плагин или отсутствующая зависимость

- **WHEN** ENV запрашивает незарегистрированный плагин либо Yii 2 без PHP
- **THEN** приложение отклоняет конфигурацию с объяснением ошибки до индексации

### Requirement: PLUGIN-02 Объектная модель PHP

Плагин PHP SHALL учитывать классы, методы, интерфейсы с разными реализациями, наследование, трейты, переопределения и фактические вызовы `parent`, в том числе в конструкторах. Доступность метода через родителя или трейт SHALL различаться с его объявлением, переопределением и вызовом. Точное представление интерфейсов и трейтов в графе определяется отдельно.

#### Scenario: Метод трейта доступен нескольким классам

- **WHEN** несколько классов используют метод трейта и один из них переопределяет этот метод
- **THEN** анализ учитывает доступность метода и различие реализации у класса с переопределением

#### Scenario: Конструктор вызывает родительский конструктор

- **WHEN** переопределённый конструктор содержит `parent::__construct(...)`
- **THEN** обращение к родительскому конструктору учитывается как фактический вызов отдельно от наследования

#### Scenario: Переопределение без вызова родителя

- **WHEN** метод переопределён без обращения к родительской реализации
- **THEN** само переопределение не считается вызовом родительского метода

### Requirement: PLUGIN-03 Переменные возвраты и магия PHP

Плагин PHP SHALL учитывать переменные, типы, возвраты с относящимися к ним условиями, магические методы и свойства. Сведения о переменных и возвратах SHALL соответствовать `code-graph` и `return-analysis`; версии PHP, парсер и точные границы поддержки конструкций определяются отдельно.

#### Scenario: Анализ значений и возвратов PHP

- **WHEN** PHP-метод содержит переменные и возвраты в разных ветвях
- **THEN** результат включает сведения о переменных, типах и отдельных возвратах с условиями согласно соответствующим спецификациям

#### Scenario: Магическое обращение PHP

- **WHEN** код использует магические методы или свойства PHP в согласованной области поддержки плагина
- **THEN** анализ учитывает соответствующий механизм магического обращения

### Requirement: PLUGIN-04 Механизмы Yii 2 и зависимости

Плагин Yii 2 SHALL расширять анализ PHP сведениями о механизмах фреймворка, включая магические свойства и методы, и помогать раскрывать механизм таких обращений. Система SHALL учитывать соответствующую реализацию, даже если она находится в `vendor`. Полное индексирование `vendor`, компактный индекс и разбор по запросу не выбраны как обязательная стратегия.

#### Scenario: Магическое свойство реализовано в vendor

- **WHEN** код приложения обращается к магическому свойству Yii 2, механизм которого реализован в зависимости внутри `vendor`
- **THEN** анализ может учитывать эту реализацию и раскрывать механизм обращения
- **AND** расположение вне файлов приложения само по себе не исключает нужные сведения из анализа

#### Scenario: Магический метод Yii 2

- **WHEN** обращение к методу обеспечивается механизмом Yii 2 в согласованной области поддержки плагина
- **THEN** плагин расширяет сведения PHP контекстом механизма этого обращения

### Requirement: PLUGIN-05 Сохранение семантики составных PHP-выражений

Плагин PHP SHALL структурно разбирать приведения `(int)`, `(bool)`, `(string)`, `(object)`, полные и сокращённые тернарные выражения, `??`, чтение и запись элементов массива, составное присваивание `+=` и их сочетания с цепочками вызовов, массивами и nullsafe-доступом в пределах настроенной версии PHP. Приоритет, ассоциативность и границы операндов SHALL соответствовать этой версии PHP. Обёртка выражения SHALL NOT приводить к потере вложенного вызова, доступа к свойству или использования переменной. Синтаксически установленный вызов SHALL сохраняться в графе с исходным расположением даже при неизвестном target; неизвестный target SHALL NOT заменяться выдуманной реализацией.

#### Scenario: Приведение типа вокруг цепочки Yii

- **WHEN** анализируется `$userId = (int)Yii::$app->request->post('userId')`
- **THEN** граф сохраняет вызов `post` и цепочку получателя, присутствующие в варианте без `(int)`
- **AND** тип результата приведения фиксируется как `int`, даже если возвращаемое значение `post` неизвестно
- **AND** приведение не порождает `analysis_limitation` для `::`, `->` или фрагментов цепочки
- **AND** это поведение сохраняется для `(bool)` и `(string)` с соответствующим типом результата

#### Scenario: Условные выражения и порядок вычисления

- **WHEN** метод содержит `$ok ? loadA() : loadB()`, `$value ?: fallback()` или `$value ?? fallback()`
- **THEN** вызовы и использования переменных сохраняются с условиями соответствующих ветвей
- **AND** левый операнд сокращённого тернарного выражения учитывается один раз, а вызовы альтернатив не объявляются безусловно выполняемыми
- **AND** диагностик неизвестной семантики только из-за `?`, `:` или `??` нет

#### Scenario: Элементы массива и составное присваивание

- **WHEN** метод содержит `$id = $data['id']`, `$deleted['counter'] = Counter::deleteAll($filter)` и `$deletedTotal += Counter::deleteAll($filter)`
- **THEN** граф сохраняет чтение контейнера и индекса, запись элемента и использование/обновление переменной при `+=`
- **AND** каждый синтаксический вызов `deleteAll` представлен ровно один раз с правильным расположением
- **AND** неизвестное значение элемента остаётся неизвестным без потери структуры выражения и без `analysis_limitation` только из-за `[]` или `+=`

#### Scenario: Приведение вложенного массива к объекту

- **WHEN** анализируется `(object)['status' => $ok ? 'valid' : 'invalid', 'applicant' => (object)['id' => $user?->id ?? fallback()], 'document_id' => $documentId ?: ('sim-' . $uid)]`
- **THEN** ключи, значения, границы элементов, условия и вложенный вызов сохраняются без смешивания соседних элементов массива
- **AND** результат внешнего выражения имеет тип `object`, nullsafe-доступ не считается безусловным обращением к объекту
- **AND** массив не разбивается на каскад неизвестных фрагментов `=>`, `,` и `:`

### Requirement: PLUGIN-06 Локализованные диагностики и честная неполнота

При корректном, но ещё неподдержанном синтаксисе плагин SHALL выдавать `analysis_limitation`, привязанную к исходной конструкции. Одна первичная причина SHALL NOT порождать каскад диагностик для служебных токенов и вложенных обёрток одной конструкции. Независимые ограничения SHALL оставаться различимыми. Анализ SHALL сохранять доступные факты поддерживаемых подвыражений без повторного учёта вызовов и SHALL NOT выдавать неполный разбор за доказанное отсутствие связей. Ошибки синтаксиса SHALL обрабатываться по INDEX-04, а не скрываться как успешный частичный разбор.

#### Scenario: Одна неподдержанная конструкция

- **WHEN** выражение содержит одну корректную конструкцию за пределами поддержки плагина
- **THEN** выдаётся одна диагностическая причина для этой конструкции с её исходным расположением
- **AND** не создаются отдельные сообщения для `::`, `->`, `:` и каждого охватывающего фрагмента по той же причине
- **AND** независимо распознанные вложенные вызовы сохраняются ровно один раз

#### Scenario: Несколько независимых ограничений

- **WHEN** метод содержит две независимые неподдержанные конструкции или разные проблемы на одной строке
- **THEN** каждая причина остаётся видимой; дедупликация только по пути и строке не скрывает вторую проблему

#### Scenario: Неполный разбор в MCP-контексте

- **WHEN** агент запрашивает контекст метода, разбор выражения которого был неполным
- **THEN** контекст содержит относящуюся к нему диагностику ограничения
- **AND** сохранённые декларации и известные связи доступны, но отсутствие остальных связей не представляется как доказанный результат полного анализа

### Requirement: PLUGIN-07 Разделение недоступных определений и дефектов разбора

Система SHALL различать отсутствие определения в текущем индексе (`unresolved_symbol`), неизвестную реализацию синтаксически установленного вызова (`unresolved_call`) и неподдержанную семантику выражения (`analysis_limitation`). Причина отсутствия определения SHALL указываться только при наличии подтверждающих данных. Само имя отсутствующего класса Yii SHALL NOT считаться доказательством выключенного vendor или ошибки приложения. Работа с зависимостями SHALL соблюдать PLUGIN-04, область индексации и запрет исполнения исследуемого кода.

#### Scenario: Определения Yii отсутствуют

- **WHEN** в графе нет определения `yii\web\Controller`, `yii\base\Component` или `yii\db\ActiveRecord`
- **THEN** диагностика сообщает об отсутствии определения в индексе, не утверждая, что класс отсутствует в работающем приложении
- **AND** вызовы сохраняются как unresolved, если их реализацию установить нельзя
- **AND** причина отсутствия не приписывается настройке vendor без проверки области, доступности и результата разбора исходников

#### Scenario: Доступная реализация в vendor

- **WHEN** `ATLAS_INCLUDE_VENDOR=true`, нужные исходники доступны в корне проекта, не исключены, успешно разобраны и иерархия однозначно определяет унаследованный метод
- **THEN** вызов, например `$this->render(...)` или `Model::deleteAll(...)`, связывается с соответствующим индексированным методом
- **AND** диагностика отсутствующего определения или unresolved-вызова для этой устранённой причины больше не выдаётся

#### Scenario: Vendor и ошибка выражения независимы

- **WHEN** один и тот же код с приведениями, тернарными выражениями и доступом к массиву анализируется с включённым и выключенным vendor
- **THEN** структура выражений и наличие вызовов соответствуют PLUGIN-05 в обоих режимах
- **AND** доступность определений влияет на разрешение target, но не на корректность синтаксического разбора выражения
