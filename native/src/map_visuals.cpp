#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <cstring>

namespace dsl {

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
static std::atomic<bool> g_hudReady{false};
struct HudSkinState {
    void* shown = nullptr;      // the HUD the preset's skin went on,
    std::string skin;           // that skin,
    std::string after;          // and the HUD's own name for it right after
};
static Locked<HudSkinState> g_hudState;

static std::string HudCurrentSkin(void* hud) {
    if (!PlausiblePtr(hud) || g_hudSkinField < 0) return "?";
    const char* s = ReadAt<const char*>(hud, g_hudSkinField);
    return PlausiblePtr(s) ? std::string(s) : std::string();
}

static void HookedSetHudSkin(void* hud, const char* skin, bool a, int b, bool c) {
    std::string mine;
    {
        SharedLock lock(g_glowsLock);
        mine = g_hudSkin;
    }
    if (mine.empty()) {
        g_OrigSetHudSkin(hud, skin, a, b, c);
        std::string after = HudCurrentSkin(hud);
        auto state = g_hudState.Write();
        state->shown = hud;
        state->skin.clear();
        state->after = std::move(after);
        return;
    }
    if (!skin || _stricmp(skin, mine.c_str()) != 0) Log("[*] HUD skin: %s instead of %s", mine.c_str(), skin && skin[0] ? skin : "the default");
    g_OrigSetHudSkin(hud, mine.c_str(), a, b, c);
    std::string after = HudCurrentSkin(hud);
    {
        auto state = g_hudState.Write();
        state->shown = hud;
        state->skin = mine;
        state->after = std::move(after);
    }
}

void HudSkinTick() {
    if (!g_hudReady.load(std::memory_order_acquire) || !g_OrigSetHudSkin || !g_hudPtr || g_inMenu) return;
    void* hud = *g_hudPtr;
    if (!hud) return;
    std::string mine;
    {
        SharedLock lock(g_glowsLock);
        mine = g_hudSkin;
    }
    std::string cur = HudCurrentSkin(hud);
    {
        auto state = g_hudState.Write();
        if (hud == state->shown && mine == state->skin && cur == state->after) return;
        if (mine.empty() && state->skin.empty()) {  // nothing of ours: the game's own skin stays
            state->shown = hud;
            state->after = cur;
            return;
        }
    }
    Log("[*] HUD skin: %s", mine.empty() ? "the default again" : mine.c_str());
    g_OrigSetHudSkin(hud, mine.c_str(), false, 0, false);  // "" has no images: the default skin
    std::string after = HudCurrentSkin(hud);
    {
        auto state = g_hudState.Write();
        state->shown = hud;
        state->skin = mine;
        state->after = std::move(after);
    }
}

void ResolveTerrainAndHud(const Section& text) {
    uint8_t* end = text.start + text.size;
    // the terrain decision: the one function asking the loadout for DOTA_LOADOUT_TYPE_TERRAIN
    // with this frame: xor r9d,r9d; mov edx,1000; mov r8d,<terrainSlot>
    int terrainSlot = SlotTypeOfIn("DOTA_LOADOUT_TYPE_TERRAIN");
    uint8_t kTerrainSlot[] = {0x45, 0x33, 0xC9, 0xBA, 0xE8, 0x03, 0x00, 0x00, 0x41, 0xB8, 0, 0, 0, 0};
    if (terrainSlot >= 0) WriteAt<int32_t>(kTerrainSlot, 10, terrainSlot);
    // mov [rsp+20h],r9; push rbx; push rdi; push r14; push r15; sub rsp,48h (15 bytes, hooked);
    // mov r15,rcx; xor ebx,ebx; mov [r9],rbx (the out item cleared)
    static const uint8_t kMapProlog[] = {0x4C, 0x89, 0x4C, 0x24, 0x20, 0x53, 0x57, 0x41, 0x56, 0x41, 0x57, 0x48,
                                         0x83, 0xEC, 0x48, 0x4C, 0x8B, 0xF9, 0x33, 0xDB, 0x49, 0x89, 0x19};
    uint8_t* mapFn = nullptr;
    for (uint8_t* p = text.start; terrainSlot >= 0 && p + sizeof(kTerrainSlot) <= end && !mapFn; p++) {
        if (memcmp(p, kTerrainSlot, sizeof(kTerrainSlot)) != 0) continue;
        uint8_t* fn = FunctionStart(p);
        if (fn && InSection(text, fn, sizeof(kMapProlog)) && memcmp(fn, kMapProlog, sizeof(kMapProlog)) == 0) mapFn = fn;
    }
    if (HMODULE t0 = GetModuleHandleA(OBF_LIT("tier0.dll").c_str())) {
        g_BufSetLength = GetProc<BufSetLengthFn>(t0, OBF_LIT("?SetLength@CBufferString@@QEAAPEADH_NPEAH@Z").c_str());
        g_BufInsert = GetProc<BufInsertFn>(t0, OBF_LIT("?Insert@CBufferString@@QEAAPEBDHPEBDH_N@Z").c_str());
    }
    bool terrain = mapFn && g_BufSetLength && g_BufInsert &&
                   InstallHook(mapFn, (void*)&HookedMapOverride, (void**)&g_OrigMapOverride);
    Log("[%c] Terrains: map override %p %s (slot %d)", terrain ? '+' : '-', (void*)mapFn, terrain ? "hooked" : "NOT hooked", terrainSlot);

    // the test_hud_skin command: mov rcx,[<hud>]; xor r9d,r9d; xor r8d,r8d; mov byte [rsp+20h],0; call <SetHudSkin>
    static const uint8_t kHudCall[] = {0x45, 0x33, 0xC9, 0x45, 0x33, 0xC0, 0xC6, 0x44, 0x24, 0x20, 0x00, 0xE8};
    uint8_t* setSkin = nullptr;
    if (text.size >= 7 + sizeof(kHudCall) + 4) {
        for (uint8_t* p = text.start + 7; p + sizeof(kHudCall) + 4 <= end && !setSkin; p++) {
            if (memcmp(p, kHudCall, sizeof(kHudCall)) != 0 || p[-7] != 0x48 || p[-6] != 0x8B || p[-5] != 0x0D) continue;
            uint8_t* cand = p + sizeof(kHudCall) + 4 + ReadAt<int32_t>(p, sizeof(kHudCall));
            if (!InSection(text, cand, 15)) continue;
            g_hudPtr = (void**)(p + ReadAt<int32_t>(p - 4, 0));
            setSkin = cand;
        }
    }
    // mov [rsp+20h],r9d; mov [rsp+10h],rdx; push rbp; push rbx; push rdi; push r12 (15 bytes)
    static const uint8_t kSkinProlog[] = {0x44, 0x89, 0x4C, 0x24, 0x20, 0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x57, 0x41, 0x54};
    // its name kept: lea rcx,[r13+X]; mov [rsp+40h],sil; mov rdx,r12; call [CUtlString::Set]
    static const uint8_t kSkinName[] = {0x40, 0x88, 0x74, 0x24, 0x40, 0x49, 0x8B, 0xD4, 0xFF, 0x15};
    for (uint8_t* q = setSkin; setSkin && q < setSkin + 0x400 && q + 17 <= end; q++) {
        if (q[0] == 0x49 && q[1] == 0x8D && q[2] == 0x8D && memcmp(q + 7, kSkinName, sizeof(kSkinName)) == 0) {
            g_hudSkinField = ReadAt<int32_t>(q, 3);
            break;
        }
    }
    bool hud = setSkin && InSection(text, setSkin, sizeof(kSkinProlog)) &&
               memcmp(setSkin, kSkinProlog, sizeof(kSkinProlog)) == 0 &&
               InstallHook(setSkin, (void*)&HookedSetHudSkin, (void**)&g_OrigSetHudSkin);
    if (hud) {
        g_hudReady.store(true, std::memory_order_release);
    } else {
        g_hudPtr = nullptr;
    }
    Log("[%c] HUD skins: SetHudSkin %p %s, HUD %p, skin name +0x%X", hud ? '+' : '-', (void*)setSkin,
        hud ? "hooked" : "NOT hooked", (void*)g_hudPtr, g_hudSkinField);
}

// --- Map shaders (map / portrait / post_effect) ---
using SetShaderFn = void (*)(const char* name);
static SetShaderFn g_OrigSetShader[kShaderKinds] = {};
static std::atomic<bool> g_shadersReady{false};
struct ShaderState {
    std::string shown[kShaderKinds];  // what we set last
    bool ours[kShaderKinds] = {};     // a material of the preset's is on
};
static Locked<ShaderState> g_shaderState;

static const char* const kShaderNames[kShaderKinds] = {"map", "portrait", "post effect"};

static void SetShaderHooked(int kind, const char* name) {
    std::string mine;
    {
        SharedLock lock(g_glowsLock);
        mine = g_shaders[kind];
    }
    if (mine.empty()) {
        g_OrigSetShader[kind](name);
        auto state = g_shaderState.Write();
        state->ours[kind] = false;
        state->shown[kind].clear();
        return;
    }
    if (!name || _stricmp(name, mine.c_str()) != 0)
        Log("[*] Map effect: %s shader %s", kShaderNames[kind], mine.c_str());
    g_OrigSetShader[kind](mine.c_str());
    auto state = g_shaderState.Write();
    state->ours[kind] = true;
    state->shown[kind] = mine;
}
static void HookedSetShaderMap(const char* name) { SetShaderHooked(kShaderMap, name); }
static void HookedSetShaderPortrait(const char* name) { SetShaderHooked(kShaderPortrait, name); }
static void HookedSetShaderPost(const char* name) { SetShaderHooked(kShaderPost, name); }

void ShaderTick() {
    if (!g_shadersReady.load(std::memory_order_acquire) || g_inMenu) return;
    for (int k = 0; k < kShaderKinds; k++) {
        if (!g_OrigSetShader[k]) continue;
        std::string mine;
        {
            SharedLock lock(g_glowsLock);
            mine = g_shaders[k];
        }
        {
            auto state = g_shaderState.Read();
            if (mine == state->shown[k] && (!mine.empty() || !state->ours[k])) continue;
            if (mine.empty() && !state->ours[k]) continue;
        }
        Log("[*] Map effect: %s shader %s", kShaderNames[k], mine.empty() ? "back to none" : mine.c_str());
        g_OrigSetShader[k](mine.c_str());
        auto state = g_shaderState.Write();
        state->ours[k] = !mine.empty();
        state->shown[k] = mine;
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
        fn[k] = call + 5 + ReadAt<int32_t>(call, 1);
        if (InSection(text, fn[k], sizeof(kProlog)) && memcmp(fn[k], kProlog, sizeof(kProlog)) == 0 &&
            InstallHook(fn[k], kHooks[k], (void**)&g_OrigSetShader[k]))
            hooked++;
        else
            g_OrigSetShader[k] = nullptr;
    }
    if (hooked > 0) g_shadersReady.store(true, std::memory_order_release);
    Log("[%c] Map effects: map %p, portrait %p, post effect %p (%d of 3 hooked)", hooked == kShaderKinds ? '+' : '-',
        (void*)fn[kShaderMap], (void*)fn[kShaderPortrait], (void*)fn[kShaderPost], hooked);
}


// --- Weather & river vial (in-place cl_weather / dota_river_type convar writes) ---
static uint8_t* g_weatherConVar = nullptr;       // the ConVar object: +8 its data
static int g_weatherValueOffset = -1;            // the value in the data, as the update reads it
static const char* const* g_weatherFx = nullptr;  // the effect of each weather type (0..9)
static std::atomic<bool> g_weatherReady{false};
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
    if (reg && InSection(text, reg, 14) && reg[0] == 0x48 && reg[1] == 0x8D && reg[2] == 0x15 &&
        reg[7] == 0x48 && reg[8] == 0x8D && reg[9] == 0x0D)
        g_weatherConVar = reg + 14 + ReadAt<int32_t>(reg, 10);
    uint8_t* riverReg = FindRipRef(text, FindString(rdata, "dota_river_type"));
    if (riverReg && InSection(text, riverReg, 14) && riverReg[0] == 0x48 && riverReg[1] == 0x8D &&
        riverReg[2] == 0x15 && riverReg[7] == 0x48 && riverReg[8] == 0x8D && riverReg[9] == 0x0D)
        g_riverConVar = riverReg + 14 + ReadAt<int32_t>(riverReg, 10);
    // its readers: mov rax,[convar+8]; mov r32,[rax+disp8]. After one, the effect of the type:
    // lea rcx,<client.dll>; mov r14,[rcx+rax*8+table]
    for (size_t i = 0; g_weatherConVar && i + 10 <= text.size; i++) {
        uint8_t* p = text.start + i;
        if (p[0] != 0x48 || p[1] != 0x8B || p[2] != 0x05 || p + 7 + ReadAt<int32_t>(p, 3) != g_weatherConVar + 8 ||
            p[7] != 0x8B || (p[8] & 0xC7) != 0x40)
            continue;
        if (g_weatherValueOffset < 0) g_weatherValueOffset = p[9];
        for (uint8_t* q = p + 10; !g_weatherFx && q < p + 0x60 && q + 15 <= text.start + text.size; q++) {
            if (q[0] == 0x48 && q[1] == 0x8D && q[2] == 0x0D && q + 7 + ReadAt<int32_t>(q, 3) == (uint8_t*)cl &&
                q[7] == 0x4C && q[8] == 0x8B && q[9] == 0xB4 && q[10] == 0xC1) {
                auto table = (const char* const*)((uint8_t*)cl + ReadAt<int32_t>(q, 11));
                // weather 0 has none, the others are effects
                if (IsReadableMem(table, sizeof(const char*) * 10) &&
                    !table[0] && IsReadableMem(table[1], 10) && strncmp(table[1], "particles/", 10) == 0) {
                    g_weatherFx = table;
                }
            }
        }
    }
    if (g_weatherConVar && g_weatherValueOffset >= 0) {
        g_weatherReady.store(true, std::memory_order_release);
    }
    Log("[%c] Weather: cl_weather %p, dota_river_type %p, value +0x%X, effects %p",
        g_weatherConVar && g_weatherValueOffset >= 0 ? '+' : '-',
        (void*)g_weatherConVar, (void*)g_riverConVar, g_weatherValueOffset, (void*)g_weatherFx);
}

