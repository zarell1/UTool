#define NOMINMAX
#include <windows.h>

#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <atomic>

#include "../vendor/minhook/include/MinHook.h"
#include "con_hook.h"

namespace
{
    using FormatFn = void(__cdecl*)(const char*, ...);
    using LevelFormatFn = void(__cdecl*)(int, const char*, ...);
    using ColorFormatFn = void(__cdecl*)(const void*, const char*, ...);

    enum class HookKind { Format, LevelFormat, ColorFormat };

    struct HookTarget
    {
        const char* name;
        const char* exportName;
        void* detour;
        HookKind kind;
        uintptr_t expectedRva;
        const unsigned char* prologue;
        size_t prologueLength;
        void* target;
        void* original;
        bool created;
        bool enabled;
    };

    constexpr size_t kStackFormatCapacity = 8 * 1024;
    constexpr char kPinnedTier0Sha256[] = "CA36907CC304148F6D37024AE321BCCFADCCCA50C59744D5FF7E07F4D7C80277";

    constexpr unsigned char kMsgPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x68,0x10,0x00,0x00,0xE8,0x72,0x7A,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kConColorMsgPrologue[] = { 0x48,0x89,0x54,0x24,0x10,0x48,0x89,0x4C,0x24,0x08,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x68,0x10,0x00,0x00,0xE8,0x72,0x97,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kWarningPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x78,0x10,0x00,0x00,0xE8,0xE2,0x76,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kDevMsgFormatPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x68,0x10,0x00,0x00,0xE8,0x22,0x95,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kDevMsgLevelPrologue[] = { 0x48,0x89,0x54,0x24,0x10,0x89,0x4C,0x24,0x08,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x78,0x10,0x00,0x00,0xE8,0xB3,0x7F,0x01,0x00,0x48,0x2B,0xE0 };
    constexpr unsigned char kErrorPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x78,0x10,0x00,0x00,0xE8,0x12,0x7D,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kConMsgPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x68,0x10,0x00,0x00,0xE8,0x52,0x96,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kConDMsgPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x68,0x10,0x00,0x00,0xE8,0x02,0x81,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kDevWarningFormatPrologue[] = { 0x48,0x89,0x4C,0x24,0x08,0x48,0x89,0x54,0x24,0x10,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x68,0x10,0x00,0x00,0xE8,0xF2,0x93,0x01,0x00,0x48,0x2B };
    constexpr unsigned char kDevWarningLevelPrologue[] = { 0x48,0x89,0x54,0x24,0x10,0x89,0x4C,0x24,0x08,0x4C,0x89,0x44,0x24,0x18,0x4C,0x89,0x4C,0x24,0x20,0xB8,0x78,0x10,0x00,0x00,0xE8,0x63,0x7E,0x01,0x00,0x48,0x2B,0xE0 };

    std::mutex g_installMutex;
    std::mutex g_outputMutex;
    HANDLE g_outputFile = INVALID_HANDLE_VALUE;
    std::wstring g_diagPath;
    std::atomic<uint64_t> g_lineCount{ 0 };
    std::atomic<bool> g_captureWriteFailureLogged{ false };
    std::atomic<bool> g_captureEnabled{ false };
    bool g_installed = false;
    int g_hookedCount = 0;
    char g_sessionSha256[65] = "unknown";
    thread_local bool g_insideHook = false;

    void __cdecl MsgDetour(const char*, ...);
    void __cdecl ConColorMsgDetour(const void*, const char*, ...);
    void __cdecl WarningDetour(const char*, ...);
    void __cdecl DevMsgFormatDetour(const char*, ...);
    void __cdecl DevMsgLevelDetour(int, const char*, ...);
    void __cdecl ErrorDetour(const char*, ...);
    void __cdecl ConMsgDetour(const char*, ...);
    void __cdecl ConDMsgDetour(const char*, ...);
    void __cdecl DevWarningFormatDetour(const char*, ...);
    void __cdecl DevWarningLevelDetour(int, const char*, ...);

    HookTarget g_targets[] = {
        { "Msg", "Msg", reinterpret_cast<void*>(&MsgDetour), HookKind::Format, 0x7030, kMsgPrologue, sizeof(kMsgPrologue), nullptr, nullptr, false, false },
        { "ConColorMsg", "?ConColorMsg@@YAXAEBVColor@@PEBDZZ", reinterpret_cast<void*>(&ConColorMsgDetour), HookKind::ColorFormat, 0x5330, kConColorMsgPrologue, sizeof(kConColorMsgPrologue), nullptr, nullptr, false, false },
        { "Warning", "Warning", reinterpret_cast<void*>(&WarningDetour), HookKind::Format, 0x73C0, kWarningPrologue, sizeof(kWarningPrologue), nullptr, nullptr, false, false },
        { "DevMsg(format)", "?DevMsg@@YAXPEBDZZ", reinterpret_cast<void*>(&DevMsgFormatDetour), HookKind::Format, 0x5580, kDevMsgFormatPrologue, sizeof(kDevMsgFormatPrologue), nullptr, nullptr, false, false },
        { "DevMsg(level)", "DevMsg", reinterpret_cast<void*>(&DevMsgLevelDetour), HookKind::LevelFormat, 0x6AF0, kDevMsgLevelPrologue, sizeof(kDevMsgLevelPrologue), nullptr, nullptr, false, false },
        { "Error", "Error", reinterpret_cast<void*>(&ErrorDetour), HookKind::Format, 0x6D90, kErrorPrologue, sizeof(kErrorPrologue), nullptr, nullptr, false, false },
        { "ConMsg", "?ConMsg@@YAXPEBDZZ", reinterpret_cast<void*>(&ConMsgDetour), HookKind::Format, 0x5450, kConMsgPrologue, sizeof(kConMsgPrologue), nullptr, nullptr, false, false },
        { "ConDMsg", "ConDMsg", reinterpret_cast<void*>(&ConDMsgDetour), HookKind::Format, 0x69A0, kConDMsgPrologue, sizeof(kConDMsgPrologue), nullptr, nullptr, false, false },
        { "DevWarning(format)", "?DevWarning@@YAXPEBDZZ", reinterpret_cast<void*>(&DevWarningFormatDetour), HookKind::Format, 0x56B0, kDevWarningFormatPrologue, sizeof(kDevWarningFormatPrologue), nullptr, nullptr, false, false },
        { "DevWarning(level)", "DevWarning", reinterpret_cast<void*>(&DevWarningLevelDetour), HookKind::LevelFormat, 0x6C40, kDevWarningLevelPrologue, sizeof(kDevWarningLevelPrologue), nullptr, nullptr, false, false }
    };

    constexpr size_t kTargetCount = sizeof(g_targets) / sizeof(g_targets[0]);

    struct HookDepthScope
    {
        HookDepthScope() : outermost(!g_insideHook)
        {
            if (outermost) g_insideHook = true;
        }
        ~HookDepthScope() { if (outermost) g_insideHook = false; }
        bool outermost;
    };

    std::wstring MakeDiagPath(const wchar_t* outputPath)
    {
        if (!outputPath || !*outputPath) return {};
        std::wstring path(outputPath);
        const size_t slash = path.find_last_of(L"\\/");
        if (slash == std::wstring::npos) return L"console_hook_diag.log";
        path.resize(slash + 1);
        path += L"console_hook_diag.log";
        return path;
    }

    void WriteDiagnostic(const char* message) noexcept
    {
        try
        {
            std::wstring path;
            {
                std::lock_guard<std::mutex> lock(g_outputMutex);
                path = g_diagPath;
            }
            if (path.empty() || !message) return;

            SYSTEMTIME now{};
            GetLocalTime(&now);
            char line[1024]{};
            const int length = std::snprintf(line, sizeof(line),
                "%04u-%02u-%02u %02u:%02u:%02u.%03u %s\r\n",
                static_cast<unsigned>(now.wYear), static_cast<unsigned>(now.wMonth),
                static_cast<unsigned>(now.wDay), static_cast<unsigned>(now.wHour),
                static_cast<unsigned>(now.wMinute), static_cast<unsigned>(now.wSecond),
                static_cast<unsigned>(now.wMilliseconds), message);
            if (length <= 0) return;

            HANDLE file = CreateFileW(path.c_str(), FILE_APPEND_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
            if (file == INVALID_HANDLE_VALUE) return;
            DWORD written = 0;
            WriteFile(file, line, static_cast<DWORD>((length < static_cast<int>(sizeof(line))
                ? length : static_cast<int>(sizeof(line)) - 1)), &written, nullptr);
            CloseHandle(file);
        }
        catch (...)
        {
            // Diagnostics must never escape through a game-thread detour.
        }
    }

    bool FormatArguments(const char* format, va_list args, std::string& result) noexcept
    {
        try
        {
            if (!format)
            {
                result.clear();
                return true;
            }

            va_list measureArgs;
            va_copy(measureArgs, args);
            const int needed = std::vsnprintf(nullptr, 0, format, measureArgs);
            va_end(measureArgs);
            if (needed < 0) return false;

            if (static_cast<size_t>(needed) + 1 <= kStackFormatCapacity)
            {
                char stackBuffer[kStackFormatCapacity];
                va_list writeArgs;
                va_copy(writeArgs, args);
                const int written = std::vsnprintf(stackBuffer, sizeof(stackBuffer), format, writeArgs);
                va_end(writeArgs);
                if (written < 0 || written != needed) return false;
                result.assign(stackBuffer, static_cast<size_t>(written));
            }
            else
            {
                result.resize(static_cast<size_t>(needed) + 1);
                va_list writeArgs;
                va_copy(writeArgs, args);
                const int written = std::vsnprintf(result.data(), result.size(), format, writeArgs);
                va_end(writeArgs);
                if (written < 0 || written != needed) return false;
                result.resize(static_cast<size_t>(written));
            }

            // The game's console APIs consume C strings, so bytes after an
            // embedded NUL are not part of the text the original receives.
            const size_t nul = result.find('\0');
            if (nul != std::string::npos) result.resize(nul);
            return true;
        }
        catch (...)
        {
            return false;
        }
    }

    void WriteCapturedText(const std::string& text) noexcept
    {
        if (text.empty() || !g_captureEnabled.load(std::memory_order_acquire)) return;
        bool writeFailed = false;
        try
        {
            std::lock_guard<std::mutex> lock(g_outputMutex);
            if (g_outputFile == INVALID_HANDLE_VALUE ||
                !g_captureEnabled.load(std::memory_order_relaxed)) return;

            size_t offset = 0;
            while (offset < text.size())
            {
                const DWORD chunk = static_cast<DWORD>((text.size() - offset) > 0x7fffffff
                    ? 0x7fffffff : (text.size() - offset));
                DWORD written = 0;
                if (!WriteFile(g_outputFile, text.data() + offset, chunk, &written, nullptr) || written == 0)
                {
                    writeFailed = !g_captureWriteFailureLogged.exchange(true);
                    break;
                }
                offset += written;
            }
        }
        catch (...)
        {
            if (!g_captureWriteFailureLogged.exchange(true))
            {
                WriteDiagnostic("capture write failed with a C++ exception");
            }
            return;
        }

        if (writeFailed)
        {
            WriteDiagnostic("capture WriteFile failed; further write failures are suppressed");
        }
        if (writeFailed) return;

        uint64_t lines = 0;
        for (const char ch : text) if (ch == '\n') ++lines;
        if (lines == 0 || text.back() != '\n') ++lines;
        g_lineCount.fetch_add(lines, std::memory_order_relaxed);
    }

    void BuildHookList(char* buffer, size_t capacity) noexcept
    {
        if (!buffer || capacity == 0) return;
        buffer[0] = '\0';
        size_t used = 0;
        for (const auto& hook : g_targets)
        {
            if (!hook.enabled) continue;
            const size_t remaining = capacity - used;
            const int written = std::snprintf(buffer + used, remaining, "%s%s",
                used ? "," : "", hook.name);
            if (written < 0 || static_cast<size_t>(written) >= remaining)
            {
                buffer[capacity - 1] = '\0';
                return;
            }
            used += static_cast<size_t>(written);
        }
    }

    bool WriteSessionHeader(const char* names) noexcept
    {
        SYSTEMTIME now{};
        GetSystemTime(&now);
        char header[2048]{};
        const int length = std::snprintf(header, sizeof(header),
            "# session started %04u-%02u-%02uT%02u:%02u:%02u.%03uZ\r\n"
            "# tier0 hash %s\r\n"
            "# hooked functions: %s\r\n",
            static_cast<unsigned>(now.wYear), static_cast<unsigned>(now.wMonth),
            static_cast<unsigned>(now.wDay), static_cast<unsigned>(now.wHour),
            static_cast<unsigned>(now.wMinute), static_cast<unsigned>(now.wSecond),
            static_cast<unsigned>(now.wMilliseconds), g_sessionSha256, names ? names : "");
        if (length <= 0 || length >= static_cast<int>(sizeof(header))) return false;

        try
        {
            std::lock_guard<std::mutex> lock(g_outputMutex);
            if (g_outputFile == INVALID_HANDLE_VALUE) return false;
            size_t offset = 0;
            while (offset < static_cast<size_t>(length))
            {
                const DWORD chunk = static_cast<DWORD>((static_cast<size_t>(length) - offset) > 0x7fffffff
                    ? 0x7fffffff : (static_cast<size_t>(length) - offset));
                DWORD written = 0;
                if (!WriteFile(g_outputFile, header + offset, chunk, &written, nullptr) || written == 0)
                    return false;
                offset += written;
            }
            return true;
        }
        catch (...)
        {
            return false;
        }
    }

    bool HasPinnedTier0Hash() noexcept
    {
        if (std::strlen(g_sessionSha256) != sizeof(kPinnedTier0Sha256) - 1) return false;
        for (size_t i = 0; i < sizeof(kPinnedTier0Sha256) - 1; ++i)
        {
            char actual = g_sessionSha256[i];
            char expected = kPinnedTier0Sha256[i];
            if (actual >= 'a' && actual <= 'z') actual = static_cast<char>(actual - 'a' + 'A');
            if (actual != expected) return false;
        }
        return true;
    }

    bool IsRangeInsideImage(size_t imageSize, size_t offset, size_t length) noexcept
    {
        return offset <= imageSize && length <= imageSize - offset;
    }

    void* FindUniqueTextPrologue(HMODULE module, const HookTarget& hook) noexcept
    {
        if (!module || !HasPinnedTier0Hash() || !hook.prologue || hook.prologueLength == 0) return nullptr;

        const auto* base = reinterpret_cast<const unsigned char*>(module);
        const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(base);
        if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew <= 0) return nullptr;
        const size_t ntOffset = static_cast<size_t>(dos->e_lfanew);
        if (!IsRangeInsideImage(0x10000000, ntOffset, sizeof(IMAGE_NT_HEADERS64))) return nullptr;
        const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS64*>(base + ntOffset);
        if (nt->Signature != IMAGE_NT_SIGNATURE ||
            nt->FileHeader.Machine != IMAGE_FILE_MACHINE_AMD64 ||
            nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC)
        {
            return nullptr;
        }

        const size_t imageSize = nt->OptionalHeader.SizeOfImage;
        const size_t sectionOffset = ntOffset + offsetof(IMAGE_NT_HEADERS64, OptionalHeader) +
            nt->FileHeader.SizeOfOptionalHeader;
        const size_t sectionBytes = static_cast<size_t>(nt->FileHeader.NumberOfSections) * sizeof(IMAGE_SECTION_HEADER);
        if (!IsRangeInsideImage(imageSize, sectionOffset, sectionBytes)) return nullptr;

        const auto* sections = reinterpret_cast<const IMAGE_SECTION_HEADER*>(base + sectionOffset);
        const IMAGE_SECTION_HEADER* textSection = nullptr;
        for (unsigned i = 0; i < nt->FileHeader.NumberOfSections; ++i)
        {
            if (std::memcmp(sections[i].Name, ".text", 5) == 0 &&
                (sections[i].Characteristics & IMAGE_SCN_MEM_EXECUTE) != 0)
            {
                if (textSection) return nullptr;
                textSection = &sections[i];
            }
        }
        if (!textSection) return nullptr;

        const size_t textOffset = textSection->VirtualAddress;
        const size_t textSize = textSection->Misc.VirtualSize;
        if (textSize < hook.prologueLength ||
            !IsRangeInsideImage(imageSize, textOffset, textSize))
        {
            return nullptr;
        }

        size_t matchOffset = 0;
        size_t matchCount = 0;
        for (size_t offset = 0; offset <= textSize - hook.prologueLength; ++offset)
        {
            if (std::memcmp(base + textOffset + offset, hook.prologue, hook.prologueLength) == 0)
            {
                matchOffset = offset;
                if (++matchCount > 1) return nullptr;
            }
        }
        if (matchCount != 1 || textOffset + matchOffset != hook.expectedRva) return nullptr;
        return const_cast<unsigned char*>(base + textOffset + matchOffset);
    }

    void WriteHookAttempt(const HookTarget& hook, const char* result, const char* detail) noexcept
    {
        char rva[32] = "unknown";
        HMODULE tier0 = GetModuleHandleW(L"tier0.dll");
        if (hook.target && tier0)
        {
            const uintptr_t base = reinterpret_cast<uintptr_t>(tier0);
            const uintptr_t address = reinterpret_cast<uintptr_t>(hook.target);
            std::snprintf(rva, sizeof(rva), "0x%llX",
                static_cast<unsigned long long>(address - base));
        }
        const char* decor = hook.exportName[0] == '?' ? hook.exportName : "none";
        char line[1200]{};
        std::snprintf(line, sizeof(line), "hook=%s rva=%s decor=%s install=%s %s",
            hook.name, rva, decor, result ? result : "FAIL", detail ? detail : "");
        WriteDiagnostic(line);
    }

    void RemoveHook(HookTarget& hook) noexcept
    {
        if (hook.target && hook.created)
        {
            if (hook.enabled) MH_DisableHook(hook.target);
            MH_RemoveHook(hook.target);
        }
        hook.target = nullptr;
        hook.original = nullptr;
        hook.created = false;
        hook.enabled = false;
    }

    // Reentrant C++ variadic calls cannot forward a va_list to another variadic API.
    // Nested paths format once for safe "%s" forwarding; outermost gates all capture.
    void ForwardFormat(size_t index, const HookDepthScope& scope,
        const char* format, va_list args) noexcept
    {
        HookTarget& hook = g_targets[index];
        std::string text;
        const bool formatted = FormatArguments(format, args, text);
        if (scope.outermost && formatted) WriteCapturedText(text);
        else if (scope.outermost && !formatted) WriteDiagnostic("console format failed; forwarding format literally");

        auto original = reinterpret_cast<FormatFn>(hook.original);
        if (!original) return;
        try { original("%s", formatted ? text.c_str() : (format ? format : "")); }
        catch (...) { if (scope.outermost) WriteDiagnostic("exception while forwarding a formatted console message"); }
    }

    void ForwardLevelFormat(size_t index, const HookDepthScope& scope, int level,
        const char* format, va_list args) noexcept
    {
        HookTarget& hook = g_targets[index];
        std::string text;
        const bool formatted = FormatArguments(format, args, text);
        if (scope.outermost && formatted) WriteCapturedText(text);
        else if (scope.outermost && !formatted) WriteDiagnostic("level-format failed; forwarding format literally");

        auto original = reinterpret_cast<LevelFormatFn>(hook.original);
        if (!original) return;
        try { original(level, "%s", formatted ? text.c_str() : (format ? format : "")); }
        catch (...) { if (scope.outermost) WriteDiagnostic("exception while forwarding a level console message"); }
    }

    void ForwardColorFormat(size_t index, const HookDepthScope& scope, const void* color,
        const char* format, va_list args) noexcept
    {
        HookTarget& hook = g_targets[index];
        std::string text;
        const bool formatted = FormatArguments(format, args, text);
        if (scope.outermost && formatted && g_captureEnabled.load(std::memory_order_acquire))
        {
            try
            {
                if (color)
                {
                    const auto* rgba = static_cast<const unsigned char*>(color);
                    char prefix[48]{};
                    const int length = std::snprintf(prefix, sizeof(prefix), "[%u,%u,%u,%u]",
                        static_cast<unsigned>(rgba[0]), static_cast<unsigned>(rgba[1]),
                        static_cast<unsigned>(rgba[2]), static_cast<unsigned>(rgba[3]));
                    if (length > 0)
                    {
                        std::string colored(prefix, static_cast<size_t>(length));
                        colored += text;
                        WriteCapturedText(colored);
                    }
                    else WriteCapturedText(text);
                }
                else WriteCapturedText(text);
            }
            catch (...) { WriteDiagnostic("could not format ConColorMsg color prefix"); }
        }
        else if (scope.outermost && !formatted)
        {
            WriteDiagnostic("ConColorMsg formatting failed; forwarding format literally");
        }

        auto original = reinterpret_cast<ColorFormatFn>(hook.original);
        if (!original) return;
        try { original(color, "%s", formatted ? text.c_str() : (format ? format : "")); }
        catch (...) { if (scope.outermost) WriteDiagnostic("exception while forwarding ConColorMsg"); }
    }

    void __cdecl MsgDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(0, scope, format, args); va_end(args);
    }
    void __cdecl ConColorMsgDetour(const void* color, const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardColorFormat(1, scope, color, format, args); va_end(args);
    }
    void __cdecl WarningDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(2, scope, format, args); va_end(args);
    }
    void __cdecl DevMsgFormatDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(3, scope, format, args); va_end(args);
    }
    void __cdecl DevMsgLevelDetour(int level, const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardLevelFormat(4, scope, level, format, args); va_end(args);
    }
    void __cdecl ErrorDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(5, scope, format, args); va_end(args);
    }
    void __cdecl ConMsgDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(6, scope, format, args); va_end(args);
    }
    void __cdecl ConDMsgDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(7, scope, format, args); va_end(args);
    }
    void __cdecl DevWarningFormatDetour(const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardFormat(8, scope, format, args); va_end(args);
    }
    void __cdecl DevWarningLevelDetour(int level, const char* format, ...)
    {
        HookDepthScope scope;
        va_list args; va_start(args, format); ForwardLevelFormat(9, scope, level, format, args); va_end(args);
    }
}

