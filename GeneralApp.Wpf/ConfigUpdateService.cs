using System;
using System.Collections.Generic;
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

public sealed class ConfigUpdateService
{
    private const string PrimaryRemoteConfigUrl =
        "https://raw.githubusercontent.com/zarell1/UTool-Releases/main/table-config.json";
    private const string FallbackRemoteConfigUrl =
        "https://github.com/zarell1/UTool-Releases/releases/latest/download/table-config.json";
    private const int MaxRemoteBytes = 512 * 1024;

    private static readonly HttpClient Http = new()
    {
        Timeout = TimeSpan.FromSeconds(10)
    };

    private static readonly JsonSerializerOptions PrettyJsonOptions = new()
    {
        WriteIndented = true
    };

    private readonly GoogleSheetsService _google;
    private readonly string _stateFilePath;
    private readonly string _configFilePath;
    private readonly bool _useCustomConfigPath;

    private readonly object _sync = new();
    private string? _pendingRemoteConfigJson;
    private string? _pendingRemoteHash;
    private ConfigUpdateStatus _status = new();

    public ConfigUpdateService(
        GoogleSheetsService google,
        string? stateFilePath = null,
        string? configFilePath = null)
    {
        _google = google;
        _stateFilePath = stateFilePath ?? Path.Combine(AppPaths.Root, "config-update-state.json");
        _useCustomConfigPath = !string.IsNullOrWhiteSpace(configFilePath);
        _configFilePath = string.IsNullOrWhiteSpace(configFilePath)
            ? Path.Combine(AppPaths.Root, "table-visual-config.json")
            : configFilePath;
    }

    public async Task<ConfigUpdateStatus> CheckForConfigUpdateAsync(bool ignoreDismissed = false)
    {
        try
        {
            var remoteRaw = await FetchRemoteConfigTextAsync();
            if (string.IsNullOrWhiteSpace(remoteRaw))
            {
                return UpdateUpToDateStatus();
            }

            return EvaluateRemoteConfig(remoteRaw, ignoreDismissed);
        }
        catch
        {
            return UpdateUpToDateStatus();
        }
    }

    public ConfigUpdateStatus GetStatus()
    {
        lock (_sync)
        {
            var localHash = ReadLocalFingerprint();
            if (!string.IsNullOrEmpty(_pendingRemoteHash) && string.Equals(localHash, _pendingRemoteHash, StringComparison.Ordinal))
            {
                _pendingRemoteConfigJson = null;
                _pendingRemoteHash = null;
                _status = _status with
                {
                    LocalHash = localHash,
                    RemoteHash = localHash,
                    Available = false,
                    ShouldNotify = false,
                    Dismissed = false,
                    ChangedSheets = Array.Empty<string>(),
                    State = "up_to_date"
                };
            }
            else if (!string.Equals(_status.LocalHash, localHash, StringComparison.Ordinal))
            {
                _status = _status with { LocalHash = localHash };
            }
            return _status;
        }
    }

    public Dictionary<string, object?> ApplyConfigUpdate()
    {
        string remoteJson;
        string remoteHash;
        lock (_sync)
        {
            if (string.IsNullOrWhiteSpace(_pendingRemoteConfigJson) || string.IsNullOrWhiteSpace(_pendingRemoteHash))
            {
                throw new InvalidOperationException("Нет загруженного обновления конфигурации.");
            }
            remoteJson = _pendingRemoteConfigJson;
            remoteHash = _pendingRemoteHash;
        }

        object savedConfig;
        if (_useCustomConfigPath)
        {
            WriteAtomicText(_configFilePath, remoteJson);
            using var doc = JsonDocument.Parse(remoteJson);
            savedConfig = doc.RootElement.Clone();
        }
        else
        {
            _google.SaveTableVisualConfig(remoteJson);
            savedConfig = _google.GetTableVisualConfig();
        }

        var state = LoadState();
        state.LastAppliedHash = remoteHash;
        state.LastAppliedAtUtc = DateTime.UtcNow;
        if (string.Equals(state.DismissedHash, remoteHash, StringComparison.Ordinal))
        {
            state.DismissedHash = null;
            state.DismissedAtUtc = null;
        }
        SaveState(state);

        ConfigUpdateStatus nextStatus;
        lock (_sync)
        {
            _pendingRemoteConfigJson = null;
            _pendingRemoteHash = null;
            _status = _status with
            {
                LocalHash = remoteHash,
                RemoteHash = remoteHash,
                Available = false,
                ShouldNotify = false,
                Dismissed = false,
                ChangedSheets = Array.Empty<string>(),
                State = "up_to_date"
            };
            nextStatus = _status;
        }

        return new Dictionary<string, object?>
        {
            ["ok"] = true,
            ["config"] = savedConfig,
            ["status"] = nextStatus
        };
    }

