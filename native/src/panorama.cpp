#include "state.h"
#include "hook.h"

#include <psapi.h>
#include <cstdio>
#include <cstring>
#include <unordered_map>

namespace dsl {

RunScriptFn g_OrigRunScript = nullptr;
thread_local bool t_inOurScript = false;
void* g_uiEngine = nullptr;
void* g_injectPanel = nullptr;
void* g_loopPanels[2] = {nullptr, nullptr};
const char* const kLoopNames[2] = {"dash", "hud"};
volatile LONG g_glowsSent[2] = {-1, -1};

namespace {

using Var8Fn = uint64_t (*)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);
Var8Fn g_OrigMsg = nullptr;
Var8Fn g_OrigLog = nullptr;
Var8Fn g_OrigLogDirect = nullptr;

std::string g_panoramaJs;
std::unordered_map<void*, ULONGLONG> g_lastInject;

constexpr uint8_t kRunScriptProlog[] = {
    0x4C, 0x89, 0x4C, 0x24, 0x20, 0x4C, 0x89, 0x44, 0x24, 0x18,
    0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x56, 0x57
};

uint8_t* FindRunScript(HMODULE mod) {
    static constexpr char kName[] = "CUIEngine::RunScript (compile+run)";
    MODULEINFO mi{};
    if (!GetModuleInformation(GetCurrentProcess(), mod, &mi, sizeof(mi))) return nullptr;
    auto* base = static_cast<uint8_t*>(mi.lpBaseOfDll);
    const size_t size = mi.SizeOfImage;
    uint8_t* str = nullptr;
    for (size_t i = 0; i + sizeof(kName) <= size; i++) {
        if (memcmp(base + i, kName, sizeof(kName)) == 0) {
            str = base + i;
            break;
        }
    }
    if (!str) return nullptr;
    for (size_t i = 0; i + 7 <= size; i++) {
        uint8_t* p = base + i;
        if (p[0] != 0x48 || p[1] != 0x8D || p[2] != 0x0D) continue;
        if (p + 7 + *reinterpret_cast<int32_t*>(p + 3) != str) continue;
        for (size_t back = 0; back < 0x200 && p - back >= base; back++) {
            uint8_t* f = p - back;
            if (memcmp(f, kRunScriptProlog, sizeof(kRunScriptProlog)) == 0) return f;
        }
        return nullptr;
    }
    return nullptr;
}

void HookedRunScript(void* engine, void* panel, const char* script, const char* path, uint64_t lineCol) {
    g_OrigRunScript(engine, panel, script, path, lineCol);
    if (t_inOurScript || !panel || g_panoramaJs.empty()) return;

    const ULONGLONG now = GetTickCount64();
    auto last = g_lastInject.find(panel);
    if (last != g_lastInject.end() && now - last->second < 5000) return;
    if (g_lastInject.size() > 4096) {
        for (auto it = g_lastInject.begin(); it != g_lastInject.end();) {
            it = (now - it->second > 60000) ? g_lastInject.erase(it) : std::next(it);
        }
    }
    g_lastInject[panel] = now;
    t_inOurScript = true;
    g_uiEngine = engine;
    g_injectPanel = panel;

    std::string lang;
    {
        SharedLock lock(g_rulesLock);
        lang = g_lang;
    }
    const char* texts = (lang == "en")
        ? "DSLTxt = { gemOwn: \"The item's own gem\", gemNote: \"Only you see the gem: the item on your account does not change.\", ethNone: \"No ethereal gem\", ethColor: \"COLOR\", ethColorDefault: \"Default color\", kinNone: \"Remove gem\", addGem: \"ADD GEM\", replaceGem: \"REPLACE GEM\" };"
        : "DSLTxt = { gemOwn: \"Свой самоцвет предмета\", gemNote: \"Самоцвет видите только вы: предмет на аккаунте не меняется.\", ethNone: \"Без потустороннего самоцвета\", ethColor: \"ЦВЕТ\", ethColorDefault: \"Стандартный цвет\", kinNone: \"Убрать самоцвет\", addGem: \"ДОБАВИТЬ САМОЦВЕТ\", replaceGem: \"ЗАМЕНИТЬ САМОЦВЕТ\" };";
    g_OrigRunScript(engine, panel, texts, "dota_skins_lang.js", 0);
    g_OrigRunScript(engine, panel, g_panoramaJs.c_str(), "dota_skins_pick.js", 0);
    g_injectPanel = nullptr;
    t_inOurScript = false;
}

bool CheckDslMessage(const char* msg) {
    if (!msg) return false;
    const char* p = strstr(msg, "DSL_");
    if (!p) {
        if (strstr(msg, "SetPreview")) Log("[ui] %.600s", msg);
        return false;
    }
    if (!g_mainThread) g_mainThread = GetCurrentThreadId();
    const int kind = strstr(p, " hud") ? kHud : kDash;
    std::string_view sv(p);

    if (ConsumePrefix(sv, "DSL_TICK")) {
        size_t bar = sv.find('|');
        const bool blocked = (bar == std::string_view::npos || bar + 1 >= sv.size() || sv[bar + 1] != '0');
        SetTextInputState(kind, blocked);
        if (kind == (g_inMenu ? kDash : kHud) && CurrentUiState() != kUiLoading) {
            InventoryTick(kind);
            ApplyQuickRequests(kind);
            WeatherTick();
            HudSkinTick();
            ShaderTick();
        }
        if (g_inMenu) {
            if (kind == kDash && ReconcileQuickNow()) MaybeSendQuick(kDash, true);
            if (kind == kDash) RunPreloads();
            if (kind == kDash) PersonaTick(kDash);
            if (kind == kDash) MaybeRefreshPreview();
            MaybeSendGlows(kind);
        } else {
            if (kind == kHud) MaybeTaunt();
            if (kind == kHud) PersonaTick(kHud);
            if (kind == kHud && ReconcileQuickNow()) MaybeSendQuick(kHud, true);
            if (kind == kHud && CurrentUiState() != kUiLoading) {
                MatchParticlePreloadTick();
                MaybeRefreshAbilityIcons(kHud);
            }
            if (kind == kHud) MaybeRunDebugScript(kHud);
        }
    } else if (ConsumePrefix(sv, "DSL_HERO ")) {
        SetLocalHero(std::string(sv).c_str());
    } else if (ConsumePrefix(sv, "DSL_PICKED ")) {
        SetLocalNpc(std::string(sv).c_str());
    } else if (ConsumePrefix(sv, "DSL_PREGAME")) {
        LONG v = (sv.size() >= 2 && sv[1] == '1') ? 1 : 0;
        if (InterlockedExchange(&g_preGame, v) != v) {
            Log("[*] %s", v ? "Pre-game: live persona preview enabled"
                            : "In match: persona models resolved by resource name");
        }
    } else if (ConsumePrefix(sv, "DSL_GTICK")) {
        if (kind == (g_inMenu ? kDash : kHud)) MaybeSendQuick(kind);
        MaybeSendGlows(kind);
        if (kind != (g_inMenu ? kDash : kHud)) return true;
        if (CurrentUiState() == kUiLoading) return true;
        RunWorldTick(kind);
    } else if (ConsumePrefix(sv, "DSL_LOOP")) {
        if (g_injectPanel) {
            g_loopPanels[kind] = g_injectPanel;
            g_glowsSent[kind] = -1;
            ResetQuickLoopState(kind);
            ResetParticlesLoopState(kind);
        }
    } else if (ConsumePrefix(sv, "DSL_PICK")) {
        const ULONGLONG pickedAt = NextPickTick();
        std::string clean;
        if (!sv.empty() && sv[0] == ' ') {
            clean.assign(sv.substr(1));
            size_t end = clean.find("\t@dsl_end");
            if (end != std::string::npos) clean.resize(end);
        }
        const char* payload = clean.empty() ? nullptr : clean.c_str();
        int resolved = 0;
        QuickEquipped(payload, pickedAt, &resolved);
        PersonaPicked(payload);
        std::string known;
        if (payload && resolved > 0 && atoi(payload) == 0) {
            const char* labels = strchr(payload, '|');
            known = std::to_string(resolved) + (labels ? labels : "");
        }
        RecordPick(known.empty() ? (payload ? payload : "") : known.c_str(), pickedAt);
    } else if (ConsumePrefix(sv, "DSL_MENU")) {
        LONG v = (sv.size() >= 2 && sv[1] == '1') ? 1 : 0;
        if (InterlockedExchange(&g_inMenu, v) != v) {
            OnParticlesMenuChanged(v != 0);
            OnGameplayMenuChanged(v != 0);
            {
                UniqueLock lock(g_rulesLock);
                g_localNpc.clear();
            }
            InterlockedExchange(&g_localHeroId, 0);
            InterlockedExchange(&g_preGame, 1);
            Log("[*] %s", v ? "In menu: resource lookup swap active" : "In game: file-read swap active");
        }
    } else if (ConsumePrefix(sv, "DSL_LOG")) {
        Log("[js] %.3800s", std::string(sv).c_str());
    } else {
        return false;
    }
    return true;
}

void FormatInto(char* buf, size_t n, const char* fmt,
                uint64_t a, uint64_t b, uint64_t c, uint64_t d, uint64_t e) {
    buf[0] = 0;
    if (!fmt || IsBadReadPtr(fmt, 1)) return;
    if (!strstr(fmt, "%")) {
        snprintf(buf, n, "%s", fmt);
        return;
    }
    if (strcmp(fmt, "%s") == 0 || strcmp(fmt, "%s\n") == 0) {
        const char* s = reinterpret_cast<const char*>(a);
        if (s && !IsBadReadPtr(s, 1)) snprintf(buf, n, "%s", s);
        return;
    }
    snprintf(buf, n, fmt, a, b, c, d, e);
}

uint64_t HookedMsg(uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
                   uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7) {
    char buf[4096];
    FormatInto(buf, sizeof(buf), reinterpret_cast<const char*>(a0), a1, a2, a3, a4, a5);
    if (CheckDslMessage(buf)) return 0;
    return g_OrigMsg(a0, a1, a2, a3, a4, a5, a6, a7);
}

uint64_t HookedLog(uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
                   uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7) {
    char buf[4096];
    FormatInto(buf, sizeof(buf), reinterpret_cast<const char*>(a2), a3, a4, a5, a6, a7);
    if (CheckDslMessage(buf)) return 0;
    return g_OrigLog(a0, a1, a2, a3, a4, a5, a6, a7);
}

uint64_t HookedLogDirect(uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
                         uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7) {
    const char* m = reinterpret_cast<const char*>(a3);
    if (m && !IsBadReadPtr(m, 1) && CheckDslMessage(m)) return 0;
    return g_OrigLogDirect(a0, a1, a2, a3, a4, a5, a6, a7);
}

}  // namespace

