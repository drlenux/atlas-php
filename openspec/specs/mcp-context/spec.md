# mcp-context Specification

## Purpose
Определить поиск, чтение исходников, связный контекст, компактные ответы и свежесть индекса для MCP-агента.

## Requirements

### Requirement: MCP-15 Вызовы вложенных замыканий в outline

Service Layer SHALL включать вызовы из вложенных замыканий в outline внешнего метода,
сохраняя фактические места и цели вызовов.

#### Scenario: Вызов внутри локального closure

- **WHEN** метод создаёт closure, вызывающий `Wallet::deposit`, и агент запрашивает outline метода
- **THEN** секция calls содержит вызов `Wallet::deposit` из тела closure

### Requirement: MCP-04 Контекст опирается на мелкие вершины

При запросе контекста метода ответ SHALL включать связанные occurrence/branch через `contains` и их рёбра эффекта на границе глубины, без полного текста тела метода в metadata method-ноды.

#### Scenario: Исследование метода через MCP

- **WHEN** агент запрашивает контекст метода с depth >= 1
- **THEN** ответ позволяет определить исследуемый метод, его occurrence/branch и исходящие `calls`/`reads`/`writes`
- **AND** нода метода в ответе не содержит полного текста тела

### Requirement: MCP-05 Фильтр и пагинация поиска

Поиск через MCP SHALL принимать необязательный список kind вершин и возвращать только вершины этих kind. Поиск SHALL отдавать результаты страницами и вместе с каждой страницей возвращать курсор следующей страницы. Если совпадений больше нет, курсор SHALL быть пустым. Последовательный обход страниц SHALL вернуть каждое совпадение ровно один раз.

#### Scenario: Все записи поля по голому имени

- **WHEN** агент ищет `dep_tax_control` с kinds `write_site`, а мест чтения больше, чем размер страницы
- **THEN** выдача содержит только `write_site`
- **AND** обход по `next_cursor` возвращает все места записи без повторов
- **AND** на последней странице `next_cursor` пуст

#### Scenario: Недопустимый kind

- **WHEN** агент передаёт kind с символами вне `[a-z0-9_]`
- **THEN** запрос отклоняется как недопустимый

### Requirement: MCP-06 Компактная проекция вершин

Поиск через MCP SHALL возвращать вершины без тяжёлых полей metadata (`fingerprint`, `returns`, `imports`, `assignments`, `usages`, `body`, `source`) и SHALL сохранять идентификатор, kind, имя, span, доверие, ревизию и остальную metadata. Контекст через MCP SHALL по умолчанию возвращать ту же проекцию и SHALL возвращать полную metadata по явному запросу.

#### Scenario: Поиск захватывает метод

- **WHEN** поиск находит method с возвратами и импортами
- **THEN** вершина в ответе не содержит `returns` и `imports`
- **AND** содержит `revision` и `trust`, достаточные для `atlas_correct`

#### Scenario: Полный контекст по запросу

- **WHEN** агент запрашивает контекст с `detail: full`
- **THEN** вершины содержат полную metadata, включая `returns`

### Requirement: MCP-07 Направление и бюджет контекста

Контекст через MCP SHALL принимать направление обхода `both`, `in` или `out`. Branch- и occurrence-вершины SHALL NOT расходовать предел `max_nodes`; для них SHALL действовать отдельный предел того же размера. Входящие рёбра вершины SHALL обходиться раньше исходящих. Диагностика SHALL включаться в ответ только по явному запросу.

#### Scenario: Вызывающие метода

- **WHEN** агент запрашивает контекст метода с `direction: in` и depth 1
- **THEN** ответ содержит call_site вызывающих и их методы
- **AND** не содержит собственных occurrence-вершин метода

#### Scenario: Эффекты метода

- **WHEN** агент запрашивает контекст метода с `direction: out` и depth 1
- **THEN** ответ содержит собственные occurrence-вершины метода и цели их эффектов
- **AND** не содержит вызывающих

#### Scenario: Места чтения не вытесняют вызывающих

- **WHEN** метод содержит больше `read_site`, чем `max_nodes`, и имеет вызывающих
- **THEN** ответ с `direction: both` содержит всех вызывающих, если их число не превышает `max_nodes`
- **AND** число occurrence-вершин в ответе не превышает `max_nodes`

