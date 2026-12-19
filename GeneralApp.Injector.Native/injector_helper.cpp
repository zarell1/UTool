#define NOMINMAX
#include <windows.h>
#include <tlhelp32.h>

#include <cstdio>
#include <cstdlib>
#include <string>

namespace
{
    std::wstring BaseFileName(const std::wstring& path)
    {
        const size_t pos = path.find_last_of(L"\\/");
        return pos == std::wstring::npos ? path : path.substr(pos + 1);
    }

    bool FileExists(const std::wstring& path)
    {
        if (path.empty()) return false;
        const DWORD attrs = GetFileAttributesW(path.c_str());
        return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
    }

    bool IsModuleLoaded(DWORD pid, const wchar_t* moduleFileName)
    {
        if (!moduleFileName || !*moduleFileName) return false;
        HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if (snapshot == INVALID_HANDLE_VALUE) return false;

        MODULEENTRY32W entry{};
        entry.dwSize = sizeof(entry);
        bool found = false;
        if (Module32FirstW(snapshot, &entry))
        {
            do
            {
                if (_wcsicmp(entry.szModule, moduleFileName) == 0)
                {
                    found = true;
                    break;
                }
            } while (Module32NextW(snapshot, &entry));
        }
        CloseHandle(snapshot);
        return found;
    }

    struct WindowSearch
    {
        DWORD pid = 0;
        HWND valveHwnd = nullptr;
        DWORD valveTid = 0;
        HWND visibleHwnd = nullptr;
        DWORD visibleTid = 0;
        HWND fallbackHwnd = nullptr;
        DWORD fallbackTid = 0;
    };

    BOOL CALLBACK EnumWindowsProc(HWND hwnd, LPARAM lParam)
    {
        auto* search = reinterpret_cast<WindowSearch*>(lParam);
        DWORD windowPid = 0;
        const DWORD tid = GetWindowThreadProcessId(hwnd, &windowPid);
        if (windowPid != search->pid || tid == 0) return TRUE;

        if (IsWindowVisible(hwnd))
        {
            wchar_t cls[64]{};
            if (GetClassNameW(hwnd, cls, static_cast<int>(sizeof(cls) / sizeof(cls[0]))) > 0
                && _wcsicmp(cls, L"Valve001") == 0)
            {
                search->valveHwnd = hwnd;
                search->valveTid = tid;
                return FALSE;
            }
            if (!search->visibleHwnd && GetWindow(hwnd, GW_OWNER) == nullptr)
            {
                search->visibleHwnd = hwnd;
                search->visibleTid = tid;
            }
        }

        if (!search->fallbackHwnd)
        {
            search->fallbackHwnd = hwnd;
            search->fallbackTid = tid;
        }
        return TRUE;
    }

    bool FindMainWindow(DWORD pid, HWND& outHwnd, DWORD& outTid)
    {
        WindowSearch search{};
        search.pid = pid;
        EnumWindows(&EnumWindowsProc, reinterpret_cast<LPARAM>(&search));
        if (search.valveHwnd && search.valveTid)
        {
            outHwnd = search.valveHwnd;
            outTid = search.valveTid;
            return true;
        }
        if (search.visibleHwnd && search.visibleTid)
        {
            outHwnd = search.visibleHwnd;
            outTid = search.visibleTid;
            return true;
        }
        if (search.fallbackHwnd && search.fallbackTid)
        {
            outHwnd = search.fallbackHwnd;
            outTid = search.fallbackTid;
            return true;
        }
        return false;
    }

    bool WaitForBridgeReady(DWORD pid, const std::wstring& dllFileName, const std::wstring& sessionPath, DWORD timeoutMs)
    {
        const ULONGLONG deadline = GetTickCount64() + timeoutMs;
        for (;;)
        {
            if (!sessionPath.empty())
            {
                if (FileExists(sessionPath)) return true;
            }
            else if (IsModuleLoaded(pid, dllFileName.c_str()))
            {
                return true;
            }
            if (GetTickCount64() >= deadline) return false;
            Sleep(50);
        }
    }

    int InjectViaHook(DWORD pid, const std::wstring& dllPath, const std::wstring& dllFileName,
        const std::wstring& sessionPath, bool& accessDenied, std::wstring& detailError)
    {
        accessDenied = false;
        HWND hwnd = nullptr;
        DWORD tid = 0;
        if (!FindMainWindow(pid, hwnd, tid))
        {
            detailError = L"Main game window was not found";
            return 5;
        }

        HMODULE localMod = LoadLibraryW(dllPath.c_str());
        if (!localMod)
        {
            detailError = L"LoadLibraryW(local) failed: " + std::to_wstring(GetLastError());
            return 4;
        }

        auto proc = reinterpret_cast<HOOKPROC>(GetProcAddress(localMod, "UToolHookBootstrap"));
        if (!proc)
        {
            detailError = L"GetProcAddress(UToolHookBootstrap) failed: " + std::to_wstring(GetLastError());
            FreeLibrary(localMod);
            return 4;
        }

        SetLastError(ERROR_SUCCESS);
        HHOOK hook = SetWindowsHookExW(WH_GETMESSAGE, proc, localMod, tid);
        if (!hook)
        {
            const DWORD err = GetLastError();
            FreeLibrary(localMod);
            if (err == ERROR_ACCESS_DENIED)
            {
                accessDenied = true;
                detailError = L"Access denied (UIPI/elevation mismatch)";
                return 3;
            }
            detailError = L"SetWindowsHookExW failed: " + std::to_wstring(err);
            return 5;
        }

        PostThreadMessageW(tid, WM_NULL, 0, 0);
        DWORD_PTR msgResult = 0;
        SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 500, &msgResult);

