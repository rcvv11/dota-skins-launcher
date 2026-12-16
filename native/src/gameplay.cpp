#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cctype>
#include <cstdlib>
#include <cstring>
#include <fstream>

namespace dsl {

// --- Client-side taunts (CDOTAAnimState::UpdateGestures hook) ---
using StartGestureFn = void (*)(void* entity, void* args);
using LookupActivityFn = int (*)(void* entity, const char* name);
using AddGestureFn = void (*)(void* state, int slot, int activity, bool flag, int sequence, float fadeIn, float fadeOut, float rate);
using SelectSeqFn = int* (*)(void* npc, int* out, int activity, const uint16_t* mods, int count);
using AddSymbolFn = uint16_t* (*)(void* table, uint16_t* out, const char* name, bool* created);
using UpdateGesturesFn = int (*)(void* state, void* arg);

static bool g_tauntResolved = false;
static LookupActivityFn g_LookupActivity = nullptr;
static AddGestureFn g_AddGesture = nullptr;
static AddGestureFn g_OrigAddGesture = nullptr;
static bool g_addGestureHooked = false;
static thread_local bool t_inOurAddGesture = false;
static uint32_t g_animStateOffset = 0;          // C_DOTA_BaseNPC -> CDOTAAnimState*
static uint32_t g_selectSlot = 0;               // NPC vtable offset of the sequence choice
static uint32_t g_modsCount = 0, g_modsData = 0; // NPC's activity modifiers (CUtlVector<CUtlSymbol>)
static AddSymbolFn g_AddSymbol = nullptr;
static void* g_modSymbols = nullptr;            // the activity modifier CUtlSymbolTable
static UpdateGesturesFn g_OrigUpdateGestures = nullptr;
static bool g_updateHooked = false;

static const int kTauntSlot = 2;                // GESTURE_SLOT_OVERRIDE
static const int kNativeTauntSlot = 7;          // GESTURE_SLOT_TAUNT
static SRWLOCK g_tauntPlayLock = SRWLOCK_INIT;
static void* volatile g_tauntState = nullptr;
static uint8_t g_tauntSnap[0x70];
static int g_tauntSeq = -1;
static ULONGLONG g_tauntStart = 0;
static float g_tauntCycleRate = 0.0f;
static float g_tauntPrevCycle = 0.0f;
static std::atomic<LONG> g_tauntRestores{0};
static EntityRef g_addedModRef{};
static uint16_t g_addedMod = 0xFFFF;
static std::atomic<LONG> g_suppressNativeTaunt{0};
static int g_tauntActHero = -1;
static int g_tauntActMain = -1;
static int g_tauntActKill = -1;
static int g_tauntActSpecial = -1;

static bool IsTauntActivity(int activity) {
    if (activity < 0) return false;
    return activity == g_tauntActMain || activity == g_tauntActKill || activity == g_tauntActSpecial;
}

static void HookedAddGesture(void* state, int slot, int activity, bool flag, int sequence,
                             float fadeIn, float fadeOut, float rate) {
    if (!t_inOurAddGesture && !g_inMenu && state && g_suppressNativeTaunt && g_heroIndex > 0 && g_animStateOffset) {
        void* ent = EntityByIndex(g_heroIndex);
        void* heroState = ent ? *(void**)((uint8_t*)ent + g_animStateOffset) : nullptr;
        if (state == heroState && (slot == kNativeTauntSlot || IsTauntActivity(activity))) {
            return;
        }
    }
    g_OrigAddGesture(state, slot, activity, flag, sequence, fadeIn, fadeOut, rate);
}

// CAnimationLayer: seq +0x38, prevCycle +0x3C, cycle +0x40, weight +0x44, order +0x58, rate +0x70, done +0x78.
static void ApplyTaunt(void* state) {
    UniqueLock lock(g_tauntPlayLock);
    if (!g_tauntState || state != g_tauntState) return;
    double elapsed = (GetTickCount64() - g_tauntStart) / 1000.0;
    float cycle = (float)(elapsed * g_tauntCycleRate);
    if (cycle >= 1.0f || elapsed > 20.0) {
        g_tauntState = nullptr;
        return;
    }
    int layerCount = *(const int*)state;
    uint8_t* layers = *(uint8_t**)((uint8_t*)state + 8);
    uint8_t* l = (layers && layerCount > kTauntSlot) ? *(uint8_t**)(layers + kTauntSlot * 0x18 + 8) : nullptr;
    if (!l) {
        g_tauntState = nullptr;
        return;
    }
    if (*(int*)(l + 0x38) != g_tauntSeq || *(int*)(l + 0x58) != *(int*)(g_tauntSnap + 0x28)) {
        memcpy(l + 0x30, g_tauntSnap, sizeof(g_tauntSnap));
        g_tauntRestores.fetch_add(1, std::memory_order_relaxed);
    }
    *(float*)(l + 0x3c) = g_tauntPrevCycle;
    *(float*)(l + 0x40) = cycle;
    *(float*)(l + 0x44) = 1.0f;
    *(uint8_t*)(l + 0x78) = 0;
    g_tauntPrevCycle = cycle;
}

static int HookedUpdateGestures(void* state, void* arg) {
    ApplyTaunt(state);
    int r = g_OrigUpdateGestures(state, arg);
    ApplyTaunt(state);
    return r;
}

static void RemoveAddedModifier() {
    if (!g_addedModRef.ent) return;
    if (EntityRefCurrent(g_addedModRef)) {
        int* count = (int*)((uint8_t*)g_addedModRef.ent + g_modsCount);
        uint16_t* data = *(uint16_t**)((uint8_t*)g_addedModRef.ent + g_modsData);
        if (data && *count > 0 && *count <= 64) {
            for (int i = *count - 1; i >= 0; i--) {
                if (data[i] == g_addedMod) {
                    for (int j = i; j + 1 < *count; j++) data[j] = data[j + 1];
                    (*count)--;
                    break;
                }
            }
        }
    }
    g_addedModRef = {};
    g_addedMod = 0xFFFF;
}


void ResolveTaunts() {
    g_tauntResolved = true;
    HMODULE cl = GetModuleHandleA("client.dll");
    Section text{}, rdata{};
    if (!cl || !ModuleSection(cl, ".text", text) || !ModuleSection(cl, ".rdata", rdata)) {
        Log("[-] Taunts: client.dll sections not found");
        return;
    }
    uint8_t* bind = FindRipRef(text, FindString(rdata, "C_PortraitWorldUnit_API::StartGestureOverride"));
    static const uint8_t kImpl[] = {0x48, 0x8D, 0x54, 0x24, 0x20, 0x48, 0x8B, 0xCE, 0x48, 0x89, 0x44, 0x24, 0x28, 0xE8};
    uint8_t* impl = CallAfter(bind, 0xC0, kImpl, sizeof(kImpl));
    static const uint8_t kLookup[] = {0x48, 0x0F, 0x45, 0xD1, 0x48, 0x8B, 0xCF, 0xE8};
    g_LookupActivity = (LookupActivityFn)CallAfter(impl, 0x200, kLookup, sizeof(kLookup));
    for (uint8_t* p = bind; bind && p > bind - 0x200; p--) {
        if (p[0] == 0x4C && p[1] == 0x8B && p[2] == 0x15) { g_entityList = (void**)(p + 7 + *(int32_t*)(p + 3)); break; }
    }
    uint8_t* slotRef = FindRipRef(text, FindString(rdata, "CDOTAAnimState::AddToGestureSlot"));
    uint8_t* slotFn = nullptr;
    for (uint8_t* q = slotRef; slotRef && q > slotRef - 0x100; q--) {
        if (q[0] == 0x44 && q[1] == 0x88 && q[2] == 0x4C && q[3] == 0x24 && q[4] == 0x20) { slotFn = q; break; }
    }
    uint8_t* addCall = FindCallTo(text, slotFn);
    for (uint8_t* q = addCall; addCall && q > addCall - 0x600; q--) {
        if (q[0] == 0x44 && q[1] == 0x88 && q[2] == 0x4C && q[3] == 0x24 && q[4] == 0x20 && q[-1] == 0xCC) {
            g_AddGesture = (AddGestureFn)q;
            break;
        }
    }
    static const uint8_t kSel[] = {0x48, 0x8D, 0x94, 0x24, 0xA8, 0x00, 0x00, 0x00, 0x48, 0x8B, 0xCE, 0xE8};
    uint8_t* sel = CallAfter(slotFn, 0x200, kSel, sizeof(kSel));
    for (uint8_t* q = sel; sel && q < sel + 0x40; q++) {
        if (q[0] == 0x8B && q[1] == 0x81) g_modsCount = *(uint32_t*)(q + 2);
        if (q[0] == 0x4C && q[1] == 0x8B && q[2] == 0x89) g_modsData = *(uint32_t*)(q + 3);
        if (q[0] == 0x41 && q[1] == 0xFF && q[2] == 0x92) { g_selectSlot = *(uint32_t*)(q + 3); break; }
    }
    // the anim state's offset in the NPC: mov rcx,[rcx+X] right before calls to AddGesture
    for (size_t i = 0, votes = 0; g_AddGesture && i + 5 <= text.size && votes < 3; i++) {
        uint8_t* p = text.start + i;
        if (p[0] != 0xE8 || p + 5 + *(int32_t*)(p + 1) != (uint8_t*)g_AddGesture) continue;
        for (uint8_t* q = p - 7; q > p - 0x40; q--) {
            if (q[0] == 0x48 && q[1] == 0x8B && (q[2] == 0x89 || q[2] == 0x88)) {
                uint32_t off = *(uint32_t*)(q + 3);
                if (off > 0x100 && off < 0x10000) {
                    if (!g_animStateOffset || g_animStateOffset == off) { g_animStateOffset = off; votes++; }
                    break;
                }
            }
        }
    }
    // the modifier symbol table: lea rcx,<table> right before a call to tier0's AddString
    if (HMODULE t0 = GetModuleHandleA("tier0.dll"))
        g_AddSymbol = GetProc<AddSymbolFn>(t0, "?AddString@CUtlSymbolTable@@QEAA?AVCUtlSymbol@@PEBDPEA_N@Z");
    static const uint8_t kTab[] = {0x45, 0x33, 0xC9, 0x48, 0x8D, 0x54, 0x24, 0x24, 0x4C, 0x8B, 0xC6, 0x48, 0x8D, 0x0D};
    for (size_t i = 0; g_AddSymbol && i + sizeof(kTab) + 10 <= text.size; i++) {
        uint8_t* p = text.start + i;
        if (memcmp(p, kTab, sizeof(kTab)) != 0 || p[sizeof(kTab) + 4] != 0xFF || p[sizeof(kTab) + 5] != 0x15) continue;
        uint8_t* next = p + sizeof(kTab) + 4;
        if (*(void**)(next + 6 + *(int32_t*)(next + 2)) == (void*)g_AddSymbol) {
            g_modSymbols = next + *(int32_t*)(p + sizeof(kTab));
            break;
        }
    }
    // UpdateGestureLayer (log string) -> its only caller, UpdateGestures: hooked
    uint8_t* layerFn = FunctionStart(FindRipRef(text, FindString(rdata, "CDOTAAnimState::UpdateGestureLayer layer %d", true)));
    uint8_t* gestures = FunctionStart(FindCallTo(text, layerFn));
    // mov rax,rsp; mov [rax+10h],rdx; push rsi; sub rsp,70h; mov [rax+18h],rbx (16 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x48, 0x8B, 0xC4, 0x48, 0x89, 0x50, 0x10, 0x56,
                                      0x48, 0x83, 0xEC, 0x70, 0x48, 0x89, 0x58, 0x18};
    if (gestures && memcmp(gestures, kProlog, sizeof(kProlog)) == 0 &&
        InstallHook(gestures, (void*)&HookedUpdateGestures, (void**)&g_OrigUpdateGestures))
        g_updateHooked = true;
    if (g_AddGesture && InstallHook((uint8_t*)g_AddGesture, (void*)&HookedAddGesture, (void**)&g_OrigAddGesture))
        g_addGestureHooked = true;