void MaybeSendGlows(int kind) {
    const LONG v = g_glowsVersion;
    void* panel = g_loopPanels[kind];
    if (v == g_glowsSent[kind] || !g_uiEngine || !panel || !g_OrigRunScript) return;
    g_glowsSent[kind] = v;

    std::string script;
    {
        SharedLock lock(g_glowsLock);
        script = "if (typeof DSLSetGlows === 'function') DSLSetGlows(" + g_glowsJs + ");"
                 "if (typeof DSLSetGems === 'function') DSLSetGems(" + g_gemColorsJs + "," + g_gemPicksJs + "," + g_gemItemsJs + ");"
                 "if (typeof DSLSetEthereals === 'function') DSLSetEthereals(" + g_ethGemsJs + "," + g_ethPicksJs + ");"
                 "if (typeof DSLSetKinetics === 'function') DSLSetKinetics(" + g_kinGemsJs + "," + g_kinPicksJs + ");";
    }
    {
        SharedLock lock(g_personaLock);
        script += "DSLDressed = " + g_dressedJs + ";";
    }

    Log("[*] Sending item glows to the game UI (%s)", kLoopNames[kind]);
    t_inOurScript = true;
    const std::string name = std::string("dota_skins_table_") + kLoopNames[kind] + "_" + std::to_string(v) + ".js";
    g_OrigRunScript(g_uiEngine, panel, script.c_str(), name.c_str(), 0);
    t_inOurScript = false;
}