namespace console_hook
{
    void SetOutputFile(const wchar_t* path)
    {
        const std::wstring diagPath = MakeDiagPath(path);
        HANDLE nextFile = INVALID_HANDLE_VALUE;
        if (path && *path)
        {
            nextFile = CreateFileW(path, FILE_APPEND_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        }

        bool rejected = false;
        bool openFailed = false;
        {
            std::lock_guard<std::mutex> installLock(g_installMutex);
            if (g_installed)
            {
                if (nextFile != INVALID_HANDLE_VALUE) CloseHandle(nextFile);
                rejected = true;
            }
            else
            {
                std::lock_guard<std::mutex> outputLock(g_outputMutex);
                g_diagPath = diagPath;
                if (path && *path && nextFile == INVALID_HANDLE_VALUE)
                {
                    openFailed = true;
                }
                else
                {
                    if (g_outputFile != INVALID_HANDLE_VALUE) CloseHandle(g_outputFile);
                    g_outputFile = nextFile;
                    g_lineCount.store(0, std::memory_order_relaxed);
                    g_captureWriteFailureLogged.store(false, std::memory_order_relaxed);
                }
            }
        }

        if (rejected)
        {
            WriteDiagnostic("SetOutputFile rejected after Install");
            return;
        }
        if (openFailed)
        {
            WriteDiagnostic("SetOutputFile failed to open the native console file");
        }
    }

    void SetSessionMetadata(const char* tier0Sha256)
    {
        std::lock_guard<std::mutex> lock(g_installMutex);
        if (g_installed)
        {
            WriteDiagnostic("SetSessionMetadata rejected after Install");
            return;
        }

        bool valid = tier0Sha256 && std::strlen(tier0Sha256) == 64;
        if (valid)
        {
            for (size_t i = 0; i < 64; ++i)
            {
                const char ch = tier0Sha256[i];
                if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f') ||
                    (ch >= 'A' && ch <= 'F')))
                {
                    valid = false;
                    break;
                }
            }
        }
        if (!valid)
        {
            std::memcpy(g_sessionSha256, "unknown", sizeof("unknown"));
            WriteDiagnostic("SetSessionMetadata received an invalid SHA-256 string");
            return;
        }
        std::memcpy(g_sessionSha256, tier0Sha256, 64);
        g_sessionSha256[64] = '\0';
    }

    bool Install()
    {
        std::lock_guard<std::mutex> installLock(g_installMutex);
        if (g_installed) return true;
#ifdef UTOOL_X86
        WriteDiagnostic("x86 tier0 hooks are disabled: pinned prologues are for the verified x64 build");
        return false;
#else
        g_captureEnabled.store(false, std::memory_order_release);

        bool missingOutputFile = false;
        {
            std::lock_guard<std::mutex> outputLock(g_outputMutex);
            missingOutputFile = g_outputFile == INVALID_HANDLE_VALUE;
        }
        if (missingOutputFile)
        {
            WriteDiagnostic("Install rejected: output file is not configured");
            return false;
        }

        HMODULE tier0 = GetModuleHandleW(L"tier0.dll");
        if (!tier0)
        {
            WriteDiagnostic("Install failed: tier0.dll is not loaded");
            return false;
        }

        const MH_STATUS initStatus = MH_Initialize();
        if (initStatus != MH_OK && initStatus != MH_ERROR_ALREADY_INITIALIZED)
        {
            char detail[128]{};
            std::snprintf(detail, sizeof(detail), "MH_Initialize status=%s (%d)",
                MH_StatusToString(initStatus) ? MH_StatusToString(initStatus) : "unknown",
                static_cast<int>(initStatus));
            WriteDiagnostic(detail);
            return false;
        }
        // Do not call MH_Uninitialize: it disables and clears MinHook's process-wide hook table.

        const uintptr_t base = reinterpret_cast<uintptr_t>(tier0);
        int enabledCount = 0;
        for (auto& hook : g_targets)
        {
            hook.target = reinterpret_cast<void*>(GetProcAddress(tier0, hook.exportName));
            if (!hook.target)
            {
                hook.target = FindUniqueTextPrologue(tier0, hook);
                if (!hook.target)
                {
                    WriteHookAttempt(hook, "SKIP", HasPinnedTier0Hash()
                        ? "export missing; no unique exact .text prologue at expected RVA"
                        : "export missing; AOB fallback requires the pinned tier0 SHA-256 metadata");
                    continue;
                }
                WriteHookAttempt(hook, "FALLBACK", "export missing; unique exact .text prologue and pinned SHA-256 match");
            }

            const uintptr_t actualRva = reinterpret_cast<uintptr_t>(hook.target) - base;
            if (actualRva != hook.expectedRva ||
                std::memcmp(hook.target, hook.prologue, hook.prologueLength) != 0)
            {
                char detail[160]{};
                std::snprintf(detail, sizeof(detail), "target validation failed; expected RVA=0x%llX and exact prologue",
                    static_cast<unsigned long long>(hook.expectedRva));
                WriteHookAttempt(hook, "FAIL", detail);
                hook.target = nullptr;
                continue;
            }

            MH_STATUS status = MH_CreateHook(hook.target, hook.detour, &hook.original);
            if (status != MH_OK)
            {
                char detail[192]{};
                std::snprintf(detail, sizeof(detail), "MH_CreateHook status=%s (%d)",
                    MH_StatusToString(status) ? MH_StatusToString(status) : "unknown",
                    static_cast<int>(status));
                WriteHookAttempt(hook, "FAIL", detail);
                hook.target = nullptr;
                hook.original = nullptr;
                continue;
            }
            hook.created = true;

            status = MH_EnableHook(hook.target);
            if (status != MH_OK)
            {
                char detail[192]{};
                std::snprintf(detail, sizeof(detail), "MH_EnableHook status=%s (%d)",
                    MH_StatusToString(status) ? MH_StatusToString(status) : "unknown",
                    static_cast<int>(status));
                WriteHookAttempt(hook, "FAIL", detail);
                RemoveHook(hook);
                continue;
            }

            hook.enabled = true;
            ++enabledCount;
            WriteHookAttempt(hook, "OK", "export resolved; target RVA/prologue match");
        }

        g_hookedCount = enabledCount;
        char names[1024]{};
        BuildHookList(names, sizeof(names));
        if (!WriteSessionHeader(names))
        {
            WriteDiagnostic("Install failed: session header could not be written before capture");
            for (auto& hook : g_targets) RemoveHook(hook);
            g_hookedCount = 0;
            return false;
        }

        if (enabledCount == 0)
        {
            char summary[96]{};
            std::snprintf(summary, sizeof(summary), "summary hooked=0/%llu",
                static_cast<unsigned long long>(kTargetCount));
            WriteDiagnostic(summary);
            return false;
        }

        g_captureEnabled.store(true, std::memory_order_release);
        g_installed = true;
        char summary[1200]{};
        std::snprintf(summary, sizeof(summary), "summary hooked=%d/%llu names=%s",
            enabledCount, static_cast<unsigned long long>(kTargetCount), names);
        WriteDiagnostic(summary);
        return true;
#endif
    }

    void Uninstall()
    {
        std::lock_guard<std::mutex> installLock(g_installMutex);
        g_captureEnabled.store(false, std::memory_order_release);
        for (auto& hook : g_targets)
        {
            if (!hook.created) continue;
            const char* name = hook.name;
            RemoveHook(hook);
            char detail[128]{};
            std::snprintf(detail, sizeof(detail), "uninstalled hook=%s", name);
            WriteDiagnostic(detail);
        }
        g_hookedCount = 0;
        g_installed = false;
    }

    bool IsInstalled()
    {
        std::lock_guard<std::mutex> lock(g_installMutex);
        return g_installed;
    }

    uint64_t GetLineCount()
    {
        return g_lineCount.load(std::memory_order_relaxed);
    }

    int GetHookedCount()
    {
        std::lock_guard<std::mutex> lock(g_installMutex);
        return g_hookedCount;
    }

    const char* GetHookedNames()
    {
        static thread_local std::string names;
        try
        {
            std::lock_guard<std::mutex> lock(g_installMutex);
            names.clear();
            for (const auto& hook : g_targets)
            {
                if (!hook.enabled) continue;
                if (!names.empty()) names += ',';
                names += hook.name;
            }
            return names.c_str();
        }
        catch (...)
        {
            return "";
        }
    }
}

