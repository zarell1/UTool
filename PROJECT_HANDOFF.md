# PROJECT_HANDOFF: UTool

## Краткий конспект
- О чём проект: настольное приложение для администраторов Garry's Mod (`UmbrellaRP`). Читает вывод консоли игры через нативный мост, сверяет и заполняет Google Таблицу («Рейтинг» и «Общая таблица»), формирует и копирует текст «Топа дня» для Discord.
- Стек: Rust (`utool-rs`, WebView2 / `wry` / `tao`), фронтенд в едином файле `GeneralApp.Wpf/Assets/app.html`, нативный C++ мост (`native/upstream`, `GeneralApp.Injector.Native`), GitHub Actions (сборка/релизы, подпись `table-config.json`, синхронизация Discord ID).
- Версионирование: четырёхкомпонентное `MAJOR.MINOR.BUILD.PATCH` из единого файла `VERSION`. Текущая версия: `1.1.101.1`.
- Ключевые файлы:
  - `utool-rs/src/google_sheets.rs`: OAuth, чтение/запись «Рейтинг» и «Общая таблица», откат, локальный генератор «Топа дня».
  - `utool-rs/src/bridge.rs`: консольный мост и парсер `ba info` (включая `[BAdmin]`).
  - `utool-rs/src/updates.rs`: автообновление приложения и проверка Ed25519-подписи `table-config.json`.
  - `GeneralApp.Wpf/Assets/app.html`: весь UI, блок «Топ дня», переключатель даты, сворачиваемая секция «План работы», сворачиваемый лог автоматизации.
  - `scripts/sync_discord_ids.py`, `.github/workflows/sync-discord-ids.yml`, `DISCORD_SYNC.md`: read-only синхронизация `SteamID -> DiscordID` в скрытый лист `_discord_ids`.
  - `config/table-config.json`: дефолтный конфиг листов, секция `dayReport` (`curatorRoleId`, `rewardMinPoints`, `discordIdsSheet`) и секция `workPlan` (`reportRoleIds`).
- Текущее состояние: опубликован релиз `1.1.101.1` (`zarell1/UTool` -> `zarell1/UTool-Releases`).

## Хронологический журнал

### 2026-12-21 (Antigravity)
- Изменено и добавлено:
  - `utool-rs/src/google_sheets.rs`: исправлена запись варнов/предов в «Общую таблицу» (`apply_common_discipline_writes`: сброс `TEXT`-формата на ячейках с `dataValidation` и запись через `values:batchUpdate` с `USER_ENTERED`, чтобы не появлялся апостроф `'` и сохранялись цвета чипов); добавлен локальный генератор «Топа дня» без `mnogoweb`, формула даты `moscow_report_date()` (`now_msk - 12h`), канонизация `canonical_steam_key`, парсер `parse_common_discord_rows` (`A1:Z1000`, защита от ложных заголовков) и `parse_discord_ids_sheet`, RAM-кэш на 60 сек, очистка состояния отчёта при откате рейтинга, сохранение `dayReport` в `save_table_visual_config`.
  - `utool-rs/src/updates.rs`, `config/table-config.json`: добавлен блок `dayReport` (`curatorRoleId: "1273038671997698122"`, `rewardMinPoints: 100`, `discordIdsSheet: "_discord_ids"`), включён в фингерпринт и diff (`"Итоги дня"`), усилена проверка Ed25519-подписи удалённого `table-config.json` и `https://` для `UTOOL_CONFIG_UPDATE_URL`.
  - `utool-rs/src/bridge.rs`: проброшены `section` и `tableRank` в результат `parse_game_info_text`.
  - `utool-rs/src/main.rs`: добавлена команда `day_report_default_date`, обновлены `finalize_day_report` и `copy_day_report` под передачу выбранной даты `YYYY-MM-DD`.
  - `utool-rs/src/win32.rs`: 5 повторов `OpenClipboard` с паузой 25 мс.
  - `scripts/sync_discord_ids.py`, `scripts/test_sync_discord_ids.py`, `.github/workflows/sync-discord-ids.yml`, `DISCORD_SYNC.md`: синхронизация Discord ID через read-only бота (`Permissions = 0`, `GUILD_MEMBERS`) в скрытый лист `_discord_ids`.
  - `GeneralApp.Wpf/Assets/app.html`: сохранение корневых полей `table-config.json`, полоса выбора даты `< DD.MM >` под «Топом дня», обновление «Топа дня» после обеих операций («Сверить» и «Заполнение»), сворачиваемая консоль автоматизации с ASCII Braille-спиннером (`⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`) и дедупликацией предупреждений Discord ID при копировании.
  - `C:\Users\Kolpak\.codex\AGENTS.md`, `C:\Users\Kolpak\.gemini\config\plugins\jack-kit\rules\AGENTS.md`, `D:\Utill\AgentKit\AGENTS.md`: добавлено правило ведения `PROJECT_HANDOFF.md`.
