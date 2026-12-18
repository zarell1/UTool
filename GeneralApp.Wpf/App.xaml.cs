using System;
using System.IO;
using System.Linq;
using System.Windows;

namespace GeneralApp.Wpf;

public partial class App : Application
{
    protected override async void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);
        AppPaths.Initialize();

        if (e.Args.Contains("--self-test", StringComparer.OrdinalIgnoreCase))
        {
            try
            {
                EmbeddedAssets.ValidateRequired();
                var injector = new InjectorService();
                if (!injector.EnsureNativeDll(out var nativeError))
                    throw new InvalidOperationException($"Проверка нативного моста не пройдена: {nativeError}");
                ConfigUpdateService.RunSelfTest();
                GoogleSheetsService.RunSmartRosterSelfTest();
                Shutdown(0);
            }
            catch (Exception ex)
            {
                WriteStartupError("self-test", ex);
                Shutdown(2);
            }
            return;
        }

        try
        {
            WriteStartupEvent("webview2-check-start");
            await WebView2RuntimeService.EnsureInstalledAsync();
            WriteStartupEvent("webview2-ready");
        }
        catch (Exception ex)
        {
            var logPath = WriteStartupError("webview2", ex);
            MessageBox.Show(
                $"Не удалось подготовить Microsoft Edge WebView2 Runtime.\n\n{ex.Message}\n\nПроверьте интернет или установите WebView2 Runtime вручную.\nЛог: {logPath}",
                "UTool",
                MessageBoxButton.OK,
                MessageBoxImage.Error);
            Shutdown(1);
            return;
        }

        try
        {
            EmbeddedAssets.ValidateRequired();
            new MainWindow().Show();
            WriteStartupEvent("main-window-shown");
        }
        catch (Exception ex)
        {
            var logPath = WriteStartupError("main-window", ex);
            MessageBox.Show(
                $"UTool не смог открыть главное окно.\n\n{ex.Message}\n\nЛог с подробностями: {logPath}",
                "UTool",
                MessageBoxButton.OK,
                MessageBoxImage.Error);
            Shutdown(2);
        }
    }

    private static string WriteStartupError(string phase, Exception exception)
    {
        var path = Path.Combine(AppPaths.Logs, "startup.log");
        try
        {
            File.AppendAllText(path, $"[{DateTimeOffset.Now:O}] {phase}\n{exception}\n\n");
        }
        catch
        {
            // The original startup failure is more important than diagnostics.
        }
        return path;
    }

    internal static void WriteStartupEvent(string phase, string? details = null)
    {
        try
        {
            var suffix = string.IsNullOrWhiteSpace(details) ? string.Empty : $" {details}";
            File.AppendAllText(Path.Combine(AppPaths.Logs, "startup.log"),
                $"[{DateTimeOffset.Now:O}] {phase}{suffix}{Environment.NewLine}");
        }
        catch
        {
            // Diagnostics must not prevent startup.
        }
    }
}
