#define NOMINMAX
#include <windows.h>
#include <wincrypt.h>
#include <algorithm>
#include <atomic>
#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>
#include "bridge_runtime.h"
#include "badmin_terms.generated.h"
#include "command_route.h"
#include "command_config.h"
#include "con_hook.h"



#ifdef UTOOL_X86
#define UTOOL_THISCALL __thiscall
#else
#define UTOOL_THISCALL
#endif

namespace
{
    HANDLE g_commandThread = nullptr;

    std::string g_pendingCommand;
    std::string g_pendingCommandId;
    std::string g_pendingRoute;
    std::wstring g_queue;
    std::atomic<bool> g_commandInFlight{false};

    bool PublishText(const std::wstring& path, const std::string& value)
    {
        const auto temporary = path + L".tmp";
        HANDLE file = CreateFileW(temporary.c_str(), GENERIC_WRITE, 0, nullptr,
            CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (file == INVALID_HANDLE_VALUE) return false;
        DWORD written = 0;
        const bool ok = WriteFile(file, value.data(), static_cast<DWORD>(value.size()), &written, nullptr)
            && written == value.size();
        CloseHandle(file);
        return ok && MoveFileExW(temporary.c_str(), path.c_str(), MOVEFILE_REPLACE_EXISTING);
    }
    SRWLOCK g_commandLock = SRWLOCK_INIT;
    using PeekMessageAFn = BOOL (WINAPI*)(LPMSG, HWND, UINT, UINT, UINT);
    struct BitReadView
    {
        const unsigned char* data;
        int dataBytes;
        int dataBits;
        int currentBit;
        bool overflow;
        bool assertOnOverflow;
        const char* debugName;
    };

    class IGameEvent
    {
    public:
        virtual ~IGameEvent() = default;
        virtual const char* GetName() const = 0;
        virtual bool IsReliable() const = 0;
        virtual bool IsLocal() const = 0;
        virtual bool IsEmpty(const char* keyName = nullptr) = 0;
        virtual bool GetBool(const char* keyName = nullptr, bool defaultValue = false) const = 0;
        virtual int GetInt(const char* keyName = nullptr, int defaultValue = 0) const = 0;
        virtual float GetFloat(const char* keyName = nullptr, float defaultValue = 0.0f) const = 0;
        virtual const char* GetString(const char* keyName = nullptr, const char* defaultValue = "") const = 0;
    };

    class IGameEventListener2
    {
    public:
        virtual ~IGameEventListener2() = default;
        virtual void FireGameEvent(IGameEvent* event) = 0;
    };

    class IGameEventManager2
    {
    public:
        virtual ~IGameEventManager2() = default;
        virtual int LoadEventsFromFile(const char* filename) = 0;
        virtual void Reset() = 0;
        virtual bool AddListener(IGameEventListener2* listener, const char* name, bool serverSide) = 0;
        virtual bool FindListener(IGameEventListener2* listener, const char* name) = 0;
        virtual void RemoveListener(IGameEventListener2* listener) = 0;
    };

    class INetworkStringTable
    {
    public:
        virtual ~INetworkStringTable() = default;
        virtual const char* GetTableName() const = 0;
        virtual int GetTableId() const = 0;
        virtual int GetNumStrings() const = 0;
        virtual int GetMaxStrings() const = 0;
        virtual int GetEntryBits() const = 0;
        virtual void SetTick(int tick) = 0;
        virtual bool ChangedSinceTick(int tick) const = 0;
        virtual int AddString(bool server, const char* value, int length = -1, const void* userData = nullptr) = 0;
        virtual const char* GetString(int stringNumber) = 0;
    };

    class INetworkStringTableContainer
    {
    public:
        virtual ~INetworkStringTableContainer() = default;
        virtual INetworkStringTable* CreateStringTable(const char*, int, int = 0, int = 0) = 0;
        virtual void RemoveAllTables() = 0;
        virtual INetworkStringTable* FindTable(const char* tableName) const = 0;
    };

    class NativeLoggingListener
    {
    public:
        virtual void Log(const void* context, const char* message);
    };

    struct ConsoleColorBytes { unsigned char r, g, b, a; };

    class IConsoleDisplayFunc
    {
    public:
        virtual void ColorPrint(const ConsoleColorBytes& color, const char* message) = 0;
        virtual void Print(const char* message) = 0;
        virtual void DPrint(const char* message) = 0;
    };

    class NativeConsoleDisplay final : public IConsoleDisplayFunc
    {
    public:
        void ColorPrint(const ConsoleColorBytes&, const char* message) override;
        void Print(const char* message) override;
        void DPrint(const char* message) override;
    };

    using DispatchUserMessageFn = bool (*)(void*, int, BitReadView&);
    using GmodNetMessageFn = void (*)(void*, void*, int);
    PeekMessageAFn g_originalPeekMessageA = nullptr;
    DispatchUserMessageFn g_originalDispatchUserMessage = nullptr;
    GmodNetMessageFn g_originalGmodNetMessage = nullptr;
    std::wstring g_logFile;
    std::wstring g_nativeConsoleFile;
    SRWLOCK g_nativeConsoleFileLock = SRWLOCK_INIT;
    std::atomic<HANDLE> g_consoleDisplayFile{ INVALID_HANDLE_VALUE };
    SRWLOCK g_consoleDisplayFileLock = SRWLOCK_INIT;
    std::atomic<bool> g_consoleDisplayInstallAttempted{ false };
    std::atomic<bool> g_consoleDisplayRegistered{ false };
    ULONGLONG g_lastConsoleHookAttemptMs = 0;
    using SpewOutputFn = int (__cdecl*)(int spewType, const char* pMsg);
    SpewOutputFn g_originalSpewOutputFunc = nullptr;
    std::atomic<bool> g_spewHookInstalled{ false };
    HANDLE g_instanceMutex = nullptr;
    NativeConsoleDisplay g_consoleDisplay;
    NativeLoggingListener g_nativeLoggingListener;
    bool g_nativeLoggingListenerInstalled = false;
    bool g_nativeLoggingListenerFailureLogged = false;
    bool g_nativeConsoleHookAttempted = false;
    bool g_userMessageHookInstalled = false;
    unsigned char* g_userMessageNodes = nullptr;
    int g_userMessageCount = 0;
    void* g_dispatchUserMessageWrapper = nullptr;
    IGameEventManager2* g_gameEventManager = nullptr;
    bool g_gameEventListenerInstalled = false;
    bool g_gameEventListenerFailureLogged = false;
    bool g_gmodNetHookInstalled = false;
    ULONGLONG g_lastChatHookAttemptMs = 0;
#ifdef UTOOL_X86
    constexpr UINT kBridgeWindowMessage = WM_APP + 0x3A1;
    HWND g_gameWindow = nullptr;
    WNDPROC g_originalWindowProc = nullptr;
#endif
    std::vector<std::string> g_chatMessageTemplates;

    void LogToFile(const std::wstring& line)
    {
        if (g_logFile.empty())
        {
            return;
        }
        HANDLE h = CreateFileW(g_logFile.c_str(), FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
            nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (h == INVALID_HANDLE_VALUE)
        {
            return;
        }
        std::string utf8;
        int needed = WideCharToMultiByte(CP_UTF8, 0, line.c_str(), -1, nullptr, 0, nullptr, nullptr);
        if (needed > 0)
        {
            utf8.resize(static_cast<size_t>(needed));
            WideCharToMultiByte(CP_UTF8, 0, line.c_str(), -1, utf8.data(), needed, nullptr, nullptr);
            utf8.resize(static_cast<size_t>(needed) - 1);
        }
        if (!utf8.empty())
        {
            utf8.append("\n");
            DWORD written = 0;
            WriteFile(h, utf8.data(), static_cast<DWORD>(utf8.size()), &written, nullptr);
        }
        CloseHandle(h);
    }

    std::wstring BuildLogPath()
    {
        wchar_t tempPath[MAX_PATH] = {};
        DWORD len = GetTempPathW(MAX_PATH, tempPath);
        if (len == 0 || len >= MAX_PATH)
        {
            return {};
        }
        std::wstring result(tempPath);
        wchar_t pidBuf[32];
        _snwprintf_s(pidBuf, _TRUNCATE, L"utool_bridge_%lu.log", GetCurrentProcessId());
        result.append(pidBuf);
        return result;
    }

    std::wstring NativeDataPath(const wchar_t* fileName)
    {
        wchar_t path[32768] = {};
        const DWORD length = GetEnvironmentVariableW(L"LOCALAPPDATA", path, 32768);
        if (length == 0 || length >= 32768) return {};
        const auto root = std::wstring(path, length) + L"\\UTool";
        const auto bridge = root + L"\\bridge";
        if (!CreateDirectoryW(root.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS)
            return {};
        if (!CreateDirectoryW(bridge.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS)
            return {};
        return bridge + L"\\" + fileName;
    }

    bool GetLoadedModulePath(HMODULE module, std::wstring& path)
    {
        std::vector<wchar_t> buffer(32768, L'\0');
        const DWORD length = GetModuleFileNameW(module, buffer.data(), static_cast<DWORD>(buffer.size()));
        if (length == 0 || length >= buffer.size()) return false;
        path.assign(buffer.data(), length);
        return true;
    }

    bool ComputeFileSha256(const std::wstring& path, std::string& result)
    {
        HANDLE file = CreateFileW(path.c_str(), GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL, nullptr);
        if (file == INVALID_HANDLE_VALUE) return false;

        HCRYPTPROV provider = 0;
        HCRYPTHASH hash = 0;
        bool succeeded = false;
        do
        {
            if (!CryptAcquireContextW(&provider, nullptr, nullptr, PROV_RSA_AES, CRYPT_VERIFYCONTEXT)) break;
            if (!CryptCreateHash(provider, CALG_SHA_256, 0, 0, &hash)) break;

            BYTE buffer[64 * 1024];
            bool readSucceeded = true;
            for (;;)
            {
                DWORD bytesRead = 0;
                if (!ReadFile(file, buffer, sizeof(buffer), &bytesRead, nullptr))
                {
                    readSucceeded = false;
                    break;
                }
                if (bytesRead == 0) break;
                if (!CryptHashData(hash, buffer, bytesRead, 0))
                {
                    readSucceeded = false;
                    break;
                }
            }
            if (!readSucceeded) break;

            BYTE digest[32]{};
            DWORD digestLength = sizeof(digest);
            if (!CryptGetHashParam(hash, HP_HASHVAL, digest, &digestLength, 0) || digestLength != sizeof(digest)) break;

            static constexpr char kHex[] = "0123456789abcdef";
            result.resize(digestLength * 2);
            for (DWORD i = 0; i < digestLength; ++i)
            {
                result[i * 2] = kHex[digest[i] >> 4];
                result[i * 2 + 1] = kHex[digest[i] & 0x0f];
            }
            succeeded = true;
        } while (false);

        if (hash) CryptDestroyHash(hash);
        if (provider) CryptReleaseContext(provider, 0);
        CloseHandle(file);
        if (!succeeded) result.clear();
        return succeeded;
    }

    std::wstring WidenAscii(const std::string& value)
    {
        return std::wstring(value.begin(), value.end());
    }

    void WriteConsoleDisplayText(const char* message) noexcept;

    void NativeLoggingListener::Log(const void*, const char* message)
    {
        if (!message || !*message) return;
        WriteConsoleDisplayText(message);
    }

    void WriteConsoleDisplayText(const char* message) noexcept
    {
        HANDLE file = g_consoleDisplayFile.load(std::memory_order_acquire);
        if (!message || !*message || file == INVALID_HANDLE_VALUE) return;
        const size_t length = std::strlen(message);
        AcquireSRWLockExclusive(&g_consoleDisplayFileLock);
        size_t offset = 0;
        while (offset < length)
        {
            const DWORD chunk = static_cast<DWORD>(std::min<size_t>(length - offset, 0x7fffffff));
            DWORD written = 0;
            if (!WriteFile(file, message + offset, chunk, &written, nullptr) || written == 0) break;
            offset += written;
        }
        ReleaseSRWLockExclusive(&g_consoleDisplayFileLock);
    }

    void NativeConsoleDisplay::ColorPrint(const ConsoleColorBytes&, const char* message)
    {
        WriteConsoleDisplayText(message);
    }

    void NativeConsoleDisplay::Print(const char* message)
    {
        WriteConsoleDisplayText(message);
    }

    void NativeConsoleDisplay::DPrint(const char* message)
    {
        WriteConsoleDisplayText(message);
    }

    bool PrepareConsoleDisplayCapture()
    {
        if (g_consoleDisplayFile.load(std::memory_order_acquire) != INVALID_HANDLE_VALUE)
        {
            return true;
        }
        AcquireSRWLockExclusive(&g_consoleDisplayFileLock);
        if (g_consoleDisplayFile.load(std::memory_order_acquire) != INVALID_HANDLE_VALUE)
        {
            ReleaseSRWLockExclusive(&g_consoleDisplayFileLock);
            return true;
        }
        const std::wstring path = NativeDataPath(L"console_native_v2.log");
        if (path.empty())
        {
            ReleaseSRWLockExclusive(&g_consoleDisplayFileLock);
            LogToFile(L"[console] display capture path unavailable");
            return false;
        }
        HANDLE file = CreateFileW(path.c_str(), FILE_APPEND_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL, nullptr);
        if (file == INVALID_HANDLE_VALUE)
        {
            ReleaseSRWLockExclusive(&g_consoleDisplayFileLock);
            LogToFile(L"[console] display capture file could not be opened");
            return false;
        }
        g_consoleDisplayFile.store(file, std::memory_order_release);
        ReleaseSRWLockExclusive(&g_consoleDisplayFileLock);
        LogToFile(L"[console] display capture file ready");
        return true;
    }

    int __cdecl UToolSpewOutputFunc(int spewType, const char* pMsg)
    {
        WriteConsoleDisplayText(pMsg);
        if (g_originalSpewOutputFunc && g_originalSpewOutputFunc != &UToolSpewOutputFunc)
        {
            return g_originalSpewOutputFunc(spewType, pMsg);
        }
        return 1; // SPEW_CONTINUE
    }

    bool InstallSpewOutputHook()
    {
        if (g_spewHookInstalled.load(std::memory_order_acquire)) return true;
        HMODULE tier0 = GetModuleHandleW(L"tier0.dll");
        if (!tier0) return false;
        using GetSpewOutputFn = SpewOutputFn (__cdecl*)();
        using SetSpewOutputFn = void (__cdecl*)(SpewOutputFn);
        auto getFn = reinterpret_cast<GetSpewOutputFn>(GetProcAddress(tier0, "GetSpewOutputFunc"));
        auto setFn = reinterpret_cast<SetSpewOutputFn>(GetProcAddress(tier0, "SpewOutputFunc"));
        if (!getFn || !setFn) return false;
        SpewOutputFn current = getFn();
        if (current == &UToolSpewOutputFunc)
        {
            g_spewHookInstalled.store(true, std::memory_order_release);
            return true;
        }
        if (!PrepareConsoleDisplayCapture()) return false;
        g_originalSpewOutputFunc = current;
        setFn(&UToolSpewOutputFunc);
        g_spewHookInstalled.store(true, std::memory_order_release);
        LogToFile(L"[console] output hook ready; tier0 SpewOutputFunc chain ready");
        return true;
    }

    bool InstallLoggingSystemListener()
    {
        if (g_nativeLoggingListenerInstalled) return true;
        HMODULE tier0 = GetModuleHandleW(L"tier0.dll");
        if (!tier0) return false;
        using RegisterLoggingListenerFn = void (*)(NativeLoggingListener*);
        auto registerListener = reinterpret_cast<RegisterLoggingListenerFn>(
            GetProcAddress(tier0, "LoggingSystem_RegisterLoggingListener"));
        if (!registerListener) return false;
        if (!PrepareConsoleDisplayCapture()) return false;
        registerListener(&g_nativeLoggingListener);
        g_nativeLoggingListenerInstalled = true;
        LogToFile(L"[console] output hook ready; tier0 LoggingSystem listener ready");
        return true;
    }

    bool InstallICvarDisplayCallback()
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        using InstallDisplayFn = void (UTOOL_THISCALL*)(void*, IConsoleDisplayFunc*);
        HMODULE vstdlib = GetModuleHandleW(L"vstdlib.dll");
        auto factory = vstdlib
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(vstdlib, "CreateInterface"))
            : nullptr;
        if (!factory) return false;

        std::wstring vstdlibPath;
        std::string vstdlibSha256;
        if (GetLoadedModulePath(vstdlib, vstdlibPath) && ComputeFileSha256(vstdlibPath, vstdlibSha256))
        {
            LogToFile(L"[console] vstdlib.dll sha256=" + WidenAscii(vstdlibSha256));
        }

        struct CvarSpec
        {
            const char* name;
            size_t installSlot;
            size_t removeSlot;
        };
        static constexpr CvarSpec kSpecs[] = {
            { "VEngineCvar007", 23, 24 },
            { "VEngineCvar004", 22, 23 },
        };
        for (const auto& spec : kSpecs)
        {
            int interfaceStatus = -1;
            void* cvar = factory(spec.name, &interfaceStatus);
            if (!cvar) continue;
            auto** table = *reinterpret_cast<void***>(cvar);
            auto install = table ? reinterpret_cast<InstallDisplayFn>(table[spec.installSlot]) : nullptr;
            void* remove = table ? table[spec.removeSlot] : nullptr;
            if (!install || !remove) continue;
            HMODULE installOwner = nullptr;
            HMODULE removeOwner = nullptr;
            if (!GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    reinterpret_cast<LPCSTR>(install), &installOwner) || installOwner != vstdlib ||
                !GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    reinterpret_cast<LPCSTR>(remove), &removeOwner) || removeOwner != vstdlib)
            {
                continue;
            }
            if (!PrepareConsoleDisplayCapture()) return false;
            install(cvar, &g_consoleDisplay);
            LogToFile(L"[console] output hook ready; ICvar display callback ready (" + WidenAscii(spec.name)
                + L", slot " + std::to_wstring(spec.installSlot) + L")");
            return true;
        }
        return false;
    }

