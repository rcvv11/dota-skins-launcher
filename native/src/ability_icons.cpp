#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cstdlib>
#include <cstring>

namespace dsl {

// --- Custom ability icons (GetAbilityIconModifierTextureName hook) ---
using GetCustomAbilityTexFn = const char* (*)(void* ability);
static GetCustomAbilityTexFn g_OrigGetCustomAbilityTex = nullptr;
static std::atomic<int> g_abilityDataOffset{-1};
static std::atomic<bool> g_abilityIconsHooked{false};


static bool IsLocalHeroAbilityCaster(const uint8_t* caster, int casterIndex, const std::string& localNpc, int heroIdx) {
    if (!caster || localNpc.empty()) return false;
    auto ownerIndexOf = [&](const uint8_t* ent, int offset) -> int {
        if (!ent || offset < 0) return -1;
        uint32_t h = ReadAt<uint32_t>(ent, offset);
        if (h == 0xFFFFFFFFu) return -1;
        int idx = (int)(h & 0x7fff);
        EntityRef ref = EntityRefAt(idx);
        return (ref.ent && ref.handle == h) ? idx : -1;
    };
    auto ownerNpcIndexOf = [&](const uint8_t* ent) -> int {
        if (!ent || g_ih.ownerNpc < 0) return -1;
        static std::unordered_map<const void*, bool> npcs;
        static SRWLOCK lock = SRWLOCK_INIT;
        const bool isNpc = CachedIsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs, lock);
        return isNpc ? ownerIndexOf(ent, g_ih.ownerNpc) : -1;
    };
    if (heroIdx > 0) {
        if (casterIndex == heroIdx) return true;
        if (ownerIndexOf(caster, g_ih.ownerEntity) == heroIdx) return true;
        if (ownerNpcIndexOf(caster) == heroIdx) return true;
        return false;
    }
    // Before DSL_HERO arrives (first ~150ms after hero spawn): match by entity designer/unit name.
    auto matchesLocal = [&](const uint8_t* ent) -> bool {
        if (!ent) return false;
        if (const char* dn = DesignerNameOf(ent); dn && *dn && _stricmp(dn, localNpc.c_str()) == 0) return true;
        if (g_unitNameOffset > 0) {
            if (const char* un = UnitNameOf(ent); un && *un && _stricmp(un, localNpc.c_str()) == 0) return true;
        }
        return false;
    };
    if (matchesLocal(caster)) return true;
    int oe = ownerIndexOf(caster, g_ih.ownerEntity);
    if (oe > 0 && matchesLocal((const uint8_t*)EntityRefAt(oe).ent)) return true;
    int on = ownerNpcIndexOf(caster);
    if (on > 0 && matchesLocal((const uint8_t*)EntityRefAt(on).ent)) return true;
    return false;
}

static const char* HookedGetCustomAbilityTex(void* ability) {
    const char* orig = g_OrigGetCustomAbilityTex(ability);
    const int dataOff = g_abilityDataOffset.load(std::memory_order_acquire);
    if (g_inMenu || !PlausiblePtr(ability) || dataOff <= 0 || !g_itemHostsReady || !g_entityList || g_ih.ownerEntity < 0)
        return orig;
    const auto* abBytes = static_cast<const uint8_t*>(ability);
    const uint8_t* dataPtr = ReadAt<const uint8_t*>(abBytes, static_cast<size_t>(dataOff));
    if (!PlausiblePtr(dataPtr)) return orig;
    const char* abilityName = ReadAt<const char*>(dataPtr, 0);
    if (!PlausiblePtr(abilityName) || !abilityName[0]) return orig;
    uint32_t ownerHandle = ReadAt<uint32_t>(abBytes, static_cast<size_t>(g_ih.ownerEntity));
    if (ownerHandle == 0xFFFFFFFFu) return orig;
    int casterIndex = (int)(ownerHandle & 0x7fff);
    EntityRef casterRef = EntityRefAt(casterIndex);
    if (!casterRef.ent || casterRef.handle != ownerHandle) return orig;
    std::string localNpc;
    bool personaShown = false;
    {
        SharedLock lock(g_rulesLock);
        localNpc = g_localNpc;
        if (!localNpc.empty()) personaShown = g_personaShownNpcs.count(localNpc) > 0;
    }
    if (localNpc.empty() || !IsLocalHeroAbilityCaster((const uint8_t*)casterRef.ent, casterIndex, localNpc, g_heroIndex))
        return orig;
    const char* custom = nullptr;
    AbilityIconDecision decision = ResolveAbilityIconOverride(localNpc, abilityName, personaShown, &custom);
    if (decision == AbilityIconDecision::KeepOrig) return orig;
    static Locked<BoundedStringSet> logged(256);
    std::string key = std::string(abilityName) + "->" + (decision == AbilityIconDecision::Custom && custom ? custom : "-");
    if (logged.Write()->Insert(std::move(key))) Log("[*] Ability icon (%s): %s -> %s", localNpc.c_str(), abilityName,
                   decision == AbilityIconDecision::Custom && custom ? custom : "<default>");
    return decision == AbilityIconDecision::Custom ? custom : nullptr;
}

