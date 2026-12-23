#include "state.h"

#include <cstdlib>

// MinGW CRT initializer (runs static constructors and onexit setup). The manual
// mapper does not go through DllMainCRTStartup, so `changer_init` calls this.
extern "C" int _CRT_INIT(HMODULE hModule, DWORD reason, LPVOID reserved);

namespace dsl {

void RunScheduledWork();

namespace {

using ThreadpoolTimerCallback = void (CALLBACK*)(void*, void*, void*);
using CreateThreadpoolTimerFn = void* (WINAPI*)(ThreadpoolTimerCallback, void*, void*);
using SetThreadpoolTimerFn = void (WINAPI*)(void*, void*, DWORD, DWORD);
using CloseThreadpoolTimerFn = void (WINAPI*)(void*);

struct SchedulerTimerApi {
    void* timer = nullptr;
    SetThreadpoolTimerFn set = nullptr;
    CloseThreadpoolTimerFn close = nullptr;
};

void CALLBACK SchedulerTimerProc(void*, void*, void*) {
    RunScheduledWork();
}

bool CreateSchedulerTimer(SchedulerTimerApi& out) {
    HMODULE k32 = GetModuleHandleA(OBF_LIT("kernel32.dll").c_str());
    if (!k32) return false;
    auto create = GetProc<CreateThreadpoolTimerFn>(
        k32, OBF_LIT("CreateThreadpoolTimer").c_str());
    auto set = GetProc<SetThreadpoolTimerFn>(
        k32, OBF_LIT("SetThreadpoolTimer").c_str());
    auto close = GetProc<CloseThreadpoolTimerFn>(
        k32, OBF_LIT("CloseThreadpoolTimer").c_str());
    if (!create || !set) return false;
    void* timer = create(&SchedulerTimerProc, nullptr, nullptr);
    if (!timer) return false;
    out = {timer, set, close};
    return true;
}

void ArmSchedulerTimer(const SchedulerTimerApi& api) {
    // pftDueTime must be non-null: nullptr disarms the timer. Negative FILETIME
    // means "relative, in 100 ns units" (-150 ms), then repeat every 150 ms.
    LARGE_INTEGER due{};
    due.QuadPart = -150LL * 10000LL;
    FILETIME dueFt{};
    dueFt.dwLowDateTime = static_cast<DWORD>(static_cast<uint64_t>(due.QuadPart));
    dueFt.dwHighDateTime = static_cast<DWORD>(static_cast<uint64_t>(due.QuadPart) >> 32);
    api.set(api.timer, &dueFt, 150, 25);
}

uint64_t SplitMix64(uint64_t& x) {
    uint64_t z = (x += 0x9E3779B97F4A7C15ULL);
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
    return z ^ (z >> 31);
}

SRWLOCK g_schedulerLock = SRWLOCK_INIT;
void* g_guardPage = nullptr;

constexpr uint32_t kGuardSlots = 64;
constexpr uint64_t kGuardBase = 0x0000200000000000ULL;

uint64_t PrimordialSeed(DWORD pid) {
    FILETIME create{}, exit{}, kernel{}, user{};
    if (GetProcessTimes(GetCurrentProcess(), &create, &exit, &kernel, &user)) {
        return (static_cast<uint64_t>(create.dwHighDateTime) << 32) | create.dwLowDateTime;
    }
    return static_cast<uint64_t>(pid) ^ 0x9E3779B97F4A7C15ULL;
}

uint64_t GuardCookie(DWORD pid, uint64_t seed) {
    uint64_t s = 0x243F6A8885A308D3ULL ^
                 (static_cast<uint64_t>(pid) * 0x9E3779B97F4A7C15ULL) ^ seed;
    const uint64_t a = SplitMix64(s);
    const uint64_t b = SplitMix64(s);
    return a ^ (b + 0x94D049BB133111EBULL);
}

uint64_t GuardAddress(DWORD pid, uint32_t slot, uint64_t seed) {
    uint64_t s = 0x243F6A8885A308D3ULL ^
                 (static_cast<uint64_t>(pid) * 0x9E3779B97F4A7C15ULL) ^ seed;
    const uint64_t h = SplitMix64(s);
    const uint64_t index = ((h & 0xFFFFu) + slot) & 0xFFFFu;
    return kGuardBase + (index << 16);
}

bool CookieReadableAt(uintptr_t addr, uint64_t cookie) {
    uint64_t value = 0;
    SIZE_T got = 0;
    return ReadProcessMemory(GetCurrentProcess(), reinterpret_cast<const void*>(addr),
                             &value, sizeof(value), &got) &&
           got == sizeof(value) && value == cookie;
}

}  // namespace

// CRT-free per-PID guard without named kernel objects or a shared build RVA:
// both copies probe the same PID-derived 64 KB-aligned slots. Reservations of a
// page are atomic, so the first copy owns a slot and publishes its cookie there;
// a second copy (possibly a different rebuild) finds that cookie and stays inert.
// Returns 0 on fresh acquisition, 2 if already present, 1 on failure.
int AcquireInstanceGuard() {
    const DWORD pid = GetCurrentProcessId();
    const uint64_t seed = PrimordialSeed(pid);
    const uint64_t cookie = GuardCookie(pid, seed);
    // Pagefile-backed section view at a per-process slot: the guard shows up as
    // an anonymous MEM_MAPPED page (not MEM_PRIVATE) and there is no named object.
    HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE,
                                        0, 0x1000, nullptr);
    if (!mapping) return 1;
    for (uint32_t slot = 0; slot < kGuardSlots; slot++) {
        const uintptr_t addr = static_cast<uintptr_t>(GuardAddress(pid, slot, seed));
        void* page = MapViewOfFileEx(mapping, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0x1000,
                                     reinterpret_cast<void*>(addr));
        if (page) {
            if (reinterpret_cast<uintptr_t>(page) != addr) {
                UnmapViewOfFile(page);
                CloseHandle(mapping);
                return 1;
            }
            *reinterpret_cast<volatile uint64_t*>(page) = cookie;
            // The mapped view keeps its own kernel reference to the section.
            CloseHandle(mapping);
            g_guardPage = page;
            return 0;
        }
        // The slot is occupied: either our guard view, a collision, or a
        // concurrent initializer that mapped the view and is about to publish.
        for (int attempt = 0; attempt < 20; attempt++) {
            if (CookieReadableAt(addr, cookie)) {
                CloseHandle(mapping);
                return 2;
            }
            Sleep(1);
        }
    }
    CloseHandle(mapping);
    return 1;
}

