using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Threading;
using System.Threading.Tasks;
// Ed25519 через BouncyCastle: стабильно работает на .NET 6 (в отличие от ECDsa EdDSA).

namespace GeneralApp.Wpf;

/// <summary>
/// Проверяет и применяет обновления программы UTool.
///
/// Модель безопасности (защита канала обновления):
///  - манифест тянется по HTTPS;
///  - подпись манифеста проверяется публичным ключом Ed25519 (см. UpdatePublicKeyBase64);
///    приватный ключ живёт только в CI как секрет и никогда не попадает в клиент;
///  - SHA256 zip-пакета сверяется с тем, что заявлено в подписанном манифесте;
///  - применение файлов выполняет внешний updater.exe, т.к. UTool.exe нельзя
///    перезаписать, пока он запущен.
///
/// Честные границы: код C#/.NET декомпилируется, публичный ключ видно в декомпиляторе
/// (это нормально для асимметричной схемы). Защита — от подмены канала обновления,
/// а не от реверса клиентской логики.
/// </summary>
public sealed class UpdateService
{
    private const string EmbeddedUpdaterResource = "GeneralApp.Wpf.Assets.Updater.updater.exe";
    /// <summary>
    /// URL манифеста последней версии. Размещается на GitHub (raw.githubusercontent.com
    /// или GitHub Pages). Меняется на свой репозиторий.
    /// </summary>
    private const string BuiltInManifestUrl =
        "https://github.com/zarell1/UTool-Releases/releases/latest/download/manifest.json";
    private static string? ManifestUrl =>
        Environment.GetEnvironmentVariable("UTOOL_UPDATE_MANIFEST_URL")
        ?? (BuiltInManifestUrl.StartsWith("__", StringComparison.Ordinal) ? null : BuiltInManifestUrl);

    /// <summary>
    /// Публичный ключ Ed25519 (raw 32 байта, base64). Приватный — только в CI.
    /// Сгенерирован один раз локально; для своего репозитория сгенерируйте свою пару
    /// и замените это значение + положите приватный в секрет SIGNING_PRIVATE_KEY.
    /// </summary>
    private const string UpdatePublicKeyBase64 = "wy2vSctbqocYtWVJvm5GIORnu8GztMXVkf5LWgqwQRI=";

    private static readonly HttpClient Http = new(new HttpClientHandler
    {
        // Никаких обходов проверки сертификатов — HTTPS должен валидироваться строго.
    })
    {
        Timeout = TimeSpan.FromMinutes(5)
    };

    private readonly string _updatesRoot;
    private readonly string _updateLogPath;
    private UpdateStatus _status = new();

    public string UpdaterExePath { get; }

    public UpdateService()
    {
        var localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        var baseDir = Path.Combine(localAppData, "UTool");
        _updatesRoot = Path.Combine(baseDir, "updates");
        _updateLogPath = Path.Combine(baseDir, "logs", "update.log");
        Directory.CreateDirectory(_updatesRoot);
        UpdaterExePath = Path.Combine(baseDir, "updater.exe");

        // updater.exe лежит рядом с приложением как обычный файл (не embedded).
        var nextToApp = Path.Combine(AppContext.BaseDirectory, "updater.exe");
        if (File.Exists(nextToApp))
        {
            try { File.Copy(nextToApp, UpdaterExePath, true); }
            catch { /* некритично — оставим тот, что уже в LocalAppData */ }
        }
        else
        {
            try
            {
                using var source = Assembly.GetExecutingAssembly().GetManifestResourceStream(EmbeddedUpdaterResource);
                if (source is not null)
                {
                    using var target = File.Create(UpdaterExePath);
                    source.CopyTo(target);
                }
            }
            catch { /* ошибка будет показана только при попытке применить обновление */ }
        }
    }

    public UpdateStatus GetStatus() => _status;

    /// <summary>Текущая версия приложения (semver, из AssemblyInformationalVersion).</summary>
    public static string GetCurrentVersion()
    {
        var info = Assembly.GetExecutingAssembly()
            .GetCustomAttribute<AssemblyInformationalVersionAttribute>();
        var raw = info?.InformationalVersion ?? Assembly.GetExecutingAssembly().GetName().Version?.ToString() ?? "0.0.0";
        // informational version может содержать суффикс (+sha); берём только MAJOR.MINOR.PATCH
        var plus = raw.IndexOf('+');
        if (plus > 0) raw = raw[..plus];
        return raw;
    }