#### Scenario: Диагностика по запросу

- **WHEN** агент запрашивает контекст файла, у которого есть диагностика, без `include_diagnostics`
- **THEN** список диагностики в ответе пуст
- **AND** с `include_diagnostics: true` диагностика файла возвращается

### Requirement: MCP-08 Поиск по символу

Поиск через MCP SHALL поддерживать режим `symbol`. В нём совпадением считается только точное (без учёта регистра) имя объявления, его полное имя или имя члена у места вызова, чтения или записи, но не текст выражения.

#### Scenario: Упоминание в строке лога

- **WHEN** метод `processingGameTransaction` вызывается в двух местах, а ещё в одном месте его имя есть только в строке `Logger::writeInfo('processingGameTransaction…')`
- **THEN** поиск `symbol` с kinds `call_site` возвращает два места вызова
- **AND** поиск `text` также исключает упоминание только внутри строки лога

### Requirement: MCP-09 Честное усечение контекста

`truncated` SHALL быть `true` только тогда, когда пределы ответа не вместили найденные вершины или рёбра. Достижение глубины SHALL сообщаться отдельно полем `depth_limited`.

#### Scenario: Одна вершина

- **WHEN** агент запрашивает контекст метода с depth 0
- **THEN** `truncated` равно `false`
- **AND** `depth_limited` равно `true`, если у метода есть связи

### Requirement: MCP-10 Компактная структура и иерархия

Система SHALL предоставлять через MCP компактную структуру класса: предков, интерфейсы, трейты, наследников, реализации и члены одной строкой (строка, вид, имя, сигнатура, отметки происхождения). Для метода SHALL предоставляться переопределяемый метод и его переопределения.

#### Scenario: Класс модели

- **WHEN** агент запрашивает структуру класса с 3 методами и свойством из `@property`
- **THEN** ответ содержит 4 строки членов, и строка свойства отмечена `magic` и `annotation`
- **AND** ответ содержит родителя и наследников класса

#### Scenario: Реализации интерфейса

- **WHEN** агент запрашивает структуру интерфейса, который реализуют два класса
- **THEN** ответ перечисляет оба класса в `implementations`

#### Scenario: Переопределения метода

- **WHEN** агент запрашивает структуру метода, который переопределён в наследнике
- **THEN** ответ перечисляет переопределяющий метод в `overridden_by`

### Requirement: MCP-11 Свежесть индекса

Ответы поиска, контекста и структуры SHALL содержать время последней успешной публикации индекса, состояние индексации и признак изменений файлов, ещё не попавших в индекс.

#### Scenario: Правка файла ожидает индексации

- **WHEN** watcher заметил изменение файла, а задержка ещё не истекла
- **THEN** ответ содержит `changes_pending: true` и прежнее `indexed_at`

#### Scenario: Публикация

- **WHEN** публикация индекса завершилась
- **THEN** `indexed_at` равно времени этой публикации и сохраняется после перезапуска сервиса

### Requirement: MCP-12 Вызовы метода одной строкой

Структура метода через MCP SHALL содержать его исходящие вызовы и постановки в очередь и входящие вызовы, по одной строке на место вызова, со статусом распознавания.

#### Scenario: Что вызывает метод

- **WHEN** агент запрашивает структуру метода с тремя местами вызова, одно из которых ставит задачу в очередь
- **THEN** `calls` содержит три строки, а строка постановки в очередь помечена `⇒` и именем очереди

### Requirement: MCP-14 Symbol Owner::member для мест записи и чтения

В режиме `symbol` запрос вида `Owner::member` или `Owner::$member` (с необязательным namespace у Owner) SHALL находить occurrence sites (`write_site`, `read_site`, `call_site`), у которых имя члена совпадает с `member`, а `receiver_class` или `receiver_root_class` совпадает с Owner или оканчивается на `\Owner` (без учёта регистра).

#### Scenario: Запись поля по квалифицированному имени