- Проверено (до правки сворачиваемой консоли):
  - `cargo test`: `22 passed; 0 failed`, 0 предупреждений.
  - `py scripts/test_sync_discord_ids.py`: `5 passed; 0 failed`.
  - `py smoke_test.py`: `Smoke tests passed.`
  - `anti_slop_cli.py check-text` (`DISCORD_SYNC.md`, `AGENTS.md`) и `check-ui` (`app.html`): `passed: true`.
  - В `discipline.log` подтверждены запуски `mode=USER_ENTERED`, `validated=64`, `cleared_text=0`.
- На чём остановились: консоль автоматизации переведена на чистый безрамочный стиль Claude с морфящейся SVG-иконкой (3 бегущие точки `• • •` в работе, плавно превращающиеся за `220ms` в `>_ :` / `>! :` / `>× :` по завершении), без пилюль, коробок, полосок и времени у правого края; простые действия (`Загрузка состава`, `Отмена`) выводятся одной строкой без вложенности.
- Следующий шаг: локальная проверка пользователем (устранение `'2/3`, «Топ дня», новая консоль, «План работы»), после подтверждения: коммит, push, настройка секретов для `Sync Discord IDs` и выпуск патча `1.0.100.1`.

### 2026-12-22 (Antigravity)
- Изменено и добавлено:
  - `utool-rs/src/google_sheets.rs`, `config/table-config.json`, `utool-rs/src/main.rs`: добавлена секция `workPlan.reportRoleIds`, сохранение `workPlan` в `save_table_visual_config`, чистый read-only расчёт `calculate_work_plan` (`work_plan_calculate`) по всему составу листа «Рейтинг» без записи в Google Таблицу (до первого заполнения за день считает прирост от колонки «Сегодня», после заполнения от «Вчера», пустую базу пропускает, отрицательную дельту прижимает к 0), IPC-метод `copy_plain_text`.
  - `GeneralApp.Wpf/Assets/app.html`: убраны скруглённые фоны при наведении в консоли автоматизации; анимация точек переведена на `r=1.35` без наследованной обводки, шаг `310ms` и 5 рисунков движения (`AUTO_DOT_PATTERNS`); под «Топом дня» добавлен сворачиваемый блок «План работы» с редактируемыми целями (`localStorage`), шкалами прогресса баллов и часов, счётчиками `-/+` для доп. целей («Телл-алл», «Приведи друга», «Отзывы»), кнопкой «Обновить данные», split-кнопкой «Скопировать отчёт» (`14:00`, `17:00`, `20:00`) и кнопкой «Закрыть смену» (при устаревших данных `>= 2 мин` сначала пересчитывает срез без записи в таблицу).
  - Автоматический пересчёт «Плана работы» подключён после успешных «Сверить» и «Заполнение» в `runAutomation()`.
  - Вторая правка UI «Плана работы» (`GeneralApp.Wpf/Assets/app.html`): формат процентов в плановых отчётах `14:00` / `17:00` / `20:00` переведён в компактную строку (`- Баллы: 450 / 404 (90%)`, `- Часы: 95 / 59:50 (63%)`); правая панель расширена (`clamp(255px, 28%, 310px)`), уплотнена высота строк «Топа дня» (`38px`) и `Скопировать отчёт` зафиксирована в одну строку (`white-space: nowrap`); стрелка сворачивания перенесена к правому краю (на место карандаша), карандаш поставлен рядом с «План работы»; выпадающий список времени заменён на фиксированное радиальное SVG-меню (`#work-plan-radial`).
  - Третья правка UI «Плана работы» (`GeneralApp.Wpf/Assets/app.html`): убрана отдельная форма `#work-plan-editor` и кнопка карандаша `#work-plan-edit-btn`; все 5 целей (`450`, `95:00` с редактируемыми минутами через `hoursGoalMin`, `5`, `2`, `5`) теперь всегда работают как безрамочные inline-поля (клик прямо по числу, сохранение по `Enter` или уводу фокуса, отмена по `Esc`); радиальное меню `#work-plan-radial` переведено в компактный полукруг, открывающийся вправо (`viewBox="-16 -62 78 124"`, сектора `14:00` сверху / `17:00` по центру / `20:00` снизу, радиусы `20..58`).
  - Управление запуском (`GeneralApp.Wpf/Assets/app.html`): в шапку «Автоматизация рейтинга» рядом с корзиной добавлены кнопки паузы/продолжения (`#automation-pause`, `||` <-> `▶`) и остановки (`#automation-stop`, `■`). Точки индикатора на паузе замирают; `checkAutomationControl` и `waitWithControl` (шаг `100ms`) встроены в `waitForConsoleCapture`, `collectGameResults`, `runAutomation` (`Заполнение`, `Сверить`) и `refreshWorkPlanData` (`Обновить данные`, `Закрыть смену`), включая проверку перед записью в Google Таблицу.