static void ResolveAbilityIconTargets(const uint8_t* base, const Section& text, const Section& rdata, const Section& data,
                                      uint8_t*& outFn, int& outDataOffset) {
    outFn = nullptr;
    outDataOffset = -1;
    const uint8_t* const* vt = FindVtableByRtti(base, text, rdata, data, ".?AVC_DOTABaseAbility@@");
    if (!vt || (const uint8_t*)(vt + 0x730 / 8 + 1) > rdata.start + rdata.size) return;
    uint8_t* getTex = (uint8_t*)vt[0x730 / 8];
    if (getTex < text.start || getTex >= text.start + text.size) return;
    // test bpl,bpl; je +15; mov rcx,rsi; call <GetAbilityIconModifierTextureName>
    static const uint8_t kCallPat[] = {0x40, 0x84, 0xED, 0x74, 0x0F, 0x48, 0x8B, 0xCE, 0xE8};
    const size_t scanLen = std::min<size_t>(0x200, static_cast<size_t>((text.start + text.size) - getTex));
    uint8_t* fn = CallAfter(getTex, scanLen, kCallPat, sizeof(kCallPat));
    if (!fn || fn < text.start || fn + 0x80 > text.start + text.size) return;
    // mov [rsp+8],rbx; mov [rsp+18h],rbp; mov [rsp+20h],rsi (15 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C,
                                      0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20};
    if (memcmp(fn, kProlog, sizeof(kProlog)) != 0) return;
    // Extract ability-data pointer offset from cmp qword ptr [r13+disp32], 0 inside fn
    // and cross-check against cmp qword ptr [rcx+disp32], 0 at the start of getTex.
    int fnOff = -1, texOff = -1;
    for (size_t i = 0; i + 8 <= 0x60; i++) {
        if (fn[i] == 0x49 && fn[i + 1] == 0x83 && fn[i + 2] == 0xBD && fn[i + 7] == 0x00) {
            fnOff = ReadAt<int32_t>(fn, i + 3);
            break;
        }
    }
    const size_t texScanLen = std::min<size_t>(0x30, scanLen);
    for (size_t i = 0; i + 8 <= texScanLen; i++) {
        if (getTex[i] == 0x48 && getTex[i + 1] == 0x83 && getTex[i + 2] == 0xB9 && getTex[i + 7] == 0x00) {
            texOff = ReadAt<int32_t>(getTex, i + 3);
            break;
        }
    }
    if (fnOff < 0x100 || fnOff >= 0x4000 || fnOff != texOff) return;
    outFn = fn;
    outDataOffset = fnOff;
}

