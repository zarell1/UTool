#define NOMINMAX
#include <windows.h>
#include <cstdio>
#include <string>
#include "bridge_runtime.h"

int main()
{
    wchar_t tempDirectory[MAX_PATH] = {};
    const DWORD directoryLength = GetTempPathW(MAX_PATH, tempDirectory);
    if (directoryLength == 0 || directoryLength >= MAX_PATH)
    {
        std::fprintf(stderr, "[console-log-test] failed: GetTempPathW\n");
        return 1;
    }

    wchar_t tempFile[MAX_PATH] = {};
    if (!GetTempFileNameW(tempDirectory, L"gcl", 0, tempFile))
    {
        std::fprintf(stderr, "[console-log-test] failed: GetTempFileNameW\n");
        return 1;
    }

    std::string expected = u8"11/04/2026 - 03:34:12 [SERVER] Пример: 2 + 2 = 4\r\n";
    expected += "Unknown command: 123\n";
    expected += u8"Путь: C:\\games\\garrysmod\r\n";
    expected.append(4094, 'x');
    expected += "\r\n";

    HANDLE file = CreateFileW(tempFile, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE)
    {
        DeleteFileW(tempFile);
        std::fprintf(stderr, "[console-log-test] failed: CreateFileW\n");
        return 1;
    }

    DWORD written = 0;
    const BOOL writeOk = WriteFile(file, expected.data(), static_cast<DWORD>(expected.size()), &written, nullptr);
    CloseHandle(file);
    if (!writeOk || written != expected.size())
    {
        DeleteFileW(tempFile);
        std::fprintf(stderr, "[console-log-test] failed: fixture write\n");
        return 1;
    }

    std::string actual;
    const bool readOk = bridge::ReadFileUtf8(tempFile, actual);
    DeleteFileW(tempFile);
    if (!readOk || actual != expected)
    {
        std::fprintf(stderr, "[console-log-test] failed: raw UTF-8/CRLF/long-line round trip\n");
        return 1;
    }

    std::printf("[console-log-test] OK: %zu bytes preserved\n", actual.size());
    return 0;
}