    bool ok = g_entityList && g_LookupActivity && g_AddGesture && g_animStateOffset && g_selectSlot &&
              g_modsCount && g_modsData && g_AddSymbol && g_modSymbols && g_updateHooked;
    Log("[%c] Taunts: entity list %p, LookupActivity %p, AddGesture %p (%s), anim state +0x%X, select +0x%X, "
        "modifiers +0x%X/+0x%X, symbols %p, UpdateGestures %s",
        ok ? '+' : '-', (void*)g_entityList, (void*)g_LookupActivity, (void*)g_AddGesture,
        g_addGestureHooked ? "hooked" : "direct", g_animStateOffset,
        g_selectSlot, g_modsCount, g_modsData, g_modSymbols, g_updateHooked ? "hooked" : "NOT hooked");
}

// --- Activity modifiers / stances (ActMod) ---
using NpcModsFn = void* (*)(void* npc, intptr_t activity, intptr_t b, intptr_t c);
using AddActModFn = uint16_t* (*)(void* npc, uint16_t* out, const char* name);
static NpcModsFn g_OrigNpcMods = nullptr;
static AddActModFn g_AddActMod = nullptr;

static std::string StanceHeroOf(void* npc) {
    if (!g_actModsCount || g_unitNameOffset <= 0) return std::string();
    const char* unit = UnitNameOf(npc);
    if (g_inMenu) return unit && strncmp(unit, "npc_dota_hero_", 14) == 0 ? std::string(unit) : std::string();
    if (unit && *unit && strncmp(unit, "npc_dota_hero_", 14) != 0) return std::string();
    std::string who;
    {
        SharedLock lock(g_rulesLock);
        if (!g_localNpc.empty()) {
            if (unit && g_localNpc == unit) who = g_localNpc;
            else if ((!unit || !*unit) && g_heroIndex > 0 && g_itemHostsReady && EntityIndexOf((const uint8_t*)npc) == g_heroIndex)
                who = g_localNpc;
        }
    }
    return who;
}

static int StanceMods(const std::string& who, std::string* out, int max) {
    int n = 0;
    {
        SharedLock lock(g_personaLock);
        for (auto& m : g_actMods)
            if (n < max && m.npc == who && m.persona == PersonaShownLocked(m.hero)) out[n++] = m.mod;
    }
    return n;
}

static void* HookedNpcMods(void* npc, intptr_t activity, intptr_t b, intptr_t c) {
    void* r = g_OrigNpcMods(npc, activity, b, c);
    if (!g_actModsCount || !g_AddActMod) return r;
    std::string who = StanceHeroOf(npc);
    if (who.empty()) return r;
    std::string mods[16];
    int n = StanceMods(who, mods, 16);
    for (int i = 0; i < n; i++) {
        uint16_t sym = 0xFFFF;
        g_AddActMod(npc, &sym, mods[i].c_str());  // (one it has already is not added twice)
    }
    return r;
}

// Re-select local hero networked sequence with preset activity modifiers.
using NetSeqFn = void* (*)(void* npc, intptr_t a, intptr_t b, intptr_t c);
using SetSeqFn = void* (*)(void* npc, intptr_t seq, intptr_t a, intptr_t b);
static NetSeqFn g_OrigNetSeq = nullptr;
static SetSeqFn g_SetSequence = nullptr;
static uint32_t g_netActivityOffset = 0;  // C_DOTA_BaseNPC::m_NetworkActivity

static void* HookedNetSeq(void* npc, intptr_t a, intptr_t b, intptr_t c) {
    void* r = g_OrigNetSeq(npc, a, b, c);
    if (g_inMenu || !g_actModsCount || !g_SetSequence || !g_netActivityOffset || !g_selectSlot || !g_AddSymbol ||
        !g_modSymbols || !g_modsCount || !g_modsData)
        return r;
    std::string who = StanceHeroOf(npc);
    if (who.empty()) return r;
    std::string names[16];
    int n = StanceMods(who, names, 16);
    if (!n) return r;
    int activity = *(const int*)((const uint8_t*)npc + g_netActivityOffset);
    if (activity < 0) return r;
    std::vector<uint16_t> mods;
    int cnt = *(const int*)((const uint8_t*)npc + g_modsCount);
    const uint16_t* data = *(uint16_t* const*)((const uint8_t*)npc + g_modsData);
    for (int k = 0; data && k < cnt && k < 32; k++) mods.push_back(data[k]);
    for (int i = 0; i < n; i++) {
        uint16_t sym = 0xFFFF;
        g_AddSymbol(g_modSymbols, &sym, names[i].c_str(), nullptr);
        if (sym != 0xFFFF && std::find(mods.begin(), mods.end(), sym) == mods.end()) mods.push_back(sym);
    }
    auto select = (SelectSeqFn)(*(void***)npc)[g_selectSlot / 8];
    int seq = -1;
    select(npc, &seq, activity, mods.data(), (int)mods.size());
    if (seq < 0) return r;
    g_SetSequence(npc, seq, 2, 1);
    static SRWLOCK loggedLock = SRWLOCK_INIT;
    static std::set<std::pair<int, int>> logged;
    bool first = false;
    {
        UniqueLock lock(loggedLock);
        first = logged.size() < 64 && logged.insert({activity, seq}).second;
    }
    if (first)
        Log("[*] Stance: %s activity %d plays sequence %d (with the preset's modifiers)", who.c_str(), activity, seq);
    return r;
}


void ResolveStances(const Section& text, const Section& rdata, const Section& data) {
    SchemaField want[] = {{"C_DOTA_BaseNPC", "m_iszUnitName", &g_unitNameOffset},
                          {"C_DOTA_BaseNPC", "m_nIsOriginalModel", &g_isOriginalOffset},
                          {"C_DOTAWearableItem", "m_bHiddenByCombiner", &g_hiddenByCombinerOffset},
                          {"C_EconEntity", "m_AttributeManager", &g_attrManagerOffset},
                          {"CAttributeContainer", "m_Item", &g_attrItemOffset},
                          {"C_AttributeContainer", "m_Item", &g_attrItemOffset},
                          {"C_EconItemView", "m_iItemDefinitionIndex", &g_viewDefOffset},
                          {"C_EconItemView", "m_nOverrideStyle", &g_viewStyleOffset},
                          {"CEconItemView", "m_iItemDefinitionIndex", &g_viewDefOffset},
                          {"CEconItemView", "m_nOverrideStyle", &g_viewStyleOffset}};
    ReadSchemaOffsets(rdata, data, want, sizeof(want) / sizeof(want[0]));
    // mov [rsp+8],rbx; push rdi; sub rsp,20h; movzx ebx,dl; mov rdi,rcx; call <view>;
    // cmp bl,[rax+31h]; je; mov rcx,rax; mov [rax+31h],bl; call; mov rax,[rdi]; mov rcx,rdi;
    // call [rax+<wearable refresh slot>]; mov al,1
    g_SetWearableStyle = (SetWearableStyleFn)FindMasked(text,
        "48 89 5C 24 08 57 48 83 EC 20 0F B6 DA 48 8B F9 E8 ?? ?? ?? ?? 3A 58 31 74 ?? 48 8B C8 88 58 31 "
        "E8 ?? ?? ?? ?? 48 8B 07 48 8B CF FF 90 ?? ?? 00 00 B0 01");
    if (g_SetWearableStyle) {
        uint8_t* call = FindCallTo(text, (const uint8_t*)g_SetWearableStyle);
        uint8_t* end = text.start + text.size;
        for (uint8_t* q = call ? call + 5 : nullptr; q && q < call + 0x50 && q + 6 <= end; q++) {
            if (q[0] == 0xFF && q[1] == 0x90) {
                uint32_t slot = *(const uint32_t*)(q + 2);
                if (slot >= 0x800 && slot < 0x3000 && (slot & 7) == 0) {
                    g_refreshVisualsSlot = slot;
                    break;
                }
            }
        }
    }
    Log("[%c] Item styles: the game's style change %p, hero refresh +0x%X",
        g_SetWearableStyle && g_refreshVisualsSlot ? '+' : '-', (void*)g_SetWearableStyle, g_refreshVisualsSlot);
    Log("[%c] Item styles: attribute manager +0x%X, item +0x%X, definition +0x%X, style +0x%X",
        g_attrManagerOffset > 0 && g_attrItemOffset >= 0 && g_viewDefOffset >= 0 && g_viewStyleOffset > 0 ? '+' : '-',
        g_attrManagerOffset, g_attrItemOffset, g_viewDefOffset, g_viewStyleOffset);
    // push rbx; sub rsp,20h; mov rbx,rcx; cmp [rcx+X],dl; je; mov [rcx+X],dl; xor edx,edx; call
    g_SetHiddenByCombiner = (SetHiddenByCombinerFn)FindMasked(text,
        "40 53 48 83 EC 20 48 8B D9 38 91 ?? ?? 00 00 74 ?? 88 91 ?? ?? 00 00 33 D2 E8");
    // mov [rsp+20h],rsi; push rbp; push rdi; push r15; mov rbp,rsp; sub rsp,60h;
    // mov [rsp+90h],r14; mov rdi,rcx; call <the NPC's>; cmp byte [rdi+X],0; jne;
    // lea r8,"loadout"; mov rcx,rdi; lea rdx,[rbp+20h]; call <add activity modifier>
    uint8_t* fn = FindMasked(text,
        "48 89 74 24 20 55 57 41 57 48 8B EC 48 83 EC 60 4C 89 B4 24 90 00 00 00 48 8B F9 E8 ?? ?? ?? ?? "
        "80 BF ?? ?? 00 00 00 75 ?? 4C 8D 05 ?? ?? ?? ?? 48 8B CF 48 8D 55 20 E8");
    if (fn) g_AddActMod = (AddActModFn)(fn + 60 + *(int32_t*)(fn + 56));
    // the NPC's own, which it calls first: mov rax,rsp; push rbp/rbx/rsi/rdi; lea rbp,[rax-X];
    // sub rsp,X (the first 14 bytes, to the lea, have no RIP-relative instructions)
    uint8_t* npcMods = fn ? fn + 32 + *(int32_t*)(fn + 28) : nullptr;
    static const uint8_t kNpcProlog[] = {0x48, 0x8B, 0xC4, 0x55, 0x53, 0x56, 0x57, 0x48, 0x8D, 0xA8};
    if (npcMods && (memcmp(npcMods, kNpcProlog, sizeof(kNpcProlog)) != 0 || npcMods[14] != 0x48 ||
                    npcMods[15] != 0x81 || npcMods[16] != 0xEC))
        npcMods = nullptr;
    bool ok = npcMods && g_AddActMod && g_unitNameOffset > 0 &&
              InstallHook(npcMods, (void*)&HookedNpcMods, (void**)&g_OrigNpcMods);
    Log("[%c] Stances: NPC modifiers %p (portrait's %p), add modifier %p, unit name +0x%X, original model +0x%X, "
        "hidden by combiner +0x%X (%p)", ok ? '+' : '-', (void*)npcMods, (void*)fn, (void*)g_AddActMod, g_unitNameOffset,
        g_isOriginalOffset, g_hiddenByCombinerOffset, (void*)g_SetHiddenByCombiner);
    // the match's hero: its sequence choice (the taunts' finds: modifiers, symbols, choice)
    if (!g_tauntResolved) ResolveTaunts();
    // mov rax,rsp; push r15; sub rsp,90h; movaps [rax-48h],xmm7; mov r15,rcx; mov [rax+18h],rbx;
    // mov ebx,[rcx+<m_NetworkActivity>]; ... (the first 16 bytes, to the movaps, have no
    // RIP-relative instructions); in it: mov r9d,1; mov r8d,2; mov rcx,r15; call <SetSequence>
    uint8_t* net = FindMasked(text,
        "48 8B C4 41 57 48 81 EC 90 00 00 00 0F 29 78 B8 4C 8B F9 48 89 58 18 8B 99 ?? ?? 00 00 48 89 78 E8 "
        "4C 89 60 E0 44 0F B6 E2 E8");
    static const uint8_t kSetSeq[] = {0x41, 0xB9, 0x01, 0x00, 0x00, 0x00, 0x41, 0xB8, 0x02, 0x00, 0x00, 0x00, 0x49, 0x8B, 0xCF, 0xE8};
    g_SetSequence = (SetSeqFn)CallAfter(net, 0x200, kSetSeq, sizeof(kSetSeq));
    if (net) g_netActivityOffset = *(uint32_t*)(net + 25);
    bool netOk = net && g_SetSequence && g_netActivityOffset && g_selectSlot && g_modsCount && g_modsData &&
                 g_AddSymbol && g_modSymbols && InstallHook(net, (void*)&HookedNetSeq, (void**)&g_OrigNetSeq);
    Log("[%c] Stances in a match: network sequence %p, SetSequence %p, activity +0x%X, choice +0x%X", netOk ? '+' : '-',
        (void*)net, (void*)g_SetSequence, g_netActivityOffset, g_selectSlot);
}