- **WHEN** в индексе есть `write_site` с `member_name` `status` и `receiver_class` `common\models\Withdraw`
- **THEN** поиск `symbol` с query `Withdraw::$status` и kinds `write_site` возвращает этот site
- **AND** поиск `symbol` с query `common\models\Withdraw::status` и kinds `write_site` тоже возвращает его

### Requirement: Source text search via MCP
The system SHALL provide an MCP tool `atlas_grep` that searches live project source
files (including files with no graph nodes) for a non-empty query.

#### Scenario: Literal hit in config without graph nodes
- **WHEN** the agent calls `atlas_grep` with query `piastrixInvoiceRefund`
- **THEN** a hit in `common/config/params.php` is returned even if that file has no atlas nodes

#### Scenario: Empty completed search
- **WHEN** the query matches nothing and every intended file was scanned without error
- **THEN** `hits` is empty, `truncated` is false, `incomplete` is false

#### Scenario: Incomplete search is flagged
- **WHEN** at least one intended file is skipped for size or fails to read
- **THEN** the response lists it under `skipped` or `errors` and sets `incomplete` true

### Requirement: Grep feature parity essentials
`atlas_grep` SHALL support literal and regex queries, optional case-insensitive and
word-boundary matching, path prefix/glob filters, optional vendor inclusion, output
modes `content`, `files_with_matches`, and `count`, and cursor pagination.

#### Scenario: Match-centered snippet
- **WHEN** a matching line is longer than the snippet budget
- **THEN** the returned `text` includes the match itself, not only the line prefix

### Requirement: Source read via MCP
The system SHALL provide `atlas_read` to return a live line range by path or by
graph `entity_id` span, so agents do not need an external Read/sed after search.

#### Scenario: Read method body by entity id
- **WHEN** `atlas_read` is called with a method `entity_id`
- **THEN** the response contains the current file lines covering that node's span

### Requirement: withGrep does not hide text inside declarations
When `atlas_search` uses `withGrep`, suppression SHALL use matching occurrence-site
spans (`call_site`, `write_site`, `read_site`, `return_site`, `url_site`, `branch`)
and declaration start lines, not the full span of a class or method. Coverage SHALL
include matching nodes from every page, as defined by `withGrep appends only what atlas did not return`.

#### Scenario: Class node does not suppress inner comment match
- **WHEN** the page contains a `class` node spanning many lines and a comment inside
  that range matches the query
- **THEN** `withGrep` still returns that comment hit

### Requirement: Grep reports exclusions as counts
`atlas_grep` and `atlas_search` `withGrep` SHALL report files excluded by scope rules
(such as vendor exclusion) as a count per reason, and SHALL list individual files in
`skipped` only when skipping them makes the scan incomplete.

#### Scenario: Vendor files excluded by default
- **WHEN** the watched tree contains 3 vendor files and `include_vendor` is false
- **THEN** the response has `excluded.vendor_excluded` equal to 3, no `skipped` row with
  reason `vendor_excluded`, and `incomplete` false

#### Scenario: Oversized file still listed
- **WHEN** a file exceeds the size limit
- **THEN** it is listed in `skipped` and `incomplete` is true

### Requirement: Agent context expands member listings only for the root
MCP `atlas_context` SHALL follow outgoing `contains` and `available_via` edges only from
the requested entity. Owners reached through incoming membership edges SHALL be returned
without listing their members. The reviewer web context SHALL keep full expansion.

#### Scenario: Method context omits sibling members
- **WHEN** the agent requests `atlas_context` for a method whose class has other methods
- **THEN** the class node is returned and the sibling methods are not

#### Scenario: Class context member listing is superseded
- **WHEN** the agent requests `atlas_context` for a class
- **THEN** members are omitted and their number is reported as `omitted_members`

#### Scenario: Reviewer keeps full view
- **WHEN** the web interface requests context for the same method
- **THEN** sibling members of the owner class are returned as before

### Requirement: Text search matches whole identifiers
`atlas_search` mode `text` SHALL match the query only where its identifier-character edges
are not adjacent to other identifier characters. Mode `substring` SHALL keep plain substring
matching. The reviewer web search SHALL default to `substring`.

