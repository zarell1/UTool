using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;

namespace GeneralApp.Wpf;

public sealed class BridgeService
{
    private const string BridgeVersion = "2026.07.27.01";
    private const string BridgeDataDirName = "utool_bridge";
    private const string ClientCommandFileName = "command_client.txt";
    private const string MenuCommandFileName = "command_menu.txt";
    private const string NativeCommandFileName = "command_native_v36.txt";
    private const string ClientResultFileName = "result_client.json";
    private const string MenuResultFileName = "result_menu.json";
    private const string ClientStatusFileName = "status_client.json";
    private const string MenuStatusFileName = "status_menu.json";
    private const string ClientBridgeFileName = "utool_console_bridge.lua";
    private const string MenuBridgeFileName = "utool_console_bridge_menu.lua";
    private const string MenuPatchStart = "-- UTOOL_BRIDGE_MENU_PATCH_START";
    private const string MenuPatchEnd = "-- UTOOL_BRIDGE_MENU_PATCH_END";

    // Режим доставки моста. Native — мост грузится в игру через подключаемый
    // модуль из runtime/, папка GMod не трогается (актуально для серверов, где
    // клиентские скрипты выключены). File — legacy: копирование в garrysmod/.
    private static readonly bool NativeDelivery = true;

    private readonly string _runtimeDir;
    private readonly string _logFile;
    private BridgeState _bridgeState;
    private long _lastCommandId;
    private readonly List<FeedEntry> _feed = new();
    private long _nextFeedId;
    private readonly Dictionary<string, long> _lastResultIds = new() { ["client"] = 0, ["menu"] = 0 };
    private string? _consoleLogFile;
    private long _consoleCursor;
    private long _chatCursor;
    private long _nativeChatCursor;
    private long _nativeConsoleCursor;
    private long _automationNativeCursor;
    private long _automationNativeChatCursor;
    private string? _lastNamedChatBody;
    private DateTime _lastNamedChatAtUtc = DateTime.MinValue;
    private string? _lastNativeChatLine;
    private DateTime _lastNativeChatAtUtc = DateTime.MinValue;
    private readonly Dictionary<string, string> _serverNamesBySteamId = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, string> _steamIdsBySteamName = new(StringComparer.OrdinalIgnoreCase);
    private bool _restartRequiredAfterInstall;
    private readonly InjectorService _injector = new();

    private int _lastInjectedPid;
    private string? _lastInjectionError;
    private bool _lastInjectionOk;
    private bool _nativeActive;
    private readonly object _autoInjectSync = new();
    private readonly HashSet<int> _permanentInjectionFailedPids = new();
    private int _lastAutoInjectPid;
    private DateTime _lastAutoInjectAttemptUtc = DateTime.MinValue;
    private string? _lastAutoInjectError;
    private bool _autoInjectInFlight;

    public BridgeService()
    {
        AppPaths.Initialize();
        _runtimeDir = AppPaths.Runtime;
        Directory.CreateDirectory(_runtimeDir);
        _logFile = Path.Combine(AppPaths.Logs, "bridge.log");
        CleanupStaleSessions();
        _bridgeState = InspectBridge();
        _consoleLogFile = _bridgeState.ConsoleLogFile;
        _consoleCursor = InitialConsoleCursor(_bridgeState);
        _chatCursor = CurrentChatSize();
        _nativeChatCursor = CurrentNativeChatSize();
        _nativeConsoleCursor = CurrentNativeConsoleSize();
        LearnServerNames(ReadFileTail(NativeConsoleOutputPath(), 2 * 1024 * 1024));
        _automationNativeCursor = _nativeConsoleCursor;
        _automationNativeChatCursor = _nativeChatCursor;
        _lastNamedChatBody = null;
        _lastNamedChatAtUtc = DateTime.MinValue;
        _lastResultIds = InitialResultIds(_bridgeState);
        Log($"Bridge inspect status: {_bridgeState.Message}");
        if (_bridgeState.GameRunning)
        {
            TryScheduleAutoInject();
        }
    }

    public Dictionary<string, object?> GetBridgeState()
    {
        var inspected = InspectBridge();
        if (!inspected.GameRunning || inspected.ClientReady || inspected.MenuReady)
        {
            _restartRequiredAfterInstall = false;
        }
        RefreshSession(inspected);
        if (inspected.GameRunning && !_nativeActive)
        {
            TryScheduleAutoInject();
        }

        var luaReady = inspected.ClientReady && ClientStatusIsCurrent(inspected);
        var ready = _nativeActive || luaReady;
        _bridgeState = inspected with
        {
            RestartRequired = _restartRequiredAfterInstall,
            InjectionStatus = DescribeInjection(inspected.GameRunning, ready),
            ClientReady = ready,
            InjectionPid = _lastInjectedPid,
            InjectionError = _lastInjectionError,
            InjectionOk = _nativeActive
        };
        SyncConsoleTarget();
        SyncNativeChatOutput();
        SyncNativeConsoleOutput();
        SyncConsoleLog();
        SyncExecutorResults();
        return SerializeState(_bridgeState);
    }

    private string? _queue;
    private DateTime _sessionStartedUtc;
    private readonly Dictionary<string, DateTime> _pending = new();
    private const int BridgeProtocol = 1;

    private void RefreshSession(BridgeState state)
    {
        string? queue = null;
        _lastInjectedPid = 0;
        _lastInjectionError = null;
        _lastInjectionOk = false;
        _nativeActive = false;
        _sessionStartedUtc = default;
        foreach (var process in GetRunningGmodProcesses())
        {
            using (process)
            {
                if (state.DataDir is null) continue;
                try
                {
                    var started = process.StartTime.ToUniversalTime();
                    var key = FormattableString.Invariant($"{process.Id}_{started.ToFileTimeUtc()}");
                    var status = Path.Combine(state.DataDir, $"session_{key}.txt");
                    if (!File.Exists(status)) continue;
                    var parts = File.ReadAllText(status).Split(' ');
                    if (parts.Length != 3 || parts[0] != BridgeProtocol.ToString())
                    {
                        _lastInjectionError = "Несовместимая версия протокола моста.";
                        continue;
                    }
                    if (!IsWow64Process(process.Handle, out var wow64) || parts[1] != (wow64 ? "32" : "64"))
                    {
                        _lastInjectionError = "Не совпала разрядность моста и игры.";
                        continue;
                    }
                    _lastInjectedPid = process.Id;
                    _sessionStartedUtc = started;
                    _lastInjectionOk = true;
                    if (parts[2] == "ready")
                    {
                        queue = Path.Combine(state.DataDir, $"queue_{key}");
                        _nativeActive = true;
                    }
                    break;
                }
                catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or
                    InvalidOperationException or System.ComponentModel.Win32Exception)
                {
                    _lastInjectionError = ex.Message;
                }
            }
        }

