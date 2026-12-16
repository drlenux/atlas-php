# project-indexing Specification Delta

## ADDED Requirements

### Requirement: INDEX-12 Вложенные worktree вне основного индекса

Индекс кода, текстовый поиск и индекс документов основной папки SHALL NOT включать файлы linked worktree, лежащих внутри неё. Подмодули Git SHALL по-прежнему включаться.

#### Scenario: Worktree в папке проекта

- **WHEN** worktree лежит в `.worktrees/feature`, а `index.watch` равен `["."]`
- **THEN** его файлов нет среди источников, результатов `atlas_grep` и документов основной папки
