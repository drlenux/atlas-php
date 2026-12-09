# Tasks

- [x] 1 Восстановить дизайн и спецификацию по proposal, реализации и тестам.
- [x] 2 Проверить десять сценариев `cargo test --locked --test yii2_events`.
- [x] 3 Проверить связь trigger → handler на изолированном индексе Slotor.
- [x] 4 Выполнить строгую валидацию и архивирование.

2026-12-09: 12 Rust-сценариев прошли; два spill-сценария сначала падали. Linux/Slotor после исправления: outline HandlePayPlace::onSuccessDeposit содержит PayPlace::triggerAfterSuccessDeposit (L94). Результаты и границы — docs/spec-review-2026-12-09.md.
