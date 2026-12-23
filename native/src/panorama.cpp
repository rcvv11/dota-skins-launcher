#include "state.h"
#include "hook.h"
#include "log_thunks.h"

#include <cstdio>
#include <cstring>
#include <unordered_map>

namespace dsl {

RunScriptFn g_OrigRunScript = nullptr;
void* g_uiEngine = nullptr;
std::atomic<void*> g_loopPanels[2] = {nullptr, nullptr};
const char* const kLoopNames[2] = {"dash", "hud"};
std::atomic<LONG> g_glowsSent[2] = {-1, -1};

namespace {

struct InjectState {
    std::unordered_map<void*, ULONGLONG> lastInject;
    ULONGLONG lastTickMs[2] = {0, 0};
    std::string injectedLang[2];
};

struct DressedState {
    std::string sent[2];
};

std::string g_panoramaJs;
Locked<InjectState> g_injectState;
Locked<DressedState> g_dressedSent;

std::string LangTextsScript(const std::string& lang) {
    return (lang == "en")
        ? OBF_LIT(UI_ID(Txt) " = { ethColor: \"COLOR\", ethColorDefault: \"Default color\", kinNone: \"Remove gem\", addGem: \"ADD GEM\", replaceGem: \"REPLACE GEM\", extractGem: \"EXTRACT GEM\" }; if (typeof " UI_NS " === \"object\" && " UI_NS ") " UI_NS ".txt = " UI_ID(Txt) ";")
        : OBF_LIT(UI_ID(Txt) " = { ethColor: \"ЦВЕТ\", ethColorDefault: \"Стандартный цвет\", kinNone: \"Убрать самоцвет\", addGem: \"ДОБАВИТЬ САМОЦВЕТ\", replaceGem: \"ЗАМЕНИТЬ САМОЦВЕТ\", extractGem: \"ИЗВЛЕЧЬ САМОЦВЕТ\" }; if (typeof " UI_NS " === \"object\" && " UI_NS ") " UI_NS ".txt = " UI_ID(Txt) ";");
}

void RunPanoramaUiScript(void* engine, void* panel) {
    if (g_panoramaJs.empty() || !g_OrigRunScript) return;
    std::string script = g_panoramaJs;
    if (!DecodeProtectedResource(script)) {
        Log("[-] Protected panorama UI resource failed to decode");
        return;
    }
    const std::string name = OBF_LIT(UI_JSN("pick.js"));
    g_OrigRunScript(engine, panel, script.c_str(), name.c_str(), 0);
    SecureZeroMemory(script.data(), script.size());
}

void MaybeSyncLang(int kind) {
    if (kind != kDash && kind != kHud) return;
    void* panel = g_loopPanels[kind].load(std::memory_order_acquire);
    if (!panel || !g_uiEngine || !g_OrigRunScript) return;
    std::string lang;
    {
        SharedLock lock(g_rulesLock);
        lang = g_lang;
    }
    {
        auto state = g_injectState.Read();
        if (state->injectedLang[kind] == lang) return;
    }
    RunDynamicScript(panel, "lang", LangTextsScript(lang));
    g_injectState.Write()->injectedLang[kind] = lang;
}

constexpr uint8_t kRunScriptProlog[] = {
    0x4C, 0x89, 0x4C, 0x24, 0x20, 0x4C, 0x89, 0x44, 0x24, 0x18,
    0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x56, 0x57
};

uint8_t* FindRunScript(HMODULE mod) {
    Section rdata{}, text{};
    if (!ModuleSection(mod, ".rdata", rdata) || !ModuleSection(mod, ".text", text)) return nullptr;
    const uint8_t* str = FindString(rdata, OBF_LIT("CUIEngine::RunScript (compile+run)").c_str());
    uint8_t* p = FindRipRef(text, str);
    if (!p) return nullptr;
    for (size_t back = 0; back < 0x200 && p - back >= text.start; back++) {
        uint8_t* f = p - back;
        if (f + sizeof(kRunScriptProlog) <= text.start + text.size &&
            memcmp(f, kRunScriptProlog, sizeof(kRunScriptProlog)) == 0) {
            return f;
        }
    }
    return nullptr;
}

void HookedRunScript(void* engine, void* panel, const char* script, const char* path, uint64_t lineCol) {
    g_OrigRunScript(engine, panel, script, path, lineCol);
    if (Tls().inOurScript || !panel || g_panoramaJs.empty()) return;

    std::string lang;
    {
        SharedLock lock(g_rulesLock);
        lang = g_lang;
    }
    const ULONGLONG now = GetTickCount64();
    const int activeKind = g_inMenu ? kDash : kHud;
    int rebindKind = -1;
    {
        auto state = g_injectState.Write();
        const bool activePanel = g_loopPanels[activeKind].load(std::memory_order_acquire) != nullptr;
        const bool activeAlive = activePanel && state->lastTickMs[activeKind] &&
                                 now - state->lastTickMs[activeKind] < 4000;
        const bool dashPanel = g_loopPanels[kDash].load(std::memory_order_acquire) != nullptr;
        const bool needDashInPreGame = !g_inMenu && g_preGame && !dashPanel;
        // Skip 40 KB script re-injection while the active loop is alive; language changes sync on TICK.
        if (activeAlive && !needDashInPreGame) {
            return;
        }
        auto last = state->lastInject.find(panel);
        if (last != state->lastInject.end() && now - last->second < 5000) return;
        if (state->lastInject.size() > 4096) {
            for (auto it = state->lastInject.begin(); it != state->lastInject.end();) {
                it = (now - it->second > 60000) ? state->lastInject.erase(it) : std::next(it);
            }
        }
        if (!activePanel) {
            rebindKind = activeKind;
        } else if (needDashInPreGame) {
            rebindKind = kDash;
        }
        state->lastInject[panel] = now;
    }
    ScopedBoolGuard scriptGuard(Tls().inOurScript);
    g_uiEngine = engine;
    Tls().injectPanel = panel;
    Tls().injectLang = lang;

    std::string initScript = OBF_LIT(UI_ID(_IPC) " = ") + JsString(SessionIpcPrefix()) +
                             OBF_LIT(";\n") + LangTextsScript(lang);
    {
        const std::string langName = (lang == "en") ? OBF_LIT(UI_JSN("lang_en.js"))
                                                     : OBF_LIT(UI_JSN("lang_ru.js"));
        g_OrigRunScript(engine, panel, initScript.c_str(), langName.c_str(), 0);
    }
    SecureZeroMemory(initScript.data(), initScript.size());
    if (rebindKind >= 0) {
        const std::string rebindScript = (rebindKind == kHud) ? OBF_LIT(UI_ID(_REBIND) " = \"hud\";")
                                                               : OBF_LIT(UI_ID(_REBIND) " = \"dash\";");
        const std::string rebindName = (rebindKind == kHud) ? OBF_LIT(UI_JSN("rebind_hud.js"))
                                                             : OBF_LIT(UI_JSN("rebind_dash.js"));
        g_OrigRunScript(engine, panel, rebindScript.c_str(), rebindName.c_str(), 0);
    }
    RunPanoramaUiScript(engine, panel);
    Tls().injectPanel = nullptr;
    Tls().injectLang.clear();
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

bool HandleDslCommand(std::string_view sv) {
    if (!g_mainThread.load(std::memory_order_relaxed)) {
        g_mainThread.store(GetCurrentThreadId(), std::memory_order_release);
    }

    if (ConsumePrefix(sv, "TICK")) {
        const int kind = ParseLoopKind(sv);
        g_injectState.Write()->lastTickMs[kind] = GetTickCount64();
        MaybeSyncLang(kind);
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
            if (g_preGame) MaybeSendGlows(kind);
        }
    } else if (ConsumePrefix(sv, "HERO ")) {
        SetLocalHero(std::string(sv).c_str());
    } else if (ConsumePrefix(sv, "PICKED ")) {
        SetLocalNpc(std::string(sv).c_str());
    } else if (ConsumePrefix(sv, "PREGAME")) {
        LONG v = (sv.size() >= 2 && sv[1] == '1') ? 1 : 0;
        if (g_preGame.exchange(v, std::memory_order_acq_rel) != v) {
            Log("[*] %s", v ? "Pre-game: live persona preview enabled"
                            : "In match: persona models resolved by resource name");
        }
    } else if (ConsumePrefix(sv, "GTICK")) {
        const int kind = ParseLoopKind(sv);
        if (kind == (g_inMenu ? kDash : kHud)) MaybeSendQuick(kind);
        MaybeSendGlows(kind);
        if (kind != (g_inMenu ? kDash : kHud)) return true;
        if (CurrentUiState() == kUiLoading) return true;
        RunWorldTick(kind);
    } else if (ConsumePrefix(sv, "LOOP")) {
        const int kind = ParseLoopKind(sv);
        if (Tls().injectPanel) {
            g_loopPanels[kind].store(Tls().injectPanel, std::memory_order_release);
            {
                auto state = g_injectState.Write();
                state->lastTickMs[kind] = GetTickCount64();
                state->injectedLang[kind] = Tls().injectLang;
            }
            g_glowsSent[kind] = -1;
            ResetDressedSentState(kind);
            ResetQuickLoopState(kind);
            ResetParticlesLoopState(kind);
        }
    } else if (ConsumePrefix(sv, "PICK")) {
        const ULONGLONG pickedAt = NextPickTick();
        std::string clean;
        if (!sv.empty() && sv[0] == ' ') {
            clean.assign(sv.substr(1));
            size_t end = clean.find(OBF_LIT("\t@dsl_end"));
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
    } else if (ConsumePrefix(sv, "MENU")) {
        LONG v = (sv.size() >= 2 && sv[1] == '1') ? 1 : 0;
        if (g_inMenu.exchange(v, std::memory_order_acq_rel) != v) {
            {
                auto state = g_injectState.Write();
                if (v != 0) {
                    g_loopPanels[kHud].store(nullptr, std::memory_order_release);
                    state->lastTickMs[kHud] = 0;
                    state->injectedLang[kHud].clear();
                } else if (!g_loopPanels[kHud].load(std::memory_order_acquire)) {
                    // Allow immediate HUD loop rebind on entering a subsequent match.
                    state->lastInject.clear();
                }
            }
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
    } else if (ConsumePrefix(sv, "LOG")) {
        Log("[js] %.3800s", std::string(sv).c_str());
    } else {
        return false;
    }
    return true;
}

std::atomic<bool> g_logInterceptEnabled{false};

bool TryInterceptFmtImpl(const char* fmt, const void* arg1) {
    if (!g_logInterceptEnabled.load(std::memory_order_acquire)) return false;
    std::string_view cmd;
    if (!MatchIpcFmt(fmt, arg1, SessionIpcPrefix(), cmd)) return false;
    return HandleDslCommand(cmd);
}

bool TryInterceptDirectImpl(const char* msg) {
    if (!g_logInterceptEnabled.load(std::memory_order_acquire)) return false;
    std::string_view cmd;
    if (!ExtractIpcCommand(msg, SessionIpcPrefix(), cmd)) return false;
    return HandleDslCommand(cmd);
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

void RunDynamicScript(void* panel, const char* tag, const std::string& script) {
    if (!g_uiEngine || !panel || !g_OrigRunScript || script.empty()) return;
    static Locked<DynamicScriptCache> cache(64, 8);
    std::string name = cache.Write()->Resolve(tag, script);
    ScopedBoolGuard scriptGuard(Tls().inOurScript);
    g_OrigRunScript(g_uiEngine, panel, script.c_str(), name.c_str(), 0);
}

void SendDressedState(int kind, void* panel, const std::string& dressedObj, bool force) {
    if (kind < 0 || kind >= 2 || !panel || !g_uiEngine || !g_OrigRunScript) return;
    {
        auto state = g_dressedSent.Write();
        if (!force && state->sent[kind] == dressedObj) return;
        state->sent[kind] = dressedObj;
    }
    RunDynamicScript(panel, "dressed", OBF_LIT(UI_ID(Dressed) " = ") + dressedObj + OBF_LIT(";"));
}

void ResetDressedSentState(int kind) {
    if (kind < 0 || kind >= 2) return;
    g_dressedSent.Write()->sent[kind].clear();
}

void MaybeSendGlows(int kind) {
    if (kind != kDash && kind != kHud) return;
    const bool dash = (kind == kDash);
    // HUD never runs menu glows; send only gem tables during pre-game / strategy phase.
    if (!dash && (g_inMenu || !g_preGame)) return;
    const LONG v = g_glowsVersion;
    void* panel = g_loopPanels[kind].load(std::memory_order_acquire);
    if (v == g_glowsSent[kind] || !g_uiEngine || !panel || !g_OrigRunScript) return;
    g_glowsSent[kind] = v;

    std::string gemScript;
    std::string glowsJs;
    {
        SharedLock lock(g_glowsLock);
        if (dash) glowsJs = g_glowsJs;
        gemScript = OBF_LIT("if (typeof " UI_ID(SetGems) " === 'function') " UI_ID(SetGems) "(") + g_gemColorsJs +
                    OBF_LIT(",") + g_gemPicksJs + OBF_LIT(",") + g_gemItemsJs +
                    OBF_LIT(");if (typeof " UI_ID(SetEthereals) " === 'function') " UI_ID(SetEthereals) "(") + g_ethGemsJs +
                    OBF_LIT(",") + g_ethPicksJs +
                    OBF_LIT(");if (typeof " UI_ID(SetKinetics) " === 'function') " UI_ID(SetKinetics) "(") + g_kinGemsJs +
                    OBF_LIT(",") + g_kinPicksJs + OBF_LIT(");");
    }
    if (!dash) {
        Log("[*] Sending gem tables to the game UI (%s)", kLoopNames[kind]);
        RunDynamicScript(panel, "gems", gemScript);
        return;
    }

    const std::string tableScript =
        OBF_LIT("if (typeof " UI_ID(SetGlows) " === 'function') " UI_ID(SetGlows) "(") + glowsJs + OBF_LIT(");") + gemScript;
    std::string dressedObj;
    {
        SharedLock lock(g_personaLock);
        dressedObj = g_dressedJs;
    }

    Log("[*] Sending item glows to the game UI (%s)", kLoopNames[kind]);
    RunDynamicScript(panel, "table", tableScript);
    SendDressedState(kind, panel, dressedObj, true);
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
    void* panel = g_loopPanels[kDash].load(std::memory_order_acquire);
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

    {
        ScopedBoolGuard scriptGuard(Tls().inOurScript);
        const std::string refreshScript = OBF_LIT("if (typeof " UI_ID(Refresh) " === 'function') " UI_ID(Refresh) "();");
        const std::string refreshName = OBF_LIT(UI_JSN("refresh.js"));
        g_OrigRunScript(g_uiEngine, panel, refreshScript.c_str(), refreshName.c_str(), 0);
    }
}

bool SetupPanoramaHook() {
    // 0 = waiting for module, 1 = installing, 2 = installed, 3 = permanent failure.
    static std::atomic<int> state{0};
    const int cur = state.load(std::memory_order_acquire);
    if (cur == 2) return true;
    if (cur != 0) return false;

    HMODULE pano = GetModuleHandleA(OBF_LIT("panorama.dll").c_str());
    if (!pano) return false;
    int expected = 0;
    if (!state.compare_exchange_strong(expected, 1, std::memory_order_acq_rel)) {
        return expected == 2;
    }

    g_panoramaJs = LoadEmbeddedResource(g_module, kPanoramaJsResId);
    if (g_panoramaJs.empty() || !IsProtectedResource(g_panoramaJs) || ProtectedResourceSize(g_panoramaJs) == 0) {
        Log("[-] Protected panorama UI resource not found");
        if (!g_panoramaJs.empty()) {
            SecureZeroMemory(g_panoramaJs.data(), g_panoramaJs.size());
            g_panoramaJs.clear();
        }
        state.store(3, std::memory_order_release);
        return false;
    }
    uint8_t* target = FindRunScript(pano);
    if (!target) {
        Log("[-] CUIEngine::RunScript not found, in-game UI disabled");
        state.store(3, std::memory_order_release);
        return false;
    }
    // Hook tier0's logging exports directly (no IAT patch) before hooking
    // RunScript so the first injected script cannot leak the IPC token.
    HMODULE tier0 = GetModuleHandleA(OBF_LIT("tier0.dll").c_str());
    const std::string msgName = OBF_LIT("Msg");
    const std::string logName = OBF_LIT("LoggingSystem_Log");
    const std::string logDirectName = OBF_LIT("LoggingSystem_LogDirect");
    void* msgProc = tier0 ? reinterpret_cast<void*>(GetProcAddress(tier0, msgName.c_str())) : nullptr;
    void* logProc = tier0 ? reinterpret_cast<void*>(GetProcAddress(tier0, logName.c_str())) : nullptr;
    void* logDirectProc = tier0 ? reinterpret_cast<void*>(GetProcAddress(tier0, logDirectName.c_str())) : nullptr;
    g_dslOrigMsg = nullptr;
    g_dslOrigLog = nullptr;
    g_dslOrigLogDirect = nullptr;
    g_logInterceptEnabled.store(false, std::memory_order_release);
    int n = 0;
    if (msgProc && InstallHook(static_cast<uint8_t*>(msgProc), reinterpret_cast<void*>(&DslHookedMsg), &g_dslOrigMsg)) n++;
    if (logProc && InstallHook(static_cast<uint8_t*>(logProc), reinterpret_cast<void*>(&DslHookedLog), &g_dslOrigLog)) n++;
    if (logDirectProc && InstallHook(static_cast<uint8_t*>(logDirectProc), reinterpret_cast<void*>(&DslHookedLogDirect), &g_dslOrigLogDirect)) n++;
    Log("[+] Hooked %d/3 tier0 log exports (script messages)", n);
    if (n != 3) {
        g_logInterceptEnabled.store(false, std::memory_order_release);
        Log("[-] Not all tier0 log exports hooked (%d/3), in-game UI disabled", n);
        state.store(3, std::memory_order_release);
        return false;
    }
    g_logInterceptEnabled.store(true, std::memory_order_release);
    if (!InstallHook(target, reinterpret_cast<void*>(&HookedRunScript),
                     reinterpret_cast<void**>(&g_OrigRunScript))) {
        g_logInterceptEnabled.store(false, std::memory_order_release);
        Log("[-] Failed to hook CUIEngine::RunScript, in-game UI disabled");
        state.store(3, std::memory_order_release);
        return false;
    }
    Log("[+] Hooked CUIEngine::RunScript at panorama.dll+0x%llX (UI resource %u bytes)",
        static_cast<unsigned long long>(target - reinterpret_cast<uint8_t*>(pano)),
        ProtectedResourceSize(g_panoramaJs));
    state.store(2, std::memory_order_release);
    return true;
}

}  // namespace dsl
