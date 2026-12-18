#include "heartbeat.h"
#include <mutex>
#include <stdio.h>

namespace
{
    std::wstring BuildHeartbeatPath()
    {
        wchar_t localAppData[MAX_PATH] = {};
        // SHGetKnownFolderPath надёжнее, но требует shell32/link; LocalAppData
        // через env-переменную достаточна и не тянет лишних зависимостей.
        DWORD len = GetEnvironmentVariableW(L"LOCALAPPDATA", localAppData, MAX_PATH);
        if (len == 0 || len >= MAX_PATH)
        {
            // Fallback на TEMP.
            len = GetTempPathW(MAX_PATH, localAppData);
            if (len == 0 || len >= MAX_PATH) return std::wstring();
        }

        std::wstring root = std::wstring(localAppData) + L"\\UTool";
        std::wstring dir = root + L"\\bridge";
        CreateDirectoryW(root.c_str(), nullptr);
        CreateDirectoryW(dir.c_str(), nullptr);

        wchar_t pidBuf[32];
        _snwprintf_s(pidBuf, _TRUNCATE, L"\\heartbeat_%lu.json", GetCurrentProcessId());
        dir.append(pidBuf);
        return dir;
    }

    std::wstring JsonEscape(const char* s)
    {
        std::wstring out;
        if (!s) return out;
        for (; *s; ++s)
        {
            unsigned char c = static_cast<unsigned char>(*s);
            if (c == '\\' || c == '"') { out.push_back(L'\\'); out.push_back((wchar_t)c); }
            else if (c == '\n') out.append(L"\\n");
            else if (c == '\r') out.append(L"\\r");
            else if (c == '\t') out.append(L"\\t");
            else if (c < 0x20)
            {
                wchar_t buf[8];
                _snwprintf_s(buf, _TRUNCATE, L"\\u%04x", c);
                out.append(buf);
            }
            else
            {
                out.push_back(static_cast<wchar_t>(c));
            }
        }
        return out;
    }
}

namespace heartbeat
{
    std::wstring PathForCurrentProcess()
    {
        return BuildHeartbeatPath();
    }

    void Write(const Status& status)
    {
        static std::mutex mu;
        std::lock_guard<std::mutex> lock(mu);

        std::wstring path = BuildHeartbeatPath();
        if (path.empty()) return;

        // ISO 8601 UTC из FILETIME (updatedAtUtc — это 100-ns тики от 1601).
        SYSTEMTIME st = {};
        FILETIME ft;
        ft.dwLowDateTime = (DWORD)(status.updatedAtUtc & 0xFFFFFFFF);
        ft.dwHighDateTime = (DWORD)((status.updatedAtUtc >> 32) & 0xFFFFFFFF);
        if (status.updatedAtUtc == 0) GetSystemTimeAsFileTime(&ft);
        FileTimeToSystemTime(&ft, &st);

        wchar_t buf[512];
        _snwprintf_s(buf, _TRUNCATE,
            L"{\"pid\":%lu,\"stage\":\"%hs\",\"ok\":%s,\"method\":\"%s\",\"error\":\"%s\","
            L"\"loadResult\":%lld,\"pcallResult\":%lld,\"updatedAt\":\"%04d-%02d-%02dT%02d:%02d:%02dZ\"}",
            GetCurrentProcessId(),
            status.stage,
            status.ok ? L"true" : L"false",
            JsonEscape(status.method).c_str(),
            JsonEscape(status.error).c_str(),
            status.loadResult,
            status.pcallResult,
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond);

        std::wstring content(buf);
        int utf8Size = WideCharToMultiByte(CP_UTF8, 0, content.c_str(),
            static_cast<int>(content.size()), nullptr, 0, nullptr, nullptr);
        if (utf8Size <= 0) return;
        std::string utf8(static_cast<size_t>(utf8Size), '\0');
        WideCharToMultiByte(CP_UTF8, 0, content.c_str(),
            static_cast<int>(content.size()), utf8.data(), utf8Size, nullptr, nullptr);
        // Записываем атомарно: временный файл + замена, чтобы C# не прочитал
        // наполовину записанный JSON.
        std::wstring tmp = path + L".tmp";
        HANDLE h = CreateFileW(tmp.c_str(), GENERIC_WRITE, 0, nullptr,
            CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (h == INVALID_HANDLE_VALUE) return;
        DWORD written = 0;
        WriteFile(h, utf8.data(), static_cast<DWORD>(utf8.size()), &written, nullptr);
        CloseHandle(h);
        MoveFileExW(tmp.c_str(), path.c_str(), MOVEFILE_REPLACE_EXISTING);
    }
}
