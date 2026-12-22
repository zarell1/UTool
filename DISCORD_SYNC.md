# Синхронизация Discord ID для «Топа дня»

UTool собирает «Топ дня» локально и читает привязки `SteamID -> DiscordID` со скрытого листа `_discord_ids (bot)` в Google Таблице. На ПК пользователей ничего не кэшируется на диск и не требуется доступ к `discord.com`.

## 1. Настройка бота в Discord

1. Откройте [Discord Developer Portal](https://discord.com/developers/applications) и выберите своего бота.
2. В разделе Bot:
   - включите только **Server Members Intent** (`GUILD_MEMBERS`);
   - **Message Content Intent** и **Presence Intent** оставьте выключенными;
   - скопируйте токен бота (`DISCORD_BOT_TOKEN`).
3. Пригласите бота на сервер с **нулевыми правами** (`Permissions = 0`). Бот сможет только читать список участников.
4. Включите режим разработчика в Discord и скопируйте ID сервера (`DISCORD_GUILD_ID`).
5. При желании скопируйте ID ролей администрации через запятую (`DISCORD_ADMIN_ROLE_IDS`), чтобы ограничить поиск только участниками с этими ролями.

## 2. Настройка Google Service Account

1. В Google Cloud Console откройте проект UTool и включите **Google Sheets API**.
2. Создайте **Service Account** и скачайте JSON-ключ.
3. Откройте Google Таблицу и выдайте права **Редактор** на `client_email` из JSON-ключа.

## 3. Секреты в GitHub

В репозитории `zarell1/UTool` откройте **Settings -> Secrets and variables -> Actions** и добавьте:

- `DISCORD_BOT_TOKEN`: токен read-only бота.
- `DISCORD_GUILD_ID`: числовой ID Discord-сервера.
- `DISCORD_ADMIN_ROLE_IDS`: необязательно, ID админских ролей через запятую.
- `GOOGLE_SERVICE_ACCOUNT_JSON`: содержимое JSON-ключа Service Account целиком.
- `UTOOL_SPREADSHEET_ID`: ID Google Таблицы.

## 4. Первый запуск

1. Откройте вкладку **Actions -> Sync Discord IDs**.
2. Нажмите **Run workflow**.
3. После выполнения в таблице появится скрытый лист `_discord_ids (bot)` с колонками `SteamID`, `DiscordTag`, `DiscordID`, `DiscordUsername`, `UpdatedAtUtc`.

Дальше синхронизация запускается автоматически каждый час. Для нового администратора можно либо нажать **Run workflow**, либо вручную дописать его ID в лист `_discord_ids (bot)`.