        const bool ready = WaitForBridgeReady(pid, dllFileName, sessionPath, 10000);
        UnhookWindowsHookEx(hook);
        FreeLibrary(localMod);

        if (ready) return 0;
        detailError = L"Bridge session did not become ready within timeout after hook";
        return 6;
    }

    int InjectViaLoadLibrary(DWORD pid, const std::wstring& dllPath, const std::wstring& dllFileName,
        const std::wstring& sessionPath, std::wstring& detailError)
    {
        HANDLE process = OpenProcess(PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION |
            PROCESS_VM_OPERATION | PROCESS_VM_WRITE | PROCESS_VM_READ, FALSE, pid);
        if (!process)
        {
            const DWORD err = GetLastError();
            detailError = L"OpenProcess failed: " + std::to_wstring(err);
            return err == ERROR_ACCESS_DENIED ? 3 : 5;
        }

        const SIZE_T byteCount = (dllPath.size() + 1) * sizeof(wchar_t);
        void* remotePath = VirtualAllocEx(process, nullptr, byteCount,
            MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if (!remotePath)
        {
            detailError = L"VirtualAllocEx failed: " + std::to_wstring(GetLastError());
            CloseHandle(process);
            return 5;
        }

        bool safeToFreeRemotePath = true;
        int code = 0;
        SIZE_T written = 0;
        if (!WriteProcessMemory(process, remotePath, dllPath.c_str(), byteCount, &written)
            || written != byteCount)
        {
            detailError = L"WriteProcessMemory failed: " + std::to_wstring(GetLastError());
            code = 5;
        }
        else
        {
            const auto loadLibrary = reinterpret_cast<LPTHREAD_START_ROUTINE>(
                GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "LoadLibraryW"));
            HANDLE thread = loadLibrary
                ? CreateRemoteThread(process, nullptr, 0, loadLibrary, remotePath, 0, nullptr)
                : nullptr;
            if (!thread)
            {
                const DWORD err = GetLastError();
                detailError = L"CreateRemoteThread failed: " + std::to_wstring(err);
                code = err == ERROR_ACCESS_DENIED ? 3 : 5;
            }
            else
            {
                const DWORD wait = WaitForSingleObject(thread, 10000);
                safeToFreeRemotePath = (wait == WAIT_OBJECT_0);
                if (wait != WAIT_OBJECT_0)
                {
                    detailError = L"LoadLibraryW remote thread timed out";
                    code = 6;
                }
                else if (!WaitForBridgeReady(pid, dllFileName, sessionPath, 5000))
                {
                    detailError = L"Bridge session did not become ready after LoadLibraryW";
                    code = 6;
                }
                CloseHandle(thread);
            }
        }

        // Never free remote string memory on timeout while the remote thread may still read it.
        if (safeToFreeRemotePath) VirtualFreeEx(process, remotePath, 0, MEM_RELEASE);
        CloseHandle(process);
        return code;
    }
}

int wmain(int argc, wchar_t** argv)
{
    if (argc < 3 || argc > 4) return 2;
    const DWORD pid = static_cast<DWORD>(_wcstoui64(argv[1], nullptr, 10));
    const std::wstring dllPath = argv[2];
    const std::wstring sessionPath = argc == 4 ? argv[3] : L"";
    if (!pid || dllPath.empty()) return 2;

    const std::wstring dllFileName = BaseFileName(dllPath);
    if (IsModuleLoaded(pid, dllFileName.c_str()) && (sessionPath.empty() || FileExists(sessionPath)))
    {
        wprintf(L"already_loaded");
        return 0;
    }

    bool accessDenied = false;
    std::wstring hookError;
    const int hookCode = InjectViaHook(pid, dllPath, dllFileName, sessionPath, accessDenied, hookError);
    if (hookCode == 0)
    {
        wprintf(L"hook_ok");
        return 0;
    }
    if (accessDenied)
    {
        fwprintf(stderr, L"%s", hookError.c_str());
        return 3;
    }

    std::wstring fallbackError;
    const int fallbackCode = InjectViaLoadLibrary(pid, dllPath, dllFileName, sessionPath, fallbackError);
    if (fallbackCode == 0)
    {
        wprintf(L"fallback_ok");
        return 0;
    }

    fwprintf(stderr, L"%s | fallback: %s", hookError.c_str(), fallbackError.c_str());
    return fallbackCode;
}