#### Scenario: Longer identifiers are not returned
- **WHEN** the agent searches `getUserBonus` in mode `text`
- **THEN** `getUserBonus` declarations and `->getUserBonus()` sites are returned and
  `getUserBonusCod` and `$targetUserBonus` are not

#### Scenario: Substring mode keeps partial matches
- **WHEN** the agent searches `UserBonus` in mode `substring`
- **THEN** `getUserBonus` and `getUserBonusCod` are returned

#### Scenario: Variable scope is not a match
- **WHEN** the agent searches `getUserBonus` and a `$this` variable is scoped to that method
- **THEN** the variable is not returned

#### Scenario: Punctuation edges need no boundary
- **WHEN** the agent searches `->pay(` in mode `text`
- **THEN** a site with expression `$w->pay()` is returned

### Requirement: Summary nodes omit derivable qualified names
Summary projections SHALL omit `qualified_name` when it equals the node `id` without the
leading `<kind>:` prefix.

#### Scenario: Method summary
- **WHEN** a summary includes node `method:A::pay` with qualified name `A::pay`
- **THEN** the serialized node has no `qualified_name`

### Requirement: Agent context omits declaration members
MCP `atlas_context` SHALL NOT list declaration members through `contains` or
`available_via`. The root SHALL still return its own occurrence sites, branches and local
variables, and the response SHALL report the number of omitted root members.

#### Scenario: Class context omits members
- **WHEN** the agent requests `atlas_context` for a class with four members
- **THEN** no member node is returned and `omitted_members` is 4

#### Scenario: Method context keeps its own sites
- **WHEN** the agent requests `atlas_context` for a method that contains a read site
- **THEN** the read site is returned

### Requirement: Agent context follows class hierarchy only from the root
MCP `atlas_context` SHALL follow `inherits`, `implements` and `uses_trait` edges only from
the requested entity, so a shared parent or trait does not list its other users.

#### Scenario: Parent without siblings
- **WHEN** the agent requests `atlas_context` for a class whose parent has other children
- **THEN** the parent is returned and its other children are not

### Requirement: MCP results are grep-style text
Every successful MCP tool result SHALL be plain text whose first line reports index
freshness. Node and grep results SHALL start with `path:line:` and SHALL carry kind, name,
resolution, conditions, remaining summary metadata, and the id and revision needed for
follow-up calls. The reviewer web API SHALL remain JSON.

#### Scenario: Search hit as a text line
- **WHEN** `atlas_search` returns a resolved call site at `common/models/BonusCod.php:399`
- **THEN** the result contains a line starting with `common/models/BonusCod.php:399: call_site`
  that includes `[resolved]`, its conditions as `if(...)` and `id=`

#### Scenario: Context edges reference listed nodes
- **WHEN** `atlas_context` returns an edge between two listed nodes
- **THEN** the edge line references them as `[n] -<kind>-> [m]`

#### Scenario: Web stays JSON
- **WHEN** the reviewer requests `/api/search`
- **THEN** the response is JSON with a `nodes` array

### Requirement: withGrep appends only what atlas did not return
`atlas_search` with `withGrep` SHALL run a text search over the source tree with the same
match rule as the search mode and SHALL omit lines covered by any atlas node that matches
the same query and kinds. The supplement SHALL be returned with the first node page or when
a grep cursor is given.

#### Scenario: Declaration line is not repeated
- **WHEN** atlas returns method `checkLifetime` declared at line 674 and grep finds line 674
- **THEN** line 674 is not in the grep supplement

#### Scenario: Coverage is not limited to the current page
- **WHEN** a call site matching the query is on the second atlas page
- **THEN** its line is not in the grep supplement of the first page

#### Scenario: Text mode grep matches whole identifiers
- **WHEN** the agent searches `BonusCod` in mode `text` with `withGrep`
- **THEN** a line containing only `BonusCodLogSearch` is not in the supplement

#### Scenario: Later node pages do not repeat the supplement
- **WHEN** the agent passes a node cursor without a grep cursor
- **THEN** the result has no grep supplement

### Requirement: Literal word grep is edge-aware
`atlas_grep` with `word` and a literal query SHALL require identifier boundaries only at
query edges that are identifier characters.

