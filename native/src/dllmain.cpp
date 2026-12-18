#include "state.h"

#include <cstdlib>

namespace dsl {

namespace {

void SpawnDetachedThread(LPTHREAD_START_ROUTINE fn) {
    if (HANDLE th = CreateThread(nullptr, 0, fn, nullptr, 0, nullptr)) {
        CloseHandle(th);
    }
}

DWORD WINAPI WaitMeshHooks(LPVOID) {
    if (HMODULE ms = WaitForModule("meshsystem.dll", 30000)) SetupMeshHooks(ms);
    return 0;
}

DWORD WINAPI MainThread(LPVOID) {
    const wchar_t* appdata = _wgetenv(L"APPDATA");
    g_appDir = (appdata && appdata[0] ? WideToUtf8(appdata) : std::string(".")) + "\\dota-skins\\";
    LogInit(g_appDir);
    Log("[*] changer.dll attached (PID=%lu) t=%llu", GetCurrentProcessId(), GetTickCount64());

    HMODULE rs = WaitForModule("resourcesystem.dll", 60000);
    HMODULE tier0 = GetModuleHandleA("tier0.dll");
    if (!rs || !tier0) {
        Log("[-] resourcesystem.dll / tier0.dll not loaded");
        return 1;
    }

    g_Purge = GetProc<PurgeFn>(tier0, "?Purge@CBufferString@@QEAAXH@Z");
    if (!g_Purge) {
        Log("[-] CBufferString::Purge not found in tier0.dll");
        return 1;
    }

    // Pre-initialize the IPC token on MainThread before installing logging hooks so
    // `LoadLibraryExA("bcrypt.dll")` never runs lazily from inside a `tier0!Msg` hook.
    (void)SessionIpcPrefix();

    const std::string cfg = g_appDir + "model_swap.cfg";
    LoadQuickCatalog(g_appDir + "equip_catalog.cfg");
    if (!LoadConfig(cfg)) {
        Log("[*] No config at %s yet, waiting for the launcher", cfg.c_str());
    }

    if (!SetupResourceHooks(rs)) return 1;
    SpawnDetachedThread(WatchConfig);
    if (HMODULE ms = GetModuleHandleA("meshsystem.dll")) {
        SetupMeshHooks(ms);
    } else {
        SpawnDetachedThread(WaitMeshHooks);
    }

    SpawnDetachedThread(HookPanorama);
    SpawnDetachedThread(WriteEquips);
    SpawnDetachedThread(ResolveItemHosts);
    return 0;
}

}  // namespace

}  // namespace dsl

BOOL APIENTRY DllMain(HMODULE hModule, DWORD reason, LPVOID lpvReserved) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hModule);
        dsl::g_module = hModule;
        dsl::g_shutdownEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        dsl::g_equipsEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        HANDLE th = CreateThread(nullptr, 0, dsl::MainThread, nullptr, 0, nullptr);
        if (th) CloseHandle(th);
    } else if (reason == DLL_PROCESS_DETACH) {
        if (dsl::g_shutdownEvent) SetEvent(dsl::g_shutdownEvent);
        // Never acquire locks or close handles still used by worker threads under the loader lock.
        if (!lpvReserved) {
            if (dsl::g_equipsEvent) SetEvent(dsl::g_equipsEvent);
        }
    }
    return TRUE;
}