    bool EnsureConsoleCaptureInstalled()
    {
        if (g_consoleDisplayRegistered.load(std::memory_order_acquire)) return true;
        const ULONGLONG now = GetTickCount64();
        if (g_lastConsoleHookAttemptMs != 0 && now - g_lastConsoleHookAttemptMs < 1000) return false;
        g_lastConsoleHookAttemptMs = now;
        bool ok = false;
#ifdef UTOOL_X86
        ok = InstallSpewOutputHook();
        if (!ok) ok = InstallLoggingSystemListener();
        if (!ok) ok = InstallICvarDisplayCallback();
#else
        ok = InstallICvarDisplayCallback();
        if (!ok) ok = InstallSpewOutputHook();
        if (!ok) ok = InstallLoggingSystemListener();
#endif
        if (ok)
        {
            g_consoleDisplayRegistered.store(true, std::memory_order_release);
        }
        else if (!g_consoleDisplayInstallAttempted.exchange(true, std::memory_order_acq_rel))
        {
            LogToFile(L"[console] console capture hooks not ready yet; will retry");
        }
        return ok;
    }

    bool InstallNativeConsoleDisplayCallback()
    {
        return EnsureConsoleCaptureInstalled();
    }

    bool IsEngineInGame()
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        using IsInGameFn = bool (UTOOL_THISCALL*)(void*);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        void* engine = createInterface ? createInterface("VEngineClient015", nullptr) : nullptr;
        auto table = engine ? *reinterpret_cast<void***>(engine) : nullptr;
        return table && reinterpret_cast<IsInGameFn>(table[26])(engine);
    }

    bool InstallNativeConsoleListener()
    {
        if (g_nativeLoggingListenerInstalled) return true;
        HMODULE tier0 = GetModuleHandleW(L"tier0.dll");
        using RegisterLoggingListenerFn = void (*)(NativeLoggingListener*);
        auto registerListener = tier0 ? reinterpret_cast<RegisterLoggingListenerFn>(
            GetProcAddress(tier0, "LoggingSystem_RegisterLoggingListener")) : nullptr;
        if (!registerListener) return false;

        g_nativeConsoleFile = NativeDataPath(L"console_native_v1.log");
        if (g_nativeConsoleFile.empty()) return false;
        HANDLE file = CreateFileW(g_nativeConsoleFile.c_str(), FILE_APPEND_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL, nullptr);
        if (file == INVALID_HANDLE_VALUE) return false;
        CloseHandle(file);

        registerListener(&g_nativeLoggingListener);
        g_nativeLoggingListenerInstalled = true;
        LogToFile(L"[console] native logging listener ready");
        return true;
    }

    bool InstallNativeConsoleHookCandidate()
    {
        const std::wstring path = NativeDataPath(L"console_native_tier0.log");
        bool outputPrepared = false;
        if (!path.empty())
        {
            HANDLE file = CreateFileW(path.c_str(), GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
            if (file != INVALID_HANDLE_VALUE)
            {
                outputPrepared = CloseHandle(file) != FALSE;
            }
        }

        HMODULE tier0 = GetModuleHandleW(L"tier0.dll");
        std::wstring tier0Path;
        std::string tier0Sha256;
        const bool pathResolved = tier0 && GetLoadedModulePath(tier0, tier0Path);
        const bool hashResolved = pathResolved && ComputeFileSha256(tier0Path, tier0Sha256);

        bool installed = false;
        if (outputPrepared)
        {
            console_hook::SetOutputFile(path.c_str());
            console_hook::SetSessionMetadata(hashResolved ? tier0Sha256.c_str() : nullptr);
            console_hook::Install();
            installed = console_hook::IsInstalled();
        }

        const int hookedCount = console_hook::GetHookedCount();
        const char* hookedNamesValue = console_hook::GetHookedNames();
        const std::string hookedNames = hookedNamesValue ? hookedNamesValue : "";
        constexpr int kCandidateHookTargetCount = 10; // Keep aligned with con_hook.cpp's current target list.
        const char* result = !installed || hookedCount == 0 ? "failed"
            : hookedCount < kCandidateHookTargetCount ? "partial" : "installed";

        LogToFile(installed ? L"[console] tier0 supplement ready" : L"[console] tier0 supplement failed");
        std::wstring diagnostic = L"[console] candidate capture unverified; tier0_path=";
        diagnostic += pathResolved ? tier0Path : L"<unavailable>";
        diagnostic += L"; sha256=";
        diagnostic += hashResolved ? WidenAscii(tier0Sha256) : L"unknown";
        diagnostic += L"; result=";
        diagnostic += WidenAscii(result);
        diagnostic += L"; hooked=";
        diagnostic += std::to_wstring(hookedCount);
        diagnostic += L"; functions=";
        diagnostic += hookedNames.empty() ? L"<none>" : WidenAscii(hookedNames);
        diagnostic += L"; primary=ICvar display callback; fallback=-condebug";
        LogToFile(diagnostic);
        return installed;
    }

    std::string JsonEscape(const char* value)
    {
        std::string result;
        for (const unsigned char ch : std::string(value ? value : ""))
        {
            switch (ch)
            {
            case '\\': result += "\\\\"; break;
            case '"': result += "\\\""; break;
            case '\n': result += "\\n"; break;
            case '\r': result += "\\r"; break;
            case '\t': result += "\\t"; break;
            default:
                if (ch >= 0x20) result.push_back(static_cast<char>(ch));
                break;
            }
        }
        return result;
    }

    unsigned int ReadBits(BitReadView& reader, int count)
    {
        if (!reader.data || count < 0 || count > 32 || reader.currentBit + count > reader.dataBits)
        {
            reader.overflow = true;
            return 0;
        }
        unsigned int value = 0;
        for (int bit = 0; bit < count; ++bit)
        {
            const int sourceBit = reader.currentBit++;
            value |= ((reader.data[sourceBit >> 3] >> (sourceBit & 7)) & 1u) << bit;
        }
        return value;
    }

    bool ReadString(BitReadView& reader, std::string& value, size_t maxLength = 2048)
    {
        value.clear();
        while (!reader.overflow && value.size() < maxLength)
        {
            const char ch = static_cast<char>(ReadBits(reader, 8));
            if (reader.overflow) return false;
            if (ch == '\0') return true;
            value.push_back(ch);
        }
        return false;
    }

    bool HasOnlyPadding(const BitReadView& reader)
    {
        BitReadView copy = reader;
        while (copy.currentBit < copy.dataBits)
        {
            if (ReadBits(copy, 1) != 0) return false;
        }
        return true;
    }

    bool ContainsTeamToken(const std::string& token)
    {
        std::string lower = token;
        for (char& ch : lower) ch = static_cast<char>(tolower(static_cast<unsigned char>(ch)));
        return lower.find("team") != std::string::npos;
    }

    void AppendUserMessageChat(const char* source, int messageType, int userId, const std::string& name,
                               const std::string& text, bool teamOnly, bool system, const std::string& format,
                               const std::string& p1 = {}, const std::string& p2 = {},
                               const std::string& p3 = {}, const std::string& p4 = {},
                               const std::string& steamId = {})
    {
        if (text.empty()) return;
        const std::wstring path = NativeDataPath(L"chat_native_v5.jsonl");
        HANDLE file = CreateFileW(path.c_str(), FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
            nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (file == INVALID_HANDLE_VALUE) return;
        std::string line = "{\"source\":\"" + std::string(source) + "\",\"messageType\":"
            + std::to_string(messageType) + ",\"userid\":" + std::to_string(userId)
            + ",\"name\":\"" + JsonEscape(name.c_str()) + "\",\"text\":\"" + JsonEscape(text.c_str())
            + "\",\"teamOnly\":" + (teamOnly ? "true" : "false")
            + ",\"system\":" + (system ? "true" : "false")
            + ",\"format\":\"" + JsonEscape(format.c_str()) + "\",\"steamId\":\""
            + JsonEscape(steamId.c_str()) + "\",\"params\":[\""
            + JsonEscape(p1.c_str()) + "\",\"" + JsonEscape(p2.c_str()) + "\",\""
            + JsonEscape(p3.c_str()) + "\",\"" + JsonEscape(p4.c_str()) + "\"]}\n";
        DWORD written = 0;
        WriteFile(file, line.data(), static_cast<DWORD>(line.size()), &written, nullptr);
        CloseHandle(file);
    }

    std::string PlayerNameForUserId(int userId)
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        using GetPlayerInfoFn = bool (UTOOL_THISCALL*)(void*, int, void*);
        using GetPlayerForUserIdFn = int (UTOOL_THISCALL*)(void*, int);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        void* engine = createInterface ? createInterface("VEngineClient015", nullptr) : nullptr;
        auto table = engine ? *reinterpret_cast<void***>(engine) : nullptr;
        if (!table || userId <= 0) return {};

        const int playerIndex = reinterpret_cast<GetPlayerForUserIdFn>(table[9])(engine, userId);
        if (playerIndex <= 0) return {};
        alignas(8) unsigned char playerInfo[512] = {};
        if (!reinterpret_cast<GetPlayerInfoFn>(table[8])(engine, playerIndex, playerInfo)) return {};
        return reinterpret_cast<const char*>(playerInfo);
    }

    std::string PlayerNameForIndex(int playerIndex)
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        using GetPlayerInfoFn = bool (UTOOL_THISCALL*)(void*, int, void*);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        void* engine = createInterface ? createInterface("VEngineClient015", nullptr) : nullptr;
        auto table = engine ? *reinterpret_cast<void***>(engine) : nullptr;
        if (!table || playerIndex <= 0) return {};
        alignas(8) unsigned char playerInfo[512] = {};
        if (!reinterpret_cast<GetPlayerInfoFn>(table[8])(engine, playerIndex, playerInfo)) return {};
        return reinterpret_cast<const char*>(playerInfo);
    }

    std::string PlayerSteamIdForIndex(int playerIndex)
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        using GetPlayerInfoFn = bool (UTOOL_THISCALL*)(void*, int, void*);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        void* engine = createInterface ? createInterface("VEngineClient015", nullptr) : nullptr;
        auto table = engine ? *reinterpret_cast<void***>(engine) : nullptr;
        if (!table || playerIndex <= 0) return {};
        alignas(8) unsigned char playerInfo[512] = {};
        if (!reinterpret_cast<GetPlayerInfoFn>(table[8])(engine, playerIndex, playerInfo)) return {};

        // Source player_info_t: name[128], userID, guid[33].
        const char* guid = reinterpret_cast<const char*>(playerInfo + 132);
        const size_t length = strnlen(guid, 33);
        return length > 0 && length < 33 ? std::string(guid, length) : std::string{};
    }

    int PlayerIndexBits()
    {
        return 7; // MAX_PLAYER_BITS in the current x64 GMod network protocol.
    }

    int LocalPlayerIndex()
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        using GetLocalPlayerFn = int (UTOOL_THISCALL*)(void*);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        void* engine = createInterface ? createInterface("VEngineClient015", nullptr) : nullptr;
        auto table = engine ? *reinterpret_cast<void***>(engine) : nullptr;
        return table ? reinterpret_cast<GetLocalPlayerFn>(table[12])(engine) : 0;
    }

    class NativeGameEventListener final : public IGameEventListener2
    {
    public:
        void FireGameEvent(IGameEvent* event) override
        {
            if (!event || std::strcmp(event->GetName(), "player_say") != 0) return;
            const int userId = event->GetInt("userid");
            const char* text = event->GetString("text");
            AppendUserMessageChat("player_say", -1, userId, PlayerNameForUserId(userId),
                text ? text : "", event->GetBool("teamonly"), userId <= 0, "player_say");
        }
    };

    NativeGameEventListener g_gameEventListener;

    void EnsureGameEventListener()
    {
        if (g_gameEventListenerInstalled) return;
        using CreateInterfaceFn = void* (*)(const char*, int*);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        g_gameEventManager = createInterface
            ? static_cast<IGameEventManager2*>(createInterface("GAMEEVENTSMANAGER002", nullptr))
            : nullptr;
        if (!g_gameEventManager)
        {
            if (!g_gameEventListenerFailureLogged)
            {
                LogToFile(L"[bridge] GAMEEVENTSMANAGER002 unavailable");
                g_gameEventListenerFailureLogged = true;
            }
            return;
        }
        if (!g_gameEventManager->AddListener(&g_gameEventListener, "player_say", false))
        {
            if (!g_gameEventListenerFailureLogged)
            {
                LogToFile(L"[bridge] player_say listener registration failed");
                g_gameEventListenerFailureLogged = true;
            }
            return;
        }
        g_gameEventListenerInstalled = true;
        g_gameEventListenerFailureLogged = false;
        LogToFile(L"[bridge] player_say listener ready");
    }

    bool TryCaptureSayText2(int messageType, const BitReadView& original)
    {
        BitReadView reader = original;
        const int playerIndex = static_cast<int>(ReadBits(reader, 8));
        const int wantsChat = static_cast<int>(ReadBits(reader, 8));
        if (reader.overflow || playerIndex < 0 || playerIndex > 128 || (wantsChat != 0 && wantsChat != 1)) return false;
        std::string format, name, text, param3, param4;
        if (!ReadString(reader, format) || !ReadString(reader, name) || !ReadString(reader, text)
            || !ReadString(reader, param3) || !ReadString(reader, param4) || !HasOnlyPadding(reader)) return false;
        if (format.empty() || format[0] != '#' || text.empty()) return false;
        AppendUserMessageChat("SayText2", messageType, 0, name, text,
            ContainsTeamToken(format), wantsChat == 0 || playerIndex == 0, format, param3, param4);
        return true;
    }

    bool TryCaptureTextMsg(int messageType, const BitReadView& original)
    {
        BitReadView reader = original;
        const int destination = static_cast<int>(ReadBits(reader, 8));
        if (reader.overflow || destination != 3) return false; // HUD_PRINTTALK
        std::string message, p1, p2, p3, p4;
        if (!ReadString(reader, message) || !ReadString(reader, p1) || !ReadString(reader, p2)
            || !ReadString(reader, p3) || !ReadString(reader, p4) || !HasOnlyPadding(reader)) return false;
        if (message.empty()) return false;
        AppendUserMessageChat("TextMsg", messageType, 0, {}, message, false, true, message, p1, p2, p3, p4);
        return true;
    }

    bool TryCaptureSayText(int messageType, const BitReadView& original)
    {
        BitReadView reader = original;
        const int playerIndex = static_cast<int>(ReadBits(reader, 8));
        if (reader.overflow || playerIndex < 0 || playerIndex > 128) return false;
        std::string text;
        if (!ReadString(reader, text) || reader.dataBits - reader.currentBit < 8) return false;
        const int wantsChat = static_cast<int>(ReadBits(reader, 8));
        if ((wantsChat != 0 && wantsChat != 1) || !HasOnlyPadding(reader) || text.empty()) return false;
        AppendUserMessageChat("SayText", messageType, 0, {}, text, ContainsTeamToken(text),
            wantsChat == 0 || playerIndex == 0, {});
        return true;
    }

    bool DispatchUserMessageHook(void* self, int messageType, BitReadView& message)
    {
        const char* messageName = messageType >= 0 && messageType < g_userMessageCount
            ? *reinterpret_cast<const char**>(g_userMessageNodes + messageType * 32 + 0x10)
            : nullptr;
        if (messageName)
        {
            if (std::strcmp(messageName, "SayText2") == 0) TryCaptureSayText2(messageType, message);
            else if (std::strcmp(messageName, "TextMsg") == 0) TryCaptureTextMsg(messageType, message);
            else if (std::strcmp(messageName, "SayText") == 0) TryCaptureSayText(messageType, message);
        }
        return g_originalDispatchUserMessage
            ? g_originalDispatchUserMessage(self, messageType, message)
            : false;
    }

    class CachedNetReader
    {
    public:
        CachedNetReader(const void* source, int bitCount) : remainingBits_(bitCount)
        {
            if (!source || bitCount <= 0) return;
            const auto bytes = static_cast<const unsigned char*>(source);
            std::memcpy(&cache_, bytes + 0x18, sizeof(cache_));
            std::memcpy(&availableBits_, bytes + 0x1c, sizeof(availableBits_));
            std::memcpy(&cursor_, bytes + 0x20, sizeof(cursor_));
            std::memcpy(&end_, bytes + 0x28, sizeof(end_));
            valid_ = availableBits_ >= 0 && availableBits_ <= 32 && cursor_ && end_
                && reinterpret_cast<uintptr_t>(cursor_) <= reinterpret_cast<uintptr_t>(end_);
        }

        unsigned int ReadBits(int count)
        {
            if (!valid_ || count < 0 || count > 32 || count > remainingBits_)
            {
                valid_ = false;
                return 0;
            }
            unsigned int value = 0;
            int shift = 0;
            remainingBits_ -= count;
            while (count > 0)
            {
                if (availableBits_ == 0 && !Refill()) return 0;
                const int take = std::min(count, availableBits_);
                const unsigned int mask = take == 32 ? 0xffffffffu : ((1u << take) - 1u);
                value |= (cache_ & mask) << shift;
                cache_ = take == 32 ? 0 : cache_ >> take;
                availableBits_ -= take;
                count -= take;
                shift += take;
            }
            return value;
        }

        bool ReadString(std::string& value, size_t maxLength = 2048)
        {
            value.clear();
            while (valid_ && value.size() < maxLength)
            {
                const char ch = static_cast<char>(ReadBits(8));
                if (!valid_) return false;
                if (ch == '\0') return true;
                value.push_back(ch);
            }
            return false;
        }

        bool Valid() const { return valid_; }

    private:
        bool Refill()
        {
            if (!cursor_ || !end_ || reinterpret_cast<uintptr_t>(cursor_) >= reinterpret_cast<uintptr_t>(end_))
            {
                valid_ = false;
                return false;
            }
            std::memcpy(&cache_, cursor_, sizeof(cache_));
            ++cursor_;
            availableBits_ = 32;
            return true;
        }

        unsigned int cache_ = 0;
        int availableBits_ = 0;
        const unsigned int* cursor_ = nullptr;
        const unsigned int* end_ = nullptr;
        int remainingBits_ = 0;
        bool valid_ = false;
    };

    std::string NetworkStringForId(unsigned int id)
    {
        using CreateInterfaceFn = void* (*)(const char*, int*);
        HMODULE engineModule = GetModuleHandleW(L"engine.dll");
        auto createInterface = engineModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
            : nullptr;
        auto container = createInterface
            ? static_cast<INetworkStringTableContainer*>(createInterface("VEngineClientStringTable001", nullptr))
            : nullptr;
        auto table = container ? container->FindTable("networkstring") : nullptr;
        if (!table || id >= static_cast<unsigned int>(table->GetNumStrings())) return {};
        const char* value = table->GetString(static_cast<int>(id));
        return value ? value : "";
    }

    bool IsStringChatChannel(const std::string& channel)
    {
        static const char* channels[] = {
            "chat_Local", "chat_LocalOOC", "chat_looc", "chat_Phone", "chat_Whisper", "chat_Yell", "chat_Me",
            "chat_Ad", "chat_Radio", "chat_Broadcast", "chat_Group", "chat_OOC", "chat_PM",
            "chat_Org", "chat_911", "chat_Cards", "chat_Coin", "chat_Try", "chat_Do",
            "chat_NRP", "chat_PMe"
        };
        for (const char* value : channels) if (channel == value) return true;
        return false;
    }

    bool IsTeamChatChannel(const std::string& channel)
    {
        return channel == "chat_Group" || channel == "chat_Org" || channel == "chat_Radio";
    }

    bool ReadColoredParts(CachedNetReader& reader, std::string& text)
    {
        const unsigned int partCount = reader.ReadBits(8);
        if (!reader.Valid() || partCount > 128) return false;
        text.clear();
        for (unsigned int index = 0; index < partCount; ++index)
        {
            reader.ReadBits(8); // red
            reader.ReadBits(8); // green
            reader.ReadBits(8); // blue
            reader.ReadBits(8); // alpha
            std::string part;
            if (!reader.ReadString(part)) return false;
            text += part;
        }
        return reader.Valid();
    }

    void CaptureSystemChat(CachedNetReader& reader)
    {
        const bool inlineMessage = reader.ReadBits(1) != 0;
        std::string text;
        if (inlineMessage)
        {
            if (!ReadColoredParts(reader, text)) return;
        }
        else
        {
            const unsigned int templateId = reader.ReadBits(8);
            if (!reader.Valid() || templateId >= g_chatMessageTemplates.size()) return;
            text = g_chatMessageTemplates[templateId];
        }
        AppendUserMessageChat("gmod_net", -1, 0, {}, text, false, true, "ChatMessage");
    }

    void CaptureSystemChatTemplates(CachedNetReader& reader)
    {
        const unsigned int messageCount = reader.ReadBits(8);
        if (!reader.Valid() || messageCount > 255) return;
        std::vector<std::string> templates(messageCount + 1);
        for (unsigned int messageId = 1; messageId <= messageCount; ++messageId)
        {
            if (!ReadColoredParts(reader, templates[messageId])) return;
        }
        g_chatMessageTemplates.swap(templates);
    }

    bool ReadBadminArgument(CachedNetReader& reader, std::string& value)
    {
        const unsigned int type = reader.ReadBits(2);
        if (!reader.Valid()) return false;
        if (type == 0)
        {
            const int playerIndex = static_cast<int>(reader.ReadBits(PlayerIndexBits()));
            value = PlayerNameForIndex(playerIndex);
            if (value.empty()) value = "Unknown";
            return reader.Valid();
        }
        if (type == 1)
        {
            const unsigned int entityIndex = reader.ReadBits(13); // MAX_EDICT_BITS
            value = entityIndex == 0 ? "(Console)" : "Entity " + std::to_string(entityIndex);
            return reader.Valid();
        }
        if (type == 2)
        {
            value = std::to_string(reader.ReadBits(32));
            return reader.Valid();
        }
        return reader.ReadString(value);
    }

    void CaptureBadminString(CachedNetReader& reader)
    {
        reader.ReadBits(1); // notification severity
        std::string message;
        if (!reader.ReadString(message)) return;
        std::string rendered;
        size_t start = 0;
        while (true)
        {
            const size_t marker = message.find('#', start);
            if (marker == std::string::npos)
            {
                rendered.append(message, start, std::string::npos);
                break;
            }
            rendered.append(message, start, marker - start);
            std::string argument;
            if (!ReadBadminArgument(reader, argument)) return;
            rendered += argument;
            start = marker + 1;
        }
        AppendUserMessageChat("gmod_net", -1, 0, {}, rendered, false, true, "ba.NotifyString");
    }

    void CaptureBadminTerm(CachedNetReader& reader)
    {
        reader.ReadBits(1); // notification severity
        const unsigned int termId = reader.ReadBits(10);
        if (!reader.Valid()) return;
        constexpr size_t termCount = sizeof(kBadminTerms) / sizeof(kBadminTerms[0]);
        if (termId >= termCount || !kBadminTerms[termId].text)
        {
            AppendUserMessageChat("gmod_net", -1, 0, {}, "BAdmin notification #" + std::to_string(termId),
                false, true, "ba.NotifyTerm");
            return;
        }
        const auto& definition = kBadminTerms[termId];
        std::string rendered(definition.text);
        for (unsigned int index = 0; index < definition.argumentCount; ++index)
        {
            std::string argument;
            if (!ReadBadminArgument(reader, argument)) return;
            const size_t marker = rendered.find('#');
            if (marker == std::string::npos) return;
            rendered.replace(marker, 1, argument);
        }
        AppendUserMessageChat("gmod_net", -1, 0, {}, rendered, false, true, "ba.NotifyTerm");
    }

    void CaptureBadminAdminChat(CachedNetReader& reader)
    {
        const int playerIndex = static_cast<int>(reader.ReadBits(13)); // net.ReadEntity
        std::string steamId;
        std::string text;
        if (!reader.ReadString(steamId) || !reader.ReadString(text)) return;
        AppendUserMessageChat("gmod_net", -1, 0, PlayerNameForIndex(playerIndex), text,
            false, false, "ba.AdminChat", steamId);
    }

    void TryCaptureGmodNetMessage(void* message, int bitCount)
    {
        CachedNetReader reader(message, bitCount);
        if (reader.ReadBits(8) != 0 || !reader.Valid()) return; // GMod net.Incoming payload
        const unsigned int networkStringId = reader.ReadBits(16);
        if (!reader.Valid()) return;
        const std::string channel = NetworkStringForId(networkStringId);
        if (channel == "nw_ChatMessages")
        {
            CaptureSystemChatTemplates(reader);
            return;
        }
        if (channel == "ChatMessage")
        {
            CaptureSystemChat(reader);
            return;
        }
        if (channel == "ba.NotifyString")
        {
            CaptureBadminString(reader);
            return;
        }
        if (channel == "ba.NotifyTerm")
        {
            CaptureBadminTerm(reader);
            return;
        }
        if (channel == "ba.AdminChat")
        {
            CaptureBadminAdminChat(reader);
            return;
        }
        if (!IsStringChatChannel(channel)) return;

        const int playerBits = PlayerIndexBits();
        if (playerBits <= 0) return;
        if (channel == "chat_Radio") reader.ReadBits(8);
        const int playerIndex = static_cast<int>(reader.ReadBits(playerBits));
        std::string targetName;
        if (channel == "chat_PM" || channel == "chat_PMe")
        {
            const int targetIndex = static_cast<int>(reader.ReadBits(playerBits));
            targetName = PlayerNameForIndex(targetIndex);
        }
        std::string text;
        if (!reader.ReadString(text) || text.empty()) return;
        const std::string playerName = PlayerNameForIndex(playerIndex);
        std::string format = channel;
        if (channel == "chat_PM" || channel == "chat_PMe")
        {
            format = playerIndex == LocalPlayerIndex() ? "chat_PM_outgoing" : "chat_PM_incoming";
        }
        AppendUserMessageChat("gmod_net", -1, 0, playerName, text,
            IsTeamChatChannel(channel), false, format, targetName, {}, {}, {},
            PlayerSteamIdForIndex(playerIndex));
        LogToFile(L"[bridge] captured " + std::wstring(channel.begin(), channel.end()));
    }