    /// <summary>
    /// Проверяет наличие обновления. Возвращает объект статуса с признаком available
    /// и required (если текущая версия ниже minimumRequiredVersion манифеста).
    /// </summary>
    public async Task<UpdateStatus> CheckForUpdateAsync()
    {
        try
        {
            if (string.IsNullOrWhiteSpace(ManifestUrl))
            {
                _status = _status with
                {
                    CurrentVersion = GetCurrentVersion(),
                    Available = false,
                    Required = false,
                    LastError = null,
                    State = UpdateState.UpToDate
                };
                return _status;
            }

            _status = _status with { LastError = null };
            var separator = ManifestUrl.Contains('?', StringComparison.Ordinal) ? "&" : "?";
            var requestUrl = $"{ManifestUrl}{separator}cache_bust={DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}";
            using var request = new HttpRequestMessage(HttpMethod.Get, requestUrl);
            using var checkTimeout = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            request.Headers.CacheControl = new CacheControlHeaderValue { NoCache = true, NoStore = true };
            using var response = await Http.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, checkTimeout.Token);
            response.EnsureSuccessStatusCode();
            var json = await response.Content.ReadAsStringAsync(checkTimeout.Token);

            var manifest = ParseAndVerifyManifest(json);
            var package = manifest.Package!;
            var current = GetCurrentVersion();
            var available = CompareVersions(current, manifest.Version) < 0;
            var required = CompareVersions(current, manifest.MinimumRequiredVersion ?? "0.0.0") < 0;

            _status = _status with
            {
                CurrentVersion = current,
                LatestVersion = manifest.Version,
                Available = available,
                Required = required,
                PackageSize = package.Size,
                PackageSha256 = package.Sha256,
                PackageUrl = package.Url,
                PublishedAt = manifest.PublishedAt,
                LastCheckedAtUtc = DateTime.UtcNow,
                LastError = null,
                State = available ? UpdateState.Available : UpdateState.UpToDate
            };
            WriteUpdateLog($"Check: current={current}, latest={manifest.Version}, available={available}");
        }
        catch (Exception ex)
        {
            _status = _status with { LastError = ex.Message, State = UpdateState.Failed };
            WriteUpdateLog($"Check failed: {ex}");
        }
        return _status;
    }

    /// <summary>
    /// Скачивает и подготавливает пакет во временную папку staging.
    /// Сообщает прогресс через progress (0..100).
    /// </summary>
    public async Task<UpdateStatus> PrepareUpdateAsync(IProgress<int>? progress = null, CancellationToken ct = default)
    {
        try
        {
            if (string.IsNullOrWhiteSpace(_status.PackageUrl) || string.IsNullOrWhiteSpace(_status.PackageSha256))
            {
                var check = await CheckForUpdateAsync();
                if (!check.Available)
                {
                    return _status;
                }
            }

            _status = _status with { State = UpdateState.Downloading, Progress = 0, LastError = null };

            var versionDir = Path.Combine(_updatesRoot, SafeVersionDir(_status.LatestVersion ?? GetCurrentVersion()));
            if (Directory.Exists(versionDir)) Directory.Delete(versionDir, true);
            Directory.CreateDirectory(versionDir);

            var zipPath = Path.Combine(versionDir, "utool-update.zip");
            var stagingDir = Path.Combine(versionDir, "staging");

            // Скачивание с проверкой SHA256 на лету.
            using (var response = await Http.GetAsync(_status.PackageUrl, HttpCompletionOption.ResponseHeadersRead, ct))
            {
                response.EnsureSuccessStatusCode();
                var total = response.Content.Headers.ContentLength ?? _status.PackageSize;
                long done = 0;
                using var contentStream = await response.Content.ReadAsStreamAsync(ct);
                using var fileStream = File.Create(zipPath);
                var buffer = new byte[81920];
                int read;
                while ((read = await contentStream.ReadAsync(buffer, ct)) > 0)
                {
                    await fileStream.WriteAsync(buffer.AsMemory(0, read), ct);
                    done += read;
                    if (total > 0)
                    {
                        var pct = (int)(done * 100 / total);
                        progress?.Report(pct);
                        _status = _status with { Progress = pct };
                    }
                }
            }

            // Проверка целостности zip (защита от подмены/модификации в канале).
            var actualHash = await Sha256OfFileAsync(zipPath);
            if (!string.Equals(actualHash, _status.PackageSha256, StringComparison.OrdinalIgnoreCase))
            {
                throw new InvalidDataException(
                    $"Нарушена целостность пакета: ожидался SHA256 {_status.PackageSha256}, получен {actualHash}.");
            }

            _status = _status with { State = UpdateState.Extracting };
            await Task.Run(() => ZipFile.ExtractToDirectory(zipPath, stagingDir, overwriteFiles: true), ct);

            _status = _status with
            {
                State = UpdateState.ReadyToApply,
                StagingPath = stagingDir,
                Progress = 100
            };
            WriteUpdateLog($"Prepared version {_status.LatestVersion} in {stagingDir}");
        }
        catch (Exception ex)
        {
            _status = _status with { State = UpdateState.Failed, LastError = ex.Message };
            WriteUpdateLog($"Prepare failed: {ex}");
        }
        return _status;
    }

    /// <summary>
    /// Запускает внешний updater.exe для применения подготовленных файлов и выходит.
    /// Возвращает false, если updater не найден или staging не готов.
    /// </summary>
    public bool ApplyUpdate()
    {
        if (_status.State != UpdateState.ReadyToApply || string.IsNullOrWhiteSpace(_status.StagingPath))
        {
            return false;
        }
        if (!File.Exists(UpdaterExePath))
        {
            _status = _status with { State = UpdateState.Failed, LastError = "Программа применения обновления не найдена (updater.exe)." };
            return false;
        }

        var targetExe = Environment.ProcessPath
            ?? Path.Combine(AppContext.BaseDirectory, "UTool.exe");
        var pid = Environment.ProcessId;
        var args = $"--pid {pid} --staging \"{_status.StagingPath}\" --target-exe \"{targetExe}\"";

        try
        {
            var targetDirectory = Path.GetDirectoryName(targetExe)!;
            var probe = Path.Combine(targetDirectory, $".utool-write-{Guid.NewGuid():N}.tmp");
            try
            {
                using var stream = new FileStream(probe, FileMode.CreateNew,
                    FileAccess.Write, FileShare.None, 4096, FileOptions.DeleteOnClose);
                stream.WriteByte(0);
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                throw new IOException($"Не удалось записать файл обновления в «{targetDirectory}»: {ex.Message}", ex);
            }

            // The updater must not run from the install directory: Windows would
            // prevent the new package from replacing the running updater.exe.
            var runnerDir = Path.Combine(Path.GetTempPath(), "UTool-updater");
            var runnerPath = Path.Combine(runnerDir, "updater.exe");
            Directory.CreateDirectory(runnerDir);
            File.Copy(UpdaterExePath, runnerPath, overwrite: true);

            using var updater = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(runnerPath, args)
            {
                UseShellExecute = false,
                CreateNoWindow = true
            }) ?? throw new InvalidOperationException("Не удалось запустить updater.exe.");
            _status = _status with { State = UpdateState.Applying };
            WriteUpdateLog($"Updater started: target={targetExe}, version={_status.LatestVersion}");
            return true;
        }
        catch (Exception ex)
        {
            _status = _status with { State = UpdateState.Failed, LastError = ex.Message };
            WriteUpdateLog($"Apply failed: {ex}");
            return false;
        }
    }

    private void WriteUpdateLog(string message)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(_updateLogPath)!);
            File.AppendAllText(_updateLogPath,
                $"[{DateTimeOffset.Now:O}] {message}{Environment.NewLine}");
        }
        catch
        {
            // Update diagnostics must not interrupt startup or recovery.
        }
    }

    // ---- разбор и проверка манифеста ----

    internal static bool VerifySignedJson(JsonElement root)
    {
        if (root.ValueKind != JsonValueKind.Object) return false;
        if (!root.TryGetProperty("signature", out var sigNode) || sigNode.ValueKind != JsonValueKind.String)
            return false;
        var signatureBase64 = sigNode.GetString() ?? "";
        if (string.IsNullOrWhiteSpace(signatureBase64)) return false;

        try
        {
            var canonical = BuildCanonicalForSigning(root);
            var signature = Convert.FromBase64String(signatureBase64);
            var publicKey = Ed25519PublicKeyParameters.FromBase64(UpdatePublicKeyBase64);
            return Ed25519Verify(publicKey, canonical, signature);
        }
        catch
        {
            return false;
        }
    }

    private static ManifestPayload ParseAndVerifyManifest(string json)
    {
        using var doc = JsonDocument.Parse(json);
        var root = doc.RootElement;

        if (!root.TryGetProperty("signature", out var sigNode) || sigNode.ValueKind != JsonValueKind.String)
        {
            throw new InvalidDataException("Манифест не содержит подписи.");
        }
        if (!VerifySignedJson(root))
        {
            throw new InvalidDataException("Подпись манифеста недействительна: возможно, пакет подменён.");
        }

        var manifest = JsonSerializer.Deserialize<ManifestPayload>(json, JsonOptions)
            ?? throw new InvalidDataException("Не удалось разобрать манифест.");

        if (manifest.Package is null
            || string.IsNullOrWhiteSpace(manifest.Package.Url)
            || string.IsNullOrWhiteSpace(manifest.Package.Sha256))
        {
            throw new InvalidDataException("Манифест не содержит данных о пакете.");
        }
        if (string.IsNullOrWhiteSpace(manifest.Version))
        {
            throw new InvalidDataException("Манифест не содержит версии.");
        }
        return manifest;
    }

    /// <summary>
    /// Строит canonical JSON (UTF-8) объекта без поля signature. Поля идут
    /// в алфавитном порядке, без пробелов — чтобы подпись была детерминирована
    /// и между CI (sign-manifest.ps1) и клиентом.
    /// </summary>
    private static byte[] BuildCanonicalForSigning(JsonElement root)
    {
        using var ms = new MemoryStream();
        using (var writer = new Utf8JsonWriter(ms, new JsonWriterOptions { Indented = false }))
        {
            WriteCanonical(writer, root, skipField: "signature");
        }
        return ms.ToArray();
    }

    private static void WriteCanonical(Utf8JsonWriter writer, JsonElement element, string? skipField = null)
    {
        switch (element.ValueKind)
        {
            case JsonValueKind.Object:
                writer.WriteStartObject();
                // Свойства объекта записываем в алфавитном порядке — детерминизм.
                var props = new List<(string Name, JsonElement Value)>();
                foreach (var prop in element.EnumerateObject())
                {
                    if (skipField is not null && string.Equals(prop.Name, skipField, StringComparison.Ordinal))
                    {
                        continue;
                    }
                    props.Add((prop.Name, prop.Value));
                }
                props.Sort((a, b) => string.CompareOrdinal(a.Name, b.Name));
                foreach (var (name, value) in props)
                {
                    writer.WritePropertyName(name);
                    WriteCanonical(writer, value, null);
                }
                writer.WriteEndObject();
                break;
            case JsonValueKind.Array:
                writer.WriteStartArray();
                foreach (var item in element.EnumerateArray())
                {
                    WriteCanonical(writer, item, null);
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

    // ---- утилиты ----

    private static async Task<string> Sha256OfFileAsync(string path)
    {
        // На net6.0 SHA256.HashData(stream) недоступен (только byte[]), поэтому
        // используем классический ComputeHash. Файл уже на диске — I/O не блокирует UI,
        // т.к. PrepareUpdateAsync всё равно вызывается из пула потоков через await.
        using var stream = File.OpenRead(path);
        using var sha = SHA256.Create();
        var hash = await sha.ComputeHashAsync(stream);
        return Convert.ToHexString(hash).ToLowerInvariant();
    }

    private static int CompareVersions(string a, string b)
    {
        var pa = ParseVersion(a);
        var pb = ParseVersion(b);
        int c = pa.Major.CompareTo(pb.Major); if (c != 0) return c;
        c = pa.Minor.CompareTo(pb.Minor); if (c != 0) return c;
        c = pa.Build.CompareTo(pb.Build); if (c != 0) return c;
        return pa.Patch.CompareTo(pb.Patch);
    }

    private static (int Major, int Minor, int Build, int Patch) ParseVersion(string v)
    {
        var parts = (v ?? "0.0.0.0").TrimStart('v', 'V').Split('.', StringSplitOptions.RemoveEmptyEntries);
        int major = parts.Length > 0 && int.TryParse(parts[0], out var a) ? a : 0;
        int minor = parts.Length > 1 && int.TryParse(parts[1], out var b) ? b : 0;
        int build = parts.Length > 2 && int.TryParse(parts[2], out var c) ? c : 0;
        int patch = parts.Length > 3 && int.TryParse(parts[3], out var d) ? d : 0;
        return (major, minor, build, patch);
    }

    private static string SafeVersionDir(string version)
    {
        var sb = new StringBuilder();
        foreach (var ch in version)
        {
            sb.Append(char.IsLetterOrDigit(ch) || ch is '.' or '-' or '_' ? ch : '_');
        }
        return sb.ToString();
    }

    // ---- примитивы Ed25519 (через BouncyCastle — стабильно на .NET 6) ----

    private sealed class Ed25519PublicKeyParameters
    {
        public byte[] RawBytes { get; }
        private Ed25519PublicKeyParameters(byte[] raw) => RawBytes = raw;
        public static Ed25519PublicKeyParameters FromBase64(string b64)
            => new(Convert.FromBase64String(b64));
    }

    private static bool Ed25519Verify(Ed25519PublicKeyParameters pub, byte[] data, byte[] signature)
    {
        try
        {
            var verifier = new Org.BouncyCastle.Crypto.Signers.Ed25519Signer();
            var keyParams = new Org.BouncyCastle.Crypto.Parameters.Ed25519PublicKeyParameters(pub.RawBytes, 0);
            verifier.Init(forSigning: false, keyParams);
            verifier.BlockUpdate(data, 0, data.Length);
            return verifier.VerifySignature(signature);
        }
        catch
        {
            // Повреждённый ключ/подпись или сбой библиотеки — считаем невалидным.
            return false;
        }
    }

    /// <summary>Свойство-политика snake_case для сериализации манифеста (для .NET 6).</summary>
    private sealed class SnakeCaseNamingPolicy : JsonNamingPolicy
    {
        public override string ConvertName(string name)
        {
            if (string.IsNullOrEmpty(name)) return name;
            var sb = new StringBuilder();
            for (int i = 0; i < name.Length; i++)
            {
                var c = name[i];
                if (char.IsUpper(c))
                {
                    if (i > 0) sb.Append('_');
                    sb.Append(char.ToLowerInvariant(c));
                }
                else
                {
                    sb.Append(c);
                }
            }
            return sb.ToString();
        }
    }

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = new SnakeCaseNamingPolicy(),
        PropertyNameCaseInsensitive = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull
    };
}

public sealed record UpdateStatus
{
    public string CurrentVersion { get; init; } = UpdateService.GetCurrentVersion();
    public string? LatestVersion { get; init; }
    public bool Available { get; init; }
    public bool Required { get; init; }
    public long PackageSize { get; init; }
    public string? PackageSha256 { get; init; }
    public string? PackageUrl { get; init; }
    public string? PublishedAt { get; init; }
    public DateTime? LastCheckedAtUtc { get; init; }
    public string? LastError { get; init; }
    public UpdateState State { get; init; } = UpdateState.Idle;
    public int Progress { get; init; }
    public string? StagingPath { get; init; }
}

public enum UpdateState
{
    Idle,
    Available,
    Downloading,
    Extracting,
    ReadyToApply,
    Applying,
    UpToDate,
    Failed
}

public sealed class ManifestPayload
{
    public string Version { get; set; } = "";
    public string? PublishedAt { get; set; }
    public string? MinimumRequiredVersion { get; set; } = "0.0.0";
    public ManifestPackage? Package { get; set; }
}

public sealed class ManifestPackage
{
    public string Url { get; set; } = "";
    public long Size { get; set; }
    public string Sha256 { get; set; } = "";
}
