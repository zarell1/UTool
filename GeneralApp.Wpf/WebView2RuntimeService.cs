using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Runtime.InteropServices;
using System.Security.Cryptography.X509Certificates;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Web.WebView2.Core;

namespace GeneralApp.Wpf;

internal static class WebView2RuntimeService
{
    private const string BootstrapperUrl = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
    private const string StandaloneX64Url = "https://go.microsoft.com/fwlink/?linkid=2124701";
    private const string OfflineInstallerFileName = "MicrosoftEdgeWebView2RuntimeInstallerX64.exe";
    private const string ReleaseInstallerUrl =
        "https://github.com/zarell1/UTool-Releases/releases/latest/download/" + OfflineInstallerFileName;
    private static readonly HttpClient Http = new() { Timeout = TimeSpan.FromMinutes(10) };

    public static bool IsInstalled()
    {
        try
        {
            return !string.IsNullOrWhiteSpace(
                CoreWebView2Environment.GetAvailableBrowserVersionString());
        }
        catch
        {
            return false;
        }
    }

    public static async Task EnsureInstalledAsync()
    {
        if (IsInstalled())
        {
            App.WriteStartupEvent("webview2-already-installed");
            return;
        }

        // The small bootstrapper occasionally cannot download its payload. The
        // official x64 standalone installer is a reliable fallback in that case.
        var attempts = new[]
        {
            new InstallerAttempt("bootstrapper", BootstrapperUrl, "MicrosoftEdgeWebView2Setup.exe", false,
                TimeSpan.FromMinutes(2)),
            new InstallerAttempt("standalone x64", StandaloneX64Url, "MicrosoftEdgeWebView2RuntimeInstallerX64.exe", false,
                TimeSpan.FromMinutes(8)),
            new InstallerAttempt("standalone x64 с правами администратора", StandaloneX64Url,
                "MicrosoftEdgeWebView2RuntimeInstallerX64.exe", true, TimeSpan.FromMinutes(8))
        };
        var failures = new List<string>();

        var adjacentInstaller = Path.Combine(AppContext.BaseDirectory, OfflineInstallerFileName);
        if (File.Exists(adjacentInstaller))
        {
            try
            {
                App.WriteStartupEvent("webview2-offline-installer-start");
                var exitCode = await RunInstallerAsync(adjacentInstaller, false, TimeSpan.FromMinutes(8));
                App.WriteStartupEvent("webview2-offline-installer-exit", $"code={exitCode}");
                if (await WaitUntilInstalledAsync())
                {
                    App.WriteStartupEvent("webview2-install-confirmed", "embedded offline installer");
                    return;
                }
                failures.Add($"embedded offline installer: код 0x{unchecked((uint)exitCode):X8} ({exitCode})");
            }
            catch (Exception ex)
            {
                App.WriteStartupEvent("webview2-attempt-failed", $"embedded offline installer: {ex.Message}");
                failures.Add($"embedded offline installer: {ex.Message}");
            }
        }
        else
        {
            App.WriteStartupEvent("webview2-adjacent-installer-missing");
        }

        var networkAttempts = new[]
        {
            new InstallerAttempt("GitHub offline mirror", ReleaseInstallerUrl, OfflineInstallerFileName, false,
                TimeSpan.FromMinutes(8)),
        }.Concat(attempts);

        foreach (var attempt in networkAttempts)
        {
            var installer = Path.Combine(AppPaths.Temp, attempt.FileName);
            try
            {
                App.WriteStartupEvent("webview2-download", attempt.Name);
                await DownloadAsync(attempt.Url, installer);
                App.WriteStartupEvent("webview2-installer-start", attempt.Name);
                var exitCode = await RunInstallerAsync(installer, attempt.RequiresElevation, attempt.InstallTimeout);
                App.WriteStartupEvent("webview2-installer-exit", $"{attempt.Name} code={exitCode}");

                // Runtime registration may become visible shortly after exit.
                if (await WaitUntilInstalledAsync())
                {
                    App.WriteStartupEvent("webview2-install-confirmed", attempt.Name);
                    return;
                }

                failures.Add($"{attempt.Name}: код 0x{unchecked((uint)exitCode):X8} ({exitCode})");
            }
            catch (Exception ex)
            {
                App.WriteStartupEvent("webview2-attempt-failed", $"{attempt.Name}: {ex.Message}");
                failures.Add($"{attempt.Name}: {ex.Message}");
            }
            finally
            {
                try { File.Delete(installer); } catch { }
            }
        }

        throw new InvalidOperationException(
            "WebView2 Runtime не удалось установить автоматически. " +
            string.Join("; ", failures));
    }