#ifndef UTOOL_X86
    void GmodNetMessageHook(void* self, void* message, int bitCount)
    {
        TryCaptureGmodNetMessage(message, bitCount);
        if (g_originalGmodNetMessage) g_originalGmodNetMessage(self, message, bitCount);
    }

    bool IsReadable(const void* address, size_t size)
    {
        if (!address || size == 0) return false;
        MEMORY_BASIC_INFORMATION info{};
        if (!VirtualQuery(address, &info, sizeof(info)) || info.State != MEM_COMMIT
            || (info.Protect & (PAGE_NOACCESS | PAGE_GUARD))) return false;
        const auto begin = reinterpret_cast<uintptr_t>(address);
        const auto end = begin + size;
        const auto regionEnd = reinterpret_cast<uintptr_t>(info.BaseAddress) + info.RegionSize;
        return end >= begin && end <= regionEnd;
    }

    unsigned char* FindGmodNetMessageHandler(unsigned char* clientBase)
    {
        static const unsigned char signature[] = {
            0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10,
            0x48, 0x89, 0x74, 0x24, 0x18, 0x48, 0x89, 0x7c, 0x24, 0x20,
            0x41, 0x56, 0x48, 0x81, 0xec, 0xa0, 0x00, 0x00, 0x00, 0x8b, 0x4a, 0x1c
        };
        auto dos = reinterpret_cast<IMAGE_DOS_HEADER*>(clientBase);
        auto nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(clientBase + dos->e_lfanew);
        auto section = IMAGE_FIRST_SECTION(nt);
        for (unsigned int index = 0; index < nt->FileHeader.NumberOfSections; ++index, ++section)
        {
            if (!(section->Characteristics & IMAGE_SCN_MEM_EXECUTE)) continue;
            auto begin = clientBase + section->VirtualAddress;
            const size_t size = section->Misc.VirtualSize;
            for (size_t offset = 0; offset + sizeof(signature) <= size; ++offset)
            {
                if (std::memcmp(begin + offset, signature, sizeof(signature)) == 0) return begin + offset;
            }
        }
        return nullptr;
    }

    void WriteAbsoluteJump(unsigned char* destination, const void* target)
    {
        destination[0] = 0x48;
        destination[1] = 0xb8;
        *reinterpret_cast<const void**>(destination + 2) = target;
        destination[10] = 0xff;
        destination[11] = 0xe0;
    }

    void EnsureGmodNetMessageHook()
    {
        if (g_gmodNetHookInstalled) return;
        auto clientBase = reinterpret_cast<unsigned char*>(GetModuleHandleW(L"client.dll"));
        auto target = clientBase ? FindGmodNetMessageHandler(clientBase) : nullptr;
        if (!target) return;

        constexpr size_t stolenBytes = 15;
        auto trampoline = static_cast<unsigned char*>(VirtualAlloc(nullptr, stolenBytes + 12,
            MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE));
        if (!trampoline) return;
        std::memcpy(trampoline, target, stolenBytes);
        WriteAbsoluteJump(trampoline + stolenBytes, target + stolenBytes);
        g_originalGmodNetMessage = reinterpret_cast<GmodNetMessageFn>(trampoline);

        DWORD oldProtect = 0;
        if (!VirtualProtect(target, stolenBytes, PAGE_EXECUTE_READWRITE, &oldProtect))
        {
            VirtualFree(trampoline, 0, MEM_RELEASE);
            g_originalGmodNetMessage = nullptr;
            return;
        }
        WriteAbsoluteJump(target, reinterpret_cast<const void*>(&GmodNetMessageHook));
        std::memset(target + 12, 0x90, stolenBytes - 12);
        FlushInstructionCache(GetCurrentProcess(), target, stolenBytes);
        VirtualProtect(target, stolenBytes, oldProtect, &oldProtect);
        g_gmodNetHookInstalled = true;
        LogToFile(L"[bridge] GMod net hook ready");
    }

    bool TryUseUserMessageRegistry(unsigned char* globalAddress)
    {
        if (!IsReadable(globalAddress, sizeof(void*))) return false;
        auto registry = *reinterpret_cast<unsigned char**>(globalAddress);
        if (!IsReadable(registry, 0x20)) return false;
        auto nodes = *reinterpret_cast<unsigned char**>(registry + 8);
        const int count = *reinterpret_cast<int*>(registry + 0x1c);
        if (count <= 0 || count > 256 || !IsReadable(nodes, static_cast<size_t>(count) * 32)) return false;
        bool hasSayText = false;
        bool hasTextMsg = false;
        for (int index = 0; index < count; ++index)
        {
            const char* name = *reinterpret_cast<const char**>(nodes + index * 32 + 0x10);
            if (!IsReadable(name, 16)) continue;
            hasSayText |= std::strcmp(name, "SayText") == 0;
            hasTextMsg |= std::strcmp(name, "TextMsg") == 0;
        }
        if (!hasSayText || !hasTextMsg) return false;
        g_userMessageNodes = nodes;
        g_userMessageCount = count;
        return true;
    }

    bool FindUserMessageRegistry(unsigned char* clientBase)
    {
        auto dos = reinterpret_cast<IMAGE_DOS_HEADER*>(clientBase);
        auto nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(clientBase + dos->e_lfanew);
        const size_t imageSize = nt->OptionalHeader.SizeOfImage;
        for (size_t offset = 0; offset + 12 < imageSize; ++offset)
        {
            auto code = clientBase + offset;
            if (code[0] != 0x48 || code[1] != 0x8b || code[2] != 0x0d || code[7] != 0xe9) continue;
            const auto displacement = *reinterpret_cast<int*>(code + 3);
            if (TryUseUserMessageRegistry(code + 7 + displacement))
            {
                g_dispatchUserMessageWrapper = code;
                return true;
            }
        }
        return false;
    }

    void EnsureUserMessageHook()
    {
        if (g_userMessageHookInstalled) return;
        using CreateInterfaceFn = void* (*)(const char*, int*);
        HMODULE clientModule = GetModuleHandleW(L"client.dll");
        auto createInterface = clientModule
            ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(clientModule, "CreateInterface"))
            : nullptr;
        void* client = createInterface ? createInterface("VClient017", nullptr) : nullptr;
        auto table = client ? *reinterpret_cast<void***>(client) : nullptr;
        auto clientBase = reinterpret_cast<unsigned char*>(clientModule);
        if (!table || !FindUserMessageRegistry(clientBase)) return;
        int dispatchIndex = -1;
        for (int index = 0; index < 96; ++index)
        {
            if (table[index] == g_dispatchUserMessageWrapper)
            {
                dispatchIndex = index;
                break;
            }
        }
        if (dispatchIndex < 0) return;
        DWORD oldProtect = 0;
        if (!VirtualProtect(&table[dispatchIndex], sizeof(void*), PAGE_READWRITE, &oldProtect)) return;
        g_originalDispatchUserMessage = reinterpret_cast<DispatchUserMessageFn>(table[dispatchIndex]);
        table[dispatchIndex] = reinterpret_cast<void*>(&DispatchUserMessageHook);
        VirtualProtect(&table[dispatchIndex], sizeof(void*), oldProtect, &oldProtect);
        g_userMessageHookInstalled = true;
        LogToFile(L"[bridge] usermessage hook ready, index=" + std::to_wstring(dispatchIndex)
            + L", registered=" + std::to_wstring(g_userMessageCount));
    }
