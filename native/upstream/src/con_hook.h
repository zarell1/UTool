#pragma once

#include <cstdint>

namespace console_hook
{
    // Capture through individually resolved tier0 formatted-print exports.
    // Partial installation is allowed; this is not a full-console guarantee.
    void SetOutputFile(const wchar_t* path);
    // Call before Install; only the pinned tier0 SHA enables exact .text fallback.
    void SetSessionMetadata(const char* tier0Sha256);
    bool Install();
    void Uninstall();
    bool IsInstalled();
    uint64_t GetLineCount();
    int GetHookedCount();
    const char* GetHookedNames();
}