// --- Custom ability icons (GetAbilityIconModifierTextureName hook) ---
using GetCustomAbilityTexFn = const char* (*)(void* ability);
static GetCustomAbilityTexFn g_OrigGetCustomAbilityTex = nullptr;
static int g_abilityDataOffset = -1;
static bool g_abilityIconsHooked = false;


static bool IsLocalHeroAbilityCaster(const uint8_t* caster, int casterIndex, const std::string& localNpc, int heroIdx) {
    if (!caster || localNpc.empty()) return false;
    auto ownerIndexOf = [&](const uint8_t* ent, int offset) -> int {
        if (!ent || offset < 0) return -1;
        uint32_t h = *(const uint32_t*)(ent + offset);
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
    if (g_inMenu || !ability || g_abilityDataOffset <= 0 || !g_itemHostsReady || !g_entityList || g_ih.ownerEntity < 0)
        return orig;
    const uint8_t* dataPtr = *(const uint8_t* const*)((const uint8_t*)ability + g_abilityDataOffset);
    if (!dataPtr) return orig;
    const char* abilityName = *(const char* const*)dataPtr;
    if (!abilityName || !abilityName[0]) return orig;
    uint32_t ownerHandle = *(const uint32_t*)((const uint8_t*)ability + g_ih.ownerEntity);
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
    static SRWLOCK logLock = SRWLOCK_INIT;
    static std::set<std::string> logged;
    std::string key = std::string(abilityName) + "->" + (decision == AbilityIconDecision::Custom && custom ? custom : "-");
    bool first = false;
    {
        UniqueLock lock(logLock);
        first = logged.size() < 256 && logged.insert(key).second;
    }
    if (first) Log("[*] Ability icon (%s): %s -> %s", localNpc.c_str(), abilityName,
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
    if (getTex < text.start || getTex + 0x180 > text.start + text.size) return;
    // test bpl,bpl; je +15; mov rcx,rsi; call <GetAbilityIconModifierTextureName>
    static const uint8_t kCallPat[] = {0x40, 0x84, 0xED, 0x74, 0x0F, 0x48, 0x8B, 0xCE, 0xE8};
    uint8_t* fn = CallAfter(getTex, 0x200, kCallPat, sizeof(kCallPat));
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
            fnOff = *(const int32_t*)(fn + i + 3);
            break;
        }
    }
    for (size_t i = 0; i + 8 <= 0x30; i++) {
        if (getTex[i] == 0x48 && getTex[i + 1] == 0x83 && getTex[i + 2] == 0xB9 && getTex[i + 7] == 0x00) {
            texOff = *(const int32_t*)(getTex + i + 3);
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
    if (fn && dataOff > 0 &&
        InstallHook(fn, (void*)&HookedGetCustomAbilityTex, (void**)&g_OrigGetCustomAbilityTex)) {
        g_abilityDataOffset = dataOff;
        g_abilityIconsHooked = true;
    }
    Log("[%c] Ability icons: GetAbilityIconModifierTextureName %p (ability data +0x%X)%s",
        g_abilityIconsHooked ? '+' : '-', (void*)fn, dataOff,
        g_abilityIconsHooked ? " hooked" : fn ? " NOT hooked" : " not found");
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
    bool hooked = fn && memcmp(fn, kProlog, sizeof(kProlog)) == 0 &&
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
        auto vt = *(const uint8_t* const* const*)object;
        if (vt != wantVt) continue;
        for (int slot = 0; slot < 32; slot++) {
            const uint8_t* method = vt[slot];
            if (method < text.start || method >= text.start + text.size) continue;
            Section body{(uint8_t*)method, std::min<size_t>(0x400, text.start + text.size - method)};
            if (!FindRipRef(body, message)) continue;
            for (size_t j = 0; j + 7 <= body.size; j++) {
                const uint8_t* p = method + j;
                if (p[0] != 0xC7 || p[1] != 0x43 || p[2] < 8 || p[2] > 0x7C || *(const uint32_t*)(p + 3) != 3) continue;
                uint8_t read[] = {0x8B, 0x6B, p[2]};  // mov ebp,[rbx+state]
                if (!HasBytes(method, body.size, read, sizeof read)) continue;
                auto candidate = (const volatile LONG*)(object + p[2]);
                if (*candidate < 0 || *candidate > 3) continue;
                if (stateField && stateField != candidate) return;  // ambiguous: leave the fallback alone
                stateField = candidate;
            }
        }
    }
    g_clientUiState = stateField;
    Log("[%c] Interface state: CDOTAClientUI state %p (read only)", stateField ? '+' : '-', (const void*)stateField);
}

// --- Terrain override (C_DOTA_MapOverride) ---
using MapOverrideFn = bool (*)(void* self, const char* map, void* outName, void** outItem);
static MapOverrideFn g_OrigMapOverride = nullptr;
using BufSetLengthFn = char* (*)(void* s, int len, bool ignoreAlign, int* newCapacity);
using BufInsertFn = const char* (*)(void* s, int at, const char* str, int len, bool ignoreAlign);
static BufSetLengthFn g_BufSetLength = nullptr;
static BufInsertFn g_BufInsert = nullptr;

// "maps/dota.vmap", "maps/dota.vpk", "dota" -> "dota"
static std::string MapBase(const char* path) {
    std::string p = Normalize(path ? path : "");
    if (p.compare(0, 5, "maps/") == 0) p.erase(0, 5);
    size_t dot = p.rfind('.');
    if (dot != std::string::npos && p.find('/', dot) == std::string::npos) p.resize(dot);
    return p;
}

static bool HookedMapOverride(void* self, const char* map, void* outName, void** outItem) {
    std::string from, to;
    {
        SharedLock lock(g_glowsLock);
        from = g_terrainFrom;
        to = g_terrainTo;
    }
    if (!to.empty() && map && outName && outItem && g_BufSetLength && g_BufInsert && MapBase(map) == from) {
        *outItem = nullptr;  // no item of the player's: only the map
        g_BufSetLength(outName, 0, false, nullptr);
        g_BufInsert(outName, 0, to.c_str(), -1, false);
        Log("[*] Terrain: the map %s loads as %s", from.c_str(), to.c_str());
        return true;
    }
    return g_OrigMapOverride(self, map, outName, outItem);
}

// --- HUD skin (SetHudSkin) ---
using SetHudSkinFn = void (*)(void* hud, const char* skin, bool a, int b, bool c);
static SetHudSkinFn g_OrigSetHudSkin = nullptr;
static void** g_hudPtr = nullptr;     // the HUD object
static int g_hudSkinField = -1;       // its current skin's name (a CUtlString)
static SRWLOCK g_hudLock = SRWLOCK_INIT;
static void* g_hudShown = nullptr;    // the HUD the preset's skin went on,
static std::string g_hudShownSkin;    // that skin,
static std::string g_hudAfter;        // and the HUD's own name for it right after

static std::string HudCurrentSkin(void* hud) {
    if (!hud || g_hudSkinField < 0) return "?";
    const char* s = *(const char* const*)((const uint8_t*)hud + g_hudSkinField);
    return s ? std::string(s) : std::string();
}

static void HookedSetHudSkin(void* hud, const char* skin, bool a, int b, bool c) {
    std::string mine;
    {
        SharedLock lock(g_glowsLock);
        mine = g_hudSkin;
    }
    if (mine.empty()) {
        g_OrigSetHudSkin(hud, skin, a, b, c);
        return;
    }
    if (!skin || _stricmp(skin, mine.c_str()) != 0) Log("[*] HUD skin: %s instead of %s", mine.c_str(), skin && skin[0] ? skin : "the default");
    g_OrigSetHudSkin(hud, mine.c_str(), a, b, c);
    std::string after = HudCurrentSkin(hud);
    {
        UniqueLock lock(g_hudLock);
        g_hudShown = hud;
        g_hudShownSkin = mine;
        g_hudAfter = std::move(after);
    }
}

void HudSkinTick() {
    if (!g_OrigSetHudSkin || !g_hudPtr || g_inMenu) return;
    void* hud = *g_hudPtr;
    if (!hud) return;
    std::string mine;
    {
        SharedLock lock(g_glowsLock);
        mine = g_hudSkin;
    }
    std::string cur = HudCurrentSkin(hud);
    {
        UniqueLock lock(g_hudLock);
        if (hud == g_hudShown && mine == g_hudShownSkin && cur == g_hudAfter) return;
        if (mine.empty() && g_hudShownSkin.empty()) {  // nothing of ours: the game's own skin stays
            g_hudShown = hud;
            g_hudAfter = cur;
            return;
        }
    }
    Log("[*] HUD skin: %s", mine.empty() ? "the default again" : mine.c_str());
    g_OrigSetHudSkin(hud, mine.c_str(), false, 0, false);  // "" has no images: the default skin
    std::string after = HudCurrentSkin(hud);
    {
        UniqueLock lock(g_hudLock);
        g_hudShown = hud;
        g_hudShownSkin = mine;
        g_hudAfter = std::move(after);
    }
}

void ResolveTerrainAndHud(const Section& text) {
    uint8_t* end = text.start + text.size;
    // the terrain decision: the one function asking the loadout for DOTA_LOADOUT_TYPE_TERRAIN
    // with this frame: xor r9d,r9d; mov edx,1000; mov r8d,<terrainSlot>
    int terrainSlot = SlotTypeOfIn("DOTA_LOADOUT_TYPE_TERRAIN");
    uint8_t kTerrainSlot[] = {0x45, 0x33, 0xC9, 0xBA, 0xE8, 0x03, 0x00, 0x00, 0x41, 0xB8, 0, 0, 0, 0};
    if (terrainSlot >= 0) *(int32_t*)(kTerrainSlot + 10) = terrainSlot;
    // mov [rsp+20h],r9; push rbx; push rdi; push r14; push r15; sub rsp,48h (15 bytes, hooked);
    // mov r15,rcx; xor ebx,ebx; mov [r9],rbx (the out item cleared)
    static const uint8_t kMapProlog[] = {0x4C, 0x89, 0x4C, 0x24, 0x20, 0x53, 0x57, 0x41, 0x56, 0x41, 0x57, 0x48,
                                         0x83, 0xEC, 0x48, 0x4C, 0x8B, 0xF9, 0x33, 0xDB, 0x49, 0x89, 0x19};
    uint8_t* mapFn = nullptr;
    for (uint8_t* p = text.start; terrainSlot >= 0 && p + sizeof(kTerrainSlot) <= end && !mapFn; p++) {
        if (memcmp(p, kTerrainSlot, sizeof(kTerrainSlot)) != 0) continue;
        uint8_t* fn = FunctionStart(p);
        if (fn && memcmp(fn, kMapProlog, sizeof(kMapProlog)) == 0) mapFn = fn;
    }
    if (HMODULE t0 = GetModuleHandleA("tier0.dll")) {
        g_BufSetLength = GetProc<BufSetLengthFn>(t0, "?SetLength@CBufferString@@QEAAPEADH_NPEAH@Z");
        g_BufInsert = GetProc<BufInsertFn>(t0, "?Insert@CBufferString@@QEAAPEBDHPEBDH_N@Z");
    }
    bool terrain = mapFn && g_BufSetLength && g_BufInsert &&
                   InstallHook(mapFn, (void*)&HookedMapOverride, (void**)&g_OrigMapOverride);
    Log("[%c] Terrains: map override %p %s (slot %d)", terrain ? '+' : '-', (void*)mapFn, terrain ? "hooked" : "NOT hooked", terrainSlot);

    // the test_hud_skin command: mov rcx,[<hud>]; xor r9d,r9d; xor r8d,r8d; mov byte [rsp+20h],0; call <SetHudSkin>
    static const uint8_t kHudCall[] = {0x45, 0x33, 0xC9, 0x45, 0x33, 0xC0, 0xC6, 0x44, 0x24, 0x20, 0x00, 0xE8};
    uint8_t* setSkin = nullptr;
    for (uint8_t* p = text.start + 7; p + sizeof(kHudCall) + 4 <= end && !setSkin; p++) {
        if (memcmp(p, kHudCall, sizeof(kHudCall)) != 0 || p[-7] != 0x48 || p[-6] != 0x8B || p[-5] != 0x0D) continue;
        g_hudPtr = (void**)(p + *(int32_t*)(p - 4));
        setSkin = p + sizeof(kHudCall) + 4 + *(int32_t*)(p + sizeof(kHudCall));
    }
    // mov [rsp+20h],r9d; mov [rsp+10h],rdx; push rbp; push rbx; push rdi; push r12 (15 bytes)
    static const uint8_t kSkinProlog[] = {0x44, 0x89, 0x4C, 0x24, 0x20, 0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x57, 0x41, 0x54};
    // its name kept: lea rcx,[r13+X]; mov [rsp+40h],sil; mov rdx,r12; call [CUtlString::Set]
    static const uint8_t kSkinName[] = {0x40, 0x88, 0x74, 0x24, 0x40, 0x49, 0x8B, 0xD4, 0xFF, 0x15};
    for (uint8_t* q = setSkin; setSkin && q < setSkin + 0x400 && q + 17 <= end; q++) {
        if (q[0] == 0x49 && q[1] == 0x8D && q[2] == 0x8D && memcmp(q + 7, kSkinName, sizeof(kSkinName)) == 0) {
            g_hudSkinField = *(int32_t*)(q + 3);
            break;
        }
    }
    bool hud = setSkin && memcmp(setSkin, kSkinProlog, sizeof(kSkinProlog)) == 0 &&
               InstallHook(setSkin, (void*)&HookedSetHudSkin, (void**)&g_OrigSetHudSkin);
    if (!hud) g_hudPtr = nullptr;
    Log("[%c] HUD skins: SetHudSkin %p %s, HUD %p, skin name +0x%X", hud ? '+' : '-', (void*)setSkin,
        hud ? "hooked" : "NOT hooked", (void*)g_hudPtr, g_hudSkinField);
}

// --- Map shaders (map / portrait / post_effect) ---
using SetShaderFn = void (*)(const char* name);
static SetShaderFn g_OrigSetShader[kShaderKinds] = {};
static SRWLOCK g_shaderLock = SRWLOCK_INIT;
static std::string g_shaderShown[kShaderKinds];  // what we set last
static bool g_shaderOurs[kShaderKinds] = {};     // a material of the preset's is on

static const char* const kShaderNames[kShaderKinds] = {"map", "portrait", "post effect"};

static void SetShaderHooked(int kind, const char* name) {
    std::string mine;
    {
        SharedLock lock(g_glowsLock);
        mine = g_shaders[kind];
    }
    if (mine.empty()) {
        g_OrigSetShader[kind](name);
        UniqueLock lock(g_shaderLock);
        g_shaderOurs[kind] = false;
        g_shaderShown[kind].clear();
        return;
    }
    if (!name || _stricmp(name, mine.c_str()) != 0)
        Log("[*] Map effect: %s shader %s", kShaderNames[kind], mine.c_str());
    g_OrigSetShader[kind](mine.c_str());
    UniqueLock lock(g_shaderLock);
    g_shaderOurs[kind] = true;
    g_shaderShown[kind] = mine;
}
static void HookedSetShaderMap(const char* name) { SetShaderHooked(kShaderMap, name); }
static void HookedSetShaderPortrait(const char* name) { SetShaderHooked(kShaderPortrait, name); }
static void HookedSetShaderPost(const char* name) { SetShaderHooked(kShaderPost, name); }

void ShaderTick() {
    if (g_inMenu) return;
    for (int k = 0; k < kShaderKinds; k++) {
        if (!g_OrigSetShader[k]) continue;
        std::string mine;
        {
            SharedLock lock(g_glowsLock);
            mine = g_shaders[k];
        }
        {
            SharedLock lock(g_shaderLock);
            if (mine == g_shaderShown[k] && (!mine.empty() || !g_shaderOurs[k])) continue;
            if (mine.empty() && !g_shaderOurs[k]) continue;
        }
        Log("[*] Map effect: %s shader %s", kShaderNames[k], mine.empty() ? "back to none" : mine.c_str());
        g_OrigSetShader[k](mine.c_str());
        UniqueLock lock(g_shaderLock);
        g_shaderOurs[k] = !mine.empty();
        g_shaderShown[k] = mine;
    }
}

void ResolveShaders(const Section& text) {
    // the map effects' setup ends with the three: mov rcx,rdi; call <portrait>;
    // mov rcx,rbp; call <map>; mov rcx,r13; call <post effect>
    uint8_t* end = text.start + text.size;
    uint8_t* site = nullptr;
    for (uint8_t* p = text.start; p + 24 <= end && !site; p++) {
        if (p[0] == 0x48 && p[1] == 0x8B && p[2] == 0xCF && p[3] == 0xE8 && p[8] == 0x48 && p[9] == 0x8B && p[10] == 0xCD &&
            p[11] == 0xE8 && p[16] == 0x49 && p[17] == 0x8B && p[18] == 0xCD && p[19] == 0xE8)
            site = p;
    }
    // mov rax,rsp; push rdi; sub rsp,100h; test rcx,rcx (14 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x48, 0x8B, 0xC4, 0x57, 0x48, 0x81, 0xEC, 0x00, 0x01, 0x00, 0x00, 0x48, 0x85, 0xC9};
    static void* const kHooks[kShaderKinds] = {(void*)&HookedSetShaderMap, (void*)&HookedSetShaderPortrait, (void*)&HookedSetShaderPost};
    // call offsets in the site: portrait at +3, map at +11, post effect at +19
    static const int kCall[kShaderKinds] = {11, 3, 19};
    uint8_t* fn[kShaderKinds] = {};
    int hooked = 0;
    for (int k = 0; site && k < kShaderKinds; k++) {
        uint8_t* call = site + kCall[k];
        fn[k] = call + 5 + *(int32_t*)(call + 1);
        if (memcmp(fn[k], kProlog, sizeof(kProlog)) == 0 &&
            InstallHook(fn[k], kHooks[k], (void**)&g_OrigSetShader[k]))
            hooked++;
        else
            g_OrigSetShader[k] = nullptr;
    }
    Log("[%c] Map effects: map %p, portrait %p, post effect %p (%d of 3 hooked)", hooked == kShaderKinds ? '+' : '-',
        (void*)fn[kShaderMap], (void*)fn[kShaderPortrait], (void*)fn[kShaderPost], hooked);
}

// --- Material groups & mesh group masks (styles) ---
using MakeTokenFn = uint32_t* (*)(uint32_t* out, const char* s);
using GroupChangedFn = void (*)(void* skeleton, void* unused, const uint32_t* token);
static MakeTokenFn g_MakeToken = nullptr;
static GroupChangedFn g_GroupChanged = nullptr;
static int g_groupOffset = -1;
using MaskChangedFn = void (*)(void* modelState, void* entity, const uint64_t* mask);
static MaskChangedFn g_MaskChanged = nullptr;
static int g_maskOffset = -1;

void ResolveMatGroups(const Section& text, const Section& rdata) {
    // the handler registered as "skeletonMaterialGroupChanged": lea rax,<handler> before it;
    // the handler: mov r8d,[r8]; cmp r8d,[rcx+<m_materialGroup>]
    uint8_t* reg = FindRipRef(text, FindString(rdata, "skeletonMaterialGroupChanged"));
    for (uint8_t* q = reg; reg && q > reg - 0x60 && !g_GroupChanged; q--) {
        if (q[0] != 0x48 || q[1] != 0x8D || q[2] != 0x05) continue;
        uint8_t* fn = q + 7 + *(int32_t*)(q + 3);
        if (fn < text.start || fn + 10 > text.start + text.size) continue;
        if (fn[0] == 0x45 && fn[1] == 0x8B && fn[2] == 0x00 && fn[3] == 0x44 && fn[4] == 0x3B && fn[5] == 0x81) {
            g_GroupChanged = (GroupChangedFn)fn;
            g_groupOffset = *(int32_t*)(fn + 6);
        }
    }
    if (HMODULE t0 = GetModuleHandleA("tier0.dll"))
        g_MakeToken = GetProc<MakeTokenFn>(t0, "?Make@CUtlStringToken@@SA?AV1@PEBD@Z");
    bool ok = g_GroupChanged && g_MakeToken && g_groupOffset > 0 && g_groupOffset < 0x2000;
    if (!ok) g_GroupChanged = nullptr;
    Log("[%c] Style groups: handler %p, m_materialGroup +0x%X, token %p", ok ? '+' : '-', (void*)g_GroupChanged,
        g_groupOffset, (void*)g_MakeToken);
    // the mask's handler: lea rax,<handler> before its name; it begins mov [rsp+8],rbx;
    // mov [rsp+10h],rsi; push rdi; sub rsp,20h; mov rax,[r8]; mov rdi,r8;
    // mov [rcx+<raw>],rax; mov rsi,rdx; mov rax,[r8]; mov rbx,rcx; cmp [rcx+<mask>],rax
    static const uint8_t kMask[] = {0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x74, 0x24, 0x10, 0x57, 0x48,
                                    0x83, 0xEC, 0x20, 0x49, 0x8B, 0x00, 0x49, 0x8B, 0xF8, 0x48, 0x89, 0x81};
    static const uint8_t kMask2[] = {0x48, 0x8B, 0xF2, 0x49, 0x8B, 0x00, 0x48, 0x8B, 0xD9, 0x48, 0x39, 0x81};
    uint8_t* maskReg = FindRipRef(text, FindString(rdata, "skeletonMeshGroupMaskChanged"));
    for (uint8_t* q = maskReg; maskReg && q > maskReg - 0x60 && !g_MaskChanged; q--) {
        if (q[0] != 0x48 || q[1] != 0x8D || q[2] != 0x05) continue;
        uint8_t* fn = q + 7 + *(int32_t*)(q + 3);
        if (fn < text.start || fn + 0x40 > text.start + text.size) continue;
        if (memcmp(fn, kMask, sizeof kMask) == 0 && memcmp(fn + 28, kMask2, sizeof kMask2) == 0) {
            g_MaskChanged = (MaskChangedFn)fn;
            g_maskOffset = *(int32_t*)(fn + 40);
        }
    }
    if (g_maskOffset <= 0 || g_maskOffset >= 0x1000) g_MaskChanged = nullptr;
    Log("[%c] Style meshes: handler %p, m_MeshGroupMask +0x%X (model state +0x%X)", g_MaskChanged ? '+' : '-',
        (void*)g_MaskChanged, g_maskOffset, g_ih.modelState);
}


static bool QuickGroupFor(const std::string& model, std::string& outGroup) {
    if (!g_inMenu && !g_preGame) return false;
    std::string clean = model.compare(0, 8, "dsl_own/") == 0 ? model.substr(8) : model;
    int matchedHero = -1, matchedStyle = -1;
    {
        SharedLock lock(g_quickLock);
        for (const auto& kv : g_quickPicks) {
            const QuickPick& p = kv.second;
            if (!p.item.assets.count(clean)) continue;
            matchedHero = p.item.hero;
            int s = p.item.restoreAccount ? p.displayStyle : p.style;
            if (s > matchedStyle) matchedStyle = s;
        }
        if (matchedHero >= 0 && matchedStyle == 0) {
            for (const auto& kv : g_quickPicks) {
                const QuickPick& p = kv.second;
                if (p.item.hero == matchedHero && p.item.body && !p.item.restoreAccount && p.style > matchedStyle)
                    matchedStyle = p.style;
            }
        }
    }
    if (matchedHero < 0) return false;
    outGroup = matchedStyle > 0 ? std::to_string(matchedStyle) : std::string();
    return true;
}

// Main thread, every glow tick (a few times a second at most)
void MatGroupTick(bool force) {
    if ((!g_GroupChanged && !g_MaskChanged) || !g_itemHostsReady || !g_entityList) return;
    bool hasQuickPicks = false;
    if (g_inMenu || g_preGame) {
        SharedLock lock(g_quickLock);
        hasQuickPicks = !g_quickPicks.empty();
    }
    static ULONGLONG last = 0;
    ULONGLONG now = GetTickCount64();
    if (!force && now - last < (hasQuickPicks ? 30 : 200)) return;
    last = now;
    std::unordered_map<std::string, std::string> groups;
    std::unordered_map<std::string, MeshMask> masks;
    {
        SharedLock lock(g_glowsLock);
        if (g_GroupChanged) groups = g_matGroups;
        if (g_MaskChanged) masks = g_meshMasks;
    }
    // models given a mask: choice 0 again when they leave
    static std::map<std::string, MeshMask> appliedMasks;
    static std::set<std::string> logged;
    static std::set<std::string> loggedGroup;
    // Source 2 ignores token 0 on active scene objects; restore saved token or "default" (0x75de364e).
    struct GroupedModel {
        std::string model;
        uint32_t orig = 0;
    };
    static std::unordered_map<uint32_t, GroupedModel> grouped;
    if (groups.empty() && grouped.empty() && masks.empty() && appliedMasks.empty() && !hasQuickPicks) return;
    static std::unordered_map<std::string, uint32_t> tokens;
    auto tokenFor = [&](const std::string& name) -> uint32_t {
        auto tk = tokens.find(name);
        if (tk == tokens.end()) {
            uint32_t tok = 0;
            g_MakeToken(&tok, name.c_str());
            tk = tokens.emplace(name, tok).first;
        }
        return tk->second;
    };
    std::set<uint32_t> seen;
    ForEachWorldModel([&](int index, uint32_t handle, const uint8_t* ent, const uint8_t* node, const std::string& model) {
        seen.insert(handle);
        std::string quickGroup;
        bool quickOwned = QuickGroupFor(model, quickGroup);
        // the model the file holds: the swap table's replacement of it
        std::string key = model;
        if (!quickOwned) {
            SharedLock lock(g_rulesLock);
            if (const std::string* to = RuleFor(*g_rules, model)) key = *to;
        }
        std::string wantGroup;
        if (quickOwned) {
            wantGroup = quickGroup;
        } else {
            auto g = groups.find(key);
            if (g == groups.end()) {
                std::string uncombined = UncombinedName(key);
                if (uncombined != key) {
                    auto ug = groups.find(uncombined);
                    if (ug != groups.end()) { key = uncombined; g = ug; }
                }
            }
            if (g != groups.end()) wantGroup = g->second;
        }
        auto gr = grouped.find(handle);
        if (gr != grouped.end() && gr->second.model != key) {
            if (wantGroup.empty() && g_GroupChanged) {
                uint32_t resetTok = gr->second.orig ? gr->second.orig : tokenFor("default");
                uint32_t cur = *(const uint32_t*)(node + g_groupOffset);
                if (cur != resetTok) {
                    g_GroupChanged((void*)node, nullptr, &resetTok);
                    Log("[*] Style: entity %d now %s (was %s): group %08x -> %08x (default)", index, key.c_str(),
                        gr->second.model.c_str(), cur, resetTok);
                }
            }
            grouped.erase(gr);
            gr = grouped.end();
        }
        auto mk = masks.find(key);
        auto am = appliedMasks.find(key);
        bool matWork = !wantGroup.empty() || gr != grouped.end();
        bool maskWork = !quickOwned && (mk != masks.end() || am != appliedMasks.end());
        if (!matWork && !maskWork) return;
        if (!g_inMenu && index < 0x4000) {
            // a match: your hero, its illusions, and what they wear
            const uint8_t* parentNode = *(const uint8_t* const*)(node + g_ih.parent);
            const uint8_t* holderEnt = parentNode ? *(const uint8_t* const*)(parentNode + g_ih.owner) : ent;
            int holder = parentNode ? EntityIndexOf(holderEnt) : index;
            bool mine = false;
            {
                SharedLock lock(g_rulesLock);
                mine = holderEnt && IsLocalHeroNpc(holderEnt, holder);
            }
            if (!mine) return;
        }
        if (maskWork) {
            uint8_t* state = (uint8_t*)node + g_ih.modelState;
            uint64_t cur = *(const uint64_t*)(state + g_maskOffset);
            uint64_t want = mk != masks.end() ? (cur & ~mk->second.clear) | mk->second.set
                                              : (cur & ~am->second.clear) | am->second.reset;
            if (cur != want) {
                g_MaskChanged(state, (void*)ent, &want);
                uint64_t after = *(const uint64_t*)(state + g_maskOffset);
                char tag[32];
                snprintf(tag, sizeof tag, "|%llx", (unsigned long long)want);
                if (logged.insert(key + tag).second)
                    Log("[*] Style: %s mesh mask %llx -> %llx (now %llx)", key.c_str(), (unsigned long long)cur,
                        (unsigned long long)want, (unsigned long long)after);
            }
            if (mk != masks.end()) appliedMasks[key] = mk->second;
            else appliedMasks.erase(key);
        }
        if (!matWork || !g_GroupChanged) return;
        uint32_t want = !wantGroup.empty()
            ? tokenFor(wantGroup)
            : ((gr != grouped.end() && gr->second.orig) ? gr->second.orig : tokenFor("default"));
        uint32_t cur = *(const uint32_t*)(node + g_groupOffset);
        if (!wantGroup.empty()) {
            if (gr == grouped.end()) {
                uint32_t orig = (cur != 0 && cur != want) ? cur : tokenFor("default");
                grouped[handle] = {key, orig};
            } else {
                gr->second.model = key;
            }
        } else if (gr != grouped.end()) {
            grouped.erase(gr);
        }
        if (cur == want) return;
        g_GroupChanged((void*)node, nullptr, &want);
        {
            static std::set<std::string> told;
            uint32_t after = *(const uint32_t*)(node + g_groupOffset);
            char tag[64];
            snprintf(tag, sizeof tag, "|%08x|%08x", cur, want);
            if (told.insert(key + tag).second)
                Log("[*] Style: %s group %08x -> %08x (%s), now %08x", key.c_str(), cur, want,
                    !wantGroup.empty() ? wantGroup.c_str() : "default", after);
        }
        if (!wantGroup.empty() && loggedGroup.insert(key).second)
            Log("[*] Style: %s gets material group %s", key.c_str(), wantGroup.c_str());
    });
    for (auto it = grouped.begin(); it != grouped.end();) it = seen.count(it->first) ? std::next(it) : grouped.erase(it);
}

// --- Prismatic gems (m_colorGemColor / ApplyGem / ComputeGem) ---
using ApplyGemFn = void (*)(void* npc, int fx, const uint32_t* skip);
static ApplyGemFn g_OrigApplyGem = nullptr;
static int g_gemOffset = -1, g_hasGemOffset = -1;
struct GemFx { const void* npc; int fx; bool hasSkip; uint32_t skip; };
static std::vector<GemFx> g_gemFx;
static std::unordered_map<const void*, uint32_t> g_gemWant;  // hero -> its colour, from GemTick
static SRWLOCK g_gemLock = SRWLOCK_INIT;

bool GemFor(const uint8_t* ent, uint32_t& color, std::string* keyOut) {
    const uint8_t* node = nullptr;
    std::string model = ModelOf(ent, &node);
    if (model.empty()) return false;
    std::string swapped;
    {
        SharedLock lock(g_rulesLock);
        if (const std::string* to = RuleFor(*g_rules, model)) swapped = *to;
    }
    bool found = false;
    std::string key;
    {
        SharedLock lock(g_glowsLock);
        auto g = g_gems.find(model);
        if (g == g_gems.end() && !swapped.empty()) g = g_gems.find(swapped);
        if (g != g_gems.end()) {
            color = g->second;
            key = g->first;
            found = true;
        }
    }
    if (!found) return false;
    if (!g_inMenu) {
        int index = EntityIndexOf(ent);
        if (index >= 0 && index < 0x4000) {
            int owner = (int)(*(const uint32_t*)(ent + g_ih.ownerEntity) & 0x7fff);
            if (!(g_heroIndex > 0 && (index == g_heroIndex || owner == g_heroIndex))) return false;
        }
    }
    if (keyOut) *keyOut = key;
    return true;
}

using ComputeGemFn = bool (*)(void* npc, uint32_t* out);
static ComputeGemFn g_OrigComputeGem = nullptr;

static bool HookedComputeGem(void* npc, uint32_t* out) {
    bool has = g_OrigComputeGem(npc, out);
    uint32_t c = 0;
    if (g_itemHostsReady && out && GemFor((const uint8_t*)npc, c)) {
        *out = c;
        return true;
    }
    return has;
}

static void HookedApplyGem(void* npc, int fx, const uint32_t* skip) {
    uint32_t wantColor = 0;
    bool hasWant = false;
    {
        UniqueLock lock(g_gemLock);
        if (g_gemFx.size() >= 4096) g_gemFx.erase(g_gemFx.begin(), g_gemFx.begin() + 1024);
        g_gemFx.push_back({npc, fx, skip != nullptr, skip ? *skip : 0u});
        auto w = g_gemWant.find(npc);
        if (w != g_gemWant.end()) {
            wantColor = w->second;
            hasWant = true;
        }
    }
    if (g_itemHostsReady && GemFor((const uint8_t*)npc, wantColor)) {
        hasWant = true;
    }
    if (hasWant) {
        *(uint32_t*)((uint8_t*)npc + g_gemOffset) = wantColor;
        *((uint8_t*)npc + g_hasGemOffset) = 1;
    }
    g_OrigApplyGem(npc, fx, skip);
}

void ResolveGems(const Section& text, const Section& rdata, const Section& data) {
    SchemaField want[] = {
        {"C_DOTA_BaseNPC", "m_colorGemColor", &g_gemOffset},
        {"C_DOTA_BaseNPC", "m_bHasColorGem", &g_hasGemOffset},
    };
    ReadSchemaOffsets(rdata, data, want, sizeof(want) / sizeof(want[0]));
    uint8_t* fn = nullptr;
    if (g_gemOffset > 0 && g_hasGemOffset > 0) {
        // mov [rsp+10h],rbx; mov [rsp+18h],rsi; push rdi; sub rsp,60h; mov ebx,[rcx+<colour>];
        // mov edi,edx; ...; cmp byte [rcx+<has gem>],0
        uint8_t sig[23] = {0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57, 0x48,
                           0x83, 0xEC, 0x60, 0x8B, 0x99, 0, 0, 0, 0, 0x8B, 0xFA};
        *(int32_t*)(sig + 17) = g_gemOffset;
        for (size_t i = 0; i + sizeof sig + 0x40 <= text.size && !fn; i++) {
            uint8_t* p = text.start + i;
            if (memcmp(p, sig, sizeof sig) != 0) continue;
            for (uint8_t* q = p + sizeof sig; q < p + sizeof sig + 0x30; q++)
                if (q[0] == 0x80 && q[1] == 0xB9 && *(int32_t*)(q + 2) == g_hasGemOffset && q[6] == 0) { fn = p; break; }
        }
    }
    // the first 15 bytes (to sub rsp) have no RIP-relative instructions
    bool ok = fn && InstallHook(fn, (void*)HookedApplyGem, (void**)&g_OrigApplyGem);
    if (!ok) g_OrigApplyGem = nullptr;
    Log("[%c] Gems: effect colouring %p, m_colorGemColor +0x%X, m_bHasColorGem +0x%X", ok ? '+' : '-', (void*)fn,
        g_gemOffset, g_hasGemOffset);
    // the colour worked out from the items: lea rdx,[reg+<colour>]; mov rcx,reg; call <it>;
    // mov [reg+<has gem>],al. It begins mov [rsp+10h],rbx; mov [rsp+18h],rbp; mov [rsp+20h],rsi
    static const uint8_t kCompute[] = {0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x6C, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20};
    uint8_t* compute = nullptr;
    for (size_t i = 0; ok && i + 0x20 <= text.size && !compute; i++) {
        uint8_t* q = text.start + i;
        if ((q[0] & 0xFB) != 0x48 || q[1] != 0x8D || (q[2] & 0xF8) != 0x90 || *(int32_t*)(q + 3) != g_gemOffset) continue;
        for (uint8_t* c = q + 7; c < q + 7 + 6; c++) {
            if (*c != 0xE8 || c[5] != 0x88 || (c[6] & 0xF8) != 0x80 || *(int32_t*)(c + 7) != g_hasGemOffset) continue;
            uint8_t* fn2 = c + 5 + *(int32_t*)(c + 1);
            if (fn2 >= text.start && fn2 + 0x40 <= text.start + text.size && memcmp(fn2, kCompute, sizeof kCompute) == 0) compute = fn2;
            break;
        }
    }
    bool ok2 = compute && InstallHook(compute, (void*)HookedComputeGem, (void**)&g_OrigComputeGem);
    if (!ok2) g_OrigComputeGem = nullptr;
    Log("[%c] Gems: hero colour from its items %p", ok2 ? '+' : '-', (void*)compute);
}

// Main thread, every glow tick
void GemTick() {
    if (!g_OrigApplyGem || !g_itemHostsReady || !g_entityList) return;
    static ULONGLONG last = 0;
    ULONGLONG now = GetTickCount64();
    if (now - last < 200) return;
    last = now;
    std::unordered_map<std::string, uint32_t> gems;
    {
        SharedLock lock(g_glowsLock);
        gems = g_gems;
    }
    // heroes given a colour: their own (put back when it leaves), the one their effects show
    struct Given { uint32_t color; uint8_t has; uint32_t shown; };
    static std::unordered_map<const void*, Given> given;
    static std::unordered_map<const void*, bool> npcs;
    static std::set<std::string> logged;
    if (gems.empty() && given.empty()) return;
    std::unordered_map<const void*, uint32_t> want;
    std::vector<std::pair<EntityRef, uint32_t>> recolor;  // hero, the colour for its effects
    std::set<const void*> alive;  // every entity in the list (a hero's model may be loading)
    ForEachWorldEntity([&](int, uint32_t handle, const uint8_t* ent) {
        alive.insert(ent);
        if (!IsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs)) return;
        uint32_t pick = 0;
        std::string key;
        bool ours = GemFor(ent, pick, &key);
        auto g = ours ? gems.find(key) : gems.end();
        uint8_t* npc = (uint8_t*)ent;
        uint32_t* color = (uint32_t*)(npc + g_gemOffset);
        uint8_t* has = npc + g_hasGemOffset;
        auto gv = given.find(ent);
        if (g != gems.end() && ours) {
            want[ent] = g->second;
            if (gv == given.end()) gv = given.emplace(ent, Given{*color, *has, *has ? *color : 0u}).first;
            // the game works it out again when the hero's items change: ours again
            if (*color != g->second || !*has) {
                *color = g->second;
                *has = 1;
            }
            if (gv->second.shown != g->second) {
                gv->second.shown = g->second;
                recolor.push_back({{(void*)npc, handle}, g->second});
                char tag[96];
                snprintf(tag, sizeof tag, "|%08x", g->second);
                if (logged.insert(g->first + tag).second)
                    Log("[*] Gem: %s gets colour %02X%02X%02X", g->first.c_str(), g->second & 0xFF,
                        (g->second >> 8) & 0xFF, (g->second >> 16) & 0xFF);
            }
        } else if (gv != given.end()) {
            // the colour left: the hero's own again, on its effects too
            *color = gv->second.color;
            *has = gv->second.has;
            recolor.push_back({{(void*)npc, handle}, gv->second.color});
            given.erase(gv);
        }
    });
    for (auto it = given.begin(); it != given.end();) it = alive.count(it->first) ? std::next(it) : given.erase(it);
    std::vector<GemFx> fx;
    {
        UniqueLock lock(g_gemLock);
        g_gemWant.swap(want);
        g_gemFx.erase(std::remove_if(g_gemFx.begin(), g_gemFx.end(), [&](const GemFx& f) { return !alive.count(f.npc); }),
                      g_gemFx.end());
        if (!recolor.empty()) fx = g_gemFx;
    }
    for (auto& [ref, c] : recolor) {
        if (!EntityRefCurrent(ref)) continue;
        void* npc = ref.ent;
        int n = 0;
        for (auto& f : fx)
            if (f.npc == npc) {
                g_OrigApplyGem(npc, f.fx, f.hasSkip ? &f.skip : nullptr);
                n++;
            }
        if (n) Log("[*] Gem: %d effects of %p coloured %02X%02X%02X", n, npc, c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF);
        if (g_refreshVisualsSlot > 0 && EntityRefCurrent(ref)) {
            using RefreshFn = void (*)(void* npc);
            (*(RefreshFn**)npc)[g_refreshVisualsSlot / 8](npc);
        }
    }
}