#endif

    void EnsureChatHooks()
    {
        const ULONGLONG now = GetTickCount64();
        if (now - g_lastChatHookAttemptMs < 1000) return;
        g_lastChatHookAttemptMs = now;
#ifdef UTOOL_X86
        EnsureGameEventListener();
#else
        if (g_userMessageHookInstalled && g_gmodNetHookInstalled) return;
        EnsureUserMessageHook();
        EnsureGmodNetMessageHook();
#endif
    }

    void ExecutePendingCommand()
    {
        std::string command;
        std::string commandId;
        std::string configuredRoute;
        AcquireSRWLockExclusive(&g_commandLock);
        command.swap(g_pendingCommand);
        commandId.swap(g_pendingCommandId);
        configuredRoute.swap(g_pendingRoute);
        ReleaseSRWLockExclusive(&g_commandLock);
        if (!command.empty())
        {
            while (!command.empty() && (command.back() == '\n' || command.back() == '\r')) command.pop_back();
            LogToFile(L"[bridge] executing pending command on message thread");
            using CreateInterfaceFn = void* (*)(const char*, int*);
            using ExecuteClientCmdFn = void (UTOOL_THISCALL*)(void*, const char*);
            using ServerCmdFn = void (UTOOL_THISCALL*)(void*, const char*, bool);
            HMODULE engineModule = GetModuleHandleW(L"engine.dll");
            auto createInterface = engineModule
                ? reinterpret_cast<CreateInterfaceFn>(GetProcAddress(engineModule, "CreateInterface"))
                : nullptr;
            void* engine = createInterface ? createInterface("VEngineClient015", nullptr) : nullptr;
            if (!engine && createInterface)
            {
                engine = createInterface("VEngineClient013", nullptr);
            }
            auto table = engine ? *reinterpret_cast<void***>(engine) : nullptr;
            auto execute = table ? reinterpret_cast<ExecuteClientCmdFn>(table[106]) : nullptr;
            auto serverExecute = table ? reinterpret_cast<ServerCmdFn>(table[6]) : nullptr;
            ServerCommandRoute route = BuildServerCommandRoute(command);
            if (configuredRoute == "client") route = {};
            if (configuredRoute == "server") route = { true, false, command };
            const std::wstring dispatchId(commandId.begin(), commandId.end());
            const char* outcome = "engine_unavailable";
            if (route.IsServerCommand && serverExecute)
            {
                serverExecute(engine, route.WireCommand.c_str(), true);
                outcome = "dispatched";
                LogToFile(L"[bridge] ServerCmd returned id=" + dispatchId);
            }
            else if (!route.IsServerCommand && execute)
            {
                execute(engine, command.c_str());
                outcome = "dispatched";
                LogToFile(L"[bridge] ClientCmd_Unrestricted returned id=" + dispatchId);
            }
            else
            {
                LogToFile(L"[bridge] ERROR: engine command interface is not ready");
            }
            PublishText(g_queue + dispatchId + L".ack", outcome);
            g_commandInFlight.store(false, std::memory_order_release);
        }
    }

    bool DispatchOnMainThread(const std::string& command, const std::string& commandId, const std::string& route)
    {
        AcquireSRWLockExclusive(&g_commandLock);
        g_pendingCommand = command;
        g_pendingCommandId = commandId;
        g_pendingRoute = route;
        if (g_pendingCommand.back() != '\n') g_pendingCommand.push_back('\n');
        ReleaseSRWLockExclusive(&g_commandLock);
#ifdef UTOOL_X86
        if (g_gameWindow) PostMessageW(g_gameWindow, kBridgeWindowMessage, 0, 0);
#endif
        return true;
    }