#### Scenario: Punctuation query with word
- **WHEN** `atlas_grep` searches literal `->pay(` with `word` true
- **THEN** a line `$w->pay();` is returned

### Requirement: Batched tool calls
The system SHALL provide `atlas_batch` that runs 1 to 10 atlas tool calls in order and returns
one text result with a section per call; a failing call SHALL produce an error section without
aborting the others.

#### Scenario: Two calls in one request
- **WHEN** the agent sends `atlas_batch` with an `atlas_outline` and an `atlas_grep` call
- **THEN** the result has one index line and sections `## [1] atlas_outline` and `## [2] atlas_grep`

#### Scenario: One failing call
- **WHEN** the second call names a missing entity
- **THEN** section 2 reports the error and section 1 still has its result

### Requirement: Grep scans every text file
`atlas_grep` and the `withGrep` supplement SHALL scan every non-binary file of the watched tree
that is not excluded by configuration, independent of analyzer file extensions.

#### Scenario: Shell script
- **WHEN** `deploy/run.sh` contains `aggregatorua` and the agent greps `aggregatorua` with
  `path_glob` `*.sh`
- **THEN** the hit in `deploy/run.sh` is returned

#### Scenario: Binary file
- **WHEN** a file contains a NUL byte
- **THEN** it is counted in `excluded.binary` and not reported as a match

#### Scenario: Glob class and negation
- **WHEN** `path_glob` is `["*.php", "!*/tests/*"]`
- **THEN** PHP files under `tests` directories are not scanned

### Requirement: Outline states empty requested sections
`atlas_outline` SHALL print `<section>: none` for every explicitly requested section that is
empty, and for empty `calls` and `called_by` of the default method outline.

#### Scenario: Interface method without callers
- **WHEN** the agent requests `sections:["called_by","overridden_by"]` for an interface method
  that nothing calls and one class implements
- **THEN** the result contains `called_by: none` and lists the implementing method under
  `overridden_by:`

### Requirement: Agent views exclude tests by default
MCP search, callers tree and outline callers SHALL leave out nodes under `.atlas/setup.yaml` `tests.paths`
unless `include_tests` is true, and SHALL say that tests were excluded.

#### Scenario: Test caller counted
- **WHEN** a method is called from production code and from a unit test
- **THEN** the callers tree lists the production caller and reports `excluded.tests=1`

### Requirement: Callers tree counts call levels
MCP `atlas_context` with direction `in` SHALL return callers as a tree where each level is one
call level, merging several sites of the same caller into one line.

#### Scenario: Three-level chain
- **WHEN** `C::c` calls `B::b` twice and `B::b` calls `A::a`, and the agent requests the
  callers of `A::a` with depth 2
- **THEN** the tree shows `B::b` under `A::a` and `C::c` with both lines under `B::b`

#### Scenario: Class usages
- **WHEN** the agent requests direction `in` for a class whose method is called from another class
- **THEN** the tree lists that method with the external caller

### Requirement: Text search ignores string literals
`atlas_search` mode `text` SHALL NOT match the query inside quoted string literals of names
and expressions.

#### Scenario: Log message mentions the method
- **WHEN** a call site `Logger::info('createFreeSpin failed')` exists
- **THEN** a text search for `createFreeSpin` does not return it

### Requirement: Union receivers type properties from every part
A property read on a receiver typed as a union SHALL be typed as the union of the property types
of every part that declares the property.

#### Scenario: Yii application request
- **WHEN** `$app` is typed `ConsoleApp|WebApp` and each declares `@property` `request` with its own
  request class, and code calls `$app->request->post()` that only the web request declares
- **THEN** the call resolves to the web request's `post`

### Requirement: Calls to undeclared members are marked
A call whose receiver classes are fully indexed SHALL be marked `undeclared` with the diagnostic
`undeclared_member` when no class, ancestor, trait, descendant, `__call` or attached Yii behavior
declares the method.

#### Scenario: Removed method
- **WHEN** `$wallet->checkCreateWager()` is called on `Wallet` and no class declares it
- **THEN** the call site is `undeclared` and the diagnostic code is `undeclared_member`

#### Scenario: Magic call
- **WHEN** the receiver class declares `__call`
- **THEN** the call is not marked `undeclared`