// --- Weather & river vial (in-place cl_weather / dota_river_type convar writes) ---
static uint8_t* g_weatherConVar = nullptr;       // the ConVar object: +8 its data
static int g_weatherValueOffset = -1;            // the value in the data, as the update reads it
static const char* const* g_weatherFx = nullptr;  // the effect of each weather type (0..9)
static bool g_weatherOurs = false;               // main thread: a weather of ours is on
static uint8_t* g_riverConVar = nullptr;         // dota_river_type ConVar object: +8 its data
static bool g_riverOurs = false;                 // main thread: a river vial of ours is on
static const char* const kRiverMats[8] = {
    nullptr,
    "materials/water/water_econ_dota_chrome.vmat",
    "materials/water/water_econ_dota_none.vmat",
    "materials/water/water_econ_dota_slime.vmat",
    "materials/water/water_econ_dota_oil.vmat",
    "materials/water/water_econ_dota_electrified.vmat",
    "materials/water/water_econ_dota_potion.vmat",
    "materials/water/water_econ_dota_blood.vmat",
};

void ResolveWeather(HMODULE cl, const Section& text, const Section& rdata) {
    // lea rdx,"cl_weather"; lea rcx,<convar>; call <register>
    uint8_t* reg = FindRipRef(text, FindString(rdata, "cl_weather"));
    if (reg && reg[0] == 0x48 && reg[1] == 0x8D && reg[2] == 0x15 && reg[7] == 0x48 && reg[8] == 0x8D && reg[9] == 0x0D)
        g_weatherConVar = reg + 14 + *(int32_t*)(reg + 10);
    uint8_t* riverReg = FindRipRef(text, FindString(rdata, "dota_river_type"));
    if (riverReg && riverReg[0] == 0x48 && riverReg[1] == 0x8D && riverReg[2] == 0x15 &&
        riverReg[7] == 0x48 && riverReg[8] == 0x8D && riverReg[9] == 0x0D)
        g_riverConVar = riverReg + 14 + *(int32_t*)(riverReg + 10);
    // its readers: mov rax,[convar+8]; mov r32,[rax+disp8]. After one, the effect of the type:
    // lea rcx,<client.dll>; mov r14,[rcx+rax*8+table]
    for (size_t i = 0; g_weatherConVar && i + 10 <= text.size; i++) {
        uint8_t* p = text.start + i;
        if (p[0] != 0x48 || p[1] != 0x8B || p[2] != 0x05 || p + 7 + *(int32_t*)(p + 3) != g_weatherConVar + 8 ||
            p[7] != 0x8B || (p[8] & 0xC7) != 0x40)
            continue;
        if (g_weatherValueOffset < 0) g_weatherValueOffset = p[9];
        for (uint8_t* q = p + 10; !g_weatherFx && q < p + 0x60 && q + 15 <= text.start + text.size; q++) {
            if (q[0] == 0x48 && q[1] == 0x8D && q[2] == 0x0D && q + 7 + *(int32_t*)(q + 3) == (uint8_t*)cl &&
                q[7] == 0x4C && q[8] == 0x8B && q[9] == 0xB4 && q[10] == 0xC1) {
                auto table = (const char* const*)((uint8_t*)cl + *(int32_t*)(q + 11));
                // weather 0 has none, the others are effects
                if (IsReadableMem(table, sizeof(const char*) * 2) &&
                    !table[0] && IsReadableMem(table[1], 10) && strncmp(table[1], "particles/", 10) == 0) {
                    g_weatherFx = table;
                }
            }
        }
    }
    Log("[%c] Weather: cl_weather %p, dota_river_type %p, value +0x%X, effects %p",
        g_weatherConVar && g_weatherValueOffset >= 0 ? '+' : '-',
        (void*)g_weatherConVar, (void*)g_riverConVar, g_weatherValueOffset, (void*)g_weatherFx);
}

