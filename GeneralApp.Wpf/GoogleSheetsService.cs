using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;

namespace GeneralApp.Wpf;

public sealed class GoogleSheetsService
{
    // Installed-app OAuth client: PKCE does not embed a client secret in the executable.
    private static string ClientId => Environment.GetEnvironmentVariable("UTOOL_GOOGLE_CLIENT_ID") ?? "";
    private static string ClientSecret => Environment.GetEnvironmentVariable("UTOOL_GOOGLE_CLIENT_SECRET") ?? "";
    private static string SpreadsheetId => Environment.GetEnvironmentVariable("UTOOL_SPREADSHEET_ID") ?? "";
    private const string Scope = "https://www.googleapis.com/auth/spreadsheets";
    private const string TokenEndpoint = "https://oauth2.googleapis.com/token";
    private static readonly HttpClient Http = new();
    private readonly string _tokenFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "UTool", "google-session.bin");
    private readonly string _undoFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "UTool", "rating-last-fill.json");
    private readonly string _visualConfigFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "UTool", "table-visual-config.json");
    private TokenState? _tokens;
    private string? _dailyReport;
    private DateTime _dailyReportDate;
    private DateTime? _lastRatingFillDate;

    public async Task<object> FinalizeDailyReportAsync(string resultsJson)
    {
        var reportDay = DateTimeOffset.UtcNow.ToOffset(TimeSpan.FromHours(3)).Date.AddDays(-1);
        if (_lastRatingFillDate != reportDay)
            throw new InvalidOperationException("Нет заполнения за текущий отчётный день. Старые игровые данные использовать нельзя.");
        var token = await GetAccessTokenAsync();
        using var results = JsonDocument.Parse(resultsJson);
        using var request = new HttpRequestMessage(HttpMethod.Post,
            "https://vps28282.mnogoweb.in/v1/finalize");
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        request.Content = new StringContent(JsonSerializer.Serialize(new { results = results.RootElement, date = reportDay.ToString("yyyy-MM-dd") }), Encoding.UTF8, "application/json");
        using var response = await Http.SendAsync(request);
        using var json = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        if (!response.IsSuccessStatusCode)
            throw new InvalidOperationException(json.RootElement.TryGetProperty("error", out var error)
                ? error.GetString() : "Сервис итогов недоступен.");
        var text = json.RootElement.GetProperty("text").GetString();
        var day = DateTime.ParseExact(json.RootElement.GetProperty("date").GetString()!, "yyyy-MM-dd", System.Globalization.CultureInfo.InvariantCulture);
        if (string.IsNullOrWhiteSpace(text)) throw new InvalidOperationException("Сервис вернул пустые итоги.");
        _dailyReport = text;
        _dailyReportDate = day;
        return new { ready = true, date = day.ToString("dd.MM"), alreadyProcessed = json.RootElement.GetProperty("alreadyProcessed").GetBoolean() };
    }

    public string GetDailyReportForCopy()
    {
        var yesterday = DateTimeOffset.UtcNow.ToOffset(TimeSpan.FromHours(3)).Date.AddDays(-1);
        if (_dailyReport is null || _dailyReportDate != yesterday)
            throw new InvalidOperationException("Сначала завершите заполнение рейтинга за вчера по Москве.");
        return _dailyReport;
    }
    private readonly System.Threading.SemaphoreSlim _refreshLock = new(1, 1);

    public GoogleSheetsService() => _tokens = LoadTokens();

    public Dictionary<string, object?> GetStatus() => BuildStatus(
        connected: HasPersistentSession,
        hasAccess: false,
        accessChecked: false,
        HasPersistentSession
            ? "Сессия сохранена. Доступ к таблице ещё не проверен."
            : "Подключите Google один раз, чтобы сохранить сессию.");

    public async Task<Dictionary<string, object?>> GetStatusAsync()
    {
        if (!HasPersistentSession) return GetStatus();

        try
        {
            var token = await GetAccessTokenAsync();
            var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}?fields=spreadsheetId";
            using var request = new HttpRequestMessage(HttpMethod.Get, url);
            request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
            using var response = await Http.SendAsync(request);
            await EnsureSpreadsheetResponseAsync(response);
            return BuildStatus(true, true, true,
                "Сессия восстановлена. Доступ к таблице подтверждён.");
        }
        catch (InvalidOperationException ex)
        {
            return BuildStatus(HasPersistentSession, false, true, ex.Message);
        }
        catch (HttpRequestException ex)
        {
            return BuildStatus(true, false, false,
                $"Сессия сохранена, но Google сейчас недоступен: {ex.Message}");
        }
        catch (TaskCanceledException)
        {
            return BuildStatus(true, false, false,
                "Сессия сохранена, но проверка доступа к Google превысила время ожидания.");
        }
    }

    private static Dictionary<string, object?> BuildStatus(
        bool connected, bool hasAccess, bool accessChecked, string message) => new()
    {
        ["configured"] = true,
        ["connected"] = connected,
        ["hasAccess"] = hasAccess,
        ["accessChecked"] = accessChecked,
        ["spreadsheetId"] = SpreadsheetId,
        ["message"] = message
    };

    private bool HasPersistentSession => _tokens is not null
        && !string.IsNullOrWhiteSpace(_tokens.RefreshToken)
        && _tokens.Scope == Scope;

    public async Task<Dictionary<string, object?>> SignInAsync()
    {
        using var listener = new HttpListener();
        var port = GetFreePort();
        var localCallback = $"http://127.0.0.1:{port}/";
        listener.Prefixes.Add(localCallback);
        try
        {
            listener.Start();
        }
        catch (HttpListenerException)
        {
            throw new InvalidOperationException("Не удалось открыть локальный OAuth-порт. Повторите попытку входа.");
        }

        var state = Base64Url(RandomNumberGenerator.GetBytes(32));
        var codeVerifier = Base64Url(RandomNumberGenerator.GetBytes(64));
        var codeChallenge = Base64Url(SHA256.HashData(Encoding.ASCII.GetBytes(codeVerifier)));
        var authUrl = "https://accounts.google.com/o/oauth2/v2/auth?" + Query(new Dictionary<string, string>
        {
            ["client_id"] = ClientId,
            ["redirect_uri"] = localCallback,
            ["response_type"] = "code",
            ["scope"] = Scope,
            ["access_type"] = "offline",
            ["prompt"] = "consent select_account",
            ["code_challenge"] = codeChallenge,
            ["code_challenge_method"] = "S256",
            ["state"] = state
        });

        Process.Start(new ProcessStartInfo(authUrl) { UseShellExecute = true });
        var contextTask = listener.GetContextAsync();
        if (await Task.WhenAny(contextTask, Task.Delay(TimeSpan.FromMinutes(3))) != contextTask)
            throw new InvalidOperationException("Время ожидания входа истекло.");

        var context = await contextTask;
        var query = context.Request.QueryString;
        await RespondAsync(context, query["error"] is null ? "Авторизация завершена. Можно закрыть вкладку." : "Авторизация отменена.");
        if (query["error"] is not null) throw new InvalidOperationException("Google отклонил авторизацию: " + query["error"]);
        if (query["state"] != state) throw new InvalidOperationException("Проверка безопасности OAuth не пройдена.");

        var code = query["code"] ?? "";
        if (string.IsNullOrWhiteSpace(code)) throw new InvalidOperationException("Google не вернул код авторизации.");
        _tokens = await ExchangeAuthorizationCodeAsync(code, codeVerifier, localCallback);
        SaveTokens(_tokens);
        return await GetStatusAsync();
    }

    public async Task<Dictionary<string, object?>> ReadRatingAsync()
    {
        var rows = await ReadRatingRowsAsync();
        var entries = ParseSmartRatingRows(rows);
        var people = entries.Select(entry => new Dictionary<string, object?>
        {
            ["row"] = entry.Row,
            ["hoursRow"] = entry.Slot.HoursRow,
            ["pointsRow"] = entry.Slot.PointsRow,
            ["section"] = entry.Section,
            ["rank"] = entry.Rank,
            ["nickname"] = entry.Nickname,
            ["steamId"] = entry.SteamId,
            ["warns"] = entry.Warns,
            ["reprimands"] = entry.Reprimands,
            ["yesterday"] = Cell(rows, entry.Slot.HoursRow - 1, entry.Slot.YesterdayCol),
            ["today"] = Cell(rows, entry.Slot.HoursRow - 1, entry.Slot.TodayCol)
        }).ToList();
        return new Dictionary<string, object?> { ["connected"] = true, ["people"] = people, ["count"] = people.Count };
    }

    public Dictionary<string, object?> GetUndoStatus()
    {
        var history = LoadUndoHistory();
        return new Dictionary<string, object?>
        {
            ["available"] = history.Count > 0,
            ["actions"] = history.Select(action => new Dictionary<string, object?>
            {
                ["id"] = action.Id,
                ["createdAt"] = action.CreatedAt,
                ["label"] = action.Label,
                ["cellCount"] = action.Cells.Count
            }).ToList()
        };
    }

    public Dictionary<string, object?> SignOut()
    {
        _dailyReport = null;
        _lastRatingFillDate = null;
        _tokens = null;
        if (File.Exists(_tokenFile)) File.Delete(_tokenFile);
        return GetStatus();
    }

    public async Task<Dictionary<string, object?>> ApplyAutomationResultsAsync(string payloadJson)
    {
        _dailyReport = null;
        _lastRatingFillDate = null;
        var reportDay = DateTimeOffset.UtcNow.ToOffset(TimeSpan.FromHours(3)).Date.AddDays(-1);
        using var payload = JsonDocument.Parse(payloadJson);
        if (payload.RootElement.ValueKind != JsonValueKind.Array) throw new InvalidOperationException("Некорректные результаты автоматизации.");
        var rows = await ReadRatingRowsAsync();
        var slots = ParseSmartRatingRows(rows).ToDictionary(e => e.Row, e => e.Slot);
        var carryUpdates = new List<object>();
        var updates = new List<object>();
        var hourRows = new HashSet<int>();
        var minFormatCol = int.MaxValue;
        var maxFormatCol = 0;
        var undo = new Dictionary<string, UndoCell>(StringComparer.Ordinal);
        void Update(string range, object value, int row, int column)
        {
            undo.TryAdd(range, new UndoCell(range, Cell(rows, row - 1, column)));
            updates.Add(ValueUpdate(range, value));
        }
        void CarryTodayToYesterday(int row, int yesterdayCol, int todayCol)
        {
            var yColLet = ColumnToLetters(yesterdayCol + 1);
            var range = $"'Рейтинг'!{yColLet}{row}";
            undo.TryAdd(range, new UndoCell(range, Cell(rows, row - 1, yesterdayCol)));
            carryUpdates.Add(ValueUpdate(range, DurationValue(Cell(rows, row - 1, todayCol))));
            hourRows.Add(row);
            minFormatCol = Math.Min(minFormatCol, Math.Min(yesterdayCol, todayCol));
            maxFormatCol = Math.Max(maxFormatCol, Math.Max(yesterdayCol, todayCol) + 1);
        }
        void CarryPointsTodayToYesterday(int row, int yesterdayCol, int todayCol)
        {
            var yColLet = ColumnToLetters(yesterdayCol + 1);
            var range = $"'Рейтинг'!{yColLet}{row}";
            undo.TryAdd(range, new UndoCell(range, Cell(rows, row - 1, yesterdayCol)));
            carryUpdates.Add(ValueUpdate(range, PointsValue(Cell(rows, row - 1, todayCol))));
        }
        var (collectHours, collectPoints) = ReadVisualCollectionFlags();
        foreach (var item in payload.RootElement.EnumerateArray())
        {
            var row = item.GetProperty("row").GetInt32();
            if (!slots.TryGetValue(row, out var slot)) continue;
            var tColLet = ColumnToLetters(slot.TodayCol + 1);
            if (collectHours)
            {
                var hoursText = Text(item, "hours");
                if (!string.IsNullOrWhiteSpace(hoursText))
                {
                    CarryTodayToYesterday(slot.HoursRow, slot.YesterdayCol, slot.TodayCol);
                    Update($"'Рейтинг'!{tColLet}{slot.HoursRow}", DurationValue(hoursText), slot.HoursRow, slot.TodayCol);
                }
            }
            if (collectPoints && slot.PointsRow is int pointsRow)
            {
                CarryPointsTodayToYesterday(pointsRow, slot.YesterdayCol, slot.TodayCol);
                Update($"'Рейтинг'!{tColLet}{pointsRow}", Number(item, "totalPoints"), pointsRow, slot.TodayCol);
            }
        }
        updates.InsertRange(0, carryUpdates);
        var pendingFile = _undoFile + ".pending";
        Directory.CreateDirectory(Path.GetDirectoryName(_undoFile)!);
        var undoAction = new UndoAction(Guid.NewGuid().ToString("N"), DateTimeOffset.Now, "Заполнение рейтинга", undo.Values.ToList());
        await File.WriteAllTextAsync(pendingFile, JsonSerializer.Serialize(undoAction));
        try
        {
            if (hourRows.Count > 0)
            {
                var fmtStart = minFormatCol < int.MaxValue ? minFormatCol : 13;
                var fmtEnd = maxFormatCol > fmtStart ? maxFormatCol : 15;
                await ApplyHourFormatsAsync(hourRows, fmtStart, fmtEnd);
            }
            await ApplyValueUpdatesAsync(updates);
            _lastRatingFillDate = reportDay;
            var history = LoadUndoHistory();
            history.Insert(0, undoAction);
            SaveUndoHistory(history.Take(20));
            File.Delete(pendingFile);
        }
        catch
        {
            File.Delete(pendingFile);
            throw;
        }
        return await ReadRatingAsync();
    }

    public async Task<Dictionary<string, object?>> UndoLastFillAsync(string actionId)
    {
        var history = LoadUndoHistory();
        var action = string.IsNullOrWhiteSpace(actionId)
            ? history.FirstOrDefault()
            : history.FirstOrDefault(item => item.Id.Equals(actionId, StringComparison.Ordinal));
        if (action is null) throw new InvalidOperationException("Выбранное заполнение больше недоступно для отмены.");
        var undo = action.Cells;
        undo = undo.Where(cell => IsRatingCellRange(cell.Range) || CommonDisciplineRange(cell.Range)).ToList();
        if (undo.Count == 0) throw new InvalidOperationException("Снимок последнего заполнения повреждён.");
        var hourRows = undo
            .Where(cell => IsRatingCellRange(cell.Range) && (HoursRow(cell.Range).HasValue || IsDurationFormatted(cell.Value)))
            .Select(cell => ExtractRowNumber(cell.Range))
            .Where(row => row.HasValue)
            .Select(row => row!.Value)
            .ToList();
        await ApplyHourFormatsAsync(hourRows);
        await ApplyValueUpdatesAsync(undo.Select(cell => ValueUpdate(cell.Range, RestoreValue(cell))).ToList());
        history.RemoveAll(item => item.Id.Equals(action.Id, StringComparison.Ordinal));
        SaveUndoHistory(history);
        return await ReadRatingAsync();
    }

    public Dictionary<string, object?> DeleteUndoAction(string actionId, string confirmation)
    {
        if (!confirmation.Trim().Equals("удалить", StringComparison.OrdinalIgnoreCase))
            throw new InvalidOperationException("Для удаления введите слово «удалить».");
        if (string.IsNullOrWhiteSpace(actionId))
            throw new InvalidOperationException("Не выбрано действие для удаления.");

        var history = LoadUndoHistory();
        var removed = history.RemoveAll(item => item.Id.Equals(actionId, StringComparison.Ordinal));
        if (removed == 0)
            throw new InvalidOperationException("Выбранное действие уже отсутствует в истории.");
        SaveUndoHistory(history);
        return GetUndoStatus();
    }

    private List<UndoAction> LoadUndoHistory()
    {
        if (!File.Exists(_undoFile)) return new();
        try
        {
            var json = File.ReadAllText(_undoFile);
            using var document = JsonDocument.Parse(json);
            var first = document.RootElement.ValueKind == JsonValueKind.Array && document.RootElement.GetArrayLength() > 0
                ? document.RootElement[0]
                : default;
            if (first.ValueKind == JsonValueKind.Object && first.TryGetProperty("Cells", out _))
                return JsonSerializer.Deserialize<List<UndoAction>>(json) ?? new();
            var cells = JsonSerializer.Deserialize<List<UndoCell>>(json) ?? new();
            return cells.Count == 0
                ? new()
                : new() { new UndoAction("legacy", File.GetLastWriteTimeUtc(_undoFile), "Предыдущее заполнение", cells) };
        }
        catch (JsonException)
        {
            return new();
        }
    }

    private void SaveUndoHistory(IEnumerable<UndoAction> history)
    {
        var actions = history.ToList();
        if (actions.Count == 0)
        {
            if (File.Exists(_undoFile)) File.Delete(_undoFile);
            return;
        }
        Directory.CreateDirectory(Path.GetDirectoryName(_undoFile)!);
        var tempFile = _undoFile + ".tmp";
        File.WriteAllText(tempFile, JsonSerializer.Serialize(actions));
        File.Move(tempFile, _undoFile, true);
    }

    public async Task<Dictionary<string, object?>> ApplyDisciplineResultsAsync(string payloadJson)
    {
        using var payload = JsonDocument.Parse(payloadJson);
        if (payload.RootElement.ValueKind != JsonValueKind.Array) throw new InvalidOperationException("Некорректные результаты автоматизации.");
        var rows = await ReadRowsAsync("'Общая таблица'!A1:Z300");
        var rowBySteamId = IndexCommonRosterRows(rows, out var duplicateSteamIds);
        if (duplicateSteamIds.Count > 0)
            throw new InvalidOperationException(
                $"Повторяющиеся SteamID в «Общей таблице»: {string.Join(", ", duplicateSteamIds)}. Таблица не изменена.");
        var updates = new List<DisciplineUpdate>();
        var missing = new List<string>();
        var invalid = new List<string>();
        foreach (var item in payload.RootElement.EnumerateArray())
        {
            var steamId = Text(item, "steamId");
            if (!rowBySteamId.TryGetValue(steamId, out var target))
            {
                missing.Add(Text(item, "nickname") is { Length: > 0 } nickname ? nickname : steamId);
                continue;
            }
            if (!TryDisciplineCount(item, "warns", out var warns)
                || !TryDisciplineCount(item, "reprimands", out var reprimands))
            {
                invalid.Add(Text(item, "nickname") is { Length: > 0 } nickname ? nickname : steamId);
                continue;
            }
            updates.Add(new DisciplineUpdate(target.Row, target.WarnsCol, $"{warns}/3"));
            updates.Add(new DisciplineUpdate(target.Row, target.ReprimandsCol, $"{reprimands}/3"));
        }
        if (missing.Count > 0) throw new InvalidOperationException($"Не найдены в «Общей таблице»: {string.Join(", ", missing)}. Таблица не изменена.");
        if (invalid.Count > 0) throw new InvalidOperationException($"Некорректные варны/преды (ожидается 0–3): {string.Join(", ", invalid)}. Таблица не изменена.");

        var undoAction = new UndoAction(
            Guid.NewGuid().ToString("N"),
            DateTimeOffset.Now,
            "Сверка варнов и предов",
            updates.Select(update => new UndoCell(
                $"'Общая таблица'!{ColumnToLetters(update.Column + 1)}{update.Row}",
                Cell(rows, update.Row - 1, update.Column))).ToList());
        await ApplyDisciplineUpdatesAsync(updates);
        var history = LoadUndoHistory();
        history.Insert(0, undoAction);
        SaveUndoHistory(history.Take(20));
        return await ReadRatingAsync();
    }

    private async Task ApplyDisciplineUpdatesAsync(List<DisciplineUpdate> updates)
    {
        if (updates.Count == 0) throw new InvalidOperationException("Нет распознанных данных для записи.");
        var valueUpdates = updates.Select(update => ValueUpdate(
            $"'Общая таблица'!{ColumnToLetters(update.Column + 1)}{update.Row}", update.Value)).ToList();
        await ApplyValueUpdatesAsync(valueUpdates, "RAW");
    }

    private async Task ApplyValueUpdatesAsync(List<object> updates, string valueInputOption = "RAW")
    {
        if (updates.Count == 0) throw new InvalidOperationException("Нет распознанных данных для записи.");
        var token = await GetAccessTokenAsync();
        var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}/values:batchUpdate";
        var body = JsonSerializer.Serialize(new { valueInputOption, data = updates });
        using var request = new HttpRequestMessage(HttpMethod.Post, url) { Content = new StringContent(body, Encoding.UTF8, "application/json") };
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var response = await Http.SendAsync(request);
        await EnsureSpreadsheetResponseAsync(response);
    }

    private async Task ApplyHourFormatsAsync(IEnumerable<int> rows, int startCol0 = 13, int endCol0 = 15)
    {
        var ratingSheetId = await GetSheetIdAsync("Рейтинг");
        var requests = rows.Distinct().Select(row => new
        {
            repeatCell = new
            {
                range = new { sheetId = ratingSheetId, startRowIndex = row - 1, endRowIndex = row, startColumnIndex = startCol0, endColumnIndex = endCol0 },
                cell = new { userEnteredFormat = new { numberFormat = new { type = "TIME", pattern = "[h]:mm:ss" } } },
                fields = "userEnteredFormat.numberFormat"
            }
        }).Cast<object>().ToList();
        if (requests.Count == 0) return;
        var token = await GetAccessTokenAsync();
        var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}:batchUpdate";
        using var request = new HttpRequestMessage(HttpMethod.Post, url)
        {
            Content = new StringContent(JsonSerializer.Serialize(new { requests }), Encoding.UTF8, "application/json")
        };
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var response = await Http.SendAsync(request);
        await EnsureSpreadsheetResponseAsync(response);
    }

    private async Task<int> GetSheetIdAsync(string title)
    {
        var token = await GetAccessTokenAsync();
        var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}?fields=sheets.properties(sheetId,title)";
        using var request = new HttpRequestMessage(HttpMethod.Get, url);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var response = await Http.SendAsync(request);
        await EnsureSpreadsheetResponseAsync(response);
        using var document = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        foreach (var sheet in document.RootElement.GetProperty("sheets").EnumerateArray())
        {
            var properties = sheet.GetProperty("properties");
            if (properties.GetProperty("title").GetString() == title)
                return properties.GetProperty("sheetId").GetInt32();
        }
        throw new InvalidOperationException($"В таблице не найден лист «{title}».");
    }

    private (bool CollectHours, bool CollectPoints) ReadVisualCollectionFlags()
    {
        if (!File.Exists(_visualConfigFile)) return (true, true);
        try
        {
            using var doc = JsonDocument.Parse(File.ReadAllText(_visualConfigFile, Encoding.UTF8));
            if (!doc.RootElement.TryGetProperty("sheets", out var sheets) || sheets.ValueKind != JsonValueKind.Object)
                return (true, true);

            JsonElement entry = default;
            if (!sheets.TryGetProperty("Рейтинг", out entry) || entry.ValueKind != JsonValueKind.Object)
            {
                foreach (var prop in sheets.EnumerateObject())
                {
                    if (prop.Value.ValueKind == JsonValueKind.Object &&
                        ((prop.Value.TryGetProperty("sources", out var s) && s.GetArrayLength() > 0) ||
                         (prop.Value.TryGetProperty("targets", out var t) && t.GetArrayLength() > 0)))
                    {
                        entry = prop.Value;
                        break;
                    }
                }
            }
            if (entry.ValueKind != JsonValueKind.Object) return (true, true);

            var hasHours = entry.TryGetProperty("collectHours", out var ch) && ch.ValueKind == JsonValueKind.True;
            var hasPoints = entry.TryGetProperty("collectPoints", out var cp) && cp.ValueKind == JsonValueKind.True;
            if (!hasHours && !hasPoints)
            {
                foreach (var propName in new[] { "sources", "targets" })
                {
                    if (!entry.TryGetProperty(propName, out var arr) || arr.ValueKind != JsonValueKind.Array) continue;
                    foreach (var item in arr.EnumerateArray())
                    {
                        var kind = item.ValueKind == JsonValueKind.Object && item.TryGetProperty("kind", out var k)
                            ? k.GetString()
                            : null;
                        if (kind == "hours") hasHours = true;
                        else if (kind == "points") hasPoints = true;
                    }
                }
            }
            return !hasHours && !hasPoints ? (true, true) : (hasHours, hasPoints);
        }
        catch
        {
            return (true, true);
        }
    }

    public object GetTableVisualConfig()
    {
        if (!File.Exists(_visualConfigFile))
        {
            return new { spreadsheetId = SpreadsheetId, sheets = new Dictionary<string, object>() };
        }
        try
        {
            var raw = File.ReadAllText(_visualConfigFile, Encoding.UTF8);
            using var doc = JsonDocument.Parse(raw);
            return doc.RootElement.Clone();
        }
        catch
        {
            return new { spreadsheetId = SpreadsheetId, sheets = new Dictionary<string, object>() };
        }
    }

    public object SaveTableVisualConfig(string configJson)
    {
        if (string.IsNullOrWhiteSpace(configJson))
            throw new InvalidOperationException("Пустая конфигурация таблицы.");
        using var doc = JsonDocument.Parse(configJson);
        if (doc.RootElement.ValueKind != JsonValueKind.Object)
            throw new InvalidOperationException("Некорректный формат конфигурации таблицы.");

        Directory.CreateDirectory(Path.GetDirectoryName(_visualConfigFile)!);
        var tempFile = _visualConfigFile + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            var formatted = JsonSerializer.Serialize(doc.RootElement, new JsonSerializerOptions { WriteIndented = true });
            File.WriteAllText(tempFile, formatted, new UTF8Encoding(false));
            File.Move(tempFile, _visualConfigFile, true);
        }
        finally
        {
            if (File.Exists(tempFile)) File.Delete(tempFile);
        }
        return new { ok = true };
    }

    public async Task<Dictionary<string, object?>> GetSpreadsheetSheetsAsync()
    {
        var token = await GetAccessTokenAsync();
        return await GetSpreadsheetSheetsCoreAsync(token);
    }

    private async Task<Dictionary<string, object?>> GetSpreadsheetSheetsCoreAsync(string token)
    {
        var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}?fields=spreadsheetId,properties.title,sheets.properties(sheetId,title,gridProperties(rowCount,columnCount))";
        using var request = new HttpRequestMessage(HttpMethod.Get, url);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var response = await Http.SendAsync(request);
        await EnsureSpreadsheetResponseAsync(response);
        using var document = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        var root = document.RootElement;
        var title = root.TryGetProperty("properties", out var props) && props.TryGetProperty("title", out var t) ? t.GetString() ?? "" : "";
        var sheets = new List<Dictionary<string, object?>>();
        if (root.TryGetProperty("sheets", out var sheetsEl) && sheetsEl.ValueKind == JsonValueKind.Array)
        {
            foreach (var sheet in sheetsEl.EnumerateArray())
            {
                if (!sheet.TryGetProperty("properties", out var sp)) continue;
                var sheetTitle = sp.TryGetProperty("title", out var st) ? st.GetString() ?? "" : "";
                var sheetId = sp.TryGetProperty("sheetId", out var sid) && sid.TryGetInt32(out var idVal) ? idVal : 0;
                var totalRows = 1000;
                var totalCols = 26;
                if (sp.TryGetProperty("gridProperties", out var gp))
                {
                    if (gp.TryGetProperty("rowCount", out var rc) && rc.TryGetInt32(out var rVal)) totalRows = rVal;
                    if (gp.TryGetProperty("columnCount", out var cc) && cc.TryGetInt32(out var cVal)) totalCols = cVal;
                }
                sheets.Add(new Dictionary<string, object?>
                {
                    ["sheetId"] = sheetId,
                    ["title"] = sheetTitle,
                    ["rowCount"] = totalRows,
                    ["columnCount"] = totalCols
                });
            }
        }
        return new Dictionary<string, object?>
        {
            ["spreadsheetId"] = SpreadsheetId,
            ["title"] = title,
            ["sheets"] = sheets
        };
    }

    public async Task<Dictionary<string, object?>> ReadAllVisualSheetsAsync(string? prioritySheet = null, int maxRows = 250, int maxCols = 45)
    {
        var token = await GetAccessTokenAsync();
        var meta = await GetSpreadsheetSheetsCoreAsync(token);
        var sheetsList = meta["sheets"] as List<Dictionary<string, object?>> ?? new List<Dictionary<string, object?>>();

        var ordered = new List<Dictionary<string, object?>>(sheetsList);
        if (!string.IsNullOrWhiteSpace(prioritySheet))
        {
            ordered = ordered
                .OrderByDescending(s => string.Equals(Convert.ToString(s["title"]), prioritySheet.Trim(), StringComparison.OrdinalIgnoreCase))
                .ToList();
        }
        else
        {
            ordered = ordered
                .OrderByDescending(s => string.Equals(Convert.ToString(s["title"]), "Рейтинг", StringComparison.OrdinalIgnoreCase))
                .ToList();
        }

        var sheetData = new ConcurrentDictionary<string, object?>(StringComparer.Ordinal);
        var errors = new ConcurrentDictionary<string, string>(StringComparer.Ordinal);
        using var gate = new SemaphoreSlim(4, 4);

        var tasks = ordered.Select(async sheetMeta =>
        {
            var title = Convert.ToString(sheetMeta["title"]) ?? "";
            if (string.IsNullOrWhiteSpace(title)) return;
            var metaRows = sheetMeta.TryGetValue("rowCount", out var rcObj) && rcObj is int rcInt && rcInt > 0 ? rcInt : maxRows;
            var metaCols = sheetMeta.TryGetValue("columnCount", out var ccObj) && ccObj is int ccInt && ccInt > 0 ? ccInt : maxCols;
            var reqRows = Math.Min(Math.Clamp(maxRows, 1, 250), Math.Max(1, metaRows));
            var reqCols = Math.Min(Math.Clamp(maxCols, 1, 45), Math.Max(1, metaCols));

            await gate.WaitAsync();
            try
            {
                var data = await ReadVisualSheetCoreAsync(token, title, reqRows, reqCols);
                var actual = data.TryGetValue("sheetTitle", out var st) ? Convert.ToString(st) ?? title : title;
                sheetData[actual] = data;
            }
            catch (Exception ex)
            {
                errors[title] = ex.Message;
            }
            finally
            {
                gate.Release();
            }
        }).ToArray();

        await Task.WhenAll(tasks);

        return new Dictionary<string, object?>
        {
            ["spreadsheetId"] = SpreadsheetId,
            ["title"] = meta["title"],
            ["sheets"] = sheetsList,
            ["sheetData"] = sheetData.ToDictionary(kvp => kvp.Key, kvp => kvp.Value, StringComparer.Ordinal),
            ["errors"] = errors.ToDictionary(kvp => kvp.Key, kvp => kvp.Value, StringComparer.Ordinal)
        };
    }

    public async Task<Dictionary<string, object?>> ReadVisualSheetAsync(string sheetTitle, int maxRows = 250, int maxCols = 45)
    {
        var token = await GetAccessTokenAsync();
        return await ReadVisualSheetCoreAsync(token, sheetTitle, maxRows, maxCols);
    }

    private async Task<Dictionary<string, object?>> ReadVisualSheetCoreAsync(string token, string sheetTitle, int maxRows, int maxCols)
    {
        var targetSheet = string.IsNullOrWhiteSpace(sheetTitle) ? "Рейтинг" : sheetTitle.Trim();
        var clampedRows = Math.Clamp(maxRows, 1, 250);
        var clampedCols = Math.Clamp(maxCols, 1, 45);
        var endCol = ColumnToLetters(clampedCols);
        var escaped = targetSheet.Replace("'", "''");
        var range = $"'{escaped}'!A1:{endCol}{clampedRows}";

        var fields = "spreadsheetId,properties.title,sheets(properties(sheetId,title,gridProperties(rowCount,columnCount)),merges,data(rowMetadata(pixelSize,hiddenByUser),columnMetadata(pixelSize,hiddenByUser),rowData.values(formattedValue,effectiveValue.boolValue,dataValidation.condition.type,effectiveFormat(backgroundColor,backgroundColorStyle.rgbColor,horizontalAlignment,verticalAlignment,wrapStrategy,borders(top(style,color,colorStyle.rgbColor),right(style,color,colorStyle.rgbColor),bottom(style,color,colorStyle.rgbColor),left(style,color,colorStyle.rgbColor)),textFormat(foregroundColor,foregroundColorStyle.rgbColor,fontFamily,fontSize,bold,italic,strikethrough,underline)))))";
        var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}?ranges={Uri.EscapeDataString(range)}&includeGridData=true&fields={Uri.EscapeDataString(fields)}";
        using var request = new HttpRequestMessage(HttpMethod.Get, url);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var response = await Http.SendAsync(request);
        await EnsureSpreadsheetResponseAsync(response, range);

        using var document = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        var root = document.RootElement;
        var spreadsheetTitle = root.TryGetProperty("properties", out var props) && props.TryGetProperty("title", out var t) ? t.GetString() ?? "" : "";
        if (!root.TryGetProperty("sheets", out var sheetsEl) || sheetsEl.ValueKind != JsonValueKind.Array || sheetsEl.GetArrayLength() == 0)
            throw new InvalidOperationException($"В таблице не найден лист «{targetSheet}».");

        var sheetEl = sheetsEl[0];
        var actualTitle = sheetEl.TryGetProperty("properties", out var sp) && sp.TryGetProperty("title", out var st)
            ? st.GetString() ?? targetSheet
            : targetSheet;
        var totalSheetRows = clampedRows;
        var totalSheetCols = clampedCols;
        if (sp.ValueKind == JsonValueKind.Object && sp.TryGetProperty("gridProperties", out var gp))
        {
            if (gp.TryGetProperty("rowCount", out var rc) && rc.TryGetInt32(out var rv)) totalSheetRows = rv;
            if (gp.TryGetProperty("columnCount", out var cc) && cc.TryGetInt32(out var cv)) totalSheetCols = cv;
        }

        var rowCount = Math.Min(clampedRows, Math.Max(1, totalSheetRows));
        var colCount = Math.Min(clampedCols, Math.Max(1, totalSheetCols));
        var colWidths = Enumerable.Repeat(96, colCount).ToArray();
        var rowHeights = Enumerable.Repeat(24, rowCount).ToArray();
        var hiddenCols = new bool[colCount];
        var hiddenRows = new bool[rowCount];
        var rows = new List<List<Dictionary<string, object?>>>(rowCount);
        var lastUsedRow = 0;
        var lastUsedCol = 0;

        JsonElement gridData = default;
        if (sheetEl.TryGetProperty("data", out var dataArr) && dataArr.ValueKind == JsonValueKind.Array && dataArr.GetArrayLength() > 0)
        {
            gridData = dataArr[0];
        }

        if (gridData.ValueKind == JsonValueKind.Object)
        {
            if (gridData.TryGetProperty("columnMetadata", out var colMeta) && colMeta.ValueKind == JsonValueKind.Array)
            {
                var idx = 0;
                foreach (var meta in colMeta.EnumerateArray())
                {
                    if (idx >= colCount) break;
                    if (meta.TryGetProperty("pixelSize", out var px) && px.TryGetInt32(out var w) && w > 0)
                        colWidths[idx] = Math.Clamp(w, 24, 360);
                    if (meta.TryGetProperty("hiddenByUser", out var hid) && hid.ValueKind == JsonValueKind.True)
                        hiddenCols[idx] = true;
                    idx++;
                }
            }
            if (gridData.TryGetProperty("rowMetadata", out var rowMeta) && rowMeta.ValueKind == JsonValueKind.Array)
            {
                var idx = 0;
                foreach (var meta in rowMeta.EnumerateArray())
                {
                    if (idx >= rowCount) break;
                    if (meta.TryGetProperty("pixelSize", out var px) && px.TryGetInt32(out var h) && h > 0)
                        rowHeights[idx] = Math.Clamp(h, 18, 160);
                    if (meta.TryGetProperty("hiddenByUser", out var hid) && hid.ValueKind == JsonValueKind.True)
                        hiddenRows[idx] = true;
                    idx++;
                }
            }
            if (gridData.TryGetProperty("rowData", out var rowData) && rowData.ValueKind == JsonValueKind.Array)
            {
                var rowIdx = 0;
                foreach (var rowNode in rowData.EnumerateArray())
                {
                    if (rows.Count >= rowCount) break;
                    var rowCells = new List<Dictionary<string, object?>>(colCount);
                    if (rowNode.TryGetProperty("values", out var valuesArr) && valuesArr.ValueKind == JsonValueKind.Array)
                    {
                        var colIdx = 0;
                        foreach (var cellNode in valuesArr.EnumerateArray())
                        {
                            if (rowCells.Count >= colCount) break;
                            var val = cellNode.TryGetProperty("formattedValue", out var fv) ? fv.GetString() ?? "" : "";
                            bool? checkboxValue = null;
                            if (cellNode.TryGetProperty("dataValidation", out var dv)
                                && dv.TryGetProperty("condition", out var cond)
                                && cond.TryGetProperty("type", out var ct)
                                && string.Equals(ct.GetString(), "BOOLEAN", StringComparison.OrdinalIgnoreCase))
                            {
                                checkboxValue = cellNode.TryGetProperty("effectiveValue", out var ev)
                                    && ev.TryGetProperty("boolValue", out var bv)
                                    && bv.ValueKind == JsonValueKind.True;
                            }

                            string? bg = null;
                            string? fg = null;
                            var bold = false;
                            var italic = false;
                            var underline = false;
                            var strikethrough = false;
                            string? fontFamily = null;
                            int? fontSize = null;
                            string? align = null;
                            string? vAlign = null;
                            string? wrapStrategy = null;
                            Dictionary<string, string>? borders = null;

                            if (cellNode.TryGetProperty("effectiveFormat", out var ef) && ef.ValueKind == JsonValueKind.Object)
                            {
                                bg = ReadRgbHex(ef, "backgroundColorStyle", "backgroundColor");
                                if (ef.TryGetProperty("textFormat", out var tf) && tf.ValueKind == JsonValueKind.Object)
                                {
                                    fg = ReadRgbHex(tf, "foregroundColorStyle", "foregroundColor");
                                    bold = tf.TryGetProperty("bold", out var bVal) && bVal.ValueKind == JsonValueKind.True;
                                    italic = tf.TryGetProperty("italic", out var iVal) && iVal.ValueKind == JsonValueKind.True;
                                    underline = tf.TryGetProperty("underline", out var uVal) && uVal.ValueKind == JsonValueKind.True;
                                    strikethrough = tf.TryGetProperty("strikethrough", out var sVal) && sVal.ValueKind == JsonValueKind.True;
                                    if (tf.TryGetProperty("fontFamily", out var ff) && ff.ValueKind == JsonValueKind.String)
                                        fontFamily = ff.GetString();
                                    if (tf.TryGetProperty("fontSize", out var fs) && fs.TryGetInt32(out var fsNum) && fsNum > 0)
                                        fontSize = fsNum;
                                }
                                if (ef.TryGetProperty("horizontalAlignment", out var ha) && ha.ValueKind == JsonValueKind.String)
                                {
                                    align = ha.GetString()?.ToLowerInvariant() switch
                                    {
                                        "center" => "center",
                                        "right" => "right",
                                        "left" => "left",
                                        _ => null
                                    };
                                }
                                if (ef.TryGetProperty("verticalAlignment", out var va) && va.ValueKind == JsonValueKind.String)
                                {
                                    vAlign = va.GetString()?.ToLowerInvariant() switch
                                    {
                                        "top" => "top",
                                        "middle" => "middle",
                                        "bottom" => "bottom",
                                        _ => null
                                    };
                                }
                                if (ef.TryGetProperty("wrapStrategy", out var ws) && ws.ValueKind == JsonValueKind.String)
                                {
                                    wrapStrategy = ws.GetString()?.ToUpperInvariant() switch
                                    {
                                        "WRAP" => "wrap",
                                        "CLIP" => "clip",
                                        _ => null
                                    };
                                }
                                if (ef.TryGetProperty("borders", out var bNode) && bNode.ValueKind == JsonValueKind.Object)
                                {
                                    borders = ReadBordersCss(bNode);
                                }
                            }

                            var hasCustomBg = !string.IsNullOrEmpty(bg) && !string.Equals(bg, "#ffffff", StringComparison.OrdinalIgnoreCase);
                            if (!string.IsNullOrEmpty(val) || checkboxValue.HasValue || hasCustomBg || borders != null)
                            {
                                if (rowIdx + 1 > lastUsedRow) lastUsedRow = rowIdx + 1;
                                if (colIdx + 1 > lastUsedCol) lastUsedCol = colIdx + 1;
                            }

                            var cellDict = new Dictionary<string, object?> { ["v"] = val };
                            if (bg != null) cellDict["bg"] = bg;
                            if (fg != null) cellDict["fg"] = fg;
                            if (bold) cellDict["b"] = true;
                            if (italic) cellDict["i"] = true;
                            if (underline) cellDict["u"] = true;
                            if (strikethrough) cellDict["s"] = true;
                            if (!string.IsNullOrEmpty(fontFamily)) cellDict["ff"] = fontFamily;
                            if (fontSize.HasValue) cellDict["fs"] = fontSize.Value;
                            if (align != null) cellDict["a"] = align;
                            if (vAlign != null) cellDict["va"] = vAlign;
                            if (wrapStrategy != null) cellDict["w"] = wrapStrategy;
                            if (checkboxValue.HasValue) cellDict["cb"] = checkboxValue.Value;
                            if (borders != null) cellDict["bd"] = borders;

                            rowCells.Add(cellDict);
                            colIdx++;
                        }
                    }
                    rows.Add(rowCells);
                    rowIdx++;
                }
            }
        }

        var merges = new List<Dictionary<string, int>>();
        if (sheetEl.TryGetProperty("merges", out var mergesArr) && mergesArr.ValueKind == JsonValueKind.Array)
        {
            foreach (var merge in mergesArr.EnumerateArray())
            {
                var sr = merge.TryGetProperty("startRowIndex", out var sri) && sri.TryGetInt32(out var srVal) ? srVal : 0;
                var er = merge.TryGetProperty("endRowIndex", out var eri) && eri.TryGetInt32(out var erVal) ? erVal : sr + 1;
                var sc = merge.TryGetProperty("startColumnIndex", out var sci) && sci.TryGetInt32(out var scVal) ? scVal : 0;
                var ec = merge.TryGetProperty("endColumnIndex", out var eci) && eci.TryGetInt32(out var ecVal) ? ecVal : sc + 1;
                if (sr >= rowCount || sc >= colCount || er <= 0 || ec <= 0) continue;
                var clampedEr = Math.Min(rowCount, er);
                var clampedEc = Math.Min(colCount, ec);
                if (clampedEr > lastUsedRow) lastUsedRow = clampedEr;
                if (clampedEc > lastUsedCol) lastUsedCol = clampedEc;
                merges.Add(new Dictionary<string, int>
                {
                    ["startRow"] = Math.Max(0, sr),
                    ["endRow"] = clampedEr,
                    ["startCol"] = Math.Max(0, sc),
                    ["endCol"] = clampedEc
                });
            }
        }

        var finalRowCount = Math.Min(rowCount, Math.Max(20, lastUsedRow + 6));
        var finalColCount = Math.Min(colCount, Math.Max(8, lastUsedCol + 3));

        if (rows.Count > finalRowCount)
            rows.RemoveRange(finalRowCount, rows.Count - finalRowCount);
        while (rows.Count < finalRowCount)
            rows.Add(new List<Dictionary<string, object?>>(finalColCount));

        foreach (var rowCells in rows)
        {
            if (rowCells.Count > finalColCount)
                rowCells.RemoveRange(finalColCount, rowCells.Count - finalColCount);
            while (rowCells.Count < finalColCount)
                rowCells.Add(new Dictionary<string, object?> { ["v"] = "" });
        }

        var trimmedHiddenCols = hiddenCols.Take(finalColCount).ToArray();
        var trimmedHiddenRows = hiddenRows.Take(finalRowCount).ToArray();
        NormalizeAndDeduplicateBorders(rows, merges, trimmedHiddenRows, trimmedHiddenCols);

        return new Dictionary<string, object?>
        {
            ["spreadsheetId"] = SpreadsheetId,
            ["spreadsheetTitle"] = spreadsheetTitle,
            ["sheetTitle"] = actualTitle,
            ["rowCount"] = finalRowCount,
            ["colCount"] = finalColCount,
            ["totalSheetRows"] = totalSheetRows,
            ["totalSheetCols"] = totalSheetCols,
            ["colWidths"] = colWidths.Take(finalColCount).ToArray(),
            ["rowHeights"] = rowHeights.Take(finalRowCount).ToArray(),
            ["hiddenCols"] = trimmedHiddenCols,
            ["hiddenRows"] = trimmedHiddenRows,
            ["merges"] = merges,
            ["rows"] = rows
        };
    }

    private static void NormalizeAndDeduplicateBorders(
        List<List<Dictionary<string, object?>>> rows,
        List<Dictionary<string, int>> merges,
        bool[] hiddenRows,
        bool[] hiddenCols)
    {
        var rowCount = rows.Count;
        var colCount = rowCount > 0 ? rows[0].Count : 0;
        if (rowCount == 0 || colCount == 0) return;

        var anchorRow = new int[rowCount, colCount];
        var anchorCol = new int[rowCount, colCount];
        for (var r = 0; r < rowCount; r++)
        {
            for (var c = 0; c < colCount; c++)
            {
                anchorRow[r, c] = r;
                anchorCol[r, c] = c;
            }
        }

        static Dictionary<string, string>? GetBd(Dictionary<string, object?> cell, bool create = false)
        {
            if (cell.TryGetValue("bd", out var raw) && raw is Dictionary<string, string> bd)
                return bd;
            if (!create) return null;
            bd = new Dictionary<string, string>(4);
            cell["bd"] = bd;
            return bd;
        }

        foreach (var merge in merges)
        {
            var sr = Math.Max(0, merge["startRow"]);
            var er = Math.Min(rowCount, merge["endRow"]);
            var sc = Math.Max(0, merge["startCol"]);
            var ec = Math.Min(colCount, merge["endCol"]);
            if (er <= sr || ec <= sc) continue;

            var anchorCell = rows[sr][sc];
            var anchorBd = GetBd(anchorCell);

            void PullSide(int rr, int cc, string side)
            {
                var sideBd = GetBd(rows[rr][cc]);
                if (sideBd == null || !sideBd.TryGetValue(side, out var val)) return;
                anchorBd ??= GetBd(anchorCell, create: true)!;
                anchorBd[side] = PickStrongerBorder(anchorBd.TryGetValue(side, out var cur) ? cur : null, val)!;
            }

            for (var cc = sc; cc < ec; cc++)
            {
                PullSide(sr, cc, "t");
                PullSide(er - 1, cc, "b");
            }
            for (var rr = sr; rr < er; rr++)
            {
                PullSide(rr, sc, "l");
                PullSide(rr, ec - 1, "r");
            }

            for (var rr = sr; rr < er; rr++)
            {
                for (var cc = sc; cc < ec; cc++)
                {
                    anchorRow[rr, cc] = sr;
                    anchorCol[rr, cc] = sc;
                    if (rr != sr || cc != sc)
                    {
                        rows[rr][cc].Remove("bd");
                    }
                }
            }
        }

        var lastVisRow = -1;
        for (var r = 0; r < rowCount; r++)
        {
            if (r < hiddenRows.Length && hiddenRows[r]) continue;
            if (lastVisRow >= 0)
            {
                var stripTop = new HashSet<(int r, int c)>();
                for (var c = 0; c < colCount; c++)
                {
                    if (c < hiddenCols.Length && hiddenCols[c]) continue;
                    var ar = anchorRow[r, c];
                    var ac = anchorCol[r, c];
                    var ur = anchorRow[lastVisRow, c];
                    var uc = anchorCol[lastVisRow, c];
                    if (ar == ur && ac == uc) continue;

                    var curBd = GetBd(rows[ar][ac]);
                    if (curBd != null && curBd.TryGetValue("t", out var topBorder))
                    {
                        var upBd = GetBd(rows[ur][uc], create: true)!;
                        upBd["b"] = PickStrongerBorder(upBd.TryGetValue("b", out var existing) ? existing : null, topBorder)!;
                        stripTop.Add((ar, ac));
                    }
                }
                foreach (var (ar, ac) in stripTop)
                {
                    var bd = GetBd(rows[ar][ac]);
                    if (bd == null) continue;
                    bd.Remove("t");
                    if (bd.Count == 0) rows[ar][ac].Remove("bd");
                }
            }
            lastVisRow = r;
        }

        var lastVisCol = -1;
        for (var c = 0; c < colCount; c++)
        {
            if (c < hiddenCols.Length && hiddenCols[c]) continue;
            if (lastVisCol >= 0)
            {
                var stripLeft = new HashSet<(int r, int c)>();
                for (var r = 0; r < rowCount; r++)
                {
                    if (r < hiddenRows.Length && hiddenRows[r]) continue;
                    var ar = anchorRow[r, c];
                    var ac = anchorCol[r, c];
                    var lr = anchorRow[r, lastVisCol];
                    var lc = anchorCol[r, lastVisCol];
                    if (ar == lr && ac == lc) continue;

                    var curBd = GetBd(rows[ar][ac]);
                    if (curBd != null && curBd.TryGetValue("l", out var leftBorder))
                    {
                        var leftBd = GetBd(rows[lr][lc], create: true)!;
                        leftBd["r"] = PickStrongerBorder(leftBd.TryGetValue("r", out var existing) ? existing : null, leftBorder)!;
                        stripLeft.Add((ar, ac));
                    }
                }
                foreach (var (ar, ac) in stripLeft)
                {
                    var bd = GetBd(rows[ar][ac]);
                    if (bd == null) continue;
                    bd.Remove("l");
                    if (bd.Count == 0) rows[ar][ac].Remove("bd");
                }
            }
            lastVisCol = c;
        }
    }

    private static string? PickStrongerBorder(string? first, string? second)
    {
        if (string.IsNullOrEmpty(first)) return second;
        if (string.IsNullOrEmpty(second)) return first;
        return BorderPriority(second) > BorderPriority(first) ? second : first;
    }

    private static int BorderPriority(string css)
    {
        if (css.Contains("double", StringComparison.OrdinalIgnoreCase) || css.StartsWith("3px ", StringComparison.Ordinal)) return 5;
        if (css.StartsWith("2px ", StringComparison.Ordinal)) return 4;
        if (css.StartsWith("1px solid", StringComparison.Ordinal)) return 3;
        if (css.StartsWith("1px dashed", StringComparison.Ordinal)) return 2;
        if (css.StartsWith("1px dotted", StringComparison.Ordinal)) return 1;
        return 1;
    }

    private static Dictionary<string, string>? ReadBordersCss(JsonElement bordersNode)
    {
        Dictionary<string, string>? result = null;
        TryAddBorder(bordersNode, "top", "t", ref result);
        TryAddBorder(bordersNode, "right", "r", ref result);
        TryAddBorder(bordersNode, "bottom", "b", ref result);
        TryAddBorder(bordersNode, "left", "l", ref result);
        return result;
    }

    private static void TryAddBorder(JsonElement bordersNode, string propName, string shortKey, ref Dictionary<string, string>? target)
    {
        if (!bordersNode.TryGetProperty(propName, out var side) || side.ValueKind != JsonValueKind.Object) return;
        var style = side.TryGetProperty("style", out var st) ? st.GetString()?.ToUpperInvariant() : null;
        if (string.IsNullOrEmpty(style) || style == "NONE" || style == "STYLE_UNSPECIFIED") return;
        var color = ReadRgbHex(side, "colorStyle", "color") ?? "#000000";
        var css = style switch
        {
            "SOLID" => $"1px solid {color}",
            "SOLID_MEDIUM" => $"2px solid {color}",
            "SOLID_THICK" => $"2px solid {color}",
            "DOUBLE" => $"3px double {color}",
            "DASHED" => $"1px dashed {color}",
            "DOTTED" => $"1px dotted {color}",
            _ => $"1px solid {color}"
        };
        target ??= new Dictionary<string, string>(4);
        target[shortKey] = css;
    }

    private static string ColumnToLetters(int col1)
    {
        var letters = string.Empty;
        var n = col1;
        while (n > 0)
        {
            n--;
            letters = (char)('A' + (n % 26)) + letters;
            n /= 26;
        }
        return letters;
    }

    private static string? ReadRgbHex(JsonElement formatNode, string styleProp, string legacyProp)
    {
        JsonElement colorObj = default;
        if (formatNode.TryGetProperty(styleProp, out var style)
            && style.ValueKind == JsonValueKind.Object
            && style.TryGetProperty("rgbColor", out var rgb)
            && rgb.ValueKind == JsonValueKind.Object)
        {
            colorObj = rgb;
        }
        else if (formatNode.TryGetProperty(legacyProp, out var legacy) && legacy.ValueKind == JsonValueKind.Object)
        {
            colorObj = legacy;
        }

        if (colorObj.ValueKind != JsonValueKind.Object) return null;
        var hasChannel = colorObj.TryGetProperty("red", out _) || colorObj.TryGetProperty("green", out _) || colorObj.TryGetProperty("blue", out _);
        if (!hasChannel) return null;

        var r = colorObj.TryGetProperty("red", out var rv) && rv.TryGetDouble(out var rd) ? (int)Math.Round(Math.Clamp(rd, 0, 1) * 255) : 0;
        var g = colorObj.TryGetProperty("green", out var gv) && gv.TryGetDouble(out var gd) ? (int)Math.Round(Math.Clamp(gd, 0, 1) * 255) : 0;
        var b = colorObj.TryGetProperty("blue", out var bv) && bv.TryGetDouble(out var bd) ? (int)Math.Round(Math.Clamp(bd, 0, 1) * 255) : 0;
        return $"#{r:x2}{g:x2}{b:x2}";
    }

    private Task<List<List<string>>> ReadRatingRowsAsync() => ReadRowsAsync("'Рейтинг'!A1:Z300");

    private async Task<List<List<string>>> ReadRowsAsync(string range)
    {
        var token = await GetAccessTokenAsync();
        var url = $"https://sheets.googleapis.com/v4/spreadsheets/{SpreadsheetId}/values/{Uri.EscapeDataString(range)}";
        using var request = new HttpRequestMessage(HttpMethod.Get, url);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
        using var response = await Http.SendAsync(request);
        await EnsureSpreadsheetResponseAsync(response, range);
        using var document = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        return ReadRows(document.RootElement);
    }

    private static async Task EnsureSpreadsheetResponseAsync(HttpResponseMessage response, string? range = null)
    {
        if (response.IsSuccessStatusCode) return;
        if (response.StatusCode == HttpStatusCode.Forbidden)
            throw new InvalidOperationException("Google отклонил запрос к таблице. Проверьте доступ к файлу и повторите попытку. Сессия сохранена.");
        if (response.StatusCode == HttpStatusCode.NotFound)
            throw new InvalidOperationException("Google-таблица не найдена. Проверьте ссылку и доступ к файлу.");
        var body = await response.Content.ReadAsStringAsync();
        if (response.StatusCode == HttpStatusCode.BadRequest && body.Contains("Unable to parse range", StringComparison.OrdinalIgnoreCase))
        {
            var sheet = range?.Split('!')[0].Trim('\'') ?? "указанный";
            throw new InvalidOperationException($"В таблице не найден лист «{sheet}» или указан неверный диапазон.");
        }
        response.EnsureSuccessStatusCode();
    }

    private static string Text(JsonElement root, string name) => root.TryGetProperty(name, out var value) ? value.GetString()?.Trim() ?? "" : "";
    private static int Number(JsonElement root, string name) => root.TryGetProperty(name, out var value) && value.TryGetInt32(out var number) ? number : 0;
    private static bool TryDisciplineCount(JsonElement root, string name, out int count)
    {
        count = 0;
        return root.TryGetProperty(name, out var value)
            && value.ValueKind == JsonValueKind.Number
            && value.TryGetInt32(out count)
            && count is >= 0 and <= 3;
    }
    private static object ValueUpdate(string range, object value) => new { range, majorDimension = "ROWS", values = new[] { new[] { value } } };
    private static object DurationValue(string value)
    {
        var clean = value.Trim();
        if (clean.Length == 0) return clean;
        if (clean[0] == '\'') clean = clean[1..].TrimStart();
        var match = System.Text.RegularExpressions.Regex.Match(clean, @"^(\d+):([0-5]\d):([0-5]\d)$");
        if (!match.Success) throw new InvalidOperationException($"Некорректное значение часов: «{value}». Таблица не изменена.");
        var seconds = long.Parse(match.Groups[1].Value) * 3600L + int.Parse(match.Groups[2].Value) * 60L + int.Parse(match.Groups[3].Value);
        return seconds / 86400d;
    }

    private static object RestoreValue(UndoCell cell)
    {
        var clean = cell.Value.Trim().TrimStart('\'').TrimStart();
        if (IsDurationFormatted(clean)) return DurationValue(cell.Value);
        if (int.TryParse(clean, out _)) return PointsValue(cell.Value);
        if (HoursRow(cell.Range).HasValue) return DurationValue(cell.Value);
        if (PointsRow(cell.Range)) return PointsValue(cell.Value);
        return cell.Value;
    }

    private static bool IsDurationFormatted(string value)
    {
        var clean = (value ?? "").Trim().TrimStart('\'').TrimStart();
        return System.Text.RegularExpressions.Regex.IsMatch(clean, @"^\d+:[0-5]\d:[0-5]\d$");
    }

    private static object PointsValue(string value)
    {
        var clean = value.Trim().TrimStart('\'').TrimStart();
        if (clean.Length == 0) return clean;
        if (int.TryParse(clean, out var points)) return points;
        throw new InvalidOperationException($"Некорректное значение баллов: «{value}». Таблица не изменена.");
    }

    private static bool IsRatingCellRange(string range) =>
        System.Text.RegularExpressions.Regex.IsMatch(range, @"^'Рейтинг'![A-Z]{1,2}\d{1,4}$");

    private static int? ExtractRowNumber(string range)
    {
        var match = System.Text.RegularExpressions.Regex.Match(range, @"![A-Z]{1,2}(\d+)$");
        return match.Success && int.TryParse(match.Groups[1].Value, out var row) ? row : null;
    }

    private static int? HoursRow(string range)
    {
        var match = System.Text.RegularExpressions.Regex.Match(range, @"!([NO])(\d+)$");
        if (!match.Success || !int.TryParse(match.Groups[2].Value, out var row)) return null;
        return row is not (13 or 15 or 17 or 19) ? row : null;
    }

    private static bool PointsRow(string range)
    {
        var match = System.Text.RegularExpressions.Regex.Match(range, @"!([NO])(\d+)$");
        return match.Success && int.TryParse(match.Groups[2].Value, out var row) && row is 13 or 15 or 17 or 19;
    }

    private static bool CommonDisciplineRange(string range) =>
        System.Text.RegularExpressions.Regex.IsMatch(range, @"^'Общая таблица'![A-Z]{1,2}\d{1,4}$");

    private static bool IsPlaceholder(string val)
    {
        var clean = (val ?? "").Trim();
        return clean.Length == 0
            || clean is "*" or "-" or "—" or "–"
            || clean.Equals("н/д", StringComparison.OrdinalIgnoreCase)
            || clean.Equals("none", StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsValidSteamId(string val)
    {
        var clean = (val ?? "").Trim();
        if (clean.Length == 0) return false;
        return System.Text.RegularExpressions.Regex.IsMatch(clean, @"^STEAM_[01]:[01]:\d+$", System.Text.RegularExpressions.RegexOptions.IgnoreCase)
            || System.Text.RegularExpressions.Regex.IsMatch(clean, @"^7656119\d{10}$");
    }

    private static bool IsSummaryText(string val)
    {
        var low = (val ?? "").Trim().ToLowerInvariant();
        if (low.Length == 0) return false;
        return low.Contains("общее количество", StringComparison.Ordinal)
            || low.Contains("итого", StringComparison.Ordinal)
            || low.Equals("всего", StringComparison.Ordinal)
            || low.StartsWith("всего:", StringComparison.Ordinal);
    }

    private static bool IsSectionOrSummaryText(string val)
    {
        var low = (val ?? "").Trim().ToLowerInvariant();
        if (low.Length == 0) return false;
        return IsSummaryText(low)
            || low.Contains("администрац", StringComparison.Ordinal)
            || low.Contains("команда проекта", StringComparison.Ordinal)
            || low.Contains("руководство", StringComparison.Ordinal);
    }

    private static bool IsHeaderRow(List<string> row) => TryDetectRatingHeaderColumns(row, new RatingColumnMap(), out _);

    private static bool TryDetectRatingHeaderColumns(List<string> row, RatingColumnMap current, out RatingColumnMap updated)
    {
        updated = current;
        var matches = 0;
        for (var c = 0; c < row.Count; c++)
        {
            var raw = (row[c] ?? "").Trim();
            if (raw.Length == 0 || raw.Length > 40) continue;
            var low = raw.ToLowerInvariant();
            if (low.Contains("ранг", StringComparison.Ordinal) || low is "lvl" or "уровень")
            {
                updated = updated with { RankCol = c };
                matches++;
            }
            else if (low is "ник" or "nick" or "имя" or "никнейм")
            {
                updated = updated with { NickCol = c };
                matches++;
            }
            else if (low.Contains("steamid", StringComparison.Ordinal) || low == "steam" || low == "стим")
            {
                updated = updated with { SteamCol = c };
                matches++;
            }
            else if (low.Contains("варн", StringComparison.Ordinal) || low == "warns")
            {
                updated = updated with { WarnsCol = c };
                matches++;
            }
            else if (low.Contains("пред", StringComparison.Ordinal) || low == "reprimands")
            {
                updated = updated with { ReprimandsCol = c };
                matches++;
            }
            else if (low.Contains("вчера", StringComparison.Ordinal))
            {
                updated = updated with { YesterdayCol = c };
                matches++;
            }
            else if (low.Contains("сегодня", StringComparison.Ordinal))
            {
                updated = updated with { TodayCol = c };
                matches++;
            }
            else if (low is "тип" or "ч/б" or "формат" or "показатель")
            {
                updated = updated with { MarkerCol = c };
                matches++;
            }
            else if (low.Contains("бесед", StringComparison.Ordinal))
            {
                matches++;
            }
        }
        return matches >= 2;
    }

    private static List<SmartRosterEntry> ParseSmartRatingRows(List<List<string>> rows)
    {
        var entries = new List<SmartRosterEntry>();
        var seenSteamIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var map = new RatingColumnMap();
        var currentSection = "";

        for (var i = 0; i < rows.Count; i++)
        {
            var row = rows[i];
            if (row is null || row.Count == 0) continue;

            if (TryDetectRatingHeaderColumns(row, map, out var nextMap))
            {
                map = nextMap;
                continue;
            }

            var steamId = Cell(rows, i, map.SteamCol).Trim();
            if (!IsValidSteamId(steamId))
            {
                // Keep tracking current section banner when encountering header-like section rows.
                foreach (var cell in row)
                {
                    var text = (cell ?? "").Trim();
                    if (text.Length == 0) continue;
                    if (IsSectionOrSummaryText(text) && !IsSummaryText(text))
                    {
                        currentSection = text;
                        break;
                    }
                }
                continue;
            }

            if (!seenSteamIds.Add(steamId)) continue;

            var row1 = i + 1;
            var rank = CleanRosterCell(Cell(rows, i, map.RankCol));
            var nickname = CleanRosterCell(Cell(rows, i, map.NickCol));
            var warns = CleanRosterCell(Cell(rows, i, map.WarnsCol));
            var reprimands = CleanRosterCell(Cell(rows, i, map.ReprimandsCol));

            var marker = FindRowMarker(rows, i, map);
            var yVal = Cell(rows, i, map.YesterdayCol).Trim().TrimStart('\'').Trim();
            var tVal = Cell(rows, i, map.TodayCol).Trim().TrimStart('\'').Trim();
            var hasIntOnCurrent = System.Text.RegularExpressions.Regex.IsMatch(yVal, @"^\d+$")
                || System.Text.RegularExpressions.Regex.IsMatch(tVal, @"^\d+$");
            var hasDurationOnCurrent = IsDurationFormatted(yVal) || IsDurationFormatted(tVal);

            var isPointsRow = marker.Equals("Б", StringComparison.OrdinalIgnoreCase)
                || (!marker.Equals("Ч", StringComparison.OrdinalIgnoreCase) && hasIntOnCurrent && !hasDurationOnCurrent);

            var hoursRow = row1;
            int? pointsRow = null;

            if (isPointsRow && i + 1 < rows.Count)
            {
                var nextRow = rows[i + 1];
                var nextSteam = Cell(rows, i + 1, map.SteamCol).Trim();
                if (!IsValidSteamId(nextSteam)
                    && !IsHeaderRow(nextRow)
                    && !nextRow.Any(IsSectionOrSummaryText))
                {
                    var nextMarker = FindRowMarker(rows, i + 1, map);
                    var nextY = Cell(rows, i + 1, map.YesterdayCol).Trim();
                    var nextT = Cell(rows, i + 1, map.TodayCol).Trim();
                    if (nextMarker.Equals("Ч", StringComparison.OrdinalIgnoreCase)
                        || IsDurationFormatted(nextY)
                        || IsDurationFormatted(nextT))
                    {
                        pointsRow = row1;
                        hoursRow = row1 + 1;
                    }
                }
            }

            entries.Add(new SmartRosterEntry(
                row1,
                currentSection,
                rank,
                nickname,
                steamId,
                warns,
                reprimands,
                new RatingSlot(hoursRow, pointsRow, map.YesterdayCol, map.TodayCol)));
        }
        return entries;
    }

    private static string FindRowMarker(List<List<string>> rows, int rowIndex, RatingColumnMap map)
    {
        var direct = Cell(rows, rowIndex, map.MarkerCol).Trim();
        if (direct.Equals("Б", StringComparison.OrdinalIgnoreCase) || direct.Equals("Ч", StringComparison.OrdinalIgnoreCase))
            return direct;
        var beforeYesterday = map.YesterdayCol > 0 ? Cell(rows, rowIndex, map.YesterdayCol - 1).Trim() : "";
        if (beforeYesterday.Equals("Б", StringComparison.OrdinalIgnoreCase) || beforeYesterday.Equals("Ч", StringComparison.OrdinalIgnoreCase))
            return beforeYesterday;
        return "";
    }

    private static string CleanRosterCell(string raw)
    {
        var clean = (raw ?? "").Trim();
        return IsPlaceholder(clean) ? "" : clean;
    }

    private static Dictionary<string, (int Row, int WarnsCol, int ReprimandsCol)> IndexCommonRosterRows(
        List<List<string>> rows,
        out HashSet<string> duplicateSteamIds)
    {
        var result = new Dictionary<string, (int Row, int WarnsCol, int ReprimandsCol)>(StringComparer.OrdinalIgnoreCase);
        duplicateSteamIds = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var steamCol = 6;
        var warnsCol = 10;
        var reprimandsCol = 11;

        for (var i = 0; i < rows.Count; i++)
        {
            var row = rows[i];
            if (row is null || row.Count == 0) continue;

            var headerMatches = 0;
            var nextSteam = steamCol;
            var nextWarns = warnsCol;
            var nextReprimands = reprimandsCol;
            for (var c = 0; c < row.Count; c++)
            {
                var low = (row[c] ?? "").Trim().ToLowerInvariant();
                if (low.Length == 0 || low.Length > 40) continue;
                if (low.Contains("steamid", StringComparison.Ordinal) || low == "steam" || low == "стим")
                {
                    nextSteam = c;
                    headerMatches++;
                }
                else if (low.Contains("варн", StringComparison.Ordinal) || low == "warns")
                {
                    nextWarns = c;
                    headerMatches++;
                }
                else if (low.Contains("пред", StringComparison.Ordinal) || low == "reprimands")
                {
                    nextReprimands = c;
                    headerMatches++;
                }
                else if (low is "ник" or "nick" || low.Contains("ранг", StringComparison.Ordinal) || low.Contains("бесед", StringComparison.Ordinal))
                {
                    headerMatches++;
                }
            }
            if (headerMatches >= 2)
            {
                steamCol = nextSteam;
                warnsCol = nextWarns;
                reprimandsCol = nextReprimands;
                continue;
            }

            var steamId = Cell(rows, i, steamCol).Trim();
            if (!IsValidSteamId(steamId)) continue;
            if (!result.TryAdd(steamId, (i + 1, warnsCol, reprimandsCol)))
            {
                duplicateSteamIds.Add(steamId);
            }
        }
        return result;
    }

    internal static void RunSmartRosterSelfTest()
    {
        var sampleRating = new List<List<string>>
        {
            new() { "", "Команда проекта" },
            new() { "#", "Ранг", "Ник", "SteamID", "Беседы", "Варны", "Преды", "", "", "", "", "", "", "Вчера", "Сегодня" },
            new() { "1", "9_lvl", "AdminOne", "*", "", "", "", "", "", "", "", "", "", "", "" },
            new() { "4", "8_lvl", "AdminTwo", "STEAM_0:1:100001", "0/3", "1/3", "1/3", "", "", "", "", "", "Б", "145", "160" },
            new() { "", "", "", "", "", "", "", "", "", "", "", "", "Ч", "12:00:00", "14:30:00" },
            new() { "", "7_lvl", "", "", "0/3", "0/3", "0/3" },
            new() { "", "Старшая администрация" },
            new() { "1", "7_lvl", "AdminThree", "STEAM_0:1:100002", "0/3", "1/3", "0/3", "", "", "", "", "", "Ч", "45:10:00", "50:00:00" },
            new() { "Общее количество Старшей наборной администрации: 7" }
        };

        var parsed = ParseSmartRatingRows(sampleRating);
        if (parsed.Count != 2)
            throw new InvalidOperationException($"SmartRosterSelfTest expected 2 valid admins, got {parsed.Count}.");
        if (parsed[0].SteamId != "STEAM_0:1:100001" || parsed[0].Slot.PointsRow != 4 || parsed[0].Slot.HoursRow != 5)
            throw new InvalidOperationException("SmartRosterSelfTest failed for points+hours pair.");
        if (parsed[1].SteamId != "STEAM_0:1:100002" || parsed[1].Section != "Старшая администрация" || parsed[1].Slot.PointsRow is not null || parsed[1].Slot.HoursRow != 8)
            throw new InvalidOperationException("SmartRosterSelfTest failed for section banner or single hours row.");

        var sampleCommon = new List<List<string>>
        {
            new() { "Старшая администрация" },
            new() { "#", "Ранг на сервере", "Должность", "Ник", "SteamID", "Возраст", "DiscordTag", "Инактив", "Варны", "Преды", "Беседы" },
            new() { "1", "7_lvl", "Главный куратор", "AdminThree", "STEAM_0:1:100002", "20", "user_one", "FALSE", "1/3", "0/3", "0/3" },
            new() { "5", "5_lvl", "Главный Администратор", "", "", "", "", "", "0/3", "0/3", "0/3" },
            new() { "Младшая администрация" },
            new() { "#", "Ранг на сервере", "Собрание", "Причина отсутствия", "Ник", "SteamID", "Возраст", "DiscordTag", "Инактив", "Варны", "Преды", "Беседы" },
            new() { "1", "4_lvl", "FALSE", "", "AdminFour", "STEAM_0:1:100003", "18", "user_two", "FALSE", "0/3", "0/3", "0/3" },
            new() { "Общее количество Младшей наборной администрации: 16" }
        };

        var commonIdx = IndexCommonRosterRows(sampleCommon, out var dupes);
        if (dupes.Count != 0 || commonIdx.Count != 2)
            throw new InvalidOperationException($"SmartRosterSelfTest common index expected 2, got {commonIdx.Count}.");
        if (commonIdx["STEAM_0:1:100002"] != (3, 8, 9) || commonIdx["STEAM_0:1:100003"] != (7, 9, 10))
            throw new InvalidOperationException("SmartRosterSelfTest failed shifted column mapping in Общая таблица.");
    }

    private async Task<string> GetAccessTokenAsync()
    {
        await _refreshLock.WaitAsync();
        try { return await RefreshAccessTokenAsync(); }
        finally { _refreshLock.Release(); }
    }

    private async Task<string> RefreshAccessTokenAsync()
    {
        if (_tokens is null) throw new InvalidOperationException("Сначала войдите через Google.");
        if (_tokens.Scope != Scope)
        {
            SignOut();
            throw new InvalidOperationException("Для новой таблицы требуется повторный вход в Google.");
        }
        if (string.IsNullOrWhiteSpace(_tokens.RefreshToken))
        {
            SignOut();
            throw new InvalidOperationException("Старая сессия Google не поддерживает автопродление. Войдите ещё один раз.");
        }
        if (_tokens.ExpiresAt > DateTimeOffset.UtcNow.AddMinutes(1)) return _tokens.AccessToken;
        var session = _tokens;
        using var content = new FormUrlEncodedContent(new Dictionary<string, string>
        {
            ["client_id"] = ClientId,
            ["client_secret"] = ClientSecret,
            ["refresh_token"] = _tokens.RefreshToken,
            ["grant_type"] = "refresh_token"
        });
        using var response = await Http.PostAsync(TokenEndpoint, content);
        if (!ReferenceEquals(_tokens, session))
            throw new InvalidOperationException("Сессия Google изменилась. Повторите действие.");
        if (!response.IsSuccessStatusCode)
        {
            var error = ReadOAuthError(await response.Content.ReadAsStringAsync());
            if (!ReferenceEquals(_tokens, session))
                throw new InvalidOperationException("Сессия Google изменилась. Повторите действие.");
            if (error == "invalid_grant")
            {
                SignOut();
                throw new InvalidOperationException("Google отозвал сессию или срок её действия истёк. Войдите снова.");
            }
            throw new InvalidOperationException($"Не удалось продлить сессию Google (HTTP {(int)response.StatusCode}, {error}). Сессия сохранена; повторите позже.");
        }
        using var json = JsonDocument.Parse(await response.Content.ReadAsStringAsync());
        if (!ReferenceEquals(_tokens, session))
            throw new InvalidOperationException("Сессия Google изменилась. Повторите действие.");
        _tokens = _tokens with { AccessToken = json.RootElement.GetProperty("access_token").GetString() ?? "", ExpiresAt = DateTimeOffset.UtcNow.AddSeconds(json.RootElement.GetProperty("expires_in").GetInt32()) };
        SaveTokens(_tokens);
        return _tokens.AccessToken;
    }

    private static async Task<TokenState> ExchangeAuthorizationCodeAsync(string code, string codeVerifier, string redirectUri)
    {
        using var content = new FormUrlEncodedContent(new Dictionary<string, string>
        {
            ["client_id"] = ClientId,
            ["client_secret"] = ClientSecret,
            ["code"] = code,
            ["code_verifier"] = codeVerifier,
            ["redirect_uri"] = redirectUri,
            ["grant_type"] = "authorization_code"
        });
        using var response = await Http.PostAsync(TokenEndpoint, content);
        var responseBody = await response.Content.ReadAsStringAsync();
        if (!response.IsSuccessStatusCode)
            throw new InvalidOperationException("Google не создал постоянную сессию: " + ReadOAuthError(responseBody));

        using var json = JsonDocument.Parse(responseBody);
        var root = json.RootElement;
        var accessToken = root.TryGetProperty("access_token", out var accessNode) ? accessNode.GetString() ?? "" : "";
        var refreshToken = root.TryGetProperty("refresh_token", out var refreshNode) ? refreshNode.GetString() ?? "" : "";
        var expiresIn = root.TryGetProperty("expires_in", out var expiresNode) && expiresNode.TryGetInt32(out var seconds) ? seconds : 3600;
        if (string.IsNullOrWhiteSpace(accessToken)) throw new InvalidOperationException("Google не вернул access token.");
        if (string.IsNullOrWhiteSpace(refreshToken))
            throw new InvalidOperationException("Google не выдал токен автопродления. Отзовите доступ UTool в аккаунте Google и повторите вход.");
        return new TokenState(accessToken, refreshToken, DateTimeOffset.UtcNow.AddSeconds(expiresIn), Scope);
    }

    private static string ReadOAuthError(string responseBody)
    {
        try
        {
            using var json = JsonDocument.Parse(responseBody);
            var root = json.RootElement;
            if (root.TryGetProperty("error_description", out var description)) return description.GetString() ?? "неизвестная ошибка";
            if (root.TryGetProperty("error", out var error)) return error.GetString() ?? "неизвестная ошибка";
        }
        catch (JsonException) { }
        return "неизвестная ошибка";
    }

    private void SaveTokens(TokenState tokens)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(_tokenFile)!);
        var clear = JsonSerializer.SerializeToUtf8Bytes(tokens);
        var temporary = _tokenFile + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            File.WriteAllBytes(temporary, ProtectedData.Protect(clear, Encoding.UTF8.GetBytes("UTool.Google.v1"), DataProtectionScope.CurrentUser));
            File.Move(temporary, _tokenFile, true);
        }
        finally { if (File.Exists(temporary)) File.Delete(temporary); }
    }

    private TokenState? LoadTokens()
    {
        try { return JsonSerializer.Deserialize<TokenState>(ProtectedData.Unprotect(File.ReadAllBytes(_tokenFile), Encoding.UTF8.GetBytes("UTool.Google.v1"), DataProtectionScope.CurrentUser)); }
        catch { return null; }
    }

    private static List<List<string>> ReadRows(JsonElement block) => block.TryGetProperty("values", out var values) ? values.EnumerateArray().Select(row => row.EnumerateArray().Select(v => v.ToString()).ToList()).ToList() : new();
    private static string Cell(List<List<string>> rows, int row, int column = 0) => row < rows.Count && column < rows[row].Count ? rows[row][column] : "";
    private static string Base64Url(byte[] data) => Convert.ToBase64String(data).TrimEnd('=').Replace('+', '-').Replace('/', '_');
    private static string Query(Dictionary<string, string> values) => string.Join("&", values.Select(pair => Uri.EscapeDataString(pair.Key) + "=" + Uri.EscapeDataString(pair.Value)));
    private static int GetFreePort() { var socket = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0); socket.Start(); var port = ((IPEndPoint)socket.LocalEndpoint).Port; socket.Stop(); return port; }
    private static async Task RespondAsync(HttpListenerContext context, string text) { var bytes = Encoding.UTF8.GetBytes($"<!doctype html><meta charset=utf-8><title>UTool</title><body style='background:#111;color:#eee;font:16px sans-serif;padding:40px'>{WebUtility.HtmlEncode(text)}</body>"); context.Response.ContentType = "text/html; charset=utf-8"; context.Response.ContentLength64 = bytes.Length; await context.Response.OutputStream.WriteAsync(bytes); context.Response.Close(); }
    private sealed record TokenState(string AccessToken, string RefreshToken, DateTimeOffset ExpiresAt, string Scope = "");
    private sealed record DisciplineUpdate(int Row, int Column, string Value);
    private sealed record UndoAction(string Id, DateTimeOffset CreatedAt, string Label, List<UndoCell> Cells);
    private sealed record UndoCell(string Range, string Value);
    private sealed record RatingColumnMap(
        int RankCol = 1,
        int NickCol = 2,
        int SteamCol = 3,
        int WarnsCol = 5,
        int ReprimandsCol = 6,
        int MarkerCol = 12,
        int YesterdayCol = 13,
        int TodayCol = 14);
    private sealed record RatingSlot(int HoursRow, int? PointsRow, int YesterdayCol = 13, int TodayCol = 14);
    private sealed record SmartRosterEntry(
        int Row,
        string Section,
        string Rank,
        string Nickname,
        string SteamId,
        string Warns,
        string Reprimands,
        RatingSlot Slot);
}