    public ConfigUpdateStatus DismissConfigUpdate()
    {
        lock (_sync)
        {
            if (string.IsNullOrWhiteSpace(_status.RemoteHash))
            {
                return _status;
            }

            var state = LoadState();
            state.DismissedHash = _status.RemoteHash;
            state.DismissedAtUtc = DateTime.UtcNow;
            SaveState(state);

            _status = _status with
            {
                Dismissed = true,
                ShouldNotify = false
            };
            return _status;
        }
    }

    public string BuildExportableConfigJson()
    {
        using var localDoc = ReadLocalDocument();
        var root = localDoc?.RootElement;
        var nowUtc = DateTime.UtcNow;
        var version = nowUtc.ToString("yyyy.MM.dd-HHmm");

        using var ms = new MemoryStream();
        using (var writer = new Utf8JsonWriter(ms, new JsonWriterOptions
        {
            Indented = true,
            Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping
        }))
        {
            writer.WriteStartObject();
            writer.WriteString("configVersion", version);
            writer.WriteString("updatedAt", nowUtc.ToString("yyyy-MM-ddTHH:mm:ssZ"));

            var spreadsheetId = root is { ValueKind: JsonValueKind.Object } r0 &&
                                r0.TryGetProperty("spreadsheetId", out var sid) &&
                                sid.ValueKind == JsonValueKind.String
                ? sid.GetString()?.Trim() ?? ""
                : "";
            writer.WriteString("spreadsheetId", spreadsheetId);

            writer.WritePropertyName("sheets");
            if (root is { ValueKind: JsonValueKind.Object } r1 &&
                r1.TryGetProperty("sheets", out var sheets) &&
                sheets.ValueKind == JsonValueKind.Object)
            {
                sheets.WriteTo(writer);
            }
            else
            {
                writer.WriteStartObject();
                writer.WriteEndObject();
            }

            if (root is { ValueKind: JsonValueKind.Object } r2)
            {
                foreach (var prop in r2.EnumerateObject())
                {
                    if (prop.Name is "signature" or "configVersion" or "updatedAt" or "publishedAt" or "spreadsheetId" or "sheets")
                    {
                        continue;
                    }
                    prop.WriteTo(writer);
                }
            }

            writer.WriteEndObject();
        }
        return Encoding.UTF8.GetString(ms.ToArray()) + Environment.NewLine;
    }

