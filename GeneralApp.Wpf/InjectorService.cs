using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

namespace GeneralApp.Wpf;

/// <summary>
/// Загрузчик нативного моста UTool в процесс gmod.exe.
/// Основной путь: SetWindowsHookExW(WH_GETMESSAGE, UToolHookBootstrap).
/// Резервный путь: CreateRemoteThread(LoadLibraryW) с UTF-16 путем.
/// Для 32-битного gmod.exe делегирует загрузку 32-битному помощнику.
/// </summary>
public sealed class InjectorService
{
    private const string NativeDllFileName = "bridge_injector_20261216_01.dll";
    private const string NativeDllX86FileName = "bridge_injector_x86_20261216_01.dll";
    private const string NativeHelperX86FileName = "injector_helper_x86_20261216_01.exe";
    private const string NativeSubdir = "native";

    private readonly string _nativeDllPath;
    private readonly string _nativeDllX86Path;
    private readonly string _nativeHelperX86Path;
    private readonly object _extractLock = new();
    private bool _extracted;

    public string NativeDllPath => _nativeDllPath;
    public string NativeCacheDirectory { get; }

    public InjectorService()
    {
        AppPaths.Initialize();
        NativeCacheDirectory = Path.Combine(AppPaths.Root, NativeSubdir);
        Directory.CreateDirectory(NativeCacheDirectory);
        _nativeDllPath = Path.Combine(NativeCacheDirectory, NativeDllFileName);
        _nativeDllX86Path = Path.Combine(NativeCacheDirectory, NativeDllX86FileName);
        _nativeHelperX86Path = Path.Combine(NativeCacheDirectory, NativeHelperX86FileName);
        CleanupOldNativeModules();
    }

    /// <summary>
    /// Извлекает нативные DLL и x86-помощник в кэш профиля и сверяет SHA-256.
    /// </summary>
    public bool EnsureNativeDll(out string? error)
    {
        error = null;
        lock (_extractLock)
        {
            if (_extracted && AssetMatches("bridge_injector.dll", _nativeDllPath)
                && AssetMatches("bridge_injector_x86.dll", _nativeDllX86Path)
                && AssetMatches("injector_helper_x86.exe", _nativeHelperX86Path))
            {
                return true;
            }
            try
            {
                ExtractAsset("bridge_injector.dll", _nativeDllPath);
                ExtractAsset("bridge_injector_x86.dll", _nativeDllX86Path);
                ExtractAsset("injector_helper_x86.exe", _nativeHelperX86Path);
                _extracted = true;
                return true;
            }
            catch (Exception ex)
            {
                _extracted = false;
                error = $"{ex.Message} Возможно, файл заблокирован защитой Windows. " +
                        "Откройте «Безопасность Windows -> Журнал защиты», чтобы увидеть имя обнаружения.";
                return false;
            }
        }
    }

    private static void ExtractAsset(string resourceName, string destination)
    {
        var content = EmbeddedAssets.Read(resourceName);
        if (File.Exists(destination)
            && SHA256.HashData(File.ReadAllBytes(destination)).SequenceEqual(SHA256.HashData(content)))
            return;

        var tempPath = destination + ".tmp";
        try
        {
            File.WriteAllBytes(tempPath, content);
            if (File.Exists(destination)) File.Replace(tempPath, destination, null);
            else File.Move(tempPath, destination);
        }
        finally
        {
            try { File.Delete(tempPath); } catch { }
        }
    }

    private static bool AssetMatches(string resourceName, string destination)
    {
        try
        {
            if (!File.Exists(destination)) return false;
            var expected = SHA256.HashData(EmbeddedAssets.Read(resourceName));
            using var stream = File.OpenRead(destination);
            return SHA256.HashData(stream).SequenceEqual(expected);
        }
        catch
        {
            return false;
        }
    }

    private void CleanupOldNativeModules()
    {
        try
        {
            foreach (var file in Directory.EnumerateFiles(NativeCacheDirectory, "bridge_injector*.*"))
            {
                if (string.Equals(file, _nativeDllPath, StringComparison.OrdinalIgnoreCase)
                    || string.Equals(file, _nativeDllX86Path, StringComparison.OrdinalIgnoreCase)) continue;
                try { File.Delete(file); } catch { }
            }
            foreach (var file in Directory.EnumerateFiles(NativeCacheDirectory, "injector_helper_*.exe"))
            {
                if (string.Equals(file, _nativeHelperX86Path, StringComparison.OrdinalIgnoreCase)) continue;
                try { File.Delete(file); } catch { }
            }
        }
        catch
        {
            // Занятые старой сессией файлы удалятся при следующем запуске.
        }
    }