#ifdef UTOOL_X86
    LRESULT CALLBACK BridgeWindowProc(HWND window, UINT message, WPARAM wParam, LPARAM lParam)
    {
        InstallNativeConsoleDisplayCallback();
        EnsureChatHooks();
        if (message == kBridgeWindowMessage)
        {
            ExecutePendingCommand();
            return 0;
        }
        return g_originalWindowProc
            ? CallWindowProcW(g_originalWindowProc, window, message, wParam, lParam)
            : DefWindowProcW(window, message, wParam, lParam);
    }

    struct X86WindowSearch
    {
        DWORD pid = 0;
        HWND valveHwnd = nullptr;
        HWND visibleHwnd = nullptr;
        HWND fallbackHwnd = nullptr;
    };

    BOOL CALLBACK FindGameWindow(HWND window, LPARAM result)
    {
        auto* search = reinterpret_cast<X86WindowSearch*>(result);
        DWORD pid = 0;
        GetWindowThreadProcessId(window, &pid);
        if (pid != search->pid) return TRUE;
        if (IsWindowVisible(window))
        {
            wchar_t cls[64]{};
            if (GetClassNameW(window, cls, static_cast<int>(std::size(cls))) > 0
                && _wcsicmp(cls, L"Valve001") == 0)
            {
                search->valveHwnd = window;
                return FALSE;
            }
            if (!search->visibleHwnd && GetWindow(window, GW_OWNER) == nullptr)
            {
                search->visibleHwnd = window;
            }
        }
        if (!search->fallbackHwnd)
        {
            search->fallbackHwnd = window;
        }
        return TRUE;
    }

    bool InstallWindowHook()
    {
        if (g_originalWindowProc && g_gameWindow) return true;
        X86WindowSearch search{};
        search.pid = GetCurrentProcessId();
        EnumWindows(&FindGameWindow, reinterpret_cast<LPARAM>(&search));
        HWND window = search.valveHwnd ? search.valveHwnd
            : (search.visibleHwnd ? search.visibleHwnd : search.fallbackHwnd);
        if (!window) return false;
        SetLastError(ERROR_SUCCESS);
        auto previous = SetWindowLongPtrW(window, GWLP_WNDPROC,
            reinterpret_cast<LONG_PTR>(&BridgeWindowProc));
        if (!previous && GetLastError() != ERROR_SUCCESS) return false;
        g_gameWindow = window;
        g_originalWindowProc = reinterpret_cast<WNDPROC>(previous);
        LogToFile(L"[bridge] x86 window hook ready");
        PostMessageW(g_gameWindow, kBridgeWindowMessage, 0, 0);
        return true;
    }
