# atlas-runtime Specification Delta

## ADDED Requirements

### Requirement: RUNTIME-13 Одна версия образа

Файлы Compose, `.env.example` и документация установки SHALL указывать одну и ту же версию образа приложения.

#### Scenario: Версия обновлена не везде

- **WHEN** версия в `docker-compose.build.yml` отличается от версии в другом файле установки
- **THEN** проверка поставки завершается ошибкой и называет этот файл