    public List<Process> FindGmodProcesses()
    {
        try
        {
            return Process.GetProcessesByName("gmod")
                .Where(IsMainGameProcess)
                .ToList();
        }
        catch
        {
            return new List<Process>();
        }
    }

    private static bool IsMainGameProcess(Process process)
    {
        try
        {
            if (process.HasExited) return false;
            return process.MainWindowHandle != IntPtr.Zero || TryFindMainWindow(process.Id, out _, out _);
        }
        catch
        {
            return false;
        }
    }

    public bool IsProcessReady(Process process)
    {
        try
        {
            if (process.HasExited) return false;
            if (!TryFindMainWindow(process.Id, out _, out _)) return false;
            return HasModuleLoaded(process.Id, "engine.dll")
                && HasModuleLoaded(process.Id, "vstdlib.dll");
        }
        catch
        {
            return false;
        }
    }

    public Process? FindReadyGmodProcess()
    {
        foreach (var process in FindGmodProcesses())
        {
            if (IsProcessReady(process)) return process;
            process.Dispose();
        }
        return null;
    }

    public static string BuildSessionFilePath(Process process)
    {
        var bridgeDir = Path.Combine(AppPaths.Root, "bridge");
        var started = process.StartTime.ToUniversalTime();
        var key = FormattableString.Invariant($"{process.Id}_{started.ToFileTimeUtc()}");
        return Path.Combine(bridgeDir, $"session_{key}.txt");
    }

    public InjectResult Inject(Process process)
    {
        var pid = process.Id;
        var result = new InjectResult { Pid = pid };
        if (!EnsureNativeDll(out var extractError))
        {
            result.Error = $"Не удалось подготовить файлы моста: {extractError}";
            return result;
        }

        string sessionFile;
        try
        {
            sessionFile = BuildSessionFilePath(process);
            var sessionDir = Path.GetDirectoryName(sessionFile);
            if (!string.IsNullOrEmpty(sessionDir)) Directory.CreateDirectory(sessionDir);
        }
        catch (Exception ex)
        {
            result.Error = $"Не удалось определить сеанс GMod: {ex.Message}";
            return result;
        }

        if (IsElevationMismatch(pid, out var uipiError))
        {
            result.Error = uipiError;
            result.IsPermanentError = true;
            return result;
        }

        if (!TryIs32BitProcess(pid, out var isX86, out var archError))
        {
            result.Error = archError;
            return result;
        }

        var expectedModule = isX86 ? NativeDllX86FileName : NativeDllFileName;
        if (HasModuleLoaded(pid, expectedModule) && File.Exists(sessionFile))
        {
            result.Ok = true;
            result.Method = "already_loaded";
            return result;
        }

        if (isX86)
        {
            return InjectX86(pid, sessionFile);
        }

        if (TryFindMainWindow(pid, out var hwnd, out var threadId))
        {
            if (InjectViaHook(hwnd, threadId, sessionFile, out var accessDenied, out var hookError))
            {
                result.Ok = true;
                result.Method = "hook";
                return result;
            }
            if (accessDenied)
            {
                result.Error = hookError;
                result.IsPermanentError = true;
                return result;
            }
            result.Error = hookError;
        }
        else
        {
            result.Error = "Главное окно Garry's Mod не найдено.";
        }

        if (InjectViaLoadLibrary(pid, sessionFile, out var fallbackAccessDenied, out var fallbackError))
        {
            result.Ok = true;
            result.Error = null;
            result.Method = "loadlibrary_fallback";
            return result;
        }

        if (fallbackAccessDenied) result.IsPermanentError = true;
        result.Error = string.IsNullOrWhiteSpace(result.Error)
            ? fallbackError
            : $"{result.Error} | Резервный метод: {fallbackError}";
        return result;
    }

