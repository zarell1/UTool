#pragma once

#include <string>
#include <windows.h>

namespace heartbeat
{
    // Стадии, через которые проходит подключаемый модуль. C# читает их, чтобы
    // показать честный статус (LoadLibrary OK ≠ Lua выполнен).
    //   attached   — DLL загружена в процесс.
    //   resolving  — ищем luaL_loadstring/lua_pcall.
    //   no_api     — Lua-экспорты не найдены.
    //   no_state   — нет валидного lua_State (нельзя выполнить из этого потока).
    //   loading    — вызвали luaL_loadstring.
    //   calling    — вызвали lua_pcall.
    //   ready      — payload выполнен успешно.
    //   failed     — payload упал (error заполнен).
    struct Status
    {
        const char* stage = "attached";
        bool ok = false;
        const char* method = "";
        const char* error = "";
        long long loadResult = 0;
        long long pcallResult = 0;
        long long updatedAtUtc = 0; // FILETIME ticks (100-ns от 1601)
    };

    // Возвращает путь к heartbeat-файлу для текущего процесса:
    //   %LocalAppData%\UTool\bridge\heartbeat_<pid>.json
    std::wstring PathForCurrentProcess();

    // Записывает статус в JSON. Потокобезопасно (внутри мьютекс).
    void Write(const Status& status);
}
