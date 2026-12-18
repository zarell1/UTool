#pragma once

#include <string>
#include <windows.h>

namespace bridge
{
    bool ReadFileUtf8(const std::wstring& path, std::string& out);
    void DebugLog(const std::wstring& msg);
    const std::wstring& LogFilePath();
}