void MaybeRunDebugScript(int kind) {
    static FILETIME last{};
    static ULONGLONG checked = 0;
    if (GetTickCount64() - checked < 500) return;
    checked = GetTickCount64();
    void* panel = g_loopPanels[kind];
    if (!g_uiEngine || !panel || !g_OrigRunScript) return;

    const std::string path = g_appDir + "debug_run.js";
    WIN32_FILE_ATTRIBUTE_DATA data;
    if (!GetFileAttributesExA(path.c_str(), GetFileExInfoStandard, &data)) return;
    if (CompareFileTime(&data.ftLastWriteTime, &last) == 0) return;
    const bool first = (last.dwLowDateTime == 0 && last.dwHighDateTime == 0);
    last = data.ftLastWriteTime;
    if (first) return;

    FILE* f = fopen(path.c_str(), "rb");
    if (!f) return;
    std::string script;
    char buf[4096];
    size_t n = 0;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) script.append(buf, n);
    fclose(f);

    static int runs = 0;
    const std::string name = "dota_skins_debug_" + std::to_string(++runs) + ".js";
    Log("[*] Debug script %d (%zu bytes)", runs, script.size());
    t_inOurScript = true;
    g_OrigRunScript(g_uiEngine, panel, script.c_str(), name.c_str(), 0);
    t_inOurScript = false;
}

