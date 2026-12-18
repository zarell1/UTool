using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using Microsoft.Win32;

namespace GeneralApp.Wpf;

internal static class GameLocator
{
    private const string GmodAppId = "4000";

    public static string? FindGmodInstall(IEnumerable<Process>? running = null)
    {
        foreach (var process in running ?? Process.GetProcessesByName("gmod"))
        {
            var validated = FindParentInstall(TryGetProcessDirectory(process));
            if (validated is not null) return validated;
        }

        foreach (var library in GetSteamLibraries())
        {
            var fromManifest = FindFromManifest(library);
            if (fromManifest is not null) return fromManifest;

            var conventional = ValidateGmodPath(Path.Combine(
                library, "steamapps", "common", "GarrysMod"));
            if (conventional is not null) return conventional;
        }

        return null;
    }

    public static string? FindSteamExecutable()
    {
        foreach (var process in Process.GetProcessesByName("steam"))
        {
            try
            {
                var path = process.MainModule?.FileName;
                if (!string.IsNullOrWhiteSpace(path) && File.Exists(path)) return path;
            }
            catch
            {
                // Registry and disk discovery remain available.
            }
        }

        foreach (var root in GetSteamRoots())
        {
            var candidate = Path.Combine(root, "steam.exe");
            if (File.Exists(candidate)) return candidate;
        }

        return null;
    }

    public static IReadOnlyCollection<string> GetSteamLibraries()
    {
        var libraries = new HashSet<string>(GetSteamRoots(), StringComparer.OrdinalIgnoreCase);
        foreach (var root in libraries.ToArray())
        {
            var vdf = Path.Combine(root, "steamapps", "libraryfolders.vdf");
            if (!File.Exists(vdf)) continue;

            try
            {
                var text = File.ReadAllText(vdf);
                foreach (Match match in Regex.Matches(text, "\"path\"\\s+\"([^\"]+)\"",
                             RegexOptions.IgnoreCase | RegexOptions.CultureInvariant))
                {
                    AddExistingDirectory(libraries, match.Groups[1].Value.Replace(@"\\", @"\"));
                }
            }
            catch
            {
                // A damaged VDF should not block the remaining locations.
            }
        }

        return libraries;
    }

    private static HashSet<string> GetSteamRoots()
    {
        var roots = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var process in Process.GetProcessesByName("steam"))
        {
            try
            {
                AddExistingDirectory(roots,
                    Path.GetDirectoryName(process.MainModule?.FileName));
            }
            catch
            {
                // Continue with registry and disk discovery.
            }
        }

        foreach (var hive in new[] { Registry.CurrentUser, Registry.LocalMachine })
        {
            foreach (var keyPath in new[]
                     {
                         @"SOFTWARE\Valve\Steam",
                         @"SOFTWARE\WOW6432Node\Valve\Steam"
                     })
            {
                try
                {
                    using var key = hive.OpenSubKey(keyPath);
                    AddExistingDirectory(roots, key?.GetValue("SteamPath") as string);
                    AddExistingDirectory(roots, key?.GetValue("InstallPath") as string);
                }
                catch
                {
                    // Registry access may be restricted for a standard user.
                }
            }
        }

        AddExistingDirectory(roots, Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86), "Steam"));
        AddExistingDirectory(roots, Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Steam"));

        foreach (var drive in DriveInfo.GetDrives()
                     .Where(drive => drive.DriveType == DriveType.Fixed && drive.IsReady))
        {
            foreach (var relative in new[]
                     {
                         "Steam",
                         "SteamLibrary",
                         Path.Combine("Games", "Steam"),
                         Path.Combine("Games", "SteamLibrary"),
                         Path.Combine("Program Files (x86)", "Steam"),
                         Path.Combine("Program Files", "Steam")
                     })
            {
                AddExistingDirectory(roots, Path.Combine(drive.RootDirectory.FullName, relative));
            }
        }

        return roots;
    }

    private static string? FindFromManifest(string library)
    {
        var manifest = Path.Combine(library, "steamapps", $"appmanifest_{GmodAppId}.acf");
        if (!File.Exists(manifest)) return null;

        try
        {
            var text = File.ReadAllText(manifest);
            var match = Regex.Match(text, "\"installdir\"\\s+\"([^\"]+)\"",
                RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
            var installDir = match.Success ? match.Groups[1].Value : "GarrysMod";
            return ValidateGmodPath(Path.Combine(library, "steamapps", "common", installDir));
        }
        catch
        {
            return null;
        }
    }

    private static string? TryGetProcessDirectory(Process process)
    {
        try
        {
            var path = process.MainModule?.FileName;
            return string.IsNullOrWhiteSpace(path) ? null : Path.GetDirectoryName(path);
        }
        catch
        {
            return null;
        }
    }

    private static string? FindParentInstall(string? path)
    {
        if (string.IsNullOrWhiteSpace(path)) return null;
        var directory = new DirectoryInfo(path);
        while (directory is not null)
        {
            var valid = ValidateGmodPath(directory.FullName);
            if (valid is not null) return valid;
            directory = directory.Parent;
        }
        return null;
    }

    private static string? ValidateGmodPath(string path)
    {
        try
        {
            return File.Exists(Path.Combine(path, "gmod.exe"))
                   && Directory.Exists(Path.Combine(path, "garrysmod"))
                ? Path.GetFullPath(path)
                : null;
        }
        catch
        {
            return null;
        }
    }

    private static void AddExistingDirectory(ISet<string> paths, string? path)
    {
        if (string.IsNullOrWhiteSpace(path)) return;
        try
        {
            var normalized = Path.GetFullPath(
                Environment.ExpandEnvironmentVariables(path.Replace('/', '\\')));
            if (Directory.Exists(normalized)) paths.Add(normalized);
        }
        catch
        {
            // Ignore malformed paths from registry or VDF files.
        }
    }
}