        if (!state.GameRunning)
        {
            lock (_autoInjectSync)
            {
                _permanentInjectionFailedPids.Clear();
                _lastAutoInjectError = null;
                _lastAutoInjectPid = 0;
            }
        }
        else if (_nativeActive)
        {
            lock (_autoInjectSync)
            {
                _lastAutoInjectError = null;
                if (_lastInjectedPid > 0) _permanentInjectionFailedPids.Remove(_lastInjectedPid);
            }
        }
        else if (_lastInjectionError is null)
        {
            lock (_autoInjectSync)
            {
                if (!string.IsNullOrEmpty(_lastAutoInjectError))
                {
                    _lastInjectionError = _lastAutoInjectError;
                }
            }
        }

        if (!_nativeActive && _lastInjectionError is null && state.BridgePresent && state.GameRunning)
        {
            var lua = state.DataDir is null ? null : ReadJsonFile(Path.Combine(state.DataDir, ClientStatusFileName));
            if (lua is not null && lua.TryGetValue("module_error", out var error) &&
                error.ValueKind == JsonValueKind.String && !string.IsNullOrEmpty(error.GetString()))
                _lastInjectionError = error.GetString();
            else if (_lastInjectionOk && DateTime.UtcNow - _sessionStartedUtc > TimeSpan.FromSeconds(30))
                _lastInjectionError = "Истекло время ожидания канала команд.";
        }
        SyncAcknowledgements();
        if (_queue != queue)
        {
            foreach (var id in _pending.Keys)
                AppendFeed("assistant", $"Результат команды {id} неизвестен: сеанс завершён.");
            _pending.Clear();
        }
        _queue = queue;
    }

    private bool ClientStatusIsCurrent(BridgeState state) =>
        _sessionStartedUtc != default && state.DataDir is not null &&
        File.GetLastWriteTimeUtc(Path.Combine(state.DataDir, ClientStatusFileName)) >= _sessionStartedUtc;

    [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool IsWow64Process(IntPtr process, out bool wow64);

    public Dictionary<string, object> InjectBridge()
    {
        try
        {
            lock (_autoInjectSync)
            {
                _permanentInjectionFailedPids.Clear();
                _lastAutoInjectAttemptUtc = DateTime.MinValue;
                _lastAutoInjectError = null;
            }
            var installed = EnsureBridge();
            _restartRequiredAfterInstall = installed.RestartRequired;
            RefreshSession(installed);
            return _nativeActive
                ? new() { ["ok"] = true, ["pid"] = _lastInjectedPid }
                : new() { ["ok"] = false, ["pid"] = _lastInjectedPid,
                    ["error"] = _lastInjectionError ?? installed.Message };
        }
        catch (Exception ex)
        {
            return new() { ["ok"] = false, ["error"] = ex.Message };
        }
    }

    private string DescribeInjection(bool gameRunning, bool clientReady)
    {
        if (!gameRunning) return "idle";
        if (_nativeActive) return clientReady ? "lua_ready" : "native_ready";
        if (_lastInjectionError is not null) return $"failed: {_lastInjectionError}";
        if (_lastInjectionOk) return "module_loaded";
        return "pending";
    }

    private void SyncAcknowledgements()
    {
        if (_queue is null) return;
        foreach (var (id, deadline) in _pending.ToArray())
        {
            try
            {
                var ack = Path.Combine(_queue, id + ".ack");
                if (File.Exists(ack))
                {
                    var outcome = File.ReadAllText(ack);
                    if (outcome != "dispatched")
                    {
                        AppendFeed("assistant", $"Команда {id} отклонена мостом: {outcome}.");
                    }
                    _pending.Remove(id);
                    continue;
                }
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
            if (DateTime.UtcNow < deadline) continue;
            AppendFeed("assistant", $"Результат команды {id} неизвестен: нет подтверждения.");
            _pending.Remove(id);
        }
    }

    public Dictionary<string, object> GetFeed()
    {
        SyncNativeChatOutput();
        SyncNativeConsoleOutput();
        SyncConsoleLog();
        SyncChatOutput();
        SyncExecutorResults();
        return new Dictionary<string, object>
        {
            ["items"] = _feed.Select(item => new Dictionary<string, object>
            {
                ["id"] = item.Id,
                ["role"] = item.Role,
                ["text"] = item.Text,
                ["kind"] = item.Kind
            }).ToList()
        };
    }

    public Dictionary<string, object> ClearFeed()
    {
        _feed.Clear();
        _nextFeedId = 0;
        SyncConsoleTarget();
        _consoleCursor = CurrentConsoleSize();
        _chatCursor = CurrentChatSize();
        _nativeConsoleCursor = CurrentNativeConsoleSize();
        _lastNamedChatBody = null;
        _lastNamedChatAtUtc = DateTime.MinValue;
        return new Dictionary<string, object> { ["ok"] = true };
    }

    public Dictionary<string, object> GetAutomationOutput()
    {
        var path = AutomationOutputPath();
        string content;
        try { content = path is not null && File.Exists(path) ? File.ReadAllText(path, Encoding.UTF8) : string.Empty; }
        catch (IOException) { content = string.Empty; }
        var nativePath = NativeConsoleOutputPath();
        var nativeContent = ReadTextFromOffset(nativePath, _automationNativeCursor);
        if (!string.IsNullOrWhiteSpace(nativeContent))
            content = string.IsNullOrWhiteSpace(content) ? nativeContent : content.TrimEnd() + "\n" + nativeContent;
        var nativeChatContent = ReadNativeChatTextFromOffset(NativeChatOutputPath(), _automationNativeChatCursor);
        if (!string.IsNullOrWhiteSpace(nativeChatContent))
            content = string.IsNullOrWhiteSpace(content) ? nativeChatContent : content.TrimEnd() + "\n" + nativeChatContent;
        var readyPath = string.IsNullOrWhiteSpace(_bridgeState.DataDir) ? null : Path.Combine(_bridgeState.DataDir, "automation_capture_ready.txt");
        var nativeReady = _nativeActive && nativePath is not null && File.Exists(nativePath);
        return new Dictionary<string, object> { ["text"] = content, ["ready"] = nativeReady || readyPath is not null && File.Exists(readyPath) };
    }

    public Dictionary<string, object> ClearAutomationOutput()
    {
        var path = AutomationOutputPath();
        if (path is not null) Try(() => File.WriteAllText(path, string.Empty, Encoding.UTF8));
        _automationNativeCursor = CurrentNativeConsoleSize();
        _automationNativeChatCursor = CurrentNativeChatSize();
        return new Dictionary<string, object> { ["ok"] = true };
    }

    private static string ReadNativeChatTextFromOffset(string? path, long offset)
    {
        var jsonLines = ReadTextFromOffset(path, offset);
        if (string.IsNullOrWhiteSpace(jsonLines)) return string.Empty;
        var messages = new List<string>();
        foreach (var line in jsonLines.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.RemoveEmptyEntries))
        {
            try
            {
                using var json = JsonDocument.Parse(line);
                if (json.RootElement.TryGetProperty("text", out var text)) messages.Add(text.GetString() ?? string.Empty);
            }
            catch (JsonException) { }
        }
        return string.Join("\n", messages);
    }

    private static string ReadTextFromOffset(string? path, long offset)
    {
        if (path is null || !File.Exists(path)) return string.Empty;
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            if (offset > stream.Length) offset = 0;
            stream.Seek(offset, SeekOrigin.Begin);
            using var reader = new StreamReader(stream, Encoding.UTF8, true);
            return reader.ReadToEnd();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return string.Empty; }
    }

    private string? AutomationOutputPath() => string.IsNullOrWhiteSpace(_bridgeState.DataDir) ? null : Path.Combine(_bridgeState.DataDir, "automation_output.txt");

    public Dictionary<string, object?> InstallBridge()
    {
        _bridgeState = EnsureBridge();
        _restartRequiredAfterInstall = _bridgeState.RestartRequired;
        ResetResultIds(_bridgeState);
        SyncConsoleTarget();
        _consoleCursor = InitialConsoleCursor(_bridgeState);
        Log($"Bridge install triggered: {_bridgeState.Message}");
        return SerializeState(_bridgeState);
    }

    public Dictionary<string, object?> RestartGame()
    {
        _restartRequiredAfterInstall = false;
        _bridgeState = RestartGmod();
        ResetResultIds(_bridgeState);
        SyncConsoleTarget();
        _consoleCursor = InitialConsoleCursor(_bridgeState);
        Log($"Garry's Mod restart triggered: {_bridgeState.Message}");
        return SerializeState(_bridgeState);
    }

    public Dictionary<string, object> SendCommand(string command)
    {
        SyncConsoleLog();
        SyncExecutorResults();

        if (_bridgeState.Outdated)
        {
            return Result(false, "Сначала обновите мост.");
        }

        if (!_bridgeState.BridgePresent)
        {
            return Result(false, "Сначала установите мост.");
        }

        var displayCommand = command.Replace("\r\n", "\n").Replace('\r', '\n').Trim();
        if (string.IsNullOrWhiteSpace(displayCommand))
        {
            return Result(false, "Команда пустая.");
        }

        RefreshSession(_bridgeState);
        var targets = SelectCommandTargets();
        if (targets.Count == 0)
        {
            return Result(false, "Мост еще не активен.");
        }

        var commandId = NextCommandId();
        AppendFeed("user", displayCommand, "command");
        _consoleCursor = CurrentConsoleSize();
        try { DispatchBridgeCommand(displayCommand, commandId, targets); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return Result(false, ex.Message);
        }
        return Result(true, "Команда отправлена.");
    }

    private BridgeState EnsureBridge()
    {
        Directory.CreateDirectory(_runtimeDir);
        WriteRuntimeAssets();

        var running = GetRunningGmodProcesses();
        var gmodPath = FindGmodInstall(running);
        try
        {
            if (running.Count == 0)
            {
                return BuildNativeState(running, gmodPath, "Garry's Mod не запущен.");
            }

            using var readyProcess = _injector.FindReadyGmodProcess();
            if (readyProcess is null)
            {
                return BuildNativeState(running, gmodPath, "Garry's Mod еще загружается, подождите несколько секунд.");
            }

            var injectResult = _injector.Inject(readyProcess);
            lock (_autoInjectSync)
            {
                _lastAutoInjectPid = readyProcess.Id;
                _lastAutoInjectAttemptUtc = DateTime.UtcNow;
                if (injectResult.Ok)
                {
                    _lastAutoInjectError = null;
                    _permanentInjectionFailedPids.Remove(readyProcess.Id);
                }
                else
                {
                    _lastAutoInjectError = injectResult.Error;
                    if (injectResult.IsPermanentError)
                    {
                        _permanentInjectionFailedPids.Add(readyProcess.Id);
                    }
                }
            }

            if (!injectResult.Ok)
            {
                Log($"Native bridge injection failed (pid={readyProcess.Id}): {injectResult.Error}");
                return BuildNativeState(running, gmodPath, injectResult.Error ?? "Не удалось подключить нативный мост.");
            }

            Log($"Native bridge connected (pid={readyProcess.Id}, method={injectResult.Method}).");
            return BuildNativeState(running, gmodPath, "Нативный мост подключен.", installed: true);
        }
        finally
        {
            foreach (var p in running) p.Dispose();
        }
    }

    private BridgeState InspectBridge()
    {
        var running = GetRunningGmodProcesses();
        var gmodPath = FindGmodInstall(running);
        try
        {
            var message = running.Count == 0
                ? "Garry's Mod не запущен."
                : _nativeActive
                    ? "Нативный мост подключен."
                    : "Готов к подключению к Garry's Mod.";
            return BuildNativeState(running, gmodPath, message, installed: _nativeActive);
        }
        finally
        {
            foreach (var p in running) p.Dispose();
        }
    }

    private void TryScheduleAutoInject()
    {
        using var readyProcess = _injector.FindReadyGmodProcess();
        if (readyProcess is null) return;
        var pid = readyProcess.Id;

        lock (_autoInjectSync)
        {
            if (_autoInjectInFlight) return;
            if (_permanentInjectionFailedPids.Contains(pid)) return;
            if (_lastAutoInjectPid == pid && DateTime.UtcNow - _lastAutoInjectAttemptUtc < TimeSpan.FromSeconds(3))
            {
                return;
            }
            _autoInjectInFlight = true;
            _lastAutoInjectPid = pid;
            _lastAutoInjectAttemptUtc = DateTime.UtcNow;
        }

        _ = Task.Run(() =>
        {
            try
            {
                EnsureBridge();
            }
            catch (Exception ex)
            {
                lock (_autoInjectSync)
                {
                    _lastAutoInjectError = ex.Message;
                }
                Log($"Auto-inject exception: {ex.Message}");
            }
            finally
            {
                lock (_autoInjectSync)
                {
                    _autoInjectInFlight = false;
                }
            }
        });
    }

    private void CleanupStaleSessions()
    {
        Try(() =>
        {
            var bridgeDir = Path.Combine(AppPaths.Root, "bridge");
            if (!Directory.Exists(bridgeDir)) return;
            var activePids = new HashSet<int>();
            foreach (var p in GetRunningGmodProcesses())
            {
                using (p) activePids.Add(p.Id);
            }
            foreach (var file in Directory.EnumerateFiles(bridgeDir, "session_*.txt"))
            {
                var name = Path.GetFileNameWithoutExtension(file);
                var parts = name.Split('_');
                if (parts.Length == 3 && int.TryParse(parts[1], out var pid) && !activePids.Contains(pid))
                {
                    Try(() => File.Delete(file));
                }
            }
        });
    }

    private BridgeState BuildNativeState(List<Process> running, string? gmodPath, string message,
        bool installed = false, bool bridgePresent = true, bool outdated = false)
    {
        string? launchPath = gmodPath is not null && File.Exists(Path.Combine(gmodPath, "gmod.exe"))
            ? Path.Combine(gmodPath, "gmod.exe")
            : null;
        string? consoleLog = null;
        if (gmodPath is not null)
        {
            var directory = Path.Combine(gmodPath, "garrysmod");
            consoleLog = new[] { "console.log", "console.txt" }
                .Select(name => new FileInfo(Path.Combine(directory, name)))
                .Where(file => file.Exists)
                .OrderByDescending(file => file.LastWriteTimeUtc)
                .FirstOrDefault()?.FullName ?? Path.Combine(directory, "console.log");
        }

        // Мост хранит файлы протокола в профиле UTool.
        var dataDir = Path.Combine(AppPaths.Root, "bridge");
        var clientCommandFile = Path.Combine(dataDir, ClientCommandFileName);
        var menuCommandFile = Path.Combine(dataDir, MenuCommandFileName);
        var nativeCommandFile = Path.Combine(dataDir, NativeCommandFileName);
        var clientResultFile = Path.Combine(dataDir, ClientResultFileName);
        var menuResultFile = Path.Combine(dataDir, MenuResultFileName);
        var clientStatusFile = Path.Combine(dataDir, ClientStatusFileName);
        var menuStatusFile = Path.Combine(dataDir, MenuStatusFileName);

        var clientReady = StatusMatchesCurrentBridge(ReadJsonFile(clientStatusFile));
        var menuReady = StatusMatchesCurrentBridge(ReadJsonFile(menuStatusFile));

        return new BridgeState(
            Installed: installed,
            Message: message,
            RuntimeCopy: RuntimeClientBridge,
            DataDir: dataDir,
            ClientCommandFile: clientCommandFile,
            MenuCommandFile: menuCommandFile,
            NativeCommandFile: nativeCommandFile,
            ClientResultFile: clientResultFile,
            MenuResultFile: menuResultFile,
            ClientStatusFile: clientStatusFile,
            MenuStatusFile: menuStatusFile,
            BridgePresent: bridgePresent,
            ClientReady: clientReady,
            MenuReady: menuReady,
            Outdated: outdated,
            GameRunning: running.Count > 0,
            RestartRequired: false,
            LaunchPath: launchPath,
            ConsoleLogFile: consoleLog);
    }

    private BridgeState RestartGmod()
    {
        var running = GetRunningGmodProcesses();
        var gmodPath = FindGmodInstall(running);
        WriteRuntimeAssets();

        if (gmodPath is null)
        {
            return new BridgeState(Message: "Garry's Mod не найден.", RuntimeCopy: RuntimeClientBridge);
        }

        var steamPath = FindSteamExecutable();
        if (steamPath is null)
        {
            return new BridgeState(Message: "Не найден Steam.", RuntimeCopy: RuntimeClientBridge);
        }

        foreach (var process in running)
        {
            Try(() => process.Kill(entireProcessTree: true));
        }

        try
        {
            using var launcher = Process.Start(new ProcessStartInfo(steamPath)
            {
                UseShellExecute = true,
                WorkingDirectory = Path.GetDirectoryName(steamPath),
                Arguments = "-applaunch 4000"
            });
        }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            return BuildNativeState(GetRunningGmodProcesses(), gmodPath, $"Не удалось запустить GMod: {ex.Message}");
        }

        return BuildNativeState(GetRunningGmodProcesses(), gmodPath, "Перезапуск GMod...");
    }

    private BridgeState BuildState(
        BridgeLayout layout,
        List<Process> running,
        string message,
        bool installed = false,
        bool bridgePresent = true,
        bool clientReady = false,
        bool menuReady = false,
        bool outdated = false,
        bool restartRequired = false)
    {
        var launchPath = Path.Combine(layout.GmodPath, "gmod.exe");
        return new BridgeState(
            Installed: installed,
            Message: message,
            RuntimeCopy: RuntimeClientBridge,
            ClientBridgeFile: layout.ClientBridgeFile,
            MenuBridgeFile: layout.MenuBridgeFile,
            MenuEntryFile: layout.MenuEntryFile,
            DataDir: layout.DataDir,
            ClientCommandFile: layout.ClientCommandFile,
            MenuCommandFile: layout.MenuCommandFile,
            ClientResultFile: layout.ClientResultFile,
            MenuResultFile: layout.MenuResultFile,
            ClientStatusFile: layout.ClientStatusFile,
            MenuStatusFile: layout.MenuStatusFile,
            BridgePresent: bridgePresent,
            ClientReady: clientReady,
            MenuReady: menuReady,
            Outdated: outdated,
            GameRunning: running.Count > 0,
            RestartRequired: restartRequired,
            LaunchPath: File.Exists(launchPath) ? launchPath : null,
            ConsoleLogFile: Path.Combine(layout.GmodPath, "garrysmod", "console.log"));
    }

    private void WriteRuntimeAssets()
    {
        Directory.CreateDirectory(_runtimeDir);
        File.WriteAllText(RuntimeClientBridge,
            EmbeddedAssets.ReadText(ClientBridgeFileName), Encoding.UTF8);
        File.WriteAllText(RuntimeMenuBridge,
            EmbeddedAssets.ReadText(MenuBridgeFileName), Encoding.UTF8);
    }

    private void PatchMenuEntry(string menuEntryFile)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(menuEntryFile)!);
        var original = File.Exists(menuEntryFile) ? File.ReadAllText(menuEntryFile, Encoding.UTF8) : string.Empty;
        var withoutOldPatch = RemoveMenuPatch(original);
        var patched = withoutOldPatch.TrimEnd() + Environment.NewLine + MenuPatchBlock + Environment.NewLine;
        File.WriteAllText(menuEntryFile, patched, Encoding.UTF8);
    }

    private static string RemoveMenuPatch(string text)
    {
        var start = text.IndexOf(MenuPatchStart, StringComparison.Ordinal);
        var end = text.IndexOf(MenuPatchEnd, StringComparison.Ordinal);
        if (start < 0 || end < start)
        {
            return text;
        }

        end += MenuPatchEnd.Length;
        return text.Remove(start, end - start);
    }

    private bool MenuEntryMatches(string menuEntryFile)
    {
        return File.Exists(menuEntryFile) && File.ReadAllText(menuEntryFile, Encoding.UTF8).Contains(MenuPatchBlock, StringComparison.Ordinal);
    }

    private static bool BridgeFileMatchesVersion(string path)
    {
        return File.Exists(path)
            && File.ReadAllText(path, Encoding.UTF8).Contains($"-- UTool Bridge Version: {BridgeVersion}", StringComparison.Ordinal);
    }

    private void ResetStatusFiles(BridgeLayout layout)
    {
        Directory.CreateDirectory(layout.DataDir);
        var idleClient = JsonSerializer.Serialize(new Dictionary<string, object> { ["version"] = BridgeVersion, ["realm"] = "client", ["state"] = "idle", ["detail"] = "waiting for client realm" }, JsonOptions);
        var idleMenu = JsonSerializer.Serialize(new Dictionary<string, object> { ["version"] = BridgeVersion, ["realm"] = "menu", ["state"] = "idle", ["detail"] = "waiting for menu realm" }, JsonOptions);
        File.WriteAllText(layout.ClientStatusFile, idleClient, Encoding.UTF8);
        File.WriteAllText(layout.MenuStatusFile, idleMenu, Encoding.UTF8);
        DeleteIfExists(layout.ClientCommandFile);
        DeleteIfExists(layout.MenuCommandFile);
        DeleteIfExists(layout.ClientResultFile);
        DeleteIfExists(layout.MenuResultFile);
    }

    private bool StatusMatchesCurrentBridge(Dictionary<string, JsonElement>? status)
    {
        return status is not null
            && status.TryGetValue("version", out var version)
            && version.GetString() == BridgeVersion
            && status.TryGetValue("state", out var state)
            && state.GetString() is "ready" or "executed" or "error";
    }

    private void DispatchBridgeCommand(string command, long commandId, IReadOnlyList<(string Realm, string Path)> targets)
    {
        foreach (var (realm, path) in targets)
        {
            if (realm == "native")
            {
                var id = FormattableString.Invariant($"{commandId:x16}{Guid.NewGuid():N}").Substring(0, 32);
                var destination = Path.Combine(_queue!, id + ".cmd");
                var temporary = destination + ".tmp";
                try
                {
                    if (command.Contains('\0') || Encoding.UTF8.GetByteCount(command) > 65536)
                        throw new IOException("Недопустимый символ или слишком длинная команда.");
                    File.WriteAllText(temporary, command, new UTF8Encoding(false));
                    File.Move(temporary, destination);
                    _pending.Add(id, DateTime.UtcNow.AddSeconds(15));
                }
                finally { Try(() => File.Delete(temporary)); }
                continue;
            }
            var payload = JsonSerializer.Serialize(new Dictionary<string, object>
            {
                ["id"] = commandId,
                ["realm"] = realm,
                ["kind"] = "console",
                ["command"] = command
            }, JsonOptions);
            File.WriteAllText(path, payload, Encoding.UTF8);
        }
    }

    private List<(string Realm, string Path)> SelectCommandTargets()
    {
        if (_nativeActive && _bridgeState.NativeCommandFile is not null)
        {
            return new() { ("native", _bridgeState.NativeCommandFile) };
        }
        if (NativeDelivery) return new();
        if (_bridgeState.MenuReady && _bridgeState.MenuCommandFile is not null)
        {
            return new() { ("menu", _bridgeState.MenuCommandFile) };
        }
        if (_bridgeState.ClientReady && _bridgeState.ClientCommandFile is not null)
        {
            return new() { ("client", _bridgeState.ClientCommandFile) };
        }
        if (_bridgeState.MenuCommandFile is not null)
        {
            return new() { ("menu", _bridgeState.MenuCommandFile) };
        }
        if (_bridgeState.ClientCommandFile is not null)
        {
            return new() { ("client", _bridgeState.ClientCommandFile) };
        }
        return new();
    }

    private void SyncExecutorResults()
    {
        SyncAcknowledgements();
        foreach (var (realm, path) in new[] { ("client", _bridgeState.ClientResultFile), ("menu", _bridgeState.MenuResultFile) })
        {
            var payload = ReadJsonFile(path);
            if (payload is null)
            {
                continue;
            }

            var resultId = payload.TryGetValue("id", out var id) && id.TryGetInt64(out var parsedId) ? parsedId : 0;
            if (resultId <= _lastResultIds[realm])
            {
                continue;
            }

            _lastResultIds[realm] = resultId;
            var detail = payload.TryGetValue("detail", out var detailValue) ? detailValue.GetString() ?? string.Empty : string.Empty;
            if (detail is "client console dispatched" or "menu console dispatched")
            {
                continue;
            }

            var message = payload.TryGetValue("message", out var messageValue) ? messageValue.GetString()?.Trim() : null;
            if (!string.IsNullOrWhiteSpace(message))
            {
                AppendFeed("assistant", message);
            }
        }
    }

    private void SyncConsoleLog()
    {
        var nativeConsole = NativeConsoleOutputPath();
        if (nativeConsole is not null)
        {
            try
            {
                if (File.Exists(nativeConsole) && new FileInfo(nativeConsole).Length > 0) return;
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
        var consoleLogFile = _bridgeState.ConsoleLogFile;
        if (string.IsNullOrWhiteSpace(consoleLogFile) || !File.Exists(consoleLogFile))
        {
            return;
        }

        long currentSize;
        try
        {
            currentSize = new FileInfo(consoleLogFile).Length;
        }
        catch (IOException)
        {
            return;
        }
        catch (UnauthorizedAccessException)
        {
            return;
        }

        if (currentSize < _consoleCursor)
        {
            _consoleCursor = currentSize;
            return;
        }
        if (currentSize == _consoleCursor)
        {
            return;
        }

        string chunk;
        try
        {
            using var stream = new FileStream(consoleLogFile, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            stream.Seek(_consoleCursor, SeekOrigin.Begin);
            using var reader = new StreamReader(stream, Encoding.UTF8, detectEncodingFromByteOrderMarks: true);
            chunk = reader.ReadToEnd();
        }
        catch (IOException)
        {
            return;
        }
        catch (UnauthorizedAccessException)
        {
            return;
        }

        _consoleCursor = currentSize;
        var filtered = chunk.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.None)
            .Select(line => line.Trim())
            .Where(line => !string.IsNullOrWhiteSpace(line))
            .Where(line => !IsFilteredConsoleLine(line))
            .Where(line => !IsRecentNativeChat(line))
            .ToList();

        if (filtered.Count > 0)
        {
            var text = string.Join("\n", filtered);
            AppendFeed("assistant", text);
        }
    }

    private static bool IsFilteredConsoleLine(string line)
    {
        return line.StartsWith("{Console}:")
            || line.StartsWith("Attempting to load Chromium...")
            || line.StartsWith("Adding Filesystem Addon ")
            || line.StartsWith("Mounted 0 of ")
            || line.StartsWith("Mounted 103 of ")
            || line.StartsWith("Addons have changes - remounting")
            || line.StartsWith("CLocalizedStringTable::AddFile() failed to load file ")
            || line.StartsWith("x86-64: gmod_mcore_test=")
            || line.StartsWith("Unknown command \"#\"");
    }

    private static string StripBadminPrefix(string text)
    {
        var lines = text.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.None);
        for (var i = 0; i < lines.Length; i++)
        {
            var trimmed = lines[i].TrimStart();
            if (trimmed.StartsWith("[BAdmin]", StringComparison.OrdinalIgnoreCase))
                lines[i] = trimmed.Substring(8).TrimStart();
        }
        return string.Join("\n", lines);
    }

    private static string NormalizeDedupLine(string line)
    {
        var s = line.Trim();
        while (true)
        {
            if (s.StartsWith("[BAdmin]", StringComparison.OrdinalIgnoreCase))
            {
                s = s.Substring(8).TrimStart();
                continue;
            }
            if (s.StartsWith("|", StringComparison.Ordinal))
            {
                s = s.Substring(1).TrimStart();
                continue;
            }
            break;
        }
        return s.ToLowerInvariant();
    }

    private bool IsRecentNativeChat(string line)
    {
        if (_lastNativeChatLine is null || DateTime.UtcNow - _lastNativeChatAtUtc >= TimeSpan.FromSeconds(5))
            return false;
        var normLine = NormalizeDedupLine(line);
        if (string.IsNullOrEmpty(normLine))
            return false;
        return _lastNativeChatLine
            .Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.RemoveEmptyEntries)
            .Select(NormalizeDedupLine)
            .Any(item => !string.IsNullOrEmpty(item) && string.Equals(item, normLine, StringComparison.Ordinal));
    }

    private void SyncConsoleTarget()
    {
        if (_bridgeState.ConsoleLogFile == _consoleLogFile)
        {
            return;
        }
        _consoleLogFile = _bridgeState.ConsoleLogFile;
        _consoleCursor = InitialConsoleCursor(_bridgeState);
    }

    private void SyncChatOutput()
    {
        var path = ChatOutputPath();
        if (path is null || !File.Exists(path)) return;
        long size;
        try { size = new FileInfo(path).Length; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return; }
        if (size < _chatCursor) _chatCursor = 0;
        if (size == _chatCursor) return;
        string chunk;
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            stream.Seek(_chatCursor, SeekOrigin.Begin);
            using var reader = new StreamReader(stream, Encoding.UTF8, true);
            chunk = reader.ReadToEnd();
            _chatCursor = stream.Position;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return; }
        foreach (var line in chunk.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.RemoveEmptyEntries).Select(value => value.Trim()).Where(value => value.Length > 0))
        {
            var separator = line.IndexOf(':');
            if (separator > 0)
            {
                _lastNamedChatBody = line[(separator + 1)..].Trim();
                _lastNamedChatAtUtc = DateTime.UtcNow;
            }
            else if (separator == 0
                && string.Equals(line[1..].Trim(), _lastNamedChatBody, StringComparison.Ordinal)
                && DateTime.UtcNow - _lastNamedChatAtUtc < TimeSpan.FromSeconds(2))
            {
                continue;
            }
            AppendFeed("assistant", line, IsChatFilterEntry(string.Empty, line) ? "chat" : "console");
        }
    }

    private string? ChatOutputPath() => string.IsNullOrWhiteSpace(_bridgeState.DataDir) ? null : Path.Combine(_bridgeState.DataDir, "chat_output.txt");
    private long CurrentChatSize() { var path = ChatOutputPath(); try { return path is not null && File.Exists(path) ? new FileInfo(path).Length : 0; } catch { return 0; } }

    private void SyncNativeChatOutput()
    {
        var path = NativeChatOutputPath();
        if (path is null || !File.Exists(path)) return;
        long size;
        try { size = new FileInfo(path).Length; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return; }
        if (size < _nativeChatCursor) _nativeChatCursor = 0;
        if (size == _nativeChatCursor) return;
        string chunk;
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            stream.Seek(_nativeChatCursor, SeekOrigin.Begin);
            using var reader = new StreamReader(stream, Encoding.UTF8, true);
            chunk = reader.ReadToEnd();
            _nativeChatCursor = stream.Position;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return; }

        foreach (var line in chunk.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.RemoveEmptyEntries))
        {
            try
            {
                using var eventJson = JsonDocument.Parse(line);
                var root = eventJson.RootElement;
                var text = root.TryGetProperty("text", out var textValue) ? textValue.GetString()?.Trim() : null;
                if (string.IsNullOrWhiteSpace(text)) continue;
                var name = root.TryGetProperty("name", out var nameValue) ? nameValue.GetString()?.Trim() : null;
                var steamId = root.TryGetProperty("steamId", out var steamIdValue) ? steamIdValue.GetString()?.Trim() : null;
                name = ResolveServerName(name, steamId);
                var teamOnly = root.TryGetProperty("teamOnly", out var teamValue) && teamValue.GetBoolean();
                var system = root.TryGetProperty("system", out var systemValue) && systemValue.GetBoolean();
                var format = root.TryGetProperty("format", out var formatValue) ? formatValue.GetString() ?? string.Empty : string.Empty;
                if (system && root.TryGetProperty("params", out var paramsValue)
                    && paramsValue.ValueKind == JsonValueKind.Array)
                {
                    var parameters = paramsValue.EnumerateArray()
                        .Select(value => value.GetString()?.Trim())
                        .Where(value => !string.IsNullOrWhiteSpace(value))
                        .Select(value => value!);
                    text = string.Join(" ", new[] { text }.Concat(parameters));
                }
                var rendered = string.IsNullOrWhiteSpace(name) || system
                    ? text
                    : $"{(teamOnly ? "[КОМАНДА] " : string.Empty)}{name}: {text}";
                rendered = StripBadminPrefix(rendered);
                if (string.IsNullOrWhiteSpace(rendered)) continue;
                var prefix = format switch
                {
                    "ChatMessage" => "[Сервер] ",
                    "chat_OOC" => "[OOC] ",
                    "chat_LocalOOC" or "chat_looc" => "[LOOC] ",
                    "ba.AdminChat" => "[Админ чат] ",
                    "chat_PM_incoming" => "[PM ОТ] ",
                    "chat_PM_outgoing" => "[PM К] ",
                    _ when format.StartsWith("ba.Notify", StringComparison.Ordinal) => string.Empty,
                    _ => string.Empty
                };
                rendered = prefix + rendered;
                if (string.Equals(rendered, _lastNativeChatLine, StringComparison.Ordinal)
                    && DateTime.UtcNow - _lastNativeChatAtUtc < TimeSpan.FromSeconds(2)) continue;
                _lastNativeChatLine = rendered;
                _lastNativeChatAtUtc = DateTime.UtcNow;
                var isBadmin = format.StartsWith("ba.Notify", StringComparison.Ordinal);
                AppendFeed("assistant", rendered, !isBadmin && IsChatFilterEntry(format, rendered) ? "chat" : "console");
            }
            catch (JsonException)
            {
                // Ignore a partially written trailing JSONL record; the next poll will read new complete records.
            }
        }
    }

    private string? NativeChatOutputPath() => !_nativeActive || string.IsNullOrWhiteSpace(_bridgeState.DataDir)
        ? null
        : Path.Combine(_bridgeState.DataDir, "chat_native_v5.jsonl");

    private long CurrentNativeChatSize()
    {
        var path = NativeChatOutputPath();
        try { return path is not null && File.Exists(path) ? new FileInfo(path).Length : 0; }
        catch { return 0; }
    }

    private void SyncNativeConsoleOutput()
    {
        var path = NativeConsoleOutputPath();
        if (path is null || !File.Exists(path)) return;
        long size;
        try { size = new FileInfo(path).Length; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return; }
        if (size < _nativeConsoleCursor) _nativeConsoleCursor = 0;
        if (size == _nativeConsoleCursor) return;
        string chunk;
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            stream.Seek(_nativeConsoleCursor, SeekOrigin.Begin);
            using var reader = new StreamReader(stream, Encoding.UTF8, true);
            chunk = reader.ReadToEnd();
            _nativeConsoleCursor = stream.Position;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return; }

        LearnServerNames(chunk);
        var filtered = chunk.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.RemoveEmptyEntries)
            .Select(line => StripBadminPrefix(line).Trim())
            .Where(line => !string.IsNullOrWhiteSpace(line))
            .Where(line => !IsFilteredConsoleLine(line))
            .Where(line => !IsRecentNativeChat(line))
            .ToList();
        if (filtered.Count > 0)
        {
            var text = string.Join("\n", filtered);
            AppendFeed("assistant", text);
        }
    }

    private string? NativeConsoleOutputPath()
    {
        if (!_nativeActive || string.IsNullOrWhiteSpace(_bridgeState.DataDir)) return null;
        var path = Path.Combine(_bridgeState.DataDir, "console_native_v2.log");
        return File.GetLastWriteTimeUtc(path) >= _sessionStartedUtc ? path : null;
    }

    private long CurrentNativeConsoleSize()
    {
        var path = NativeConsoleOutputPath();
        try { return path is not null && File.Exists(path) ? new FileInfo(path).Length : 0; }
        catch { return 0; }
    }

    private static bool IsChatFilterEntry(string format, string text) =>
        format is "chat_OOC" or "chat_LocalOOC" or "chat_looc"
        || text.StartsWith("[OOC] ", StringComparison.Ordinal)
        || text.StartsWith("[LOOC] ", StringComparison.Ordinal);

    private void LearnServerNames(string text)
    {
        if (string.IsNullOrWhiteSpace(text)) return;
        const string steamPattern = @"(?<steam>STEAM_[0-5]:[01]:\d+)";
        var patterns = new[]
        {
            @"(?:^|\]\s+)[| ]*(?<name>[^()\r\n]{1,96}?)\s*\(" + steamPattern + @"\)",
            @"(?:Информация\s+(?:о|об)|Information\s+(?:on|about))\s+(?<name>[^()\r\n]{1,96}?)\s*\(" + steamPattern + @"\)"
        };
        foreach (var line in text.Split(new[] { "\r\n", "\n", "\r" }, StringSplitOptions.RemoveEmptyEntries))
        {
            foreach (var pattern in patterns)
            {
                foreach (System.Text.RegularExpressions.Match match in System.Text.RegularExpressions.Regex.Matches(
                    line, pattern, System.Text.RegularExpressions.RegexOptions.IgnoreCase))
                {
                    var name = match.Groups["name"].Value.Trim(' ', '|', '\t');
                    var steamId = match.Groups["steam"].Value;
                    if (!string.IsNullOrWhiteSpace(name) && !string.IsNullOrWhiteSpace(steamId))
                        _serverNamesBySteamId[steamId] = name;
                }
            }

            var statusMatch = System.Text.RegularExpressions.Regex.Match(
                line,
                @"#\s+\d+\s+""(?<steamName>[^""]+)""\s+(?<steam>STEAM_[0-5]:[01]:\d+)\b",
                System.Text.RegularExpressions.RegexOptions.IgnoreCase);
            if (statusMatch.Success)
            {
                var steamName = statusMatch.Groups["steamName"].Value.Trim();
                var steamId = statusMatch.Groups["steam"].Value.Trim();
                if (!string.IsNullOrWhiteSpace(steamName) && !string.IsNullOrWhiteSpace(steamId))
                    _steamIdsBySteamName[steamName] = steamId;
            }
        }
    }

    private string? ResolveServerName(string? steamName, string? steamId)
    {
        if (!string.IsNullOrWhiteSpace(steamId)
            && _serverNamesBySteamId.TryGetValue(steamId, out var exactName)) return exactName;
        if (!string.IsNullOrWhiteSpace(steamName)
            && _steamIdsBySteamName.TryGetValue(steamName, out var mappedSteamId)
            && _serverNamesBySteamId.TryGetValue(mappedSteamId, out exactName)) return exactName;
        if (string.IsNullOrWhiteSpace(steamName)) return steamName;
        var suffix = "| " + steamName;
        var matches = _serverNamesBySteamId.Values
            .Where(name => name.Equals(steamName, StringComparison.OrdinalIgnoreCase)
                || name.EndsWith(suffix, StringComparison.OrdinalIgnoreCase))
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .Take(2)
            .ToList();
        return matches.Count == 1 ? matches[0] : steamName;
    }

    private static string ReadFileTail(string? path, int maxBytes)
    {
        if (path is null || !File.Exists(path)) return string.Empty;
        try
        {
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            stream.Seek(-Math.Min(stream.Length, maxBytes), SeekOrigin.End);
            using var reader = new StreamReader(stream, Encoding.UTF8, true);
            return reader.ReadToEnd();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { return string.Empty; }
    }

    private long InitialConsoleCursor(BridgeState state)
    {
        try
        {
            return !string.IsNullOrWhiteSpace(state.ConsoleLogFile) && File.Exists(state.ConsoleLogFile)
                ? new FileInfo(state.ConsoleLogFile).Length
                : 0;
        }
        catch (IOException)
        {
            return 0;
        }
        catch (UnauthorizedAccessException)
        {
            return 0;
        }
    }

    private long CurrentConsoleSize()
    {
        try
        {
            return !string.IsNullOrWhiteSpace(_bridgeState.ConsoleLogFile) && File.Exists(_bridgeState.ConsoleLogFile)
                ? new FileInfo(_bridgeState.ConsoleLogFile).Length
                : 0;
        }
        catch (IOException)
        {
            return 0;
        }
        catch (UnauthorizedAccessException)
        {
            return 0;
        }
    }

    private Dictionary<string, long> InitialResultIds(BridgeState state)
    {
        var ids = new Dictionary<string, long> { ["client"] = 0, ["menu"] = 0 };
        foreach (var (realm, path) in new[] { ("client", state.ClientResultFile), ("menu", state.MenuResultFile) })
        {
            var payload = ReadJsonFile(path);
            if (payload is not null && payload.TryGetValue("id", out var id) && id.TryGetInt64(out var parsedId))
            {
                ids[realm] = parsedId;
            }
        }
        return ids;
    }

    private void ResetResultIds(BridgeState state)
    {
        var ids = InitialResultIds(state);
        _lastResultIds["client"] = ids["client"];
        _lastResultIds["menu"] = ids["menu"];
    }

    private void AppendFeed(string role, string text, string kind = "console")
    {
        var cleaned = text.Trim();
        if (string.IsNullOrWhiteSpace(cleaned))
        {
            return;
        }
        _nextFeedId++;
        _feed.Add(new FeedEntry(_nextFeedId, role, cleaned, kind));
    }

    private long NextCommandId()
    {
        var candidate = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        if (candidate <= _lastCommandId)
        {
            candidate = _lastCommandId + 1;
        }
        _lastCommandId = candidate;
        return candidate;
    }

    private static Dictionary<string, object> Result(bool ok, string message)
    {
        return new Dictionary<string, object> { ["ok"] = ok, ["message"] = message };
    }

    private Dictionary<string, object?> SerializeState(BridgeState state)
    {
        return new Dictionary<string, object?>
        {
            ["bridge_present"] = state.BridgePresent,
            ["client_ready"] = state.ClientReady,
            ["menu_ready"] = state.MenuReady,
            ["game_running"] = state.GameRunning,
            ["outdated"] = state.Outdated,
            ["restart_required"] = state.RestartRequired,
            ["injection_status"] = state.InjectionStatus,
            ["injection_pid"] = state.InjectionPid,
            ["injection_ok"] = state.InjectionOk,
            ["injection_error"] = state.InjectionError,
            ["native_dll"] = _injector.NativeDllPath,
            ["native_loaded"] = _nativeActive,
            ["native_active"] = _nativeActive,
            ["console_logging"] = IsConsoleLogLive(state)
        };
    }

    private static bool IsConsoleLogLive(BridgeState state)
    {
        if (!state.GameRunning || string.IsNullOrWhiteSpace(state.ConsoleLogFile)
            || !File.Exists(state.ConsoleLogFile))
        {
            return false;
        }
        try
        {
            var gameStartedUtc = Process.GetProcessesByName("gmod")
                .Where(process =>
                {
                    try { return process.MainWindowHandle != IntPtr.Zero; }
                    catch { return false; }
                })
                .Select(process =>
                {
                    try { return process.StartTime.ToUniversalTime(); }
                    catch { return DateTime.MaxValue; }
                })
                .DefaultIfEmpty(DateTime.MaxValue)
                .Min();
            return gameStartedUtc != DateTime.MaxValue
                && File.GetLastWriteTimeUtc(state.ConsoleLogFile) >= gameStartedUtc.AddSeconds(-5);
        }
        catch
        {
            return false;
        }
    }

    private static Dictionary<string, JsonElement>? ReadJsonFile(string? path)
    {
        if (string.IsNullOrWhiteSpace(path) || !File.Exists(path))
        {
            return null;
        }
        try
        {
            return JsonSerializer.Deserialize<Dictionary<string, JsonElement>>(File.ReadAllText(path, Encoding.UTF8));
        }
        catch
        {
            return null;
        }
    }

    private List<Process> GetRunningGmodProcesses()
    {
        return Process.GetProcessesByName("gmod")
            .Where(process =>
            {
                try { return process.MainWindowHandle != IntPtr.Zero; }
                catch { return false; }
            })
            .ToList();
    }

    private static string? FindGmodInstall(List<Process> running)
    {
        return GameLocator.FindGmodInstall(running);
    }

    private static string? FindSteamExecutable() =>
        GameLocator.FindSteamExecutable();

    private static void CleanupLegacyBridgeFiles(string gmodPath)
    {
        var legacy = new string(new[] { 'c', 'o', 'd', 'e', 'x' });
        var garrysmod = Path.Combine(gmodPath, "garrysmod");
        foreach (var file in new[]
                 {
                     Path.Combine(garrysmod, "lua", "autorun", "client",
                         $"{legacy}_console_bridge.lua"),
                     Path.Combine(garrysmod, "lua", "menu",
                         $"{legacy}_console_bridge_menu.lua")
                 })
        {
            Try(() => DeleteIfExists(file));
        }

        var dataDirectory = Path.Combine(garrysmod, "data", $"{legacy}_bridge");
        Try(() =>
        {
            if (Directory.Exists(dataDirectory)) Directory.Delete(dataDirectory, recursive: true);
        });

        var menuEntry = Path.Combine(garrysmod, "lua", "includes", "menu.lua");
        Try(() =>
        {
            if (!File.Exists(menuEntry)) return;
            var text = File.ReadAllText(menuEntry, Encoding.UTF8);
            var prefix = legacy.ToUpperInvariant();
            var startMarker = $"-- {prefix}_BRIDGE_MENU_PATCH_START";
            var endMarker = $"-- {prefix}_BRIDGE_MENU_PATCH_END";
            var start = text.IndexOf(startMarker, StringComparison.Ordinal);
            var end = text.IndexOf(endMarker, StringComparison.Ordinal);
            if (start < 0 || end < start) return;
            end += endMarker.Length;
            File.WriteAllText(menuEntry, text.Remove(start, end - start), Encoding.UTF8);
        });

        foreach (var file in new[]
                 {
                     Path.Combine(AppPaths.Runtime, $"{legacy}_console_bridge.lua"),
                     Path.Combine(AppPaths.Runtime, $"{legacy}_console_bridge_menu.lua")
                 })
        {
            Try(() => DeleteIfExists(file));
        }
    }

    private void Log(string message)
    {
        Try(() => File.AppendAllText(_logFile, $"{message}{Environment.NewLine}", Encoding.UTF8));
    }

    private static void DeleteIfExists(string path)
    {
        if (File.Exists(path))
        {
            File.Delete(path);
        }
    }

    private static void Try(Action action)
    {
        try { action(); }
        catch { /* best-effort helper */ }
    }

    private string RuntimeClientBridge => Path.Combine(_runtimeDir, ClientBridgeFileName);
    private string RuntimeMenuBridge => Path.Combine(_runtimeDir, MenuBridgeFileName);
    private static string MenuPatchBlock => $"{MenuPatchStart} v{BridgeVersion}\ninclude( \"menu/utool_console_bridge_menu.lua\" )\n{MenuPatchEnd}";
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        WriteIndented = false
    };

    private sealed record FeedEntry(long Id, string Role, string Text, string Kind);

    private sealed record BridgeState(
        bool Installed = false,
        string Message = "",
        string? RuntimeCopy = null,
        string? ClientBridgeFile = null,
        string? MenuBridgeFile = null,
        string? MenuEntryFile = null,
        string? DataDir = null,
        string? ClientCommandFile = null,
        string? MenuCommandFile = null,
        string? NativeCommandFile = null,
        string? ClientResultFile = null,
        string? MenuResultFile = null,
        string? ClientStatusFile = null,
        string? MenuStatusFile = null,
        bool BridgePresent = false,
        bool ClientReady = false,
        bool MenuReady = false,
        bool Outdated = false,
        bool GameRunning = false,
        bool RestartRequired = false,
        string? LaunchPath = null,
        string? ConsoleLogFile = null,
        string? InjectionStatus = null,
        int InjectionPid = 0,
        bool InjectionOk = false,
        string? InjectionError = null);

    private sealed record BridgeLayout(
        string GmodPath,
        string DataDir,
        string ClientBridgeFile,
        string MenuBridgeFile,
        string MenuEntryFile,
        string ClientCommandFile,
        string MenuCommandFile,
        string ClientResultFile,
        string MenuResultFile,
        string ClientStatusFile,
        string MenuStatusFile)
    {
        public static BridgeLayout Create(string gmodPath)
        {
            var garrysmod = Path.Combine(gmodPath, "garrysmod");
            var dataDir = Path.Combine(garrysmod, "data", BridgeDataDirName);
            return new BridgeLayout(
                GmodPath: gmodPath,
                DataDir: dataDir,
                ClientBridgeFile: Path.Combine(garrysmod, "lua", "autorun", "client", ClientBridgeFileName),
                MenuBridgeFile: Path.Combine(garrysmod, "lua", "menu", MenuBridgeFileName),
                MenuEntryFile: Path.Combine(garrysmod, "lua", "includes", "menu.lua"),
                ClientCommandFile: Path.Combine(dataDir, ClientCommandFileName),
                MenuCommandFile: Path.Combine(dataDir, MenuCommandFileName),
                ClientResultFile: Path.Combine(dataDir, ClientResultFileName),
                MenuResultFile: Path.Combine(dataDir, MenuResultFileName),
                ClientStatusFile: Path.Combine(dataDir, ClientStatusFileName),
                MenuStatusFile: Path.Combine(dataDir, MenuStatusFileName));
        }
    }
}
