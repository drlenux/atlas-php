# Verification

2026-12-25, macOS. Образ не собирался и не публиковался; запуск в контейнере не проверялся, пути хоста проверены модульным тестом.

## Прежний код

- `a_moved_worktree_is_an_error_until_git_knows_its_place`: выбрана основная папка вместо ошибки.
- `a_submodule_in_a_folder_named_worktrees_belongs_to_the_project`: файла подмодуля нет в списке исходников.
- `SubmoduleNamedWorktrees`: `atlas-grep` не нашёл строку в подмодуле, хук назвал подмодуль worktree.

## После исправления

- `cargo test --locked` — 531 тест; `examples/atlas-grep_ast_test.py` — 29; rustfmt, Clippy и строгая проверка OpenSpec проходят.
- Репозиторий, созданный настоящим Git: подмодуль `worktrees/billing` не считается worktree; worktree после `mv` даёт ошибку, после `git worktree repair` выбирается.
