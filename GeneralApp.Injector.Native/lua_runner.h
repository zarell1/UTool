#pragma once

#include <string>
#include <windows.h>

namespace lua_runner
{
    struct RunResult
    {
        bool ok = false;
        std::wstring error;
        std::wstring method;
        uintptr_t loadstringAddr = 0;
        int loadResult = 0;
        int pcallResult = 0;
    };

    RunResult ExecuteInTarget(const std::string& luaScript);
}