void MaybeRefreshPreview() {
    MaybeRunDebugScript();
    bool quickPending = false;
    {
        SharedLock lock(g_quickLock);
        quickPending = !g_quickPicks.empty();
    }
    if (quickPending) return;

    static LONG lastSubs = 0;
    static ULONGLONG lastLog = 0;
    const LONG subs = g_substituted;
    if (subs != lastSubs && GetTickCount64() - lastLog >= 1000) {
        Log("[*] Substituted %ld model lookups", subs - lastSubs);
        lastSubs = subs;
        lastLog = GetTickCount64();
    }

    static bool modelsRefreshed = false;
    void* panel = g_loopPanels[kDash];
    if (!g_refreshPending || !g_uiEngine || !panel || !g_OrigRunScript) return;
    if (InterlockedCompareExchange(&g_refreshPending, 1, 1) == 1 && modelsRefreshed) modelsRefreshed = false;

    const bool all = PreloadsDone();
    if (!all && (modelsRefreshed || !ModelsDone())) return;
    if (all) {
        InterlockedExchange(&g_refreshPending, 0);
        Log("[*] Replacements loaded, refreshing preview");
    } else {
        InterlockedExchange(&g_refreshPending, 2);
        modelsRefreshed = true;
        Log("[*] Models loaded, refreshing preview (effects still loading)");
    }

    static int refreshes = 0;
    const std::string name = "dota_skins_refresh_" + std::to_string(++refreshes) + ".js";
    t_inOurScript = true;
    g_OrigRunScript(g_uiEngine, panel, "if (typeof DSLRefresh === 'function') DSLRefresh();", name.c_str(), 0);
    t_inOurScript = false;
}

DWORD WINAPI HookPanorama(LPVOID) {
    g_panoramaJs = LoadEmbeddedResource(g_module, kPanoramaJsResId);
    if (g_panoramaJs.empty()) {
        Log("[-] Embedded panorama_ui.js resource not found");
        return 1;
    }

    HMODULE pano = WaitForModule("panorama.dll", 120000);
    if (!pano) {
        Log("[-] panorama.dll not loaded, in-game UI disabled");
        return 1;
    }
    uint8_t* target = FindRunScript(pano);
    if (!target || !InstallHook(target, reinterpret_cast<void*>(&HookedRunScript),
                                reinterpret_cast<void**>(&g_OrigRunScript))) {
        Log("[-] CUIEngine::RunScript not found, in-game UI disabled");
        return 1;
    }
    int n = PatchImport(pano, "tier0.dll", "Msg", reinterpret_cast<void*>(&HookedMsg), reinterpret_cast<void**>(&g_OrigMsg))
          + PatchImport(pano, "tier0.dll", "LoggingSystem_Log", reinterpret_cast<void*>(&HookedLog), reinterpret_cast<void**>(&g_OrigLog))
          + PatchImport(pano, "tier0.dll", "LoggingSystem_LogDirect", reinterpret_cast<void*>(&HookedLogDirect), reinterpret_cast<void**>(&g_OrigLogDirect));
    Log("[+] Hooked %d tier0 log imports of panorama.dll (script messages)", n);
    Log("[+] Hooked CUIEngine::RunScript at panorama.dll+0x%llX (panorama_ui.js %zu bytes)",
        static_cast<unsigned long long>(target - reinterpret_cast<uint8_t*>(pano)),
        g_panoramaJs.size());
    return 0;
}

}  // namespace dsl