- Проверено:
  - `cargo test`: `25 passed; 0 failed`, 0 предупреждений.
  - `py smoke_test.py`: `Smoke tests passed.`
  - `anti_slop_cli.py check-ui` (`app.html`): `passed: true`, 0 нарушений.
  - `cargo build --release`: `exit 0`, в бинарник встроены `automation-pause`, `automation-stop`, `toggleAutomationPause`, `stopAutomationRun`, `AutomationStoppedError`.
  - `UTool.exe --self-test`: `exit 0`.
- На чём остановились: все изменения готовы локально в `D:\Utill\Codex\Utool\utool-rs\target\release\UTool.exe`, на GitHub ничего не отправлялось.
- Следующий шаг: проверка блока «План работы» пользователем в живом окне; при необходимости мелкая доводка UI, затем коммит и релиз после явного подтверждения.

### 2026-12-22 (Codex)
- Подключена почасовая синхронизация Discord ID через GitHub Actions. Первый успешный запуск 50937744881 сопоставил 32 из 32 записей.
- Скрытый лист переименован в `_discord_ids (bot)`, G1 очищена. Скрипт, Rust, конфигурация и DISCORD_SYNC.md обновлены в 0585ae8. Подписанная конфигурация 2026.12.22-0345 опубликована без выпуска приложения.
- Прошли 25 тестов Rust и 5 тестов Python. Запуск 50938663254 сохранил все 32 привязки без конфликтов. Проверено, что лист скрыт, дублей нет и G1 пуста.
- Осталось проверить упоминания в «Топе дня» после обновления конфигурации в UTool.

### 2026-12-22 (Codex, 1.1.101.1)
- В a3182e9 объединил управление автоматизацией. Левый клик ставит на паузу и возобновляет работу. Правый клик или Shift+Enter останавливает запуск.
- Проверены обработчики в Edge, 25 тестов Rust, smoke-тесты и UI. Сборка 50940661279 опубликована. Проверены EXE, два ZIP и manifest.json. Конфигурация публикуется отдельно. Три старых релиза удалены, теги сохранены.
- Осталось проверить упоминания в живом отчёте после обновления локального конфига.
