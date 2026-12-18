#include "bridge_runtime.h"
#include <string>

namespace
{
    std::wstring& MutableLogPath()
    {
        static std::wstring s_path;
        return s_path;
    }
}

namespace bridge
{
    bool ReadFileUtf8(const std::wstring& path, std::string& out)
    {
        HANDLE h = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
            nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (h == INVALID_HANDLE_VALUE)
        {
            return false;
        }

        LARGE_INTEGER size{};
        if (!GetFileSizeEx(h, &size))
        {
            CloseHandle(h);
            return false;
        }

        if (size.QuadPart <= 0 || size.QuadPart > (16 * 1024 * 1024))
        {
            CloseHandle(h);
            return false;
        }

        std::string buffer(static_cast<size_t>(size.QuadPart), '\0');
        DWORD read = 0;
        BOOL ok = ReadFile(h, buffer.data(), static_cast<DWORD>(buffer.size()), &read, nullptr);
        CloseHandle(h);
        if (!ok)
        {
            return false;
        }
        buffer.resize(read);
        out = std::move(buffer);
        return true;
    }

    void DebugLog(const std::wstring& msg)
    {
        const std::wstring& path = MutableLogPath();
        if (path.empty())
        {
            return;
        }
        HANDLE h = CreateFileW(path.c_str(), FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
            nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (h == INVALID_HANDLE_VALUE)
        {
            return;
        }
        std::string utf8;
        int needed = WideCharToMultiByte(CP_UTF8, 0, msg.c_str(), -1, nullptr, 0, nullptr, nullptr);
        if (needed > 0)
        {
            utf8.resize(static_cast<size_t>(needed) - 1);
            WideCharToMultiByte(CP_UTF8, 0, msg.c_str(), -1, utf8.data(), needed, nullptr, nullptr);
        }
        if (!utf8.empty())
        {
            utf8.append("\n");
            DWORD written = 0;
            WriteFile(h, utf8.data(), static_cast<DWORD>(utf8.size()), &written, nullptr);
        }
        CloseHandle(h);
    }

    const std::wstring& LogFilePath()
    {
        return MutableLogPath();
    }
}


