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

static std::atomic<bool> g_tauntResolved{false};
static SRWLOCK g_tauntResolveLock = SRWLOCK_INIT;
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
static void* g_tauntState = nullptr;
static EntityRef g_tauntHeroRef{};
static uint8_t g_tauntSnap[off::anim_layer::kSnapSize];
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

static uint8_t* AnimLayerAt(void* state, int slot) {
    if (!state || slot < 0) return nullptr;
    const int layerCount = ReadAt<int>(state, off::anim_layer::kStateCount);
    uint8_t* layers = ReadAt<uint8_t*>(state, off::anim_layer::kStateArray);
    if (!layers || layerCount <= slot) return nullptr;
    return ReadAt<uint8_t*>(layers, static_cast<size_t>(slot) * off::anim_layer::kSlotStride + off::anim_layer::kSlotLayerPtr);
}

static void ApplyTaunt(void* state) {
    UniqueLock lock(g_tauntPlayLock);
    if (!g_tauntState || state != g_tauntState) return;
    if (!EntityRefCurrent(g_tauntHeroRef)) {
        g_tauntState = nullptr;
        g_tauntHeroRef = {};
        return;
    }
    double elapsed = (GetTickCount64() - g_tauntStart) / 1000.0;
    float cycle = (float)(elapsed * g_tauntCycleRate);
    if (cycle >= 1.0f || elapsed > 20.0) {
        g_tauntState = nullptr;
        g_tauntHeroRef = {};
        return;
    }
    uint8_t* l = AnimLayerAt(state, kTauntSlot);
    if (!l) {
        g_tauntState = nullptr;
        g_tauntHeroRef = {};
        return;
    }
    constexpr size_t kOrderInSnap = off::anim_layer::kOrder - off::anim_layer::kSnapOffset;
    if (ReadAt<int>(l, off::anim_layer::kSeq) != g_tauntSeq ||
        ReadAt<int>(l, off::anim_layer::kOrder) != ReadAt<int>(g_tauntSnap, kOrderInSnap)) {
        memcpy(PtrAt(l, off::anim_layer::kSnapOffset), g_tauntSnap, sizeof(g_tauntSnap));
        g_tauntRestores.fetch_add(1, std::memory_order_relaxed);
    }
    WriteAt<float>(l, off::anim_layer::kPrevCycle, g_tauntPrevCycle);
    WriteAt<float>(l, off::anim_layer::kCycle, cycle);
    WriteAt<float>(l, off::anim_layer::kWeight, 1.0f);
    WriteAt<uint8_t>(l, off::anim_layer::kDone, 0);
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
    UniqueLock resolveLock(g_tauntResolveLock);
    if (g_tauntResolved.load(std::memory_order_acquire)) return;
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
        if (p[0] == 0x4C && p[1] == 0x8B && p[2] == 0x15) { g_entityList = (void**)(p + 7 + ReadAt<int32_t>(p, 3)); break; }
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
        if (q[0] == 0x8B && q[1] == 0x81) g_modsCount = ReadAt<uint32_t>(q, 2);
        if (q[0] == 0x4C && q[1] == 0x8B && q[2] == 0x89) g_modsData = ReadAt<uint32_t>(q, 3);
        if (q[0] == 0x41 && q[1] == 0xFF && q[2] == 0x92) { g_selectSlot = ReadAt<uint32_t>(q, 3); break; }
    }
    // the anim state's offset in the NPC: mov rcx,[rcx+X] right before calls to AddGesture
    for (size_t i = 0, votes = 0; g_AddGesture && i + 5 <= text.size && votes < 3; i++) {
        uint8_t* p = text.start + i;
        if (p[0] != 0xE8 || p + 5 + ReadAt<int32_t>(p, 1) != (uint8_t*)g_AddGesture) continue;
        for (uint8_t* q = p - 7; q > p - 0x40; q--) {
            if (q[0] == 0x48 && q[1] == 0x8B && (q[2] == 0x89 || q[2] == 0x88)) {
                uint32_t off = ReadAt<uint32_t>(q, 3);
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
        if (ReadAt<void*>(next + 6 + ReadAt<int32_t>(next, 2), 0) == (void*)g_AddSymbol) {
            g_modSymbols = next + ReadAt<int32_t>(p, sizeof(kTab));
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
    g_tauntResolved.store(true, std::memory_order_release);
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
                uint32_t slot = ReadAt<uint32_t>(q, 2);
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
    if (fn) g_AddActMod = (AddActModFn)(fn + 60 + ReadAt<int32_t>(fn, 56));
    // the NPC's own, which it calls first: mov rax,rsp; push rbp/rbx/rsi/rdi; lea rbp,[rax-X];
    // sub rsp,X (the first 14 bytes, to the lea, have no RIP-relative instructions)
    uint8_t* npcMods = fn ? fn + 32 + ReadAt<int32_t>(fn, 28) : nullptr;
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
    if (net) g_netActivityOffset = ReadAt<uint32_t>(net, 25);
    bool netOk = net && g_SetSequence && g_netActivityOffset && g_selectSlot && g_modsCount && g_modsData &&
                 g_AddSymbol && g_modSymbols && InstallHook(net, (void*)&HookedNetSeq, (void**)&g_OrigNetSeq);
    Log("[%c] Stances in a match: network sequence %p, SetSequence %p, activity +0x%X, choice +0x%X", netOk ? '+' : '-',
        (void*)net, (void*)g_SetSequence, g_netActivityOffset, g_selectSlot);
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
    if (!ent) { Log("[-] Taunt: hero entity %d not found", g_heroIndex.load()); return; }
    void* state = *(void**)((uint8_t*)ent + g_animStateOffset);
    if (!state) return;
    int activity = g_LookupActivity(ent, parsed.activity.c_str());
    if (activity < 0) { Log("[-] Taunt: %s has no %s", heroUnit.c_str(), parsed.activity.c_str()); return; }

    {
        UniqueLock lock(g_tauntPlayLock);
        g_tauntState = nullptr;
        g_tauntHeroRef = {};
    }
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
    {
        ScopedBoolGuard gestureGuard(t_inOurAddGesture);
        callAdd(state, kTauntSlot, activity, true, seq, 0.0f, 0.1f, 1.0f);
    }

    uint8_t* layer = AnimLayerAt(state, kTauntSlot);
    if (!layer || ReadAt<int>(layer, off::anim_layer::kSeq) != seq) {
        RemoveAddedModifier();
        Log("[-] Taunt: the game did not take sequence %d", seq);
        return;
    }
    float cycleRate = ReadAt<float>(layer, off::anim_layer::kCycleRate);
    if (!(cycleRate > 0.01f && cycleRate < 10.0f)) cycleRate = 0.25f;
    {
        UniqueLock lock(g_tauntPlayLock);
        memcpy(g_tauntSnap, PtrAt(layer, off::anim_layer::kSnapOffset), sizeof(g_tauntSnap));
        g_tauntSeq = seq;
        g_tauntCycleRate = cycleRate;
        g_tauntPrevCycle = 0.0f;
        g_tauntStart = GetTickCount64();
        g_tauntRestores = 0;
        g_tauntHeroRef = entRef;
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
    bool tauntActive = false;
    {
        SharedLock lock(g_tauntPlayLock);
        tauntActive = (g_tauntState != nullptr);
    }
    if (!tauntActive && g_addedModRef.ent) {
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

void SetTextInputState(int kind, bool blocked) {
    if (kind >= 0 && kind < 2) {
        g_textInputBlocked[kind] = blocked;
        g_textInputTime[kind] = GetTickCount64();
    }
}

void ResetTauntsOnMenuChange() {
    {
        UniqueLock lock(g_tauntPlayLock);
        g_tauntState = nullptr;
        g_tauntHeroRef = {};
    }
    g_addedModRef = {};
    g_addedMod = 0xFFFF;
    g_suppressNativeTaunt.store(0, std::memory_order_release);
    g_tauntActHero = -1;
    g_tauntActMain = -1;
    g_tauntActKill = -1;
    g_tauntActSpecial = -1;
}

}  // namespace dsl