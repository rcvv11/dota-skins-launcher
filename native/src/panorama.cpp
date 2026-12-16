#include "state.h"
#include "hook.h"
#include "log_thunks.h"

#include <psapi.h>
#include <cstdio>
#include <cstring>
#include <unordered_map>

namespace dsl {

RunScriptFn g_OrigRunScript = nullptr;
thread_local bool t_inOurScript = false;
void* g_uiEngine = nullptr;
thread_local void* g_injectPanel = nullptr;
void* g_loopPanels[2] = {nullptr, nullptr};
const char* const kLoopNames[2] = {"dash", "hud"};
std::atomic<LONG> g_glowsSent[2] = {-1, -1};

namespace {

std::string g_panoramaJs;
SRWLOCK g_lastInjectLock = SRWLOCK_INIT;
std::unordered_map<void*, ULONGLONG> g_lastInject;
ULONGLONG g_lastTickMs[2] = {0, 0};
std::string g_injectedLang[2];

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

    std::string lang;
    {
        SharedLock lock(g_rulesLock);
        lang = g_lang;
    }
    const ULONGLONG now = GetTickCount64();
    const int activeKind = g_inMenu ? kDash : kHud;
    {
        UniqueLock lock(g_lastInjectLock);
        // Skip 40 KB script re-injection while the active loop is alive and its language matches.
        if (g_loopPanels[activeKind] && g_lastTickMs[activeKind] &&
            now - g_lastTickMs[activeKind] < 4000 && g_injectedLang[activeKind] == lang) {
            return;
        }
        auto last = g_lastInject.find(panel);
        if (last != g_lastInject.end() && now - last->second < 5000 && g_injectedLang[activeKind] == lang) return;
        if (g_lastInject.size() > 4096) {
            for (auto it = g_lastInject.begin(); it != g_lastInject.end();) {
                it = (now - it->second > 60000) ? g_lastInject.erase(it) : std::next(it);
            }
        }
        g_lastInject[panel] = now;
        g_injectedLang[activeKind] = lang;
    }
    t_inOurScript = true;
    g_uiEngine = engine;
    g_injectPanel = panel;

    const char* texts = (lang == "en")
        ? "DSLTxt = { gemOwn: \"The item's own gem\", gemNote: \"Only you see the gem: the item on your account does not change.\", ethNone: \"No ethereal gem\", ethColor: \"COLOR\", ethColorDefault: \"Default color\", kinNone: \"Remove gem\", addGem: \"ADD GEM\", replaceGem: \"REPLACE GEM\", extractGem: \"EXTRACT GEM\" };"
        : "DSLTxt = { gemOwn: \"Свой самоцвет предмета\", gemNote: \"Самоцвет видите только вы: предмет на аккаунте не меняется.\", ethNone: \"Без потустороннего самоцвета\", ethColor: \"ЦВЕТ\", ethColorDefault: \"Стандартный цвет\", kinNone: \"Убрать самоцвет\", addGem: \"ДОБАВИТЬ САМОЦВЕТ\", replaceGem: \"ЗАМЕНИТЬ САМОЦВЕТ\", extractGem: \"ИЗВЛЕЧЬ САМОЦВЕТ\" };";
    g_OrigRunScript(engine, panel, texts, (lang == "en") ? "dota_skins_lang_en.js" : "dota_skins_lang_ru.js", 0);
    g_OrigRunScript(engine, panel, g_panoramaJs.c_str(), "dota_skins_pick.js", 0);
    g_injectPanel = nullptr;
    t_inOurScript = false;
}

int ParseLoopKind(std::string_view sv) {
    while (!sv.empty() && sv.front() == ' ') sv.remove_prefix(1);
    if (sv.size() >= 3 && sv.compare(0, 3, "hud") == 0) {
        if (sv.size() == 3) return kHud;
        const char next = sv[3];
        if (next == '|' || next == ' ' || next == '\t' || next == '\r' || next == '\n') return kHud;
    }
    return kDash;
}

bool CheckDslMessage(const char* msg) {
    if (!msg) return false;
    const char* p = strstr(msg, "DSL_");
    if (!p) {
        if (strstr(msg, "SetPreview")) Log("[ui] %.600s", msg);
        return false;
    }
    if (!g_mainThread) g_mainThread = GetCurrentThreadId();
    std::string_view sv(p);

    if (ConsumePrefix(sv, "DSL_TICK")) {
        const int kind = ParseLoopKind(sv);
        {
            UniqueLock lock(g_lastInjectLock);
            g_lastTickMs[kind] = GetTickCount64();
        }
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
        }
    } else if (ConsumePrefix(sv, "DSL_HERO ")) {
        SetLocalHero(std::string(sv).c_str());
    } else if (ConsumePrefix(sv, "DSL_PICKED ")) {
        SetLocalNpc(std::string(sv).c_str());
    } else if (ConsumePrefix(sv, "DSL_PREGAME")) {
        LONG v = (sv.size() >= 2 && sv[1] == '1') ? 1 : 0;
        if (g_preGame.exchange(v, std::memory_order_acq_rel) != v) {
            Log("[*] %s", v ? "Pre-game: live persona preview enabled"
                            : "In match: persona models resolved by resource name");
        }
    } else if (ConsumePrefix(sv, "DSL_GTICK")) {
        const int kind = ParseLoopKind(sv);
        if (kind == (g_inMenu ? kDash : kHud)) MaybeSendQuick(kind);
        MaybeSendGlows(kind);
        if (kind != (g_inMenu ? kDash : kHud)) return true;
        if (CurrentUiState() == kUiLoading) return true;
        RunWorldTick(kind);
    } else if (ConsumePrefix(sv, "DSL_LOOP")) {
        const int kind = ParseLoopKind(sv);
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
        if (g_inMenu.exchange(v, std::memory_order_acq_rel) != v) {
            OnParticlesMenuChanged(v != 0);
            OnGameplayMenuChanged(v != 0);
            {
                UniqueLock lock(g_rulesLock);
                g_localNpc.clear();
            }
            g_localHeroId.store(0, std::memory_order_release);
            g_preGame.store(1, std::memory_order_release);
            Log("[*] %s", v ? "In menu: resource lookup swap active" : "In game: file-read swap active");
        }
    } else if (ConsumePrefix(sv, "DSL_LOG")) {
        Log("[js] %.3800s", std::string(sv).c_str());
    } else {
        return false;
    }
    return true;
}