void WeatherTick() {
    if (g_weatherValueOffset < 0) return;
    LONG want = g_weatherWanted;
    if (want >= 0 && g_weatherConVar) {
        uint8_t* data = *(uint8_t**)(g_weatherConVar + 8);
        if (data) {
            int* value = (int*)(data + g_weatherValueOffset);
            if (*value == want) {
                if (want) g_weatherOurs = true;
            } else if (want != 0 || g_weatherOurs) {
                // the new weather's effect loaded first: the game creates it only once it is loaded
                if (want > 0 && g_weatherFx && g_weatherFx[want] && g_SetResourceName && g_BlockingLoad && g_ResourceSystem) {
                    ResourceName name;
                    if (g_SetResourceName(&name, g_weatherFx[want])) g_BlockingLoad(g_ResourceSystem, &name, 0);
                }
                Log("[*] Weather: cl_weather %d -> %ld", *value, want);
                *value = (int)want;
                g_weatherOurs = want != 0;
            }
        }
    }
    LONG wantRiver = g_riverWanted;
    if (wantRiver >= 0 && wantRiver <= 7 && g_riverConVar) {
        uint8_t* data = *(uint8_t**)(g_riverConVar + 8);
        if (data) {
            int* value = (int*)(data + g_weatherValueOffset);
            if (*value == wantRiver) {
                if (wantRiver) g_riverOurs = true;
            } else if (wantRiver != 0 || g_riverOurs) {
                if (wantRiver > 0 && kRiverMats[wantRiver] && g_SetResourceName && g_BlockingLoad && g_ResourceSystem) {
                    ResourceName name;
                    if (g_SetResourceName(&name, kRiverMats[wantRiver])) g_BlockingLoad(g_ResourceSystem, &name, 0);
                }
                Log("[*] River: dota_river_type %d -> %ld", *value, wantRiver);
                *value = (int)wantRiver;
                g_riverOurs = wantRiver != 0;
            }
        }
    }
}


