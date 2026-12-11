#include "state.h"

#include <cstdlib>

namespace dsl {

namespace {

DWORD WINAPI WaitMeshHooks(LPVOID) {
    if (HMODULE ms = WaitForModule("meshsystem.dll", 30000)) SetupMeshHooks(ms);
    return 0;
}

DWORD WINAPI MainThread(LPVOID) {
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

    const std::string cfg = g_appDir + "model_swap.cfg";
    LoadQuickCatalog(g_appDir + "equip_catalog.cfg");
    if (!LoadConfig(cfg)) {
        Log("[*] No config at %s yet, waiting for the launcher", cfg.c_str());
    }
    CreateThread(nullptr, 0, WatchConfig, nullptr, 0, nullptr);

    if (!SetupResourceHooks(rs)) return 1;
    if (HMODULE ms = GetModuleHandleA("meshsystem.dll")) {
        SetupMeshHooks(ms);
    } else {
        CreateThread(nullptr, 0, WaitMeshHooks, nullptr, 0, nullptr);
    }

    CreateThread(nullptr, 0, HookPanorama, nullptr, 0, nullptr);
    CreateThread(nullptr, 0, WriteEquips, nullptr, 0, nullptr);
    CreateThread(nullptr, 0, ResolveItemHosts, nullptr, 0, nullptr);
    return 0;
}

}  // namespace

}  // namespace dsl

BOOL APIENTRY DllMain(HMODULE hModule, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hModule);
        dsl::g_module = hModule;
        dsl::g_shutdownEvent = CreateEventA(nullptr, TRUE, FALSE, nullptr);
        dsl::g_equipsEvent = CreateEventA(nullptr, FALSE, FALSE, nullptr);

        const char* appdata = getenv("APPDATA");
        dsl::g_appDir = std::string(appdata ? appdata : ".") + "\\dota-skins\\";
        dsl::LogInit(dsl::g_appDir);
        dsl::Log("[*] changer.dll attached (PID=%lu) t=%llu",
                 GetCurrentProcessId(), GetTickCount64());
        CreateThread(nullptr, 0, dsl::MainThread, nullptr, 0, nullptr);
    } else if (reason == DLL_PROCESS_DETACH) {
        if (dsl::g_shutdownEvent) SetEvent(dsl::g_shutdownEvent);
        dsl::LogShutdown();
    }
    return TRUE;
}
