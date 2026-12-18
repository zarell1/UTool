using System;
using System.Diagnostics;
using System.IO;

namespace GeneralApp.Updater;

internal static class Program
{
    private const int WaitForExitTimeoutMs = 30_000;

    private static string DataRoot => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "UTool");

    private static string LogFile => Path.Combine(DataRoot, "logs", "updater.log");

    private static int Main(string[] args)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(LogFile)!);
            var options = ParseArgs(args);
            if (options.Pid <= 0
                || string.IsNullOrWhiteSpace(options.Staging)
                || string.IsNullOrWhiteSpace(options.TargetExe))
            {
                Log("Missing --pid, --staging or --target-exe.");
                return 2;
            }

            var stagedExe = Path.Combine(options.Staging, "UTool.exe");
            if (!File.Exists(stagedExe))
            {
                Log($"Staged executable not found: {stagedExe}");
                return 3;
            }

            var targetDirectory = Path.GetDirectoryName(options.TargetExe);
            if (string.IsNullOrWhiteSpace(targetDirectory) || !Directory.Exists(targetDirectory))
            {
                Log($"Target directory not found: {targetDirectory}");
                return 4;
            }

            if (!WaitForProcessExit(options.Pid))
            {
                Log($"UTool process {options.Pid} did not exit.");
                return 5;
            }

            var updateId = Guid.NewGuid().ToString("N");
            var nextExe = Path.Combine(targetDirectory, $".utool-{updateId}.new");
            var backupExe = Path.Combine(targetDirectory, $".utool-{updateId}.bak");

            try
            {
                File.Copy(stagedExe, nextExe);
                File.Replace(nextExe, options.TargetExe, backupExe);
                Restart(options.TargetExe, targetDirectory);
            }
            catch (Exception ex)
            {
                Log($"Replacement failed: {ex}");
                if (File.Exists(backupExe))
                {
                    File.Move(backupExe, options.TargetExe, overwrite: true);
                }
                if (File.Exists(options.TargetExe))
                    Restart(options.TargetExe, targetDirectory);
                return 6;
            }
            finally
            {
                TryDeleteFile(nextExe);
            }
            TryDeleteFile(backupExe);

            TryDeleteDirectory(Path.GetDirectoryName(options.Staging)!);
            Log($"Updated and restarted: {options.TargetExe}");
            return 0;
        }
        catch (Exception ex)
        {
            Log($"Fatal updater error: {ex}");
            return 99;
        }
    }

    private static void Restart(string executable, string directory)
    {
        using var process = Process.Start(new ProcessStartInfo(executable)
        {
            UseShellExecute = false,
            WorkingDirectory = directory
        }) ?? throw new InvalidOperationException("Failed to restart UTool.");
    }

    private static void TryDeleteFile(string path)
    {
        try { File.Delete(path); }
        catch (Exception ex) { Log($"Could not remove temporary file: {ex.Message}"); }
    }

    private static bool WaitForProcessExit(int pid)
    {
        try
        {
            using var process = Process.GetProcessById(pid);
            return process.WaitForExit(WaitForExitTimeoutMs);
        }
        catch (ArgumentException)
        {
            return true;
        }
    }

    private static Options ParseArgs(string[] args)
    {
        var options = new Options();
        for (var index = 0; index + 1 < args.Length; index += 2)
        {
            switch (args[index])
            {
                case "--pid":
                    options.Pid = int.TryParse(args[index + 1], out var pid) ? pid : 0;
                    break;
                case "--staging":
                    options.Staging = args[index + 1];
                    break;
                case "--target-exe":
                    options.TargetExe = args[index + 1];
                    break;
            }
        }
        return options;
    }

    private static void TryDeleteDirectory(string path)
    {
        try
        {
            if (Directory.Exists(path)) Directory.Delete(path, recursive: true);
        }
        catch
        {
            // A later update can clean stale staging data.
        }
    }

    private static void Log(string message)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(LogFile)!);
            File.AppendAllText(LogFile,
                $"[{DateTimeOffset.Now:O}] {message}{Environment.NewLine}");
        }
        catch
        {
            // Logging must not break recovery.
        }
    }

    private sealed class Options
    {
        public int Pid { get; set; }
        public string? Staging { get; set; }
        public string? TargetExe { get; set; }
    }
}