static int g_abilityIconsRefreshedHero = -1;
static LONG g_abilityIconsRefreshedVer = -1, g_abilityIconsRefreshedQuick = -1, g_abilityIconsRefreshedPersona = -1;

void MaybeRefreshAbilityIcons(int kind) {
    if (g_inMenu || kind != kHud || g_heroIndex <= 0 || !g_abilityIconsHooked) return;
    void* panel = g_loopPanels[kHud];
    if (!g_uiEngine || !panel || !g_OrigRunScript) return;
    LONG abVer = g_abilityIconsVersion, qVer = g_quickVersion, pVer = g_personaVersion;
    if (g_heroIndex == g_abilityIconsRefreshedHero && abVer == g_abilityIconsRefreshedVer &&
        qVer == g_abilityIconsRefreshedQuick && pVer == g_abilityIconsRefreshedPersona)
        return;
    g_abilityIconsRefreshedHero = g_heroIndex;
    g_abilityIconsRefreshedVer = abVer;
    g_abilityIconsRefreshedQuick = qVer;
    g_abilityIconsRefreshedPersona = pVer;
    static const char kScript[] =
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
        "}catch(e){}})();";
    bool prev = t_inOurScript;
    t_inOurScript = true;
    g_OrigRunScript(g_uiEngine, panel, kScript, "dota_skins_abicons.js", 0);
    t_inOurScript = prev;
}