void ResolveAbilityIcons(const uint8_t* base, const Section& text, const Section& rdata, const Section& data) {
    uint8_t* fn = nullptr;
    int dataOff = -1;
    ResolveAbilityIconTargets(base, text, rdata, data, fn, dataOff);
    if (fn && dataOff > 0) {
        g_abilityDataOffset.store(dataOff, std::memory_order_release);
        if (InstallHook(fn, (void*)&HookedGetCustomAbilityTex, (void**)&g_OrigGetCustomAbilityTex)) {
            g_abilityIconsHooked.store(true, std::memory_order_release);
        } else {
            g_abilityDataOffset.store(-1, std::memory_order_release);
        }
    }
    Log("[%c] Ability icons: GetAbilityIconModifierTextureName %p (ability data +0x%X)%s",
        g_abilityIconsHooked.load() ? '+' : '-', (void*)fn, dataOff,
        g_abilityIconsHooked.load() ? " hooked" : fn ? " NOT hooked" : " not found");
}

// --- Game UI state (ChangeGameUIState / CDOTAClientUI) ---
using ChangeUiStateFn = uint64_t (*)(void* self, int state);
static ChangeUiStateFn g_OrigChangeUiState = nullptr;

static uint64_t HookedChangeUiState(void* self, int state) {
    static const char* const kNames[] = {"none", "loading screen", "game", "dashboard"};
    LONG old = g_uiState.exchange(state, std::memory_order_acq_rel);
    if (old != state)
        Log("[*] Interface: %s%s", state >= 0 && state <= 3 ? kNames[state] : "?",
            state == kUiLoading ? " (no name swaps: a match may be loading)" : "");
    return g_OrigChangeUiState(self, state);
}

void ResolveUiState(const uint8_t* base, const Section& text, const Section& rdata, const Section& data) {
    uint8_t* fn = FunctionStart(FindRipRef(text, FindString(rdata, "ChangeGameUIState: %s -> %s\n")));
    // push rbp; push rsi; push r14; sub rsp,40h; movsxd r14,dword [rcx+130h] (16 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x40, 0x55, 0x56, 0x41, 0x56, 0x48, 0x83, 0xEC, 0x40,
                                      0x4C, 0x63, 0xB1, 0x30, 0x01, 0x00, 0x00};
    bool hooked = fn && InSection(text, fn, sizeof(kProlog)) && memcmp(fn, kProlog, sizeof(kProlog)) == 0 &&
                  InstallHook(fn, (void*)&HookedChangeUiState, (void**)&g_OrigChangeUiState);
    Log("[%c] Interface state: ChangeGameUIState %p %s", hooked ? '+' : '-', (void*)fn,
        hooked ? "hooked" : fn ? "(another layout: not hooked)" : "not found");
    if (hooked) return;
    const uint8_t* message = FindString(rdata, "ChangeUIState: %s -> %s\n");
    if (!message) return;
    // Resolve CDOTAClientUI vtable once via RTTI (~2 ms) instead of calling IsA on every 8-byte slot in .data (~5 s).
    const uint8_t* const* wantVt = FindVtableByRtti(base, text, rdata, data, ".?AVCDOTAClientUI@@");
    if (!wantVt || (const uint8_t*)(wantVt + 32) > rdata.start + rdata.size) {
        Log("[-] Interface state: CDOTAClientUI vtable not found");
        return;
    }
    const volatile LONG* stateField = nullptr;
    for (size_t i = 0; i + 0x80 <= data.size; i += 8) {
        uint8_t* object = data.start + i;
        auto vt = ReadAt<const uint8_t* const*>(object, 0);
        if (vt != wantVt) continue;
        for (int slot = 0; slot < 32; slot++) {
            const uint8_t* method = vt[slot];
            if (method < text.start || method >= text.start + text.size) continue;
            Section body{(uint8_t*)method, std::min<size_t>(0x400, text.start + text.size - method)};
            if (!FindRipRef(body, message)) continue;
            for (size_t j = 0; j + 7 <= body.size; j++) {
                const uint8_t* p = method + j;
                if (p[0] != 0xC7 || p[1] != 0x43 || p[2] < 8 || p[2] > 0x7C || ReadAt<uint32_t>(p, 3) != 3) continue;
                uint8_t read[] = {0x8B, 0x6B, p[2]};  // mov ebp,[rbx+state]
                if (!HasBytes(method, body.size, read, sizeof read)) continue;
                auto candidate = (const volatile LONG*)(object + p[2]);
                if (*candidate < 0 || *candidate > 3) continue;
                if (stateField && stateField != candidate) return;  // ambiguous: leave the fallback alone
                stateField = candidate;
            }
        }
    }
    g_clientUiState.store(stateField, std::memory_order_release);
    Log("[%c] Interface state: CDOTAClientUI state %p (read only)", stateField ? '+' : '-', (const void*)stateField);
}


