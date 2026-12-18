#pragma once

#include <string>
#include <vector>
#include <windows.h>

namespace module_enum
{
    struct ModuleInfo
    {
        HMODULE handle;
        std::wstring name;
        void* base;
        size_t size;
    };

    bool CollectProcessModules(std::vector<ModuleInfo>& out);
    bool FindExport(const std::vector<ModuleInfo>& modules, const char* exportName, void*& outAddress, std::wstring* outModule = nullptr);
    bool FindExportAny(const std::vector<ModuleInfo>& modules, const char* const* candidates, size_t candidateCount, void*& outAddress, std::string* outMatchedName = nullptr, std::wstring* outModule = nullptr);
}