void SetLocalNpc(const char* v) {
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
    Log("[*] Your hero: %s (entity %d)", unit.c_str(), g_heroIndex);
}

struct ParsedTaunt {
    std::string seqs;
    std::string modifier;
    std::string activity = "ACT_DOTA_TAUNT";
    int fallback = -1;
};

static ParsedTaunt ParseTauntConfig(const std::string& cfg) {
    ParsedTaunt out;
    out.seqs = cfg;
    size_t at = cfg.find('@');
    if (at != std::string::npos) {
        out.seqs = cfg.substr(0, at);
        out.modifier = cfg.substr(at + 1);
        size_t at2 = out.modifier.find('@');
        if (at2 != std::string::npos) {
            out.activity = out.modifier.substr(at2 + 1);
            out.modifier = out.modifier.substr(0, at2);
        }
    }
    size_t hash = out.seqs.find('#');
    out.fallback = hash == std::string::npos ? -1 : atoi(out.seqs.c_str() + hash + 1);
    return out;
}

static bool SameTauntAction(const std::string& a, const std::string& b) {
    if (a.empty() || b.empty()) return false;
    ParsedTaunt pa = ParseTauntConfig(a);
    ParsedTaunt pb = ParseTauntConfig(b);
    return _stricmp(pa.modifier.c_str(), pb.modifier.c_str()) == 0 &&
           _stricmp(pa.activity.c_str(), pb.activity.c_str()) == 0;
}

struct TauntPlan {
    std::string cfg;
    int virtualDef = 0;
    int realDef = 0;
    bool playClient = false;
    bool suppressNative = false;
};

static TauntPlan ResolveTauntPlan(const std::string& npc) {
    TauntPlan plan;
    if (npc.empty()) return plan;
    std::string presetCfg;
    int hero = 0;
    {
        SharedLock lock(g_tauntLock);
        if (auto it = g_taunts.find(npc); it != g_taunts.end()) presetCfg = it->second;
        if (auto h = g_tauntHeroes.find(npc); h != g_tauntHeroes.end()) hero = h->second;
    }
    if (!hero && g_localHeroId > 0) hero = g_localHeroId;

    bool persona = false;
    if (hero > 0) {
        SharedLock lock(g_personaLock);
        persona = PersonaShownLocked(hero);
    }

    int slot = hero > 0 ? SlotIndexOf(hero, SlotTypeOf(persona ? "taunt_persona_1" : "taunt")) : -1;
    int classicSlot = (persona && hero > 0) ? SlotIndexOf(hero, SlotTypeOf("taunt")) : -1;
    int realDef = (hero > 0 && slot >= 0) ? GetRealEquippedItemDef(hero, slot) : 0;
    int realClassicDef = (hero > 0 && classicSlot >= 0) ? GetRealEquippedItemDef(hero, classicSlot) : 0;
    plan.realDef = realDef ? realDef : realClassicDef;

    std::string realCfg;
    if (realDef > 0) {
        SharedLock lock(g_tauntLock);
        if (auto d = g_tauntDefs.find(realDef); d != g_tauntDefs.end()) realCfg = d->second;
    }

    if (!presetCfg.empty()) {
        if (realDef > 0 && SameTauntAction(presetCfg, realCfg)) {
            return plan;
        }
        plan.cfg = presetCfg;
        plan.playClient = true;
        plan.suppressNative = (realDef > 0 || realClassicDef > 0);
        return plan;
    }

    if (hero <= 0 || slot < 0) return plan;
    int eqDef = 0;
    uint64_t eqId = 0;
    if (!GetEquippedItemInfo(hero, slot, eqDef, eqId) || eqDef <= 0) return plan;
    if (!IsVirtualItemId(eqId)) {
        // Real account taunt equipped: let the game server execute it natively.
        return plan;
    }
    if (realDef > 0 && eqDef == realDef) return plan;

    std::string defCfg;
    {
        SharedLock lock(g_tauntLock);
        if (auto d = g_tauntDefs.find(eqDef); d != g_tauntDefs.end()) defCfg = d->second;
    }
    if (defCfg.empty()) return plan;
    plan.cfg = defCfg;
    plan.virtualDef = eqDef;
    plan.playClient = true;
    plan.suppressNative = (realDef > 0 || realClassicDef > 0);
    return plan;
}

static void SyncNativeTauntSuppression() {
    const std::string heroUnit = GetHeroUnit();
    if (g_inMenu || g_heroIndex <= 0 || heroUnit.empty()) {
        g_suppressNativeTaunt.store(0, std::memory_order_release);
        return;
    }
    if (g_tauntActHero != g_heroIndex && g_LookupActivity && g_entityList) {
        if (void* ent = EntityByIndex(g_heroIndex)) {
            g_tauntActHero = g_heroIndex;
            g_tauntActMain = g_LookupActivity(ent, "ACT_DOTA_TAUNT");
            g_tauntActKill = g_LookupActivity(ent, "ACT_DOTA_KILLTAUNT");
            g_tauntActSpecial = g_LookupActivity(ent, "ACT_DOTA_TAUNT_SPECIAL");
        }
    }
    TauntPlan plan = ResolveTauntPlan(heroUnit);
    g_suppressNativeTaunt.store(plan.suppressNative ? 1 : 0, std::memory_order_release);
}

void StartTaunt() {
    const std::string heroUnit = GetHeroUnit();
    TauntPlan plan = ResolveTauntPlan(heroUnit);
    g_suppressNativeTaunt.store(plan.suppressNative ? 1 : 0, std::memory_order_release);
    if (!plan.playClient || plan.cfg.empty()) {
        if (plan.realDef > 0) {
            Log("[*] Taunt: real equipped item %d on %s handled natively", plan.realDef, heroUnit.c_str());
        } else {
            Log("[*] Taunt: no virtual taunt for %s", heroUnit.c_str());
        }
        return;
    }
    if (plan.virtualDef) Log("[*] Taunt: using virtual item %d for %s", plan.virtualDef, heroUnit.c_str());
    ParsedTaunt parsed = ParseTauntConfig(plan.cfg);

    EntityRef entRef = EntityRefAt(g_heroIndex);
    void* ent = entRef.ent;
    if (!ent) { Log("[-] Taunt: hero entity %d not found", g_heroIndex); return; }
    void* state = *(void**)((uint8_t*)ent + g_animStateOffset);
    if (!state) return;
    int activity = g_LookupActivity(ent, parsed.activity.c_str());
    if (activity < 0) { Log("[-] Taunt: %s has no %s", heroUnit.c_str(), parsed.activity.c_str()); return; }

    g_tauntState = nullptr;
    RemoveAddedModifier();

    uint16_t sym = 0xFFFF;
    if (!parsed.modifier.empty()) g_AddSymbol(g_modSymbols, &sym, parsed.modifier.c_str(), nullptr);
    int* cnt = (int*)((uint8_t*)ent + g_modsCount);
    uint16_t* data = *(uint16_t**)((uint8_t*)ent + g_modsData);
    int alloc = *(int*)((uint8_t*)ent + g_modsData + 8);
    uint32_t flags = *(uint32_t*)((uint8_t*)ent + g_modsData + 12);
    std::vector<uint16_t> mods;
    bool hasSym = false;
    for (int k = 0; data && k < *cnt && k < 32; k++) {
        mods.push_back(data[k]);
        if (data[k] == sym) hasSym = true;
    }
    if (sym != 0xFFFF && !hasSym) mods.push_back(sym);
    auto select = (SelectSeqFn)(*(void***)ent)[g_selectSlot / 8];
    int seq = -1;
    select(ent, &seq, activity, mods.empty() ? nullptr : mods.data(), (int)mods.size());
    if (seq < 0) seq = parsed.fallback;
    if (seq < 0) { Log("[-] Taunt: no sequence for %s/%s on %s", parsed.activity.c_str(), parsed.modifier.c_str(), heroUnit.c_str()); return; }
    if (sym != 0xFFFF && !hasSym && data && *cnt < alloc && !(flags & 0x40000000)) {
        data[*cnt] = sym;
        (*cnt)++;
        g_addedModRef = entRef;
        g_addedMod = sym;
    }

    AddGestureFn callAdd = g_OrigAddGesture ? g_OrigAddGesture : g_AddGesture;
    t_inOurAddGesture = true;
    callAdd(state, kTauntSlot, activity, true, seq, 0.0f, 0.1f, 1.0f);
    t_inOurAddGesture = false;

    int layerCount = *(const int*)state;
    uint8_t* layers = *(uint8_t**)((uint8_t*)state + 8);
    uint8_t* layer = (layers && layerCount > kTauntSlot) ? *(uint8_t**)(layers + kTauntSlot * 0x18 + 8) : nullptr;
    if (!layer || *(int*)(layer + 0x38) != seq) {
        RemoveAddedModifier();
        Log("[-] Taunt: the game did not take sequence %d", seq);
        return;
    }
    float cycleRate = *(float*)(layer + 0x70);
    if (!(cycleRate > 0.01f && cycleRate < 10.0f)) cycleRate = 0.25f;
    {
        UniqueLock lock(g_tauntPlayLock);
        memcpy(g_tauntSnap, layer + 0x30, sizeof(g_tauntSnap));
        g_tauntSeq = seq;
        g_tauntCycleRate = cycleRate;
        g_tauntPrevCycle = 0.0f;
        g_tauntStart = GetTickCount64();
        g_tauntRestores = 0;
        g_tauntState = state;
    }
    Log("[*] Taunt: %s on %s (%s %s, sequence %d, %.1f s)", parsed.seqs.c_str(), heroUnit.c_str(),
        parsed.activity.c_str(), parsed.modifier.c_str(), seq, 1.0f / cycleRate);
}

