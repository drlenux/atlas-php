# Nested closure outline

## ADDED Requirements

### Requirement: MCP-15 Вызовы вложенных замыканий в outline

Service Layer SHALL включать вызовы из вложенных замыканий в outline внешнего метода,
сохраняя фактические места и цели вызовов.

#### Scenario: Вызов внутри локального closure

- **WHEN** метод создаёт closure, вызывающий `Wallet::deposit`, и агент запрашивает outline метода
- **THEN** секция calls содержит вызов `Wallet::deposit` из тела closure