void WeatherTick() {
    if (!g_weatherReady.load(std::memory_order_acquire) || g_weatherValueOffset < 0) return;
    LONG want = g_weatherWanted;
    if (want >= 0 && want <= 9 && g_weatherConVar) {
        uint8_t* data = ReadAt<uint8_t*>(g_weatherConVar, 8);
        if (PlausiblePtr(data)) {
            int cur = ReadAt<int>(data, g_weatherValueOffset);
            if (cur == want) {
                if (want) g_weatherOurs = true;
            } else if (want != 0 || g_weatherOurs) {
                // the new weather's effect loaded first: the game creates it only once it is loaded
                if (want > 0 && g_weatherFx && PlausiblePtr(g_weatherFx[want]) && g_SetResourceName && g_BlockingLoad && g_ResourceSystem) {
                    ResourceName name;
                    if (g_SetResourceName(&name, g_weatherFx[want])) {
                        ScopedBoolGuard jitGuard(Tls().inJitLoad);
                        g_BlockingLoad(g_ResourceSystem, &name, 0);
                    }
                }
                Log("[*] Weather: cl_weather %d -> %ld", cur, want);
                WriteAt<int>(data, g_weatherValueOffset, static_cast<int>(want));
                g_weatherOurs = want != 0;
            }
        }
    }
    LONG wantRiver = g_riverWanted;
    if (wantRiver >= 0 && wantRiver <= 7 && g_riverConVar) {
        uint8_t* data = ReadAt<uint8_t*>(g_riverConVar, 8);
        if (PlausiblePtr(data)) {
            int cur = ReadAt<int>(data, g_weatherValueOffset);
            if (cur == wantRiver) {
                if (wantRiver) g_riverOurs = true;
            } else if (wantRiver != 0 || g_riverOurs) {
                if (wantRiver > 0 && kRiverMats[wantRiver] && g_SetResourceName && g_BlockingLoad && g_ResourceSystem) {
                    ResourceName name;
                    if (g_SetResourceName(&name, kRiverMats[wantRiver])) {
                        ScopedBoolGuard jitGuard(Tls().inJitLoad);
                        g_BlockingLoad(g_ResourceSystem, &name, 0);
                    }
                }
                Log("[*] River: dota_river_type %d -> %ld", cur, wantRiver);
                WriteAt<int>(data, g_weatherValueOffset, static_cast<int>(wantRiver));
                g_riverOurs = wantRiver != 0;
            }
        }
    }
}

void ResetMapVisualsOnMenuChange() {
    {
        auto state = g_hudState.Write();
        state->shown = nullptr;
        state->skin.clear();
        state->after.clear();
    }
    {
        auto shaders = g_shaderState.Write();
        for (int k = 0; k < kShaderKinds; k++) {
            shaders->ours[k] = false;
            shaders->shown[k].clear();
        }
    }
}

}  // namespace dsl