    internal ConfigUpdateStatus EvaluateRemoteConfig(string remoteRaw, bool ignoreDismissed = false)
    {
        var (cleanRemoteJson, remoteVersion, remoteNote, remoteUpdatedAt) = ValidateAndNormalizeRemoteConfig(remoteRaw);
        using var remoteDoc = JsonDocument.Parse(cleanRemoteJson);
        using var localDoc = ReadLocalDocument();

        var remoteHash = ComputeSectionsFingerprint(remoteDoc.RootElement);
        var localHash = localDoc is not null
            ? ComputeSectionsFingerprint(localDoc.RootElement)
            : EmptyConfigFingerprint();

        if (string.Equals(localHash, remoteHash, StringComparison.Ordinal))
        {
            lock (_sync)
            {
                _pendingRemoteConfigJson = null;
                _pendingRemoteHash = null;
                _status = new ConfigUpdateStatus
                {
                    Available = false,
                    ShouldNotify = false,
                    Dismissed = false,
                    LocalHash = localHash,
                    RemoteHash = remoteHash,
                    RemoteVersion = remoteVersion,
                    RemoteNote = remoteNote,
                    RemoteUpdatedAt = remoteUpdatedAt,
                    ChangedSheets = Array.Empty<string>(),
                    State = "up_to_date"
                };
                return _status;
            }
        }

        var changedSheets = BuildChangedSheets(localDoc?.RootElement, remoteDoc.RootElement);
        var state = LoadState();
        var dismissed = string.Equals(state.DismissedHash, remoteHash, StringComparison.Ordinal);

        lock (_sync)
        {
            _pendingRemoteConfigJson = cleanRemoteJson;
            _pendingRemoteHash = remoteHash;
            _status = new ConfigUpdateStatus
            {
                Available = true,
                Dismissed = dismissed,
                ShouldNotify = ignoreDismissed || !dismissed,
                LocalHash = localHash,
                RemoteHash = remoteHash,
                RemoteVersion = remoteVersion,
                RemoteNote = remoteNote,
                RemoteUpdatedAt = remoteUpdatedAt,
                ChangedSheets = changedSheets,
                State = "available"
            };
            return _status;
        }
    }

    private ConfigUpdateStatus UpdateUpToDateStatus()
    {
        var localHash = ReadLocalFingerprint();
        lock (_sync)
        {
            _pendingRemoteConfigJson = null;
            _pendingRemoteHash = null;
            _status = new ConfigUpdateStatus
            {
                Available = false,
                ShouldNotify = false,
                Dismissed = false,
                LocalHash = localHash,
                RemoteHash = null,
                ChangedSheets = Array.Empty<string>(),
                State = "up_to_date"
            };
            return _status;
        }
    }

    private static async Task<string?> FetchRemoteConfigTextAsync()
    {
        var overrideUrl = Environment.GetEnvironmentVariable("UTOOL_CONFIG_UPDATE_URL");
        if (!string.IsNullOrWhiteSpace(overrideUrl))
        {
            var (text, _) = await TryDownloadTextAsync(overrideUrl.Trim());
            return text;
        }

        var (primaryText, primaryStatus) = await TryDownloadTextAsync(PrimaryRemoteConfigUrl);
        if (primaryText is not null) return primaryText;
        if (primaryStatus == HttpStatusCode.NotFound)
        {
            var (fallbackText, _) = await TryDownloadTextAsync(FallbackRemoteConfigUrl);
            return fallbackText;
        }
        return null;
    }

    private static async Task<(string? Text, HttpStatusCode? Status)> TryDownloadTextAsync(string baseUrl)
    {
        try
        {
            var separator = baseUrl.Contains('?', StringComparison.Ordinal) ? "&" : "?";
            var url = $"{baseUrl}{separator}cache_bust={DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}";
            using var request = new HttpRequestMessage(HttpMethod.Get, url);
            request.Headers.CacheControl = new CacheControlHeaderValue { NoCache = true, NoStore = true };
            using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(10));
            using var response = await Http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, cts.Token);
            if (!response.IsSuccessStatusCode)
            {
                return (null, response.StatusCode);
            }
            if (response.Content.Headers.ContentLength is > MaxRemoteBytes)
            {
                return (null, response.StatusCode);
            }