#endif

    BOOL WINAPI PeekMessageAHook(LPMSG message, HWND window, UINT min, UINT max, UINT remove)
    {
        InstallNativeConsoleDisplayCallback();
        EnsureChatHooks();
        ExecutePendingCommand();
        return g_originalPeekMessageA
            ? g_originalPeekMessageA(message, window, min, max, remove)
            : FALSE;
    }
    bool InstallMessageHook()
    {
        auto module = reinterpret_cast<unsigned char*>(GetModuleHandleW(L"engine.dll"));
        if (!module) return false;
        auto dos = reinterpret_cast<IMAGE_DOS_HEADER*>(module);
        auto nt = reinterpret_cast<IMAGE_NT_HEADERS*>(module + dos->e_lfanew);
        const auto& directory = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
        auto descriptor = reinterpret_cast<IMAGE_IMPORT_DESCRIPTOR*>(module + directory.VirtualAddress);
        for (; descriptor->Name; ++descriptor)
        {
            auto names = reinterpret_cast<IMAGE_THUNK_DATA*>(module + descriptor->OriginalFirstThunk);
            auto thunk = reinterpret_cast<IMAGE_THUNK_DATA*>(module + descriptor->FirstThunk);
            for (; names->u1.AddressOfData; ++names, ++thunk)
            {
                if (IMAGE_SNAP_BY_ORDINAL(names->u1.Ordinal)) continue;
                auto import = reinterpret_cast<IMAGE_IMPORT_BY_NAME*>(module + names->u1.AddressOfData);
                if (strcmp(reinterpret_cast<const char*>(import->Name), "PeekMessageA") != 0) continue;
                DWORD oldProtect = 0;
                if (!VirtualProtect(&thunk->u1.Function, sizeof(void*), PAGE_READWRITE, &oldProtect)) return false;
                g_originalPeekMessageA = reinterpret_cast<PeekMessageAFn>(thunk->u1.Function);
                thunk->u1.Function = reinterpret_cast<ULONG_PTR>(&PeekMessageAHook);
                VirtualProtect(&thunk->u1.Function, sizeof(void*), oldProtect, &oldProtect);
                return true;
            }
        }
        return false;
    }

    DWORD WINAPI NativeCommandThreadProc(LPVOID)
    {
        FILETIME created{}, exited{}, kernel{}, user{};
        if (!GetProcessTimes(GetCurrentProcess(), &created, &exited, &kernel, &user)) return 1;
        const auto start = (static_cast<unsigned long long>(created.dwHighDateTime) << 32) | created.dwLowDateTime;
        const auto pid = GetCurrentProcessId();
        const auto key = std::to_wstring(pid) + L"_" + std::to_wstring(start);
        const auto queue = NativeDataPath((L"queue_" + key).c_str());
        if (queue.empty() || (!CreateDirectoryW(queue.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS))
            return 1;
        g_queue = queue + L"\\";
        const auto session = NativeDataPath((L"session_" + key + L".txt").c_str());
        const auto protocol = "1 " + std::to_string(sizeof(void*) * 8);
        PublishText(session, protocol + " loaded");
        const std::wstring configPath = NativeDataPath(L"command_rules.conf");
        std::vector<CommandRule> rules;
#ifdef UTOOL_X86
        while (!InstallWindowHook()) Sleep(500);
#else
        while (!InstallMessageHook()) Sleep(500);
#endif
        LogToFile(L"[console] command hook ready");
        EnsureConsoleCaptureInstalled();
        if (!PublishText(session, protocol + " ready")) return 1;
        for (;;)
        {
            if (!g_consoleDisplayRegistered.load(std::memory_order_acquire))
            {
                EnsureConsoleCaptureInstalled();
            }
            // Capture is selected from the best available sink for the current build.
            if (g_commandInFlight.load(std::memory_order_acquire))
            {
                Sleep(50);
                continue;
            }
            WIN32_FIND_DATAW entry{};
            HANDLE files = FindFirstFileW((g_queue + L"*.cmd").c_str(), &entry);
            std::wstring name;
            if (files != INVALID_HANDLE_VALUE)
            {
                do
                {
                    if (entry.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) continue;
                    const std::wstring candidate(entry.cFileName);
                    if (candidate.size() == 36 &&
                        candidate.substr(0, 32).find_first_not_of(L"0123456789abcdef") == std::wstring::npos &&
                        (name.empty() || candidate < name)) name = candidate;
                } while (FindNextFileW(files, &entry));
                FindClose(files);
            }
            const auto id = name.substr(0, 32);
            const auto commandPath = g_queue + name;
            const auto claimed = g_queue + id + L".claimed";
            std::string payload;
            if (!name.empty() && GetFileAttributesW(claimed.c_str()) != INVALID_FILE_ATTRIBUTES)
                DeleteFileW(commandPath.c_str());
            else if (!name.empty() && MoveFileW(commandPath.c_str(), claimed.c_str()))
            {
                bridge::ReadFileUtf8(claimed, payload);
                std::string command = std::move(payload);
                const std::string commandId(id.begin(), id.end());
                if (!command.empty() && command.size() <= 65536 && command.find('\0') == std::string::npos)
                {
                    std::string config;
                    WIN32_FILE_ATTRIBUTE_DATA configInfo{};
                    if (!GetFileAttributesExW(configPath.c_str(), GetFileExInfoStandard, &configInfo))
                    {
                        const auto error = GetLastError();
                        if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND)
                            rules.clear();
                        else LogToFile(L"[bridge] cannot inspect command_rules.conf; keeping previous rules");
                    }
                    else if (configInfo.nFileSizeHigh == 0 && configInfo.nFileSizeLow <= 65536 &&
                        (configInfo.nFileSizeLow == 0 || bridge::ReadFileUtf8(configPath, config)) &&
                        config.size() <= 65536)
                    {
                        std::vector<CommandRule> updated;
                        size_t errorLine = 0;
                        if (ParseCommandRules(config, updated, &errorLine)) rules.swap(updated);
                        else LogToFile(L"[bridge] invalid command_rules.conf at line "
                            + std::to_wstring(errorLine) + L"; keeping previous rules");
                    }
                    else LogToFile(L"[bridge] cannot read command_rules.conf; keeping previous rules");
                    std::string route;
                    ApplyCommandRule(rules, command, route);
                    g_commandInFlight.store(true, std::memory_order_release);
                    if (DispatchOnMainThread(command, commandId, route))
                    {
                        LogToFile(L"[bridge] native command dispatched");
                    }
                    else
                    {
                        PublishText(g_queue + id + L".ack", "dispatch_failed");
                        g_commandInFlight.store(false, std::memory_order_release);
                    }
                }
                else PublishText(g_queue + id + L".ack", "invalid_command");
            }
            Sleep(50);
        }
        return 0;
    }


    INIT_ONCE g_bridgeInitOnce = INIT_ONCE_STATIC_INIT;

    bool FileOrDirExists(const std::wstring& path, bool wantDir)
    {
        const DWORD attrs = GetFileAttributesW(path.c_str());
        if (attrs == INVALID_FILE_ATTRIBUTES) return false;
        const bool isDir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
        return wantDir ? isDir : !isDir;
    }

    bool HasGarrysModFolderInAncestors(const std::wstring& exePath)
    {
        std::wstring dir = exePath;
        for (int depth = 0; depth <= 3; ++depth)
        {
            const size_t slash = dir.find_last_of(L"\\/");
            if (slash == std::wstring::npos || slash == 0) break;
            dir = dir.substr(0, slash);
            if (FileOrDirExists(dir + L"\\garrysmod\\gameinfo.txt", false)
                || FileOrDirExists(dir + L"\\garrysmod\\lua", true))
            {
                return true;
            }
        }
        return false;
    }

    bool IsExcludedProcessName(const std::wstring& lower)
    {
        static constexpr const wchar_t* kExcluded[] = {
            L"cef", L"awesomium", L"crash", L"gmad", L"gmpublish",
            L"srcds", L"steam", L"vconsole", L"utool"
        };
        for (const wchar_t* token : kExcluded)
        {
            if (lower.find(token) != std::wstring::npos) return true;
        }
        return false;
    }

    bool IsCurrentProcessGmod()
    {
        wchar_t exePath[MAX_PATH * 4]{};
        const DWORD len = GetModuleFileNameW(nullptr, exePath, static_cast<DWORD>(std::size(exePath)));
        if (len == 0 || len >= std::size(exePath)) return false;
        const std::wstring path(exePath, len);
        const size_t slash = path.find_last_of(L"\\/");
        const std::wstring fileName = slash == std::wstring::npos ? path : path.substr(slash + 1);
        std::wstring lower = fileName;
        for (wchar_t& ch : lower)
        {
            if (ch >= L'A' && ch <= L'Z') ch = static_cast<wchar_t>(ch + (L'a' - L'A'));
        }
        if (IsExcludedProcessName(lower)) return false;

        if (GetModuleHandleW(L"lua_shared.dll") != nullptr
            || GetModuleHandleW(L"menusystem.dll") != nullptr)
        {
            return true;
        }
        if (HasGarrysModFolderInAncestors(path))
        {
            return true;
        }
        if (lower == L"gmod.exe" || lower == L"gmod_x64.exe" || lower == L"gmod64.exe"
            || lower == L"gmod_x86.exe" || lower == L"garrysmod.exe")
        {
            return true;
        }
        if ((lower.rfind(L"gmod_", 0) == 0 || lower.rfind(L"gmod64", 0) == 0)
            && lower.size() > 4 && lower.compare(lower.size() - 4, 4, L".exe") == 0)
        {
            return true;
        }
        return false;
    }

    BOOL CALLBACK BridgeInitOnceProc(PINIT_ONCE, PVOID, PVOID*)
    {
        g_logFile = BuildLogPath();
        const std::wstring mutexName = L"Local\\UToolBridgeActive_" + std::to_wstring(GetCurrentProcessId());
        HANDLE mutex = CreateMutexW(nullptr, FALSE, mutexName.c_str());
        if (mutex && GetLastError() == ERROR_ALREADY_EXISTS)
        {
            CloseHandle(mutex);
            LogToFile(L"[bridge] another bridge instance is already active in this process; skipping duplicate init");
            return FALSE;
        }
        g_instanceMutex = mutex;

        HMODULE module = nullptr;
        // Pin the DLL for the lifetime of the game process so UnhookWindowsHookEx cannot unload it.
        if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            reinterpret_cast<LPCWSTR>(&g_bridgeInitOnce), &module))
        {
            return FALSE;
        }
        g_commandThread = CreateThread(nullptr, 0, &NativeCommandThreadProc, nullptr, 0, nullptr);
        return g_commandThread != nullptr ? TRUE : FALSE;
    }

    void EnsureBridgeStarted()
    {
        InitOnceExecuteOnce(&g_bridgeInitOnce, &BridgeInitOnceProc, nullptr, nullptr);
    }

    DWORD WINAPI FallbackBootstrapThreadProc(LPVOID)
    {
        EnsureBridgeStarted();
        return 0;
    }
}