    private bool InjectViaHook(IntPtr hwnd, uint threadId, string sessionFile, out bool accessDenied, out string? error)
    {
        accessDenied = false;
        error = null;
        IntPtr localMod = NativeMethods.LoadLibraryW(_nativeDllPath);
        if (localMod == IntPtr.Zero)
        {
            error = $"LoadLibraryW локальной DLL не удалась: {new Win32Exception(Marshal.GetLastWin32Error()).Message}";
            return false;
        }

        IntPtr hook = IntPtr.Zero;
        try
        {
            IntPtr proc = NativeMethods.GetProcAddress(localMod, "UToolHookBootstrap");
            if (proc == IntPtr.Zero)
            {
                error = $"В bridge_injector.dll не найден экспорт UToolHookBootstrap: {new Win32Exception(Marshal.GetLastWin32Error()).Message}";
                return false;
            }

            hook = NativeMethods.SetWindowsHookExW(NativeMethods.WH_GETMESSAGE, proc, localMod, threadId);
            if (hook == IntPtr.Zero)
            {
                var err = Marshal.GetLastWin32Error();
                if (err == NativeMethods.ERROR_ACCESS_DENIED)
                {
                    accessDenied = true;
                    error = "Отказано в доступе к процессу GMod (UIPI). Запустите UTool и игру с одинаковыми правами.";
                    return false;
                }
                error = $"SetWindowsHookExW не удался ({err}): {new Win32Exception(err).Message}";
                return false;
            }

            NativeMethods.PostThreadMessageW(threadId, NativeMethods.WM_NULL, IntPtr.Zero, IntPtr.Zero);
            NativeMethods.SendMessageTimeoutW(hwnd, NativeMethods.WM_NULL, IntPtr.Zero, IntPtr.Zero,
                NativeMethods.SMTO_ABORTIFHUNG, 500, out _);

            if (WaitForSessionFile(sessionFile, TimeSpan.FromSeconds(10)))
            {
                return true;
            }

            error = "Хук установлен, но файл сеанса моста не появился за 10 секунд.";
            return false;
        }
        finally
        {
            if (hook != IntPtr.Zero) NativeMethods.UnhookWindowsHookEx(hook);
            NativeMethods.FreeLibrary(localMod);
        }
    }

    private bool InjectViaLoadLibrary(int pid, string sessionFile, out bool accessDenied, out string? error)
    {
        accessDenied = false;
        error = null;

        IntPtr hProcess = NativeMethods.OpenProcess(
            NativeMethods.PROCESS_CREATE_THREAD |
            NativeMethods.PROCESS_QUERY_INFORMATION |
            NativeMethods.PROCESS_VM_OPERATION |
            NativeMethods.PROCESS_VM_WRITE |
            NativeMethods.PROCESS_VM_READ,
            false, pid);
        if (hProcess == IntPtr.Zero)
        {
            var err = Marshal.GetLastWin32Error();
            accessDenied = err == NativeMethods.ERROR_ACCESS_DENIED;
            error = accessDenied
                ? "Отказано в доступе к процессу GMod (UIPI). Запустите UTool и игру с одинаковыми правами."
                : $"OpenProcess не удался: {new Win32Exception(err).Message}";
            return false;
        }

        try
        {
            byte[] dllPathBytes = Encoding.Unicode.GetBytes(_nativeDllPath + "\0");
            IntPtr remoteMem = NativeMethods.VirtualAllocEx(
                hProcess, IntPtr.Zero, (uint)dllPathBytes.Length,
                NativeMethods.MEM_COMMIT | NativeMethods.MEM_RESERVE,
                NativeMethods.PAGE_READWRITE);
            if (remoteMem == IntPtr.Zero)
            {
                error = $"VirtualAllocEx не удался: {new Win32Exception(Marshal.GetLastWin32Error()).Message}";
                return false;
            }

            bool safeToFreeRemoteMem = true;
            try
            {
                if (!NativeMethods.WriteProcessMemory(hProcess, remoteMem, dllPathBytes, (uint)dllPathBytes.Length, out var written)
                    || written != (uint)dllPathBytes.Length)
                {
                    error = $"WriteProcessMemory не удался: {new Win32Exception(Marshal.GetLastWin32Error()).Message}";
                    return false;
                }

                IntPtr kernel = NativeMethods.GetModuleHandleW("kernel32.dll");
                IntPtr loadLibraryW = kernel != IntPtr.Zero ? NativeMethods.GetProcAddress(kernel, "LoadLibraryW") : IntPtr.Zero;
                if (loadLibraryW == IntPtr.Zero)
                {
                    error = "Не найден LoadLibraryW в kernel32.dll.";
                    return false;
                }

                IntPtr hThread = NativeMethods.CreateRemoteThread(
                    hProcess, IntPtr.Zero, 0, loadLibraryW, remoteMem, 0, IntPtr.Zero);
                if (hThread == IntPtr.Zero)
                {
                    var err = Marshal.GetLastWin32Error();
                    accessDenied = err == NativeMethods.ERROR_ACCESS_DENIED;
                    error = $"CreateRemoteThread не удался: {new Win32Exception(err).Message}";
                    return false;
                }

                try
                {
                    uint waitResult = NativeMethods.WaitForSingleObject(hThread, 10_000);
                    safeToFreeRemoteMem = waitResult == NativeMethods.WAIT_OBJECT_0;
                    if (!safeToFreeRemoteMem)
                    {
                        error = waitResult == NativeMethods.WAIT_TIMEOUT
                            ? "Удаленный поток LoadLibraryW не ответил за 10 секунд."
                            : $"WaitForSingleObject завершился с кодом 0x{waitResult:X8}.";
                        return false;
                    }
                }
                finally
                {
                    NativeMethods.CloseHandle(hThread);
                }

                if (WaitForSessionFile(sessionFile, TimeSpan.FromSeconds(5))
                    && HasModuleLoaded(pid, NativeDllFileName))
                {
                    return true;
                }

                error = HasModuleLoaded(pid, NativeDllFileName)
                    ? "DLL загружена, но сеанс моста не появился."
                    : "GMod отклонил загрузку DLL моста.";
                return false;
            }
            finally
            {
                // Не освобождаем удаленный буфер при таймауте, пока поток в игре может его читать.
                if (safeToFreeRemoteMem) NativeMethods.VirtualFreeEx(hProcess, remoteMem, 0, NativeMethods.MEM_RELEASE);
            }
        }
        finally
        {
            NativeMethods.CloseHandle(hProcess);
        }
    }