            await using var stream = await response.Content.ReadAsStreamAsync(cts.Token);
            using var ms = new MemoryStream();
            var buffer = new byte[8192];
            int read;
            while ((read = await stream.ReadAsync(buffer, cts.Token)) > 0)
            {
                if (ms.Length + read > MaxRemoteBytes)
                {
                    return (null, response.StatusCode);
                }
                ms.Write(buffer, 0, read);
            }
            return (Encoding.UTF8.GetString(ms.ToArray()), response.StatusCode);
        }
        catch
        {
            return (null, null);
        }
    }

    private static (string CleanJson, string? Version, string? Note, string? UpdatedAt) ValidateAndNormalizeRemoteConfig(string rawJson)
    {
        using var doc = JsonDocument.Parse(rawJson);
        var root = doc.RootElement;
        if (root.ValueKind != JsonValueKind.Object)
        {
            throw new InvalidDataException("Конфигурация должна быть JSON-объектом.");
        }

        var hasSheets = root.TryGetProperty("sheets", out var sheetsEl) && sheetsEl.ValueKind == JsonValueKind.Object;
        var hasSections = root.TryGetProperty("sections", out var sectionsEl) && sectionsEl.ValueKind == JsonValueKind.Array;
        var hasManualBlocks = root.TryGetProperty("manualBlocks", out var blocksEl) && blocksEl.ValueKind == JsonValueKind.Array;
        if (!hasSheets && !hasSections && !hasManualBlocks)
        {
            throw new InvalidDataException("Конфигурация не содержит описания листов или секций.");
        }

        if (root.TryGetProperty("signature", out var sigEl) && sigEl.ValueKind == JsonValueKind.String)
        {
            if (!UpdateService.VerifySignedJson(root))
            {
                throw new InvalidDataException("Подпись конфигурации недействительна.");
            }
        }

        string? version = root.TryGetProperty("configVersion", out var vEl) && vEl.ValueKind == JsonValueKind.String
            ? vEl.GetString()?.Trim()
            : null;
        string? note = root.TryGetProperty("note", out var nEl) && nEl.ValueKind == JsonValueKind.String
            ? nEl.GetString()?.Trim()
            : null;
        string? updatedAt = root.TryGetProperty("updatedAt", out var uEl) && uEl.ValueKind == JsonValueKind.String
            ? uEl.GetString()?.Trim()
            : null;

        using var ms = new MemoryStream();
        using (var writer = new Utf8JsonWriter(ms, new JsonWriterOptions
        {
            Indented = true,
            Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping
        }))
        {
            writer.WriteStartObject();
            foreach (var prop in root.EnumerateObject())
            {
                if (string.Equals(prop.Name, "signature", StringComparison.Ordinal)) continue;
                prop.WriteTo(writer);
            }
            writer.WriteEndObject();
        }
        return (Encoding.UTF8.GetString(ms.ToArray()), version, note, updatedAt);
    }

    public static string ComputeSectionsFingerprint(JsonElement root)
    {
        if (root.ValueKind != JsonValueKind.Object)
        {
            return EmptyConfigFingerprint();
        }

        using var ms = new MemoryStream();
        using (var writer = new Utf8JsonWriter(ms, new JsonWriterOptions { Indented = false }))
        {
            writer.WriteStartObject();

            if (root.TryGetProperty("spreadsheetId", out var sid) && sid.ValueKind == JsonValueKind.String)
            {
                var cleanId = sid.GetString()?.Trim() ?? "";
                if (!string.IsNullOrEmpty(cleanId))
                {
                    writer.WriteString("spreadsheetId", cleanId);
                }
            }

            writer.WritePropertyName("sheets");
            writer.WriteStartObject();
            if (root.TryGetProperty("sheets", out var sheetsEl) && sheetsEl.ValueKind == JsonValueKind.Object)
            {
                var nonEmptySheets = new List<(string Name, JsonElement Value)>();
                foreach (var prop in sheetsEl.EnumerateObject())
                {
                    if (!IsSheetNonEmpty(prop.Value)) continue;
                    nonEmptySheets.Add((prop.Name, prop.Value));
                }
                nonEmptySheets.Sort((a, b) => string.CompareOrdinal(a.Name, b.Name));
                foreach (var (name, value) in nonEmptySheets)
                {
                    writer.WritePropertyName(name);
                    WriteCanonicalSheet(writer, value);
                }
            }
            writer.WriteEndObject();

            foreach (var topKey in new[] { "sections", "manualBlocks", "rosterDiscovery" })
            {
                if (root.TryGetProperty(topKey, out var el) &&
                    el.ValueKind is JsonValueKind.Object or JsonValueKind.Array)
                {
                    writer.WritePropertyName(topKey);
                    WriteCanonicalGeneric(writer, el);
                }
            }

            writer.WriteEndObject();
        }
        return Sha256Hex(ms.ToArray());
    }

    private static string EmptyConfigFingerprint()
    {
        using var doc = JsonDocument.Parse("{\"sheets\":{}}");
        return ComputeSectionsFingerprint(doc.RootElement);
    }

    private static bool IsSheetNonEmpty(JsonElement sheet)
    {
        if (sheet.ValueKind != JsonValueKind.Object) return false;
        if (sheet.TryGetProperty("sources", out var s) && s.ValueKind == JsonValueKind.Array && s.GetArrayLength() > 0) return true;
        if (sheet.TryGetProperty("targets", out var t) && t.ValueKind == JsonValueKind.Array && t.GetArrayLength() > 0) return true;
        if (sheet.TryGetProperty("sections", out var sec) && sec.ValueKind == JsonValueKind.Array && sec.GetArrayLength() > 0) return true;
        if (sheet.TryGetProperty("blocks", out var blk) && blk.ValueKind == JsonValueKind.Array && blk.GetArrayLength() > 0) return true;
        return false;
    }

    private static string ComputeSheetFingerprint(JsonElement sheet)
    {
        using var ms = new MemoryStream();
        using (var writer = new Utf8JsonWriter(ms, new JsonWriterOptions { Indented = false }))
        {
            if (IsSheetNonEmpty(sheet)) WriteCanonicalSheet(writer, sheet);
            else writer.WriteNullValue();
        }
        return Sha256Hex(ms.ToArray());
    }

    private static void WriteCanonicalSheet(Utf8JsonWriter writer, JsonElement sheet)
    {
        var sources = NormalizeCellEntries(sheet, "sources");
        var targets = NormalizeCellEntries(sheet, "targets");

        var inferredHours = sources.Any(x => x.Kind == "hours") || targets.Any(x => x.Kind == "hours");
        var inferredPoints = sources.Any(x => x.Kind == "points") || targets.Any(x => x.Kind == "points");
        var collectHours = sheet.TryGetProperty("collectHours", out var ch) && ch.ValueKind is JsonValueKind.True or JsonValueKind.False
            ? ch.GetBoolean()
            : inferredHours;
        var collectPoints = sheet.TryGetProperty("collectPoints", out var cp) && cp.ValueKind is JsonValueKind.True or JsonValueKind.False
            ? cp.GetBoolean()
            : inferredPoints;

        writer.WriteStartObject();
        writer.WriteBoolean("collectHours", collectHours);
        writer.WriteBoolean("collectPoints", collectPoints);

        writer.WritePropertyName("sources");
        WriteCanonicalCellList(writer, sources);

        writer.WritePropertyName("targets");
        WriteCanonicalCellList(writer, targets);

        foreach (var extraKey in new[] { "sections", "blocks" })
        {
            if (sheet.TryGetProperty(extraKey, out var el) &&
                el.ValueKind is JsonValueKind.Object or JsonValueKind.Array &&
                (el.ValueKind == JsonValueKind.Object || el.GetArrayLength() > 0))
            {
                writer.WritePropertyName(extraKey);
                WriteCanonicalGeneric(writer, el);
            }
        }

        writer.WriteEndObject();
    }

    private static List<(string Cell, string Kind)> NormalizeCellEntries(JsonElement sheet, string propName)
    {
        var unique = new Dictionary<string, string>(StringComparer.Ordinal);
        if (!sheet.TryGetProperty(propName, out var arr) || arr.ValueKind != JsonValueKind.Array)
        {
            return new List<(string Cell, string Kind)>();
        }

        foreach (var item in arr.EnumerateArray())
        {
            string rawCell = "";
            string rawKind = "";
            if (item.ValueKind == JsonValueKind.String)
            {
                rawCell = item.GetString() ?? "";
            }
            else if (item.ValueKind == JsonValueKind.Object)
            {
                if (item.TryGetProperty("cell", out var cEl) && cEl.ValueKind == JsonValueKind.String)
                    rawCell = cEl.GetString() ?? "";
                if (item.TryGetProperty("kind", out var kEl) && kEl.ValueKind == JsonValueKind.String)
                    rawKind = kEl.GetString() ?? "";
            }

            var cell = rawCell.Trim().ToUpperInvariant();
            if (string.IsNullOrEmpty(cell)) continue;
            var kind = rawKind.Trim().ToLowerInvariant();
            unique[cell] = kind;
        }

        return unique
            .Select(kvp => (Cell: kvp.Key, Kind: kvp.Value))
            .OrderBy(x => x.Cell, StringComparer.Ordinal)
            .ThenBy(x => x.Kind, StringComparer.Ordinal)
            .ToList();
    }

    private static void WriteCanonicalCellList(Utf8JsonWriter writer, List<(string Cell, string Kind)> items)
    {
        writer.WriteStartArray();
        foreach (var (cell, kind) in items)
        {
            writer.WriteStartObject();
            writer.WriteString("cell", cell);
            writer.WriteString("kind", kind);
            writer.WriteEndObject();
        }
        writer.WriteEndArray();
    }

    private static void WriteCanonicalGeneric(Utf8JsonWriter writer, JsonElement element)
    {
        switch (element.ValueKind)
        {
            case JsonValueKind.Object:
                writer.WriteStartObject();
                var props = new List<(string Name, JsonElement Value)>();
                foreach (var prop in element.EnumerateObject())
                {
                    props.Add((prop.Name, prop.Value));
                }
                props.Sort((a, b) => string.CompareOrdinal(a.Name, b.Name));
                foreach (var (name, value) in props)
                {
                    writer.WritePropertyName(name);
                    WriteCanonicalGeneric(writer, value);
                }
                writer.WriteEndObject();
                break;
            case JsonValueKind.Array:
                writer.WriteStartArray();
                foreach (var item in element.EnumerateArray())
                {
                    WriteCanonicalGeneric(writer, item);
                }
                writer.WriteEndArray();
                break;
            case JsonValueKind.String:
                writer.WriteStringValue(element.GetString());
                break;
            case JsonValueKind.Number:
                writer.WriteNumberValue(element.GetDouble());
                break;
            case JsonValueKind.True:
                writer.WriteBooleanValue(true);
                break;
            case JsonValueKind.False:
                writer.WriteBooleanValue(false);
                break;
            case JsonValueKind.Null:
                writer.WriteNullValue();
                break;
        }
    }

    private static string[] BuildChangedSheets(JsonElement? localRoot, JsonElement remoteRoot)
    {
        var names = new SortedSet<string>(StringComparer.Ordinal);
        JsonElement localSheets = default;
        JsonElement remoteSheets = default;

        if (localRoot is { ValueKind: JsonValueKind.Object } lr &&
            lr.TryGetProperty("sheets", out var ls) && ls.ValueKind == JsonValueKind.Object)
        {
            localSheets = ls;
            foreach (var p in ls.EnumerateObject()) names.Add(p.Name);
        }
        if (remoteRoot.TryGetProperty("sheets", out var rs) && rs.ValueKind == JsonValueKind.Object)
        {
            remoteSheets = rs;
            foreach (var p in rs.EnumerateObject()) names.Add(p.Name);
        }

        var changed = new List<string>();
        foreach (var name in names)
        {
            JsonElement lEl = default;
            JsonElement rEl = default;
            var hasLocal = localSheets.ValueKind == JsonValueKind.Object && localSheets.TryGetProperty(name, out lEl);
            var hasRemote = remoteSheets.ValueKind == JsonValueKind.Object && remoteSheets.TryGetProperty(name, out rEl);

            var localNonEmpty = hasLocal && IsSheetNonEmpty(lEl);
            var remoteNonEmpty = hasRemote && IsSheetNonEmpty(rEl);
            if (!localNonEmpty && !remoteNonEmpty) continue;

            var localFp = localNonEmpty ? ComputeSheetFingerprint(lEl) : "";
            var remoteFp = remoteNonEmpty ? ComputeSheetFingerprint(rEl) : "";
            if (!string.Equals(localFp, remoteFp, StringComparison.Ordinal))
            {
                changed.Add(name);
            }
        }
        return changed.ToArray();
    }

    private string ReadLocalFingerprint()
    {
        using var doc = ReadLocalDocument();
        return doc is not null ? ComputeSectionsFingerprint(doc.RootElement) : EmptyConfigFingerprint();
    }

    private JsonDocument? ReadLocalDocument()
    {
        try
        {
            if (_useCustomConfigPath)
            {
                if (!File.Exists(_configFilePath)) return null;
                return JsonDocument.Parse(File.ReadAllText(_configFilePath, Encoding.UTF8));
            }
            var obj = _google.GetTableVisualConfig();
            var json = JsonSerializer.Serialize(obj);
            return JsonDocument.Parse(json);
        }
        catch
        {
            return null;
        }
    }

    private ConfigUpdateState LoadState()
    {
        try
        {
            if (!File.Exists(_stateFilePath)) return new ConfigUpdateState();
            var json = File.ReadAllText(_stateFilePath, Encoding.UTF8);
            return JsonSerializer.Deserialize<ConfigUpdateState>(json) ?? new ConfigUpdateState();
        }
        catch
        {
            return new ConfigUpdateState();
        }
    }

    private void SaveState(ConfigUpdateState state)
    {
        var json = JsonSerializer.Serialize(state, PrettyJsonOptions);
        WriteAtomicText(_stateFilePath, json);
    }

    private static void WriteAtomicText(string path, string content)
    {
        var dir = Path.GetDirectoryName(path);
        if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);
        var temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            File.WriteAllText(temp, content, new UTF8Encoding(false));
            File.Move(temp, path, true);
        }
        finally
        {
            if (File.Exists(temp)) File.Delete(temp);
        }
    }

    private static string Sha256Hex(byte[] data)
    {
        var hash = SHA256.HashData(data);
        return Convert.ToHexString(hash).ToLowerInvariant();
    }

    internal static void RunSelfTest()
    {
        var tempRoot = Path.Combine(Path.GetTempPath(), $"utool-cfg-selftest-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempRoot);
        try
        {
            var stateFile = Path.Combine(tempRoot, "state.json");
            var configFile = Path.Combine(tempRoot, "config.json");

            var localInitial = """
            {
              "spreadsheetId": "sheet-1",
              "sheets": {
                "Рейтинг": {
                  "collectHours": true,
                  "collectPoints": true,
                  "targets": [{"cell": "O8", "kind": "hours"}],
                  "sources": [{"cell": "N7", "kind": "points"}, {"cell": "N8", "kind": "hours"}]
                },
                "ПустойЛист": {
                  "sources": [],
                  "targets": []
                }
              }
            }
            """;
            File.WriteAllText(configFile, localInitial, new UTF8Encoding(false));

            var service = new ConfigUpdateService(new GoogleSheetsService(), stateFile, configFile);

            // 1. Same sections in different property/cell order produce identical fingerprint.
            var sameRemote = """
            {
              "configVersion": "2026.12.18-2000",
              "note": "same sections",
              "sheets": {
                "Рейтинг": {
                  "sources": [{"cell": "n8", "kind": "hours"}, "N7"],
                  "targets": [{"cell": "o8", "kind": "hours"}]
                }
              },
              "spreadsheetId": "sheet-1"
            }
            """;
            // Normalize sameRemote slightly differently -> test exact match when kinds match:
            var sameRemoteExact = """
            {
              "configVersion": "2026.12.18-2000",
              "updatedAt": "2026-12-18T17:00:00Z",
              "spreadsheetId": "sheet-1",
              "sheets": {
                "Рейтинг": {
                  "sources": [{"cell": "n8", "kind": "hours"}, {"cell": "n7", "kind": "points"}],
                  "targets": [{"cell": "o8", "kind": "hours"}]
                }
              }
            }
            """;
            var sameRes = service.EvaluateRemoteConfig(sameRemoteExact);
            if (sameRes.Available || sameRes.ShouldNotify)
                throw new InvalidOperationException("SelfTest failed: equivalent sections triggered update.");

            // Verify N7 without explicit kind produces different hash cleanly (not ignored).
            using (var d1 = JsonDocument.Parse(sameRemote))
            using (var d2 = JsonDocument.Parse(sameRemoteExact))
            {
                if (ComputeSectionsFingerprint(d1.RootElement) == ComputeSectionsFingerprint(d2.RootElement))
                    throw new InvalidOperationException("SelfTest failed: explicit kind change must change fingerprint.");
            }

            // 2. Modified cell/section triggers Available=true, ShouldNotify=true.
            var changedRemote = """
            {
              "configVersion": "2026.12.18-2010",
              "note": "Добавлена секция N9",
              "spreadsheetId": "sheet-1",
              "sheets": {
                "Рейтинг": {
                  "sources": [
                    {"cell": "N7", "kind": "points"},
                    {"cell": "N8", "kind": "hours"},
                    {"cell": "N9", "kind": "hours"}
                  ],
                  "targets": [{"cell": "O8", "kind": "hours"}]
                }
              }
            }
            """;
            var changedRes = service.EvaluateRemoteConfig(changedRemote);
            if (!changedRes.Available || !changedRes.ShouldNotify || !changedRes.ChangedSheets.Contains("Рейтинг"))
                throw new InvalidOperationException("SelfTest failed: changed config was not detected.");

            // 3. Dismiss suppresses ShouldNotify for same hash, but newer hash sets ShouldNotify=true again.
            var dismissedRes = service.DismissConfigUpdate();
            if (!dismissedRes.Available || dismissedRes.ShouldNotify || !dismissedRes.Dismissed)
                throw new InvalidOperationException("SelfTest failed: dismiss did not suppress notification.");

            var recheckedSame = service.EvaluateRemoteConfig(changedRemote);
            if (recheckedSame.ShouldNotify || !recheckedSame.Available)
                throw new InvalidOperationException("SelfTest failed: dismissed hash re-notified.");

            var newerRemote = """
            {
              "configVersion": "2026.12.18-2015",
              "spreadsheetId": "sheet-1",
              "sheets": {
                "Рейтинг": {
                  "sources": [{"cell": "N10", "kind": "hours"}],
                  "targets": [{"cell": "O10", "kind": "hours"}]
                }
              }
            }
            """;
            var newerRes = service.EvaluateRemoteConfig(newerRemote);
            if (!newerRes.Available || !newerRes.ShouldNotify || newerRes.Dismissed)
                throw new InvalidOperationException("SelfTest failed: newer hash did not notify after previous dismiss.");

            // 4. Invalid signature is rejected.
            var badSigned = """
            {
              "spreadsheetId": "sheet-1",
              "sheets": {},
              "signature": "AAAA"
            }
            """;
            var sigRejected = false;
            try
            {
                ValidateAndNormalizeRemoteConfig(badSigned);
            }
            catch (InvalidDataException)
            {
                sigRejected = true;
            }
            if (!sigRejected)
                throw new InvalidOperationException("SelfTest failed: invalid config signature was accepted.");

            // 5. Apply updates local config and clears notification state.
            service.ApplyConfigUpdate();
            var afterApply = service.GetStatus();
            if (afterApply.Available || afterApply.ShouldNotify || afterApply.State != "up_to_date")
                throw new InvalidOperationException("SelfTest failed: status did not reset after ApplyConfigUpdate.");
        }
        finally
        {
            try { Directory.Delete(tempRoot, recursive: true); } catch { }
        }
    }
}

public sealed record ConfigUpdateStatus
{
    public bool Available { get; init; }
    public bool ShouldNotify { get; init; }
    public bool Dismissed { get; init; }
    public string LocalHash { get; init; } = "";
    public string? RemoteHash { get; init; }
    public string? RemoteVersion { get; init; }
    public string? RemoteNote { get; init; }
    public string? RemoteUpdatedAt { get; init; }
    public string[] ChangedSheets { get; init; } = Array.Empty<string>();
    public string State { get; init; } = "idle";
}

internal sealed class ConfigUpdateState
{
    public string? DismissedHash { get; set; }
    public DateTime? DismissedAtUtc { get; set; }
    public string? LastAppliedHash { get; set; }
    public DateTime? LastAppliedAtUtc { get; set; }
}
