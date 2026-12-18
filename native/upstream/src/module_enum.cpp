#include "module_enum.h"
#include <psapi.h>
#include <cstring>

namespace module_enum
{
    bool CollectProcessModules(std::vector<ModuleInfo>& out)
    {
        out.clear();
        HANDLE process = GetCurrentProcess();
        DWORD needed = 0;
        HMODULE handles[1024] = {};

        if (!EnumProcessModules(process, handles, sizeof(handles), &needed))
        {
            return false;
        }

        const size_t count = std::min<size_t>(needed / sizeof(HMODULE), 1024);
        for (size_t i = 0; i < count; ++i)
        {
            MODULEINFO info{};
            if (!GetModuleInformation(process, handles[i], &info, sizeof(info)))
            {
                continue;
            }
            wchar_t nameBuf[MAX_PATH] = {};
            if (!GetModuleBaseNameW(process, handles[i], nameBuf, MAX_PATH))
            {
                continue;
            }
            ModuleInfo mi;
            mi.handle = handles[i];
            mi.name = nameBuf;
            mi.base = info.lpBaseOfDll;
            mi.size = info.SizeOfImage;
            out.push_back(mi);
        }
        return !out.empty();
    }

    static const char* TryGetExportName(const IMAGE_EXPORT_DIRECTORY* dir, DWORD rva, const void* moduleBase)
    {
        const DWORD* names = reinterpret_cast<const DWORD*>(static_cast<const uint8_t*>(moduleBase) + dir->AddressOfNames);
        const WORD* ords = reinterpret_cast<const WORD*>(static_cast<const uint8_t*>(moduleBase) + dir->AddressOfNameOrdinals);
        const DWORD* funcs = reinterpret_cast<const DWORD*>(static_cast<const uint8_t*>(moduleBase) + dir->AddressOfFunctions);
        for (DWORD i = 0; i < dir->NumberOfNames; ++i)
        {
            const char* name = reinterpret_cast<const char*>(static_cast<const uint8_t*>(moduleBase) + names[i]);
            if (funcs[ords[i]] == rva)
            {
                return name;
            }
        }
        return nullptr;
    }

    bool FindExport(const std::vector<ModuleInfo>& modules, const char* exportName, void*& outAddress, std::wstring* outModule)
    {
        const char* names[] = { exportName };
        return FindExportAny(modules, names, 1, outAddress, nullptr, outModule);
    }

    bool FindExportAny(const std::vector<ModuleInfo>& modules, const char* const* candidates, size_t candidateCount, void*& outAddress, std::string* outMatchedName, std::wstring* outModule)
    {
        for (const auto& mod : modules)
        {
            const uint8_t* base = static_cast<const uint8_t*>(mod.base);
            if (!base || mod.size < sizeof(IMAGE_DOS_HEADER))
            {
                continue;
            }
            const auto* dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(base);
            if (dos->e_magic != IMAGE_DOS_SIGNATURE)
            {
                continue;
            }
            if (dos->e_lfanew <= 0 || static_cast<size_t>(dos->e_lfanew) + sizeof(IMAGE_NT_HEADERS) > mod.size)
            {
                continue;
            }
            const auto* nt = reinterpret_cast<const IMAGE_NT_HEADERS*>(base + dos->e_lfanew);
            if (nt->Signature != IMAGE_NT_SIGNATURE)
            {
                continue;
            }
            const IMAGE_DATA_DIRECTORY& expDir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT];
            if (expDir.VirtualAddress == 0 || expDir.Size == 0)
            {
                continue;
            }
            if (static_cast<size_t>(expDir.VirtualAddress) + sizeof(IMAGE_EXPORT_DIRECTORY) > mod.size)
            {
                continue;
            }
            const auto* dir = reinterpret_cast<const IMAGE_EXPORT_DIRECTORY*>(base + expDir.VirtualAddress);
            const DWORD* nameRVAs = reinterpret_cast<const DWORD*>(base + dir->AddressOfNames);
            for (DWORD i = 0; i < dir->NumberOfNames; ++i)
            {
                if (static_cast<size_t>(dir->AddressOfNames) + i * sizeof(DWORD) >= mod.size)
                {
                    break;
                }
                const char* name = reinterpret_cast<const char*>(base + nameRVAs[i]);
                for (size_t k = 0; k < candidateCount; ++k)
                {
                    if (_stricmp(name, candidates[k]) == 0)
                    {
                        const WORD* ords = reinterpret_cast<const WORD*>(base + dir->AddressOfNameOrdinals);
                        const DWORD* funcs = reinterpret_cast<const DWORD*>(base + dir->AddressOfFunctions);
                        if (static_cast<size_t>(dir->AddressOfNameOrdinals) + i * sizeof(WORD) >= mod.size) break;
                        if (static_cast<size_t>(dir->AddressOfFunctions) + ords[i] * sizeof(DWORD) >= mod.size) break;
                        DWORD rva = funcs[ords[i]];
                        outAddress = const_cast<uint8_t*>(base) + rva;
                        if (outMatchedName) *outMatchedName = name;
                        if (outModule) *outModule = mod.name;
                        return true;
                    }
                }
            }
        }
        return false;
    }
}


