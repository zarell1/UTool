using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Input;
using System.Windows.Interop;
using Microsoft.Web.WebView2.Core;

namespace GeneralApp.Wpf;

public partial class MainWindow : Window
{
    private readonly BridgeService _bridge = new();
    private readonly GoogleSheetsService _google = new();
    private readonly UpdateService _update = new();
    private readonly ConfigUpdateService _configUpdate;

    public MainWindow()
    {
        _configUpdate = new ConfigUpdateService(_google);
        InitializeComponent();
        var workArea = SystemParameters.WorkArea;
        if (workArea.Width > 0 && workArea.Height > 0)
        {
            Width = Math.Min(1280, Math.Max(MinWidth, Math.Floor(workArea.Width * 0.92)));
            Height = Math.Min(800, Math.Max(MinHeight, Math.Floor(workArea.Height * 0.92)));
        }
        SourceInitialized += (_, _) => ApplyNativeWindowStyling();
        Loaded += async (_, _) =>
        {
            try { await InitializeWebViewAsync(); }
            catch (Exception ex)
            {
                WriteErrorLog(ex);
                MessageBox.Show($"Не удалось открыть интерфейс UTool.\n\n{ex.Message}\n\nЛог: {Path.Combine(AppPaths.Logs, "error.log")}",
                    "UTool", MessageBoxButton.OK, MessageBoxImage.Error);
                Close();
            }
        };
    }

    private async Task InitializeWebViewAsync()
    {
        App.WriteStartupEvent("webview2-environment-start");
        var debugPort = GetWebViewDebugPort();
        CoreWebView2EnvironmentOptions? options = null;
        if (debugPort is not null)
        {
            options = new CoreWebView2EnvironmentOptions
            {
                AdditionalBrowserArguments = $"--remote-debugging-port={debugPort} --remote-allow-origins=*"
            };
        }

        var environment = await CoreWebView2Environment.CreateAsync(
            browserExecutableFolder: null,
            userDataFolder: AppPaths.WebView,
            options: options);
        await Browser.EnsureCoreWebView2Async(environment);
        App.WriteStartupEvent("webview2-control-ready");
        Browser.ZoomFactor = 1.0;
        Browser.ZoomFactorChanged += (_, _) =>
        {
            if (Math.Abs(Browser.ZoomFactor - 1.0) > 0.001)
            {
                Browser.ZoomFactor = 1.0;
            }
        };
        ConfigureLockedDownWebView();
        Browser.CoreWebView2.WebMessageReceived += OnWebMessageReceived;
        await Browser.CoreWebView2.AddScriptToExecuteOnDocumentCreatedAsync(WebViewBridgeScript);

        var html = EmbeddedAssets.ReadText("app.html");
        Browser.NavigateToString(html);
        App.WriteStartupEvent("webview2-navigation-start");
    }

    private void ConfigureLockedDownWebView()
    {
        var settings = Browser.CoreWebView2.Settings;
        settings.AreDevToolsEnabled = GetWebViewDebugPort() is not null;
        settings.AreBrowserAcceleratorKeysEnabled = false;
        settings.AreDefaultContextMenusEnabled = false;
        settings.IsStatusBarEnabled = false;
        settings.IsZoomControlEnabled = false;
        settings.IsPinchZoomEnabled = false;
    }

    private static int? GetWebViewDebugPort()
    {
        var value = Environment.GetEnvironmentVariable("UTOOL_WEBVIEW_DEBUG_PORT");
        return int.TryParse(value, out var port) && port is > 0 and <= 65535 ? port : null;
    }

    private async void OnWebMessageReceived(object? sender, CoreWebView2WebMessageReceivedEventArgs e)
    {
        ApiRequest? request = null;
        try
        {
            request = JsonSerializer.Deserialize<ApiRequest>(e.WebMessageAsJson, JsonOptions);
            if (request is null)
            {
                return;
            }

            var result = await InvokeApiAsync(request.Method, request.Args);
            PostResponse(request.Id, true, result, null);
        }
        catch (Exception ex)
        {
            WriteErrorLog(ex);
            if (request is not null)
            {
                PostResponse(request.Id, false, null, ex.Message);
            }
        }
    }

    private static void WriteErrorLog(Exception exception)
    {
        try
        {
            Directory.CreateDirectory(AppPaths.Logs);
            File.AppendAllText(Path.Combine(AppPaths.Logs, "error.log"), $"[{DateTimeOffset.Now:O}] {exception}\n\n");
        }
        catch
        {
            // Logging must never hide the original application error.
        }
    }