void ReleaseInstanceGuard() {
    if (g_guardPage) {
        *reinterpret_cast<volatile uint64_t*>(g_guardPage) = 0;
        UnmapViewOfFile(g_guardPage);
        g_guardPage = nullptr;
    }
}

int Attach(HMODULE hModule) {
    g_module = hModule;

    const wchar_t* appdata = _wgetenv(L"APPDATA");
    const std::string appBase = appdata && appdata[0] ? WideToUtf8(appdata) : std::string(".");
    const std::string modernDir = appBase + OBF_LIT("\\WinCache_4f2a\\");
    const std::string legacyDir = appBase + OBF_LIT("\\dota-skins\\");
    auto dirExists = [](const std::string& path) {
        const std::wstring wide = Utf8ToWide(path);
        const DWORD attrs = wide.empty() ? INVALID_FILE_ATTRIBUTES
                                         : GetFileAttributesW(wide.c_str());
        return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
    };
    // Match launcher `config::app_dir()`: prefer the neutral folder, but keep
    // using the legacy folder if a previous rename failed and it still exists.
    if (!dirExists(modernDir) && dirExists(legacyDir)) g_appDir = legacyDir;
    else g_appDir = modernDir;
    Log("[*] changer.dll attached (PID=%lu) t=%llu", GetCurrentProcessId(), GetTickCount64());

    // The launcher waits for these core modules before mapping, so setup runs
    // synchronously on the init thread with no background thread of our own.
    HMODULE rs = GetModuleHandleA(OBF_LIT("resourcesystem.dll").c_str());
    HMODULE tier0 = GetModuleHandleA(OBF_LIT("tier0.dll").c_str());
    if (!rs || !tier0) {
        Log("[-] resourcesystem.dll / tier0.dll not loaded");
        return 1;
    }
    g_Purge = GetProc<PurgeFn>(tier0, OBF_LIT("?Purge@CBufferString@@QEAAXH@Z").c_str());
    if (!g_Purge) {
        Log("[-] CBufferString::Purge not found in tier0.dll");
        return 1;
    }

    // Create the scheduler timer before installing hooks so any failure returns
    // cleanly before patching game code; arming it afterwards cannot fail.
    SchedulerTimerApi timerApi{};
    if (!CreateSchedulerTimer(timerApi)) {
        Log("[-] Threadpool timer unavailable");
        return 1;
    }

    (void)SessionIpcPrefix();
    if (!LoadStartupConfig()) {
        Log("[*] No config yet, waiting for the launcher");
    }

    if (!SetupResourceHooks(rs)) {
        if (timerApi.close) timerApi.close(timerApi.timer);
        return 1;
    }

    // Modules that are already loaded are wired now; late-loading ones are
    // picked up by the periodic threadpool timer.
    if (HMODULE ms = GetModuleHandleA(OBF_LIT("meshsystem.dll").c_str())) SetupMeshHooks(ms);
    ResolveItemHosts();
    SetupPanoramaHook();
    ArmSchedulerTimer(timerApi);
    return 0;
}