bool TryInterceptFmtImpl(const char* fmt, const void* arg1) {
    if (!PlausiblePtr(fmt)) return false;
    if (strstr(fmt, "DSL_")) return CheckDslMessage(fmt);
    const char* pct = strchr(fmt, '%');
    if (!pct) return CheckDslMessage(fmt);
    // Only inspect single-%s formats (e.g. "%s", "%s\n") without formatting arbitrary varargs.
    if (pct[1] == 's' && !strchr(pct + 2, '%')) {
        const char* s = static_cast<const char*>(arg1);
        if (PlausiblePtr(s)) return CheckDslMessage(s);
    }
    return false;
}

bool TryInterceptDirectImpl(const char* msg) {
    return PlausiblePtr(msg) && CheckDslMessage(msg);
}

}  // namespace

extern "C" {
bool DslTryInterceptFmt(const char* fmt, const void* arg1) {
    return TryInterceptFmtImpl(fmt, arg1);
}

bool DslTryInterceptDirect(const char* msg) {
    return TryInterceptDirectImpl(msg);
}
}  // extern "C"

void MaybeSendGlows(int kind) {
    if (kind != kDash) return;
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

void MaybeRefreshPreview() {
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
    if (g_refreshPending.load(std::memory_order_acquire) == 1 && modelsRefreshed) modelsRefreshed = false;

    const bool all = PreloadsDone();
    if (!all && (modelsRefreshed || !ModelsDone())) return;
    if (all) {
        g_refreshPending.store(0, std::memory_order_release);
        Log("[*] Replacements loaded, refreshing preview");
    } else {
        g_refreshPending.store(2, std::memory_order_release);
        modelsRefreshed = true;
        Log("[*] Models loaded, refreshing preview (effects still loading)");
    }

    t_inOurScript = true;
    g_OrigRunScript(g_uiEngine, panel, "if (typeof DSLRefresh === 'function') DSLRefresh();", "dota_skins_refresh.js", 0);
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
    int n = PatchImport(pano, "tier0.dll", "Msg", reinterpret_cast<void*>(&DslHookedMsg), &g_dslOrigMsg)
          + PatchImport(pano, "tier0.dll", "LoggingSystem_Log", reinterpret_cast<void*>(&DslHookedLog), &g_dslOrigLog)
          + PatchImport(pano, "tier0.dll", "LoggingSystem_LogDirect", reinterpret_cast<void*>(&DslHookedLogDirect), &g_dslOrigLogDirect);
    Log("[+] Hooked %d tier0 log imports of panorama.dll (script messages)", n);
    Log("[+] Hooked CUIEngine::RunScript at panorama.dll+0x%llX (panorama_ui.js %zu bytes)",
        static_cast<unsigned long long>(target - reinterpret_cast<uint8_t*>(pano)),
        g_panoramaJs.size());
    return 0;
}

}  // namespace dsl
