# Политика безопасности UTool

## Как сообщить об уязвимости

Если вы нашли проблему безопасности в UTool, откройте приватный Security Advisory в репозитории [zarell1/UTool](https://github.com/zarell1/UTool/security/advisories). Не публикуйте детали уязвимости, токены и ключи в открытых Issues до выхода исправления.

## Политика цифровой подписи (Code Signing Policy)

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

- Подписываются только сборки, собранные напрямую из этого репозитория в GitHub Actions (ветка `main` и теги релизов `v*.*.*`).
- Сторонние бинарники и локальные ручные сборки через SignPath не подписываются.
- Роли команды:
  - Author and Committer: [zarell1](https://github.com/zarell1)
  - Reviewer and Approver: [zarell1](https://github.com/zarell1)
- Каждый релизный файл также проверяется на целостность: `manifest.json` подписывается ключом Ed25519, а автообновление сверяет подпись и контрольную сумму SHA-256 пакета до замены исполняемого файла.

## Данные пользователя и Google OAuth

- Программа запрашивает доступ `https://www.googleapis.com/auth/spreadsheets` только для чтения и обновления одной настроенной таблицы по прямому действию пользователя.
- Токены Google OAuth хранятся только локально на компьютере пользователя и шифруются средствами Windows DPAPI.
- UTool не использует собственные промежуточные серверы для хранения пользовательских токенов или содержимого таблиц.
- Конфиденциальные параметры интеграции не хранятся в исходном коде.

## Официальный источник загрузок

Скачивайте UTool только со страницы релизов [zarell1/UTool-Releases](https://github.com/zarell1/UTool-Releases/releases).
