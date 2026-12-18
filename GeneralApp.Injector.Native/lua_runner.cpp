#include "lua_runner.h"

#include <memory>

#ifdef UTOOL_X86
#define UTOOL_THISCALL __thiscall
#else
#define UTOOL_THISCALL
#endif

namespace
{
    constexpr size_t kLuaRunStringIndex = 94;
    constexpr size_t kLuaAddThreadedCallIndex = 126;
    constexpr unsigned char kClientRealm = 0;

    using CreateInterfaceFn = void* (*)(const char*, int*);
    using RunStringFn = bool (UTOOL_THISCALL*)(void*, const char*, const char*, const char*, bool, bool);
    using AddThreadedCallFn = int (UTOOL_THISCALL*)(void*, void*);

    class LuaSharedInterface
    {
    public:
        virtual ~LuaSharedInterface() = 0;
        virtual void Init(void*, bool, void*, void*) = 0;
        virtual void Shutdown() = 0;
        virtual void DumpStats() = 0;
        virtual void* CreateLuaInterface(unsigned char, bool) = 0;
        virtual void CloseLuaInterface(void*) = 0;
        virtual void* GetLuaInterface(unsigned char) = 0;
    };

    template <typename T>
    T VTableFunction(void* instance, size_t index)
    {
        if (!instance) return nullptr;
        auto table = *reinterpret_cast<void***>(instance);
        return table ? reinterpret_cast<T>(table[index]) : nullptr;
    }

    class LuaExecutionCall
    {
    public:
        LuaExecutionCall(void* luaInterface, std::string script, HANDLE completed)
            : luaInterface_(luaInterface), script_(std::move(script)), completed_(completed)
        {
        }

        virtual void Init()
        {
        }

        virtual void Run(void*)
        {
            auto runString = VTableFunction<RunStringFn>(luaInterface_, kLuaRunStringIndex);
            ok_ = runString && runString(
                luaInterface_,
                "utool_bridge",
                "",
                script_.c_str(),
                true,
                true);
            SetEvent(completed_);
        }

        bool ok_ = false;

    private:
        void* luaInterface_;
        std::string script_;
        HANDLE completed_;
    };
}

namespace lua_runner
{
    RunResult ExecuteInTarget(const std::string& luaScript)
    {
        RunResult result;

        HMODULE luaSharedModule = GetModuleHandleW(L"lua_shared.dll");
        if (!luaSharedModule)
        {
            result.error = L"lua_shared.dll is not loaded";
            return result;
        }

        auto createInterface = reinterpret_cast<CreateInterfaceFn>(
            GetProcAddress(luaSharedModule, "CreateInterface"));
        if (!createInterface)
        {
            result.error = L"CreateInterface export is unavailable";
            return result;
        }

        int returnCode = 0;
        auto luaShared = static_cast<LuaSharedInterface*>(
            createInterface("LUASHARED003", &returnCode));
        if (!luaShared)
        {
            result.error = L"LUASHARED003 interface is unavailable";
            return result;
        }

        void* clientLua = nullptr;
        for (int attempt = 0; attempt < 120 && !clientLua; ++attempt)
        {
            clientLua = luaShared->GetLuaInterface(kClientRealm);
            if (!clientLua) Sleep(500);
        }
        if (!clientLua)
        {
            result.method = L"LUASHARED003";
            result.error = L"Client Lua interface was not initialized within 60 seconds";
            return result;
        }

        auto addThreadedCall = VTableFunction<AddThreadedCallFn>(
            clientLua, kLuaAddThreadedCallIndex);
        if (!addThreadedCall)
        {
            result.method = L"LUASHARED003/client";
            result.error = L"AddThreadedCall is unavailable";
            return result;
        }

        HANDLE completed = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!completed)
        {
            result.error = L"CreateEvent failed";
            return result;
        }

        auto call = std::make_unique<LuaExecutionCall>(
            clientLua, luaScript, completed);
        addThreadedCall(clientLua, call.get());

        DWORD waitResult = WaitForSingleObject(completed, 10000);
        CloseHandle(completed);
        if (waitResult != WAIT_OBJECT_0)
        {
            // GMod owns the queued call until it runs. Leaking on timeout is safer
            // than freeing memory still referenced by the game.
            call.release();
            result.method = L"LUASHARED003/client/AddThreadedCall";
            result.error = L"Timed out waiting for the main Lua thread";
            return result;
        }

        result.ok = call->ok_;
        result.method = L"LUASHARED003/client/AddThreadedCall/RunString";
        if (!result.ok)
        {
            result.error = L"ILuaInterface::RunString rejected the payload";
        }
        return result;
    }
}