#if defined(UTOOL_X86) && defined(_MSC_VER)
#pragma comment(linker, "/EXPORT:UToolHookBootstrap=_UToolHookBootstrap@12")
extern "C" LRESULT CALLBACK UToolHookBootstrap(int code, WPARAM wParam, LPARAM lParam)
#else
extern "C" __declspec(dllexport) LRESULT CALLBACK UToolHookBootstrap(int code, WPARAM wParam, LPARAM lParam)
#endif
{
    if (code >= 0 && IsCurrentProcessGmod())
    {
        EnsureBridgeStarted();
    }
    return CallNextHookEx(nullptr, code, wParam, lParam);
}

BOOL WINAPI DllMain(HINSTANCE hinstDLL, DWORD fdwReason, LPVOID)
{
    if (fdwReason == DLL_PROCESS_ATTACH)
    {
        DisableThreadLibraryCalls(hinstDLL);
        if (IsCurrentProcessGmod())
        {
            HANDLE thread = CreateThread(nullptr, 0, &FallbackBootstrapThreadProc, nullptr, 0, nullptr);
            if (thread) CloseHandle(thread);
        }
    }
    return TRUE;
}

extern "C" __declspec(dllexport) int gmod13_open(void*)
{
    EnsureBridgeStarted();
    return 0;
}

extern "C" __declspec(dllexport) int gmod13_close(void*)
{
    return 0;
}