    private async Task<object?> InvokeApiAsync(string method, JsonElement args)
    {
        return method switch
        {
            "get_bridge_state" => _bridge.GetBridgeState(),
            "get_feed" => _bridge.GetFeed(),
            "install_bridge" => _bridge.InstallBridge(),
            "restart_game" => _bridge.RestartGame(),
            "send_command" => _bridge.SendCommand(GetStringArg(args, 0)),
            "inject_bridge" => _bridge.InjectBridge(),
            "clear_feed" => _bridge.ClearFeed(),
            "get_automation_output" => _bridge.GetAutomationOutput(),
            "clear_automation_output" => _bridge.ClearAutomationOutput(),
            "google_status" => await _google.GetStatusAsync(),
            "google_sign_in" => await _google.SignInAsync(),
            "google_sign_out" => _google.SignOut(),
            "rating_read" => await _google.ReadRatingAsync(),
            "rating_undo_status" => _google.GetUndoStatus(),
            "rating_undo_fill" => await _google.UndoLastFillAsync(GetStringArg(args, 0)),
            "rating_undo_delete" => _google.DeleteUndoAction(GetStringArg(args, 0), GetStringArg(args, 1)),
            "rating_apply_results" => await _google.ApplyAutomationResultsAsync(GetStringArg(args, 0)),
            "rating_sync_results" => await _google.ApplyDisciplineResultsAsync(GetStringArg(args, 0)),
            "finalize_day_report" => await _google.FinalizeDailyReportAsync(GetStringArg(args, 0)),
            "copy_day_report" => CopyDayReport(),
            "table_config_get" => _google.GetTableVisualConfig(),
            "table_config_save" => _google.SaveTableVisualConfig(GetStringArg(args, 0)),
            "table_sheets_list" => await _google.GetSpreadsheetSheetsAsync(),
            "table_sheet_read" => await _google.ReadVisualSheetAsync(GetStringArg(args, 0), GetIntArg(args, 1, 250), GetIntArg(args, 2, 45)),
            "table_sheets_read_all" => await _google.ReadAllVisualSheetsAsync(GetStringArg(args, 0), GetIntArg(args, 1, 250), GetIntArg(args, 2, 45)),
            "check_app_update" => await _update.CheckForUpdateAsync(),
            "prepare_app_update" => await _update.PrepareUpdateAsync(),
            "app_update_status" => _update.GetStatus(),
            "apply_app_update" => ApplyAppUpdate(),
            "check_config_update" => await _configUpdate.CheckForConfigUpdateAsync(GetBoolArg(args, 0, false)),
            "config_update_status" => _configUpdate.GetStatus(),
            "apply_config_update" => _configUpdate.ApplyConfigUpdate(),
            "dismiss_config_update" => _configUpdate.DismissConfigUpdate(),
            "export_table_config" => ExportTableConfig(),
            "window_minimize" => WindowMinimize(),
            "window_drag_start" => WindowDragStart(),
            "window_close" => WindowClose(),
            _ => throw new InvalidOperationException($"Unknown API method: {method}")
        };
    }

    private object WindowMinimize()
    {
        WindowState = WindowState.Minimized;
        return new { ok = true };
    }

    private object CopyDayReport()
    {
        Clipboard.SetText(_google.GetDailyReportForCopy());
        return new { ok = true };
    }

    private object ExportTableConfig()
    {
        var json = _configUpdate.BuildExportableConfigJson();
        var dialog = new Microsoft.Win32.SaveFileDialog
        {
            Title = "Экспорт конфигурации таблицы",
            FileName = "table-config.json",
            DefaultExt = ".json",
            Filter = "JSON конфиг (*.json)|*.json"
        };
        if (dialog.ShowDialog(this) != true)
        {
            return new { ok = true, saved = false, path = (string?)null };
        }

        File.WriteAllText(dialog.FileName, json, new System.Text.UTF8Encoding(false));
        return new { ok = true, saved = true, path = dialog.FileName };
    }

    private bool ApplyAppUpdate()
    {
        var started = _update.ApplyUpdate();
        if (started)
        {
            Dispatcher.BeginInvoke(() => Application.Current.Shutdown());
        }
        return started;
    }

    private object WindowClose()
    {
        Close();
        return new { ok = true };
    }

    private object WindowDragStart()
    {
        BeginNativeWindowDrag();
        return new { ok = true };
    }