// --- Taunt hotkey reader (dotakeys_personal.lst HeroTaunt, fallback F8) ---
static int g_tauntVk = VK_F8;
static int g_tauntMods = 0;  // 1 shift, 2 ctrl, 4 alt
static std::string g_keysFile;
static FILETIME g_keysTime{};
static ULONGLONG g_keysChecked = 0;

static int VkFromDotaKey(std::string k) {
    if (k.empty()) return 0;
    if (k.size() == 1) {
        char c = k[0];
        if (c >= 'a' && c <= 'z') return c - 'a' + 'A';
        if ((c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) return c;
        switch (c) {
            case '`': return VK_OEM_3;
            case '-': return VK_OEM_MINUS;
            case '=': return VK_OEM_PLUS;
            case '[': return VK_OEM_4;
            case ']': return VK_OEM_6;
            case '\\': return VK_OEM_5;
            case ';': return VK_OEM_1;
            case '\'': return VK_OEM_7;
            case ',': return VK_OEM_COMMA;
            case '.': return VK_OEM_PERIOD;
            case '/': return VK_OEM_2;
        }
        return 0;
    }
    for (auto& ch : k) ch = (char)toupper((unsigned char)ch);
    if (k[0] == 'F' && k.size() <= 3 && isdigit((unsigned char)k[1])) {
        int n = atoi(k.c_str() + 1);
        if (n >= 1 && n <= 24) return VK_F1 + n - 1;
    }
    if (k.compare(0, 3, "KP_") == 0 && k.size() == 4 && isdigit((unsigned char)k[3])) return VK_NUMPAD0 + (k[3] - '0');
    static const struct { const char* name; int vk; } kNames[] = {
        {"SPACE", VK_SPACE}, {"TAB", VK_TAB}, {"ENTER", VK_RETURN}, {"ESCAPE", VK_ESCAPE},
        {"BACKSPACE", VK_BACK}, {"CAPSLOCK", VK_CAPITAL}, {"INS", VK_INSERT}, {"DEL", VK_DELETE},
        {"HOME", VK_HOME}, {"END", VK_END}, {"PGUP", VK_PRIOR}, {"PGDN", VK_NEXT},
        {"UPARROW", VK_UP}, {"DOWNARROW", VK_DOWN}, {"LEFTARROW", VK_LEFT}, {"RIGHTARROW", VK_RIGHT},
        {"MOUSE1", VK_LBUTTON}, {"MOUSE2", VK_RBUTTON}, {"MOUSE3", VK_MBUTTON},
        {"MOUSE4", VK_XBUTTON1}, {"MOUSE5", VK_XBUTTON2},
        {"KP_ENTER", VK_RETURN}, {"KP_PLUS", VK_ADD}, {"KP_MINUS", VK_SUBTRACT},
        {"KP_MULTIPLY", VK_MULTIPLY}, {"KP_SLASH", VK_DIVIDE}, {"KP_DEL", VK_DECIMAL},
        {"SHIFT", VK_SHIFT}, {"CTRL", VK_CONTROL}, {"ALT", VK_MENU},
        {"SEMICOLON", VK_OEM_1}, {"APOSTROPHE", VK_OEM_7}, {"COMMA", VK_OEM_COMMA},
        {"PERIOD", VK_OEM_PERIOD}, {"SLASH", VK_OEM_2}, {"BACKSLASH", VK_OEM_5},
        {"MINUS", VK_OEM_MINUS}, {"EQUALS", VK_OEM_PLUS}, {"LBRACKET", VK_OEM_4}, {"RBRACKET", VK_OEM_6},
    };
    for (auto& n : kNames)
        if (k == n.name) return n.vk;
    return 0;  // MWHEELUP/MWHEELDOWN and the like: not a key state
}

static std::string ReadRegString(HKEY root, const wchar_t* path, const wchar_t* name) {
    wchar_t buf[MAX_PATH] = {};
    DWORD size = sizeof(buf);
    if (RegGetValueW(root, path, name, RRF_RT_REG_SZ, nullptr, buf, &size) != ERROR_SUCCESS) return std::string();
    return WideToUtf8(buf);
}

static std::string FindKeysFile() {
    std::string steam = ReadRegString(HKEY_CURRENT_USER, L"Software\\Valve\\Steam", L"SteamPath");
    if (steam.empty()) return std::string();
    DWORD user = 0, size = sizeof(user);
    RegGetValueW(HKEY_CURRENT_USER, L"Software\\Valve\\Steam\\ActiveProcess", L"ActiveUser", RRF_RT_REG_DWORD, nullptr, &user, &size);
    const char* tail = "\\570\\remote\\cfg\\dotakeys_personal.lst";
    if (user) {
        std::string f = steam + "\\userdata\\" + std::to_string(user) + tail;
        if (GetFileAttributesW(Utf8ToWide(f).c_str()) != INVALID_FILE_ATTRIBUTES) return f;
    }
    // no active user: the newest bindings of any account
    std::string best;
    FILETIME bestTime{};
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(Utf8ToWide(steam + "\\userdata\\*").c_str(), &fd);
    if (h == INVALID_HANDLE_VALUE) return std::string();
    do {
        if (!(fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) || fd.cFileName[0] == L'.') continue;
        std::string f = steam + "\\userdata\\" + WideToUtf8(fd.cFileName) + tail;
        FILETIME t;
        if (FileTime(f, t) && CompareFileTime(&t, &bestTime) > 0) { bestTime = t; best = f; }
    } while (FindNextFileW(h, &fd));
    FindClose(h);
    return best;
}

// The value of "name" inside the block text.
static std::string KvValue(const std::string& block, const char* name) {
    std::string key = std::string("\"") + name + "\"";
    size_t at = block.find(key);
    if (at == std::string::npos) return std::string();
    size_t q1 = block.find('"', at + key.size());
    size_t q2 = q1 == std::string::npos ? q1 : block.find('"', q1 + 1);
    return q2 == std::string::npos ? std::string() : block.substr(q1 + 1, q2 - q1 - 1);
}

static void RefreshTauntKey() {
    ULONGLONG now = GetTickCount64();
    if (g_keysChecked && now - g_keysChecked < 3000) return;
    g_keysChecked = now;
    if (g_keysFile.empty()) g_keysFile = FindKeysFile();
    FILETIME t;
    if (g_keysFile.empty() || !FileTime(g_keysFile, t) || CompareFileTime(&t, &g_keysTime) == 0) return;
    g_keysTime = t;
    std::string text;
    if (!ReadFileUtf8(g_keysFile, text)) return;
    int vk = VK_F8, mods = 0;
    std::string keyName = "F8 (no binding)";
    size_t at = text.find("\"HeroTaunt\"");
    size_t open = at == std::string::npos ? at : text.find('{', at);
    size_t close = open == std::string::npos ? open : text.find('}', open);
    if (close != std::string::npos) {
        std::string block = text.substr(open, close - open);
        std::string key = KvValue(block, "Key"), mod = KvValue(block, "Modifier");
        for (auto& ch : mod) ch = (char)toupper((unsigned char)ch);
        if (int v = VkFromDotaKey(key)) {
            vk = v;
            keyName = key;
            if (mod.find("SHIFT") != std::string::npos) mods |= 1;
            if (mod.find("CTRL") != std::string::npos) mods |= 2;
            if (mod.find("ALT") != std::string::npos) mods |= 4;
            if (mods) keyName = mod + "+" + key;
        } else if (!key.empty()) {
            keyName = "F8 (\"" + key + "\" is not a key)";
        }
    }
    g_tauntVk = vk;
    g_tauntMods = mods;
    Log("[*] Taunt key: %s (from %s)", keyName.c_str(), g_keysFile.c_str());
}

static bool TauntModsDown() {
    auto held = [](int vk) { return (GetAsyncKeyState(vk) & 0x8000) != 0; };
    if ((g_tauntMods & 1) && !held(VK_SHIFT)) return false;
    if ((g_tauntMods & 2) && !held(VK_CONTROL)) return false;
    if ((g_tauntMods & 4) && !held(VK_MENU)) return false;
    return true;
}

static bool g_textInputBlocked[2] = {false, false};
static ULONGLONG g_textInputTime[2] = {0, 0};
static bool TauntInputBlocked(ULONGLONG now) {
    if (!g_textInputTime[kHud] || now - g_textInputTime[kHud] > 1000) return true;
    for (int kind : {kDash, kHud})
        if (g_textInputTime[kind] && now - g_textInputTime[kind] <= 1000 && g_textInputBlocked[kind]) return true;
    return false;
}

void MaybeTaunt() {
    if (!g_tauntState && g_addedModRef.ent) {
        RemoveAddedModifier();
        Log("[*] Taunt: finished (layer put back %ld times)", g_tauntRestores.load());
    }
    RefreshTauntKey();

    ULONGLONG now = GetTickCount64();
    static ULONGLONG lastPlanSync = 0;
    if (!lastPlanSync || now - lastPlanSync >= 250 || g_tauntActHero != g_heroIndex) {
        lastPlanSync = now;
        SyncNativeTauntSuppression();
    }

    SHORT keyState = GetAsyncKeyState(g_tauntVk);
    bool down = (keyState & 0x8000) != 0 && TauntModsDown();
    bool blocked = TauntInputBlocked(now);
    DWORD pid = 0;
    GetWindowThreadProcessId(GetForegroundWindow(), &pid);
    bool focused = (pid == GetCurrentProcessId());
    bool ready = focused && !blocked;

    static bool wasDown = false;
    static bool prevReady = false;
    bool pressed = (down && !wasDown) ||
                   (!wasDown && g_tauntMods == 0 && (keyState & 0x0001) != 0 && prevReady);
    wasDown = down;
    prevReady = ready;
    if (!pressed || !ready) return;

    if (!g_tauntResolved) ResolveTaunts();
    if (!g_updateHooked || !g_entityList || !g_LookupActivity || !g_AddGesture || !g_animStateOffset ||
        !g_selectSlot || !g_modsCount || !g_modsData || !g_AddSymbol || !g_modSymbols)
        return;
    StartTaunt();
}



void TrackGemEffect(void* npc, int32_t fx) {
    if (!g_OrigApplyGem || !npc || fx < 0) return;
    UniqueLock lock(g_gemLock);
    if (g_gemFx.size() >= 4096) g_gemFx.erase(g_gemFx.begin(), g_gemFx.begin() + 1024);
    g_gemFx.push_back({npc, fx, false, 0u});
}

void OnGameplayMenuChanged(bool) {
    g_abilityIconsRefreshedHero = -1;
    g_heroIndex = -1;
    SetHeroUnit({});
    {
        UniqueLock lock(g_hudLock);
        g_hudShown = nullptr;
        g_hudShownSkin.clear();
        g_hudAfter.clear();
    }
    {
        UniqueLock lock(g_tauntPlayLock);
        g_tauntState = nullptr;
    }
    {
        UniqueLock lock(g_gemLock);
        g_gemFx.clear();
    }
    g_addedModRef = {};
    g_addedMod = 0xFFFF;
    g_suppressNativeTaunt.store(0, std::memory_order_release);
    g_tauntActHero = -1;
    g_tauntActMain = -1;
    g_tauntActKill = -1;
    g_tauntActSpecial = -1;
}

void SetTextInputState(int kind, bool blocked) {
    if (kind >= 0 && kind < 2) {
        g_textInputBlocked[kind] = blocked;
        g_textInputTime[kind] = GetTickCount64();
    }
}

}  // namespace dsl