    private InjectResult InjectX86(int pid, string sessionFile)
    {
        var result = new InjectResult { Pid = pid, Method = "x86_helper" };
        var startInfo = new ProcessStartInfo
        {
            FileName = _nativeHelperX86Path,
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true
        };
        startInfo.ArgumentList.Add(pid.ToString());
        startInfo.ArgumentList.Add(_nativeDllX86Path);
        startInfo.ArgumentList.Add(sessionFile);
        using var helper = Process.Start(startInfo);
        if (helper is null)
        {
            result.Error = "Не удалось запустить 32-битный загрузчик моста.";
            return result;
        }
        if (!helper.WaitForExit(18_000))
        {
            try { helper.Kill(); } catch { }
            result.Error = "32-битный загрузчик моста не ответил за 18 секунд.";
            return result;
        }

        var output = helper.StandardOutput.ReadToEnd().Trim();
        var error = helper.StandardError.ReadToEnd().Trim();
        if (helper.ExitCode == 0)
        {
            result.Ok = true;
            if (!string.IsNullOrEmpty(output)) result.Method = $"x86_{output}";
            return result;
        }

        if (helper.ExitCode == 3)
        {
            result.IsPermanentError = true;
            result.Error = "Отказано в доступе к процессу GMod x86 (UIPI). Запустите UTool и игру с одинаковыми правами.";
            return result;
        }

        result.Error = string.IsNullOrWhiteSpace(error)
            ? $"32-битный загрузчик завершился с кодом {helper.ExitCode}."
            : error;
        return result;
    }

    private static bool WaitForSessionFile(string sessionFile, TimeSpan timeout)
    {
        var deadline = DateTime.UtcNow + timeout;
        while (DateTime.UtcNow < deadline)
        {
            if (File.Exists(sessionFile)) return true;
            Thread.Sleep(50);
        }
        return File.Exists(sessionFile);
    }