    private static async Task DownloadAsync(string url, string destination)
    {
        using var response = await Http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead);
        response.EnsureSuccessStatusCode();
        await using var source = await response.Content.ReadAsStreamAsync();
        await using var target = new FileStream(destination, FileMode.Create, FileAccess.Write, FileShare.None);
        await source.CopyToAsync(target);

        if (target.Length < 64 * 1024)
        {
            throw new InvalidDataException("Microsoft вернул повреждённый или неполный установщик.");
        }
    }

    private static async Task<int> RunInstallerAsync(
        string installer, bool requiresElevation, TimeSpan installTimeout)
    {
        VerifyInstaller(installer);
        using var process = Process.Start(new ProcessStartInfo(installer, "/silent /install")
        {
            UseShellExecute = true,
            Verb = requiresElevation ? "runas" : string.Empty,
            WindowStyle = ProcessWindowStyle.Hidden,
            WorkingDirectory = Path.GetDirectoryName(installer)!
        }) ?? throw new InvalidOperationException("Не удалось запустить установщик WebView2.");

        using var timeout = new CancellationTokenSource(installTimeout);
        try
        {
            await process.WaitForExitAsync(timeout.Token);
            return process.ExitCode;
        }
        catch (OperationCanceledException)
        {
            try { process.Kill(entireProcessTree: true); } catch { }
            throw new TimeoutException(
                $"Установка WebView2 не завершилась за {installTimeout.TotalMinutes:0} мин.");
        }
    }

    private static void VerifyInstaller(string installer)
    {
        var file = new TrustFile
        {
            Size = (uint)Marshal.SizeOf<TrustFile>(),
            Path = installer
        };
        var pointer = Marshal.AllocHGlobal(Marshal.SizeOf<TrustFile>());
        try
        {
            Marshal.StructureToPtr(file, pointer, false);
            try
            {
                var data = new TrustData
                {
                    Size = (uint)Marshal.SizeOf<TrustData>(),
                    UI = 2,
                    RevocationChecks = 1,
                    Choice = 1,
                    File = pointer
                };
                var action = new Guid("00AAC56B-CD44-11D0-8CC2-00C04FC295EE");
                var status = WinVerifyTrust(new IntPtr(-1), ref action, ref data);
                if (status != 0)
                    throw new InvalidDataException($"Подпись установщика WebView2 не прошла проверку (0x{status:X8}).");

                using var signature = X509Certificate.CreateFromSignedFile(installer);
                using var signer = new X509Certificate2(signature);
                if (signer.GetNameInfo(X509NameType.SimpleName, false) != "Microsoft Corporation")
                    throw new InvalidDataException("Установщик WebView2 подписан другим издателем.");
            }
            finally { Marshal.DestroyStructure<TrustFile>(pointer); }
        }
        finally { Marshal.FreeHGlobal(pointer); }
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct TrustFile
    {
        public uint Size;
        public string Path;
        public IntPtr Handle;
        public IntPtr KnownSubject;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct TrustData
    {
        public uint Size;
        public IntPtr PolicyCallback, SipClientData;
        public uint UI, RevocationChecks, Choice;
        public IntPtr File;
        public uint StateAction;
        public IntPtr StateData, Url;
        public uint Flags, UIContext;
        public IntPtr SignatureSettings;
    }

    [DllImport("wintrust.dll", ExactSpelling = true)]
    private static extern int WinVerifyTrust(IntPtr window, ref Guid action, ref TrustData data);

    private static async Task<bool> WaitUntilInstalledAsync()
    {
        for (var attempt = 0; attempt < 10; attempt++)
        {
            if (IsInstalled()) return true;
            await Task.Delay(500);
        }
        return false;
    }

    private sealed record InstallerAttempt(
        string Name,
        string Url,
        string FileName,
        bool RequiresElevation,
        TimeSpan InstallTimeout);
}