// Periodic work runs from a system threadpool timer (no file I/O on game
// threads, and hook callbacks stay minimal).
void RunScheduledWork() {
    if (!TryAcquireSRWLockExclusive(&g_schedulerLock)) return;
    if (!MeshCpuHooked()) {
        if (HMODULE ms = GetModuleHandleA(OBF_LIT("meshsystem.dll").c_str())) SetupMeshHooks(ms);
    }
    if (!g_itemHostsReady.load(std::memory_order_acquire)) {
        ResolveItemHosts();
    }
    if (!g_OrigRunScript) {
        SetupPanoramaHook();
    }
    ConfigTick();
    EquipsTick();
    ReleaseSRWLockExclusive(&g_schedulerLock);
}

}  // namespace dsl

// Manual-map entry point called by the launcher with a pointer to dsl::ManualMapInfo.
// Exit codes:
//   0 = attached
//   1 = invalid argument or instance guard failed (pre-CRT; image safe to free)
//   2 = already attached in this PID (pre-CRT; image safe to free)
//   5 = _CRT_INIT failed
//   6 = Attach failed
// No RtlAddFunctionTable: the image is never registered in ntdll's dynamic
// function-table list. Dota's engine modules ship without C++ exception/SEH
// import machinery, so callbacks never throw across our frames; crash paths
// terminate the same way they would without unwind data.
extern "C" __declspec(dllexport) DWORD WINAPI changer_init(LPVOID param) {
    const auto* info = static_cast<const dsl::ManualMapInfo*>(param);
    if (!info || !info->image_base) return 1;

    const int guardStatus = dsl::AcquireInstanceGuard();
    if (guardStatus != 0) return static_cast<DWORD>(guardStatus);

    HMODULE self = reinterpret_cast<HMODULE>(static_cast<uintptr_t>(info->image_base));
    dsl::g_module = self;
    dsl::SetManualResourceDirectory(
        reinterpret_cast<uint8_t*>(static_cast<uintptr_t>(info->image_base)),
        info->resource_rva, info->resource_size);
    if (!_CRT_INIT(self, DLL_PROCESS_ATTACH, nullptr)) {
        dsl::ReleaseInstanceGuard();
        return 5;
    }

    const int rc = dsl::Attach(self);
    if (rc != 0) {
        dsl::ReleaseInstanceGuard();
        return 6;
    }
    return 0;
}

// Loader fallback only. The launcher maps the image manually and calls
// `changer_init`, so no thread is ever created from inside DllMain.
BOOL APIENTRY DllMain(HMODULE hModule, DWORD reason, LPVOID lpvReserved) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hModule);
    }
    return TRUE;
}