    private static bool TryIs32BitProcess(int pid, out bool isX86, out string? error)
    {
        isX86 = false;
        error = null;
        IntPtr process = NativeMethods.OpenProcess(NativeMethods.PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (process == IntPtr.Zero)
        {
            var err = Marshal.GetLastWin32Error();
            error = $"Не удалось проверить разрядность GMod ({err}): {new Win32Exception(err).Message}";
            return false;
        }
        try
        {
            if (!Environment.Is64BitOperatingSystem)
            {
                isX86 = true;
                return true;
            }
            if (!NativeMethods.IsWow64Process(process, out var wow64))
            {
                error = $"IsWow64Process не удался: {new Win32Exception(Marshal.GetLastWin32Error()).Message}";
                return false;
            }
            isX86 = wow64;
            return true;
        }
        finally
        {
            NativeMethods.CloseHandle(process);
        }
    }

    private static bool IsElevationMismatch(int pid, out string? error)
    {
        error = null;
        IntPtr process = NativeMethods.OpenProcess(NativeMethods.PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
        if (process == IntPtr.Zero)
        {
            if (Marshal.GetLastWin32Error() == NativeMethods.ERROR_ACCESS_DENIED)
            {
                error = "Отказано в доступе к процессу GMod (UIPI). Запустите UTool от имени администратора или перезапустите игру без повышенных прав.";
                return true;
            }
            return false;
        }

        try
        {
            if (!TryIsProcessElevated(process, out var targetElevated)) return false;
            if (!TryIsProcessElevated(Process.GetCurrentProcess().Handle, out var selfElevated)) return false;
            if (targetElevated && !selfElevated)
            {
                error = "Garry's Mod запущен от имени администратора. Запустите UTool от администратора или перезапустите игру в обычном режиме.";
                return true;
            }
            return false;
        }
        finally
        {
            NativeMethods.CloseHandle(process);
        }
    }

    private static bool TryIsProcessElevated(IntPtr processHandle, out bool elevated)
    {
        elevated = false;
        if (!NativeMethods.OpenProcessToken(processHandle, NativeMethods.TOKEN_QUERY, out var token))
            return false;
        try
        {
            var size = Marshal.SizeOf<NativeMethods.TOKEN_ELEVATION>();
            IntPtr ptr = Marshal.AllocHGlobal(size);
            try
            {
                if (!NativeMethods.GetTokenInformation(token, NativeMethods.TokenElevationClass, ptr, size, out _))
                    return false;
                var info = Marshal.PtrToStructure<NativeMethods.TOKEN_ELEVATION>(ptr);
                elevated = info.TokenIsElevated != 0;
                return true;
            }
            finally
            {
                Marshal.FreeHGlobal(ptr);
            }
        }
        finally
        {
            NativeMethods.CloseHandle(token);
        }
    }

    private static bool TryFindMainWindow(int pid, out IntPtr hwnd, out uint threadId)
    {
        IntPtr visibleHwnd = IntPtr.Zero;
        uint visibleTid = 0;
        IntPtr fallbackHwnd = IntPtr.Zero;
        uint fallbackTid = 0;

        NativeMethods.EnumWindows((candidate, _) =>
        {
            var tid = NativeMethods.GetWindowThreadProcessId(candidate, out var windowPid);
            if (windowPid != (uint)pid || tid == 0) return true;

            if (NativeMethods.IsWindowVisible(candidate)
                && NativeMethods.GetWindow(candidate, NativeMethods.GW_OWNER) == IntPtr.Zero)
            {
                visibleHwnd = candidate;
                visibleTid = tid;
                return false;
            }

            if (fallbackHwnd == IntPtr.Zero)
            {
                fallbackHwnd = candidate;
                fallbackTid = tid;
            }
            return true;
        }, IntPtr.Zero);

        if (visibleHwnd != IntPtr.Zero && visibleTid != 0)
        {
            hwnd = visibleHwnd;
            threadId = visibleTid;
            return true;
        }
        if (fallbackHwnd != IntPtr.Zero && fallbackTid != 0)
        {
            hwnd = fallbackHwnd;
            threadId = fallbackTid;
            return true;
        }

        hwnd = IntPtr.Zero;
        threadId = 0;
        return false;
    }

    public static bool HasModuleLoaded(int pid, string moduleName)
    {
        IntPtr snapshot = NativeMethods.CreateToolhelp32Snapshot(
            NativeMethods.TH32CS_SNAPMODULE | NativeMethods.TH32CS_SNAPMODULE32, (uint)pid);
        if (snapshot == NativeMethods.INVALID_HANDLE_VALUE) return false;
        try
        {
            var entry = new NativeMethods.MODULEENTRY32W
            {
                dwSize = (uint)Marshal.SizeOf<NativeMethods.MODULEENTRY32W>()
            };
            if (!NativeMethods.Module32FirstW(snapshot, ref entry)) return false;
            do
            {
                if (string.Equals(entry.szModule, moduleName, StringComparison.OrdinalIgnoreCase))
                    return true;
            } while (NativeMethods.Module32NextW(snapshot, ref entry));
            return false;
        }
        finally
        {
            NativeMethods.CloseHandle(snapshot);
        }
    }

    /// <summary>Путь к legacy heartbeat-файлу (сохранен для совместимости с HeartbeatService).</summary>
    public static string HeartbeatPath(int pid)
    {
        var dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "UTool", "bridge");
        return Path.Combine(dir, $"heartbeat_{pid}.json");
    }

    public sealed class InjectResult
    {
        public int Pid { get; set; }
        public bool Ok { get; set; }
        public string? Error { get; set; }
        public bool IsPermanentError { get; set; }
        public string? Method { get; set; }
    }

    private static class NativeMethods
    {
        public const uint PROCESS_CREATE_THREAD = 0x0002;
        public const uint PROCESS_QUERY_INFORMATION = 0x0400;
        public const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
        public const uint PROCESS_VM_OPERATION = 0x0008;
        public const uint PROCESS_VM_WRITE = 0x0020;
        public const uint PROCESS_VM_READ = 0x0010;

        public const uint TOKEN_QUERY = 0x0008;
        public const int TokenElevationClass = 20;

        public const uint MEM_COMMIT = 0x00001000;
        public const uint MEM_RESERVE = 0x00002000;
        public const uint MEM_RELEASE = 0x00008000;
        public const uint PAGE_READWRITE = 0x00000004;

        public const uint TH32CS_SNAPMODULE = 0x00000008;
        public const uint TH32CS_SNAPMODULE32 = 0x00000010;

        public const int WH_GETMESSAGE = 3;
        public const uint WM_NULL = 0x0000;
        public const uint SMTO_ABORTIFHUNG = 0x0002;
        public const uint GW_OWNER = 4;

        public const int ERROR_ACCESS_DENIED = 5;
        public const uint WAIT_OBJECT_0 = 0x00000000;
        public const uint WAIT_TIMEOUT = 0x00000102;

        public static readonly IntPtr INVALID_HANDLE_VALUE = new(-1);

        public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [StructLayout(LayoutKind.Sequential)]
        public struct TOKEN_ELEVATION
        {
            public int TokenIsElevated;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct MODULEENTRY32W
        {
            public uint dwSize;
            public uint th32ModuleID;
            public uint th32ProcessID;
            public uint GlblcntUsage;
            public uint ProccntUsage;
            public IntPtr modBaseAddr;
            public uint modBaseSize;
            public IntPtr hModule;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
            public string szModule;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
            public string szExePath;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, int dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool IsWow64Process(IntPtr hProcess, out bool wow64Process);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern IntPtr CreateToolhelp32Snapshot(uint dwFlags, uint th32ProcessID);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool Module32FirstW(IntPtr hSnapshot, ref MODULEENTRY32W lpme);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool Module32NextW(IntPtr hSnapshot, ref MODULEENTRY32W lpme);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern IntPtr LoadLibraryW(string lpLibFileName);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool FreeLibrary(IntPtr hLibModule);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern IntPtr GetModuleHandleW(string lpModuleName);

        [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
        public static extern IntPtr GetProcAddress(IntPtr hModule, string lpProcName);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern IntPtr VirtualAllocEx(IntPtr hProcess, IntPtr lpAddress, uint dwSize, uint flAllocationType, uint flProtect);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool VirtualFreeEx(IntPtr hProcess, IntPtr lpAddress, uint dwSize, uint dwFreeType);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool WriteProcessMemory(IntPtr hProcess, IntPtr lpBaseAddress, byte[] lpBuffer, uint nSize, out uint lpNumberOfBytesWritten);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern IntPtr CreateRemoteThread(IntPtr hProcess, IntPtr lpThreadAttributes, uint dwStackSize, IntPtr lpStartAddress, IntPtr lpParameter, uint dwCreationFlags, IntPtr lpThreadId);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);

        [DllImport("advapi32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool OpenProcessToken(IntPtr ProcessHandle, uint DesiredAccess, out IntPtr TokenHandle);

        [DllImport("advapi32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool GetTokenInformation(IntPtr TokenHandle, int TokenInformationClass, IntPtr TokenInformation, int TokenInformationLength, out int ReturnLength);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("user32.dll")]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool IsWindowVisible(IntPtr hWnd);

        [DllImport("user32.dll")]
        public static extern IntPtr GetWindow(IntPtr hWnd, uint uCmd);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern IntPtr SetWindowsHookExW(int idHook, IntPtr lpfn, IntPtr hMod, uint dwThreadId);

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool UnhookWindowsHookEx(IntPtr hhk);

        [DllImport("user32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        public static extern bool PostThreadMessageW(uint idThread, uint Msg, IntPtr wParam, IntPtr lParam);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern IntPtr SendMessageTimeoutW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam, uint fuFlags, uint uTimeout, out IntPtr lpdwResult);
    }
}