    private void TitleDragArea_MouseLeftButtonDown(object sender, MouseButtonEventArgs e)
    {
        BeginNativeWindowDrag();
    }

    private void BeginNativeWindowDrag()
    {
        var handle = new WindowInteropHelper(this).Handle;
        if (handle != IntPtr.Zero)
        {
            ReleaseCapture();
            SendMessage(handle, WmNcLButtonDown, HtCaption, IntPtr.Zero);
        }
    }

    private void ApplyNativeWindowStyling()
    {
        var handle = new WindowInteropHelper(this).Handle;
        if (handle == IntPtr.Zero)
        {
            return;
        }

        var enabled = 1;
        _ = DwmSetWindowAttribute(handle, DwmWaUseImmersiveDarkMode, ref enabled, sizeof(int));
        // Let the compositor clip the complete window, including the WebView child.
        var roundedCorners = 2;
        _ = DwmSetWindowAttribute(handle, 33, ref roundedCorners, sizeof(int));

        var darkBorder = 0x00242424;
        _ = DwmSetWindowAttribute(handle, DwmWaBorderColor, ref darkBorder, sizeof(int));
        _ = DwmSetWindowAttribute(handle, DwmWaCaptionColor, ref darkBorder, sizeof(int));
    }

    private void PostResponse(long id, bool ok, object? result, string? error)
    {
        var payload = JsonSerializer.Serialize(new { id, ok, result, error }, JsonOptions);
        Browser.CoreWebView2.PostWebMessageAsJson(payload);
    }

    private static string GetStringArg(JsonElement args, int index)
    {
        if (args.ValueKind != JsonValueKind.Array || args.GetArrayLength() <= index)
        {
            return string.Empty;
        }

        return args[index].GetString() ?? string.Empty;
    }

    private static int GetIntArg(JsonElement args, int index, int fallback)
    {
        if (args.ValueKind != JsonValueKind.Array || args.GetArrayLength() <= index)
        {
            return fallback;
        }

        var el = args[index];
        if (el.ValueKind == JsonValueKind.Number && el.TryGetInt32(out var val)) return val;
        if (el.ValueKind == JsonValueKind.String && int.TryParse(el.GetString(), out var parsed)) return parsed;
        return fallback;
    }

    private static bool GetBoolArg(JsonElement args, int index, bool fallback)
    {
        if (args.ValueKind != JsonValueKind.Array || args.GetArrayLength() <= index)
        {
            return fallback;
        }

        var el = args[index];
        if (el.ValueKind == JsonValueKind.True) return true;
        if (el.ValueKind == JsonValueKind.False) return false;
        if (el.ValueKind == JsonValueKind.String && bool.TryParse(el.GetString(), out var parsed)) return parsed;
        return fallback;
    }

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase
    };

    private sealed record ApiRequest(long Id, string Method, JsonElement Args);

    private static readonly IntPtr HtCaption = new(2);
    private const int WmNcLButtonDown = 0x00A1;
    private const int DwmWaUseImmersiveDarkMode = 20;
    private const int DwmWaBorderColor = 34;
    private const int DwmWaCaptionColor = 35;

    [DllImport("user32.dll")]
    private static extern bool ReleaseCapture();

    [DllImport("user32.dll")]
    private static extern IntPtr SendMessage(IntPtr hWnd, int msg, IntPtr wParam, IntPtr lParam);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int attributeValue, int attributeSize);

    private const string WebViewBridgeScript = @"
(() => {
  if (window.utool && window.utool.api) {
    return;
  }

  let nextId = 1;
  const pending = new Map();

  function callHost(method, args) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      chrome.webview.postMessage({ id, method, args });
    });
  }

  window.utool = {
    api: new Proxy({}, {
      get(_target, method) {
        return (...args) => callHost(String(method), args);
      }
    })
  };

  chrome.webview.addEventListener('message', (event) => {
    const message = typeof event.data === 'string' ? JSON.parse(event.data) : event.data;
    const waiter = pending.get(message.id);
    if (!waiter) {
      return;
    }

    pending.delete(message.id);
    if (message.ok) {
      waiter.resolve(message.result);
    } else {
      waiter.reject(new Error(message.error || 'WebView2 host error'));
    }
  });

  function dispatchReady() {
    window.dispatchEvent(new Event('utoolready'));
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => setTimeout(dispatchReady, 0), { once: true });
  } else {
    setTimeout(dispatchReady, 0);
  }

  setTimeout(dispatchReady, 150);
  setTimeout(dispatchReady, 500);
})();
";
}