static int g_abilityIconsRefreshedHero = -1;
static LONG g_abilityIconsRefreshedVer = -1, g_abilityIconsRefreshedQuick = -1, g_abilityIconsRefreshedPersona = -1;

void MaybeRefreshAbilityIcons(int kind) {
    if (g_inMenu || kind != kHud || g_heroIndex <= 0 || !g_abilityIconsHooked) return;
    void* panel = g_loopPanels[kHud].load(std::memory_order_acquire);
    if (!g_uiEngine || !panel || !g_OrigRunScript) return;
    LONG abVer = g_abilityIconsVersion, qVer = g_quickVersion, pVer = g_personaVersion;
    if (g_heroIndex == g_abilityIconsRefreshedHero && abVer == g_abilityIconsRefreshedVer &&
        qVer == g_abilityIconsRefreshedQuick && pVer == g_abilityIconsRefreshedPersona)
        return;
    g_abilityIconsRefreshedHero = g_heroIndex;
    g_abilityIconsRefreshedVer = abVer;
    g_abilityIconsRefreshedQuick = qVer;
    g_abilityIconsRefreshedPersona = pVer;
    static const std::string kScript = OBF_LIT(
        "(function(){try{"
        "var r=$.GetContextPanel();while(r&&r.GetParent&&r.GetParent())r=r.GetParent();"
        "if(!r)return;"
        "var root=r.FindChildTraverse('center_block')||r.FindChildTraverse('abilities')||r;"
        "var stack=[root];"
        "while(stack.length){"
        "var p=stack.pop();if(!p)continue;"
        "if(p.paneltype==='DOTAAbilityImage'){var i=p.contextEntityIndex;if(i>0){p.contextEntityIndex=-1;p.contextEntityIndex=i;}}"
        "var n=p.GetChildCount?p.GetChildCount():0;"
        "for(var k=0;k<n;k++)stack.push(p.GetChild(k));"
        "}"
        "}catch(e){}})();");
    {
        ScopedBoolGuard scriptGuard(Tls().inOurScript);
        g_OrigRunScript(g_uiEngine, panel, kScript.c_str(), OBF_LIT(UI_JSN("abicons.js")).c_str(), 0);
    }
}


void SetLocalNpc(const char* v) {
    if (!v) return;
    std::string npc = Normalize(v);
    while (!npc.empty() && (npc.back() == '\n' || npc.back() == '\r')) npc.pop_back();
    if (npc.compare(0, 14, "npc_dota_hero_") != 0) return;
    bool changed = false;
    {
        UniqueLock lock(g_rulesLock);
        changed = npc != g_localNpc;
        g_localNpc = npc;
    }
    if (changed) {
        Log("[*] You play %s: its items' swaps apply to it only", npc.c_str());
        // its persona (the strategy screen's switch and preview): the loadout read again
        UpdatePersonaShown();
        g_personaVersion.fetch_add(1, std::memory_order_acq_rel);
    }
}

// "index|unit name" from the interface script
void SetLocalHero(const char* v) {
    if (!v) return;
    g_heroIndex = atoi(v);
    const char* bar = strchr(v, '|');
    std::string unit = bar ? std::string(bar + 1) : std::string();
    while (!unit.empty() && (unit.back() == '\n' || unit.back() == '\r' || unit.back() == ' '))
        unit.pop_back();
    SetHeroUnit(unit);
    Log("[*] Your hero: %s (entity %d)", unit.c_str(), g_heroIndex.load());
}

void ResetAbilityIconsOnMenuChange() {
    g_abilityIconsRefreshedHero = -1;
}

}  // namespace dsl