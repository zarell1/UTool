using System;
using System.IO;

namespace GeneralApp.Wpf;

internal static class AppPaths
{
    public static string Root { get; } = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "UTool");

    public static string Runtime { get; } = Path.Combine(Root, "runtime");
    public static string Logs { get; } = Path.Combine(Root, "logs");
    public static string Temp { get; } = Path.Combine(Root, "temp");
    public static string WebView { get; } = Path.Combine(Root, "webview");

    public static void Initialize()
    {
        Directory.CreateDirectory(Root);
        Directory.CreateDirectory(Runtime);
        Directory.CreateDirectory(Logs);
        Directory.CreateDirectory(Temp);
        Directory.CreateDirectory(WebView);
        CleanupOldTempFiles();
    }

    private static void CleanupOldTempFiles()
    {
        try
        {
            var cutoff = DateTime.UtcNow.AddDays(-2);
            foreach (var path in Directory.EnumerateFileSystemEntries(Temp))
            {
                try
                {
                    if (File.GetLastWriteTimeUtc(path) >= cutoff) continue;
                    if (Directory.Exists(path)) Directory.Delete(path, recursive: true);
                    else File.Delete(path);
                }
                catch
                {
                    // A running helper may still own the file.
                }
            }
        }
        catch
        {
            // Maintenance must not prevent startup.
        }
    }
}