#### Scenario: Yii behavior method
- **WHEN** a Yii component attaches a behavior whose class declares the method
- **THEN** the call is not marked `undeclared`

### Requirement: Name-only callers are offered
Outline `called_by` and the callers tree SHALL list unresolved call sites with an unknown receiver
and the same member name as possible callers marked `unresolved: name only`, when at most three
declarations share that method name, and SHALL otherwise report their count.

#### Scenario: Untyped variable
- **WHEN** `$w->rareMethod()` has an unknown receiver and only `A::rareMethod` exists
- **THEN** `called_by` of `A::rareMethod` lists that site marked `unresolved: name only`

### Requirement: Grep leaves out tests and tool directories
`atlas_grep` SHALL leave out test paths unless `include_tests` is true and report
`excluded.tests`; `.idea` and `.vscode` SHALL never be scanned.

#### Scenario: Test match
- **WHEN** the only match is under `common/tests`
- **THEN** no hit is returned and `excluded.tests=1` is reported

### Requirement: MCP-13 Свежесть отдельных файлов

Блок `index` в ответах SHALL содержать `pending_paths` — файлы, изменённые после последней публикации, в том числе во время идущей сборки. `changes_pending` SHALL быть `true`, если этот список не пуст.

#### Scenario: Правка во время сборки

- **WHEN** файл изменён после начала сборки
- **THEN** во время сборки `changes_pending` равно `true`, а `pending_paths` содержит этот файл

### Requirement: MCP-01 Получение связного контекста

Система SHALL предоставлять MCP-доступ к данным атласа и возвращать связный участок карты вокруг запрошенной сущности, а не только изолированный объект. В зависимости от запроса контекст SHALL включать связанные вершины и рёбра, принадлежность, вызывающий код, сведения о ссылках и соответствующие возвраты с кодом. История Git в ответ SHALL NOT включаться. Формат ответа, глубина и предел размера определяются отдельно.

#### Scenario: Исследование метода через MCP

- **WHEN** агент запрашивает контекст метода
- **THEN** ответ позволяет определить исследуемый метод, его владельца, окружение и вызывающий код
- **AND** относящиеся к запросу связи и возвраты доступны в контексте
- **AND** поля Git-provenance в ответе отсутствуют

#### Scenario: Исследование от переменной через MCP

- **WHEN** агент запрашивает контекст переменной внутри метода
- **THEN** ответ позволяет связать переменную с методом, классом и относящимся к запросу окружением

### Requirement: MCP-02 Доверие в ответе

Система SHALL предоставлять уровни доверия вместе с относящимися к ним вершинами и рёбрами, чтобы агент мог различать результат анализатора, исправление агента и подтверждение разработчика. Доверие к вершине SHALL NOT заменять доверие к её связям.

#### Scenario: Разные уровни у вершины и ребра

- **WHEN** ответ содержит вершину уровня 3 и связанное с ней ребро уровня 1 или 2
- **THEN** для каждого объекта доступен его собственный уровень доверия
- **AND** связь не представляется подтверждённой разработчиком только на основании доверия к вершине

### Requirement: MCP-03 Исправление существующих данных атласа

Система SHALL позволять агенту через MCP сообщить об ошибочности существующих сведений и обновить существующую вершину или связь по правилам `knowledge-trust`. Исправление SHALL относиться к данным атласа, а не к изменению исходных файлов проекта. Создание и удаление объектов агентом не разрешены; состав допустимого обновления ребра определяется отдельно.

#### Scenario: Исправление сведений анализатора

- **WHEN** агент через MCP исправляет допустимые данные существующей вершины или связи уровня 1
- **THEN** исправление становится действующими данными уровня 2
- **AND** операция исправления атласа не изменяет исходные файлы проекта

#### Scenario: Попытка исправить подтверждённые данные

- **WHEN** агент через MCP пытается перезаписать данные уровня 3
- **THEN** подтверждённые данные не перезаписываются этим запросом

#### Scenario: Попытка создать или удалить объект

- **WHEN** агент через MCP пытается создать или удалить вершину либо ребро
- **THEN** такая операция не разрешается
