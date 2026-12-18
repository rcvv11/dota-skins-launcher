#pragma once

#include "common.h"
#include "gc_proto.h"
#include "offsets.h"

#include <atomic>
#include <map>
#include <set>
#include <string>
#include <unordered_map>
#include <vector>

namespace dsl {

// ============================================================================
// Lock hierarchy (always acquire in this top-to-bottom order when nesting):
//   1. g_personaLock
//   2. g_rulesLock
//   3. g_glowsLock
//   4. g_quickLock
//   5. g_tauntLock
//   6. g_abilityIconsLock
//   7. g_internedIconsLock
//   8. g_loadedAsLock / g_preloadLock / g_equipsLock / g_liveResidentLock /
//      g_matchBindingsLock / g_gemLock / g_itemViewsLock
// ============================================================================

enum RuleMode { kRuleAlways, kRuleMatch, kRuleMenu, kRuleAccount };
enum LoopKind { kDash = 0, kHud = 1 };
enum ShaderKind { kShaderMap = 0, kShaderPortrait = 1, kShaderPost = 2, kShaderKinds = 3 };
enum class AbilityIconDecision { KeepOrig, ForceDefault, Custom };

struct Rules {
    std::unordered_map<std::string, std::string> replacements;
    std::unordered_map<std::string, std::vector<std::string>> heroes;
    std::vector<std::string> hiddenPrefixes;
    std::set<std::string> keep;
    std::unordered_map<std::string, std::string> matchReplacements;
    std::unordered_map<std::string, std::vector<std::string>> matchHeroes;
    std::set<std::string> menuOnly;
    std::unordered_map<std::string, std::string> accountReplacements;
    std::unordered_map<std::string, std::vector<std::string>> accountHeroes;
    std::unordered_map<std::string, std::unordered_map<int, std::string>> wearableModels;
    bool hasOtherExt = false;
    uint64_t epoch = 0;
};

struct QuickDef {
    int def = 0;
    int hero = 0;
    std::string npc;
    std::string slot;
    std::set<std::string> assets;
    bool restoreAccount = false;
    bool body = false;
};

struct QuickPick {
    QuickDef item;
    int slot = -1;
    int style = 0;
    void* view = nullptr;
    ULONGLONG at = 0;
    int displayDef = 0;
    int displayStyle = 0;
    bool rebuildScene = false;
    int previousDef = 0;
};

struct QuickRequest {
    ULONGLONG at = 0;
    std::string payload;
};

struct GlowCp {
    int cp = 0;
    int attach = 1;
    std::string att;
    float vec[3] = {0.f, 0.f, 0.f};
    bool world = false;
    bool parent = false;
};

struct GlowDef {
    std::string npc;
    std::string fx;
    std::string item;
    std::vector<GlowCp> cps;
    std::vector<std::string> parts;
    bool hasParts = false;
    int place = 0;
};

struct MeshMask {
    uint64_t clear = 0;
    uint64_t set = 0;
    uint64_t reset = 0;
};

struct PrismRgb {
    uint8_t r = 0;
    uint8_t g = 0;
    uint8_t b = 0;
    bool operator==(const PrismRgb& o) const { return r == o.r && g == o.g && b == o.b; }
};

struct PersonaDef {
    int hero = 0;
    int def = 0;
    std::string npc;
    int classic = 0;
    bool operator==(const PersonaDef& o) const {
        return hero == o.hero && def == o.def && npc == o.npc && classic == o.classic;
    }
};

struct PersonaPick {
    bool on = false;
    ULONGLONG at = 0;
};

struct WearItem {
    int hero = 0;
    std::string npc;
    std::string slot;
    int def = 0;
    int style = 0;
    bool ownGlows = false;
    bool operator==(const WearItem& o) const {
        return hero == o.hero && npc == o.npc && slot == o.slot &&
               def == o.def && style == o.style && ownGlows == o.ownGlows;
    }
};

struct BodySlot {
    int hero = 0;
    std::string slot;
    int classic = 0;
    std::set<int> bodies;
    bool operator==(const BodySlot& o) const {
        return hero == o.hero && slot == o.slot && classic == o.classic && bodies == o.bodies;
    }
};

struct ActMod {
    std::string npc;
    int hero = 0;
    std::string mod;
    bool persona = false;
    bool operator==(const ActMod& o) const {
        return npc == o.npc && hero == o.hero && mod == o.mod && persona == o.persona;
    }
};

struct EquipEvent {
    ULONGLONG tick = 0;
    uint32_t cls = 0;
    ULONGLONG from = 0;
    uint32_t def = 0;
    std::string labels;
};

struct Section {
    uint8_t* start = nullptr;
    size_t size = 0;
};

struct SchemaField {
    const char* cls;
    const char* field;
    int* out;
};

struct ItemHostOffsets {
    int body = -1;
    int sceneNode = -1;
    int skeleton = -1;
    int modelState = -1;
    int modelName = -1;
    int modelHandle = -1;
    int parent = -1;
    int owner = -1;
    int entity = -1;
    int ownerEntity = -1;
    int designerName = -1;
    int ownerNpc = -1;
};

struct EntityRef {
    void* ent = nullptr;
    uint32_t handle = 0xFFFFFFFFu;
};

struct ScannedEntity {
    int index = -1;
    uint32_t handle = 0;
    const uint8_t* ent = nullptr;
};

struct ScannedModel {
    int index = -1;
    uint32_t handle = 0;
    const uint8_t* ent = nullptr;
    const uint8_t* node = nullptr;
    std::string model;
};

struct WorldScan {
    std::vector<ScannedEntity> entities;
    std::vector<ScannedModel> models;
    bool modelsValid = false;
};

struct ModelRef {
    EntityRef entity;
    const uint8_t* node = nullptr;
    std::string model;
    void* binding = nullptr;
};

struct ItemHost {
    std::string key;
    int index = -1;
    uint32_t handle = 0;
    int parent = -1;
    int owner = -1;
    uint8_t* ent = nullptr;
    ModelRef model;
    EntityRef holder;
};

// --- Shared state (defined in config.cpp) ---
extern Rules* g_rules;
extern std::atomic<LONG> g_rulesHasOtherExt;
extern std::atomic<LONG> g_rulesVersion;
extern std::string g_lang;
extern std::string g_localNpc;
extern std::set<std::string> g_personaNpcs;
extern std::set<std::string> g_personaShownNpcs;
extern SRWLOCK g_rulesLock;

extern std::atomic<LONG> g_inMenu;
extern std::atomic<LONG> g_preGame;
extern std::atomic<LONG> g_uiState;
extern std::atomic<const volatile LONG*> g_clientUiState;
inline constexpr LONG kUiLoading = 1;
inline constexpr LONG kUiInGame = 2;

extern SRWLOCK g_quickLock;
extern std::vector<QuickRequest> g_quickRequests;
extern std::unordered_map<int, std::vector<QuickDef>> g_quickDefs;
extern std::unordered_map<int, std::set<std::string>> g_quickHeroKeys;
extern std::map<std::pair<int, int>, std::unordered_map<std::string, std::string>> g_quickAbilityIcons;
extern std::map<std::pair<int, std::string>, std::set<std::string>> g_quickSlotAbilities;
extern std::map<std::pair<int, int>, QuickPick> g_quickPicks;
extern std::set<std::string> g_quickAssets;
extern std::set<std::string> g_quickNpcs;
extern std::set<std::string> g_quickParticlesReady;
extern std::atomic<LONG> g_quickVersion;

extern SRWLOCK g_glowsLock;
extern std::atomic<LONG> g_glowsVersion;
extern std::string g_glowsJs;
extern std::unordered_map<std::string, std::string> g_itemModels;
extern std::vector<GlowDef> g_glowDefs;
extern std::string g_attackFx;
extern std::atomic<LONG> g_weatherWanted;
extern std::atomic<LONG> g_riverWanted;
extern std::string g_terrainFrom;
extern std::string g_terrainTo;
extern std::string g_hudSkin;
extern std::string g_shaders[kShaderKinds];
extern std::unordered_map<std::string, std::string> g_matGroups;
extern std::unordered_map<std::string, MeshMask> g_meshMasks;
extern std::unordered_map<std::string, uint32_t> g_gems;
extern std::atomic<LONG> g_gemsVersion;
extern std::set<uint32_t> g_prismDefs;
extern std::unordered_map<uint32_t, PrismRgb> g_prismPickByDef;
extern std::unordered_map<uint32_t, uint32_t> g_ethPickByDef;
extern std::unordered_map<int, int> g_kinHeroCounts;
extern std::unordered_map<uint32_t, std::vector<uint32_t>> g_kinPickByDef;
extern std::unordered_map<int, std::vector<uint32_t>> g_kinPickByHero;
extern std::atomic<LONG> g_socketConfigVersion;
extern std::string g_gemColorsJs;
extern std::string g_gemPicksJs;
extern std::string g_gemItemsJs;
extern std::string g_ethGemsJs;
extern std::string g_ethPicksJs;
extern std::string g_kinGemsJs;
extern std::string g_kinPicksJs;
extern std::atomic<LONG> g_refreshPending;

extern SRWLOCK g_tauntLock;
extern std::map<std::string, std::string> g_taunts;
extern std::map<int, std::string> g_tauntDefs;
extern std::map<std::string, int> g_tauntHeroes;

extern SRWLOCK g_personaLock;
extern std::atomic<LONG> g_personaVersion;
extern std::map<std::string, PersonaDef> g_personaDefs;
extern std::set<int> g_personaOn;
extern std::map<int, PersonaPick> g_personaPicked;
extern std::vector<WearItem> g_wearItems;
extern std::vector<WearItem> g_loadoutItems;
extern std::map<std::string, int> g_globalItems;
extern ULONGLONG g_loadoutAppliedAt;
extern std::vector<BodySlot> g_bodySlots;
extern std::map<int, int> g_itemStyles;
extern std::set<std::string> g_noMerge;
extern std::string g_dressedJs;
extern std::vector<ActMod> g_actMods;
extern std::atomic<LONG> g_actModsCount;
extern std::atomic<LONG> g_localHeroId;

extern SRWLOCK g_abilityIconsLock;
extern std::map<std::pair<std::string, bool>, std::unordered_map<std::string, std::string>> g_abilityIcons;
extern std::atomic<LONG> g_abilityIconsVersion;

extern SRWLOCK g_equipsLock;
extern std::vector<EquipEvent> g_equips;
extern HANDLE g_equipsEvent;

// --- Shared engine pointers & Panorama UI state ---
extern void* g_ResourceSystem;
using RunScriptFn = void (*)(void* engine, void* panel, const char* script, const char* path, uint64_t lineCol);
extern RunScriptFn g_OrigRunScript;
extern thread_local bool t_inOurScript;
extern void* g_uiEngine;
extern thread_local void* g_injectPanel;
extern std::atomic<void*> g_loopPanels[2];
extern const char* const kLoopNames[2];
extern std::atomic<LONG> g_glowsSent[2];
extern void** g_entityList;
extern const Section* g_clientRdata;
extern const Section* g_clientData;
extern ItemHostOffsets g_ih;
extern int g_unitNameOffset;
extern std::atomic<int> g_heroIndex;
extern SRWLOCK g_heroLock;
extern std::string g_heroUnit;
std::string GetHeroUnit();
void SetHeroUnit(const std::string& unit);
extern WorldScan* g_tickScan;
extern std::atomic<LONG> g_itemHostsReady;
extern int g_attrManagerOffset;
extern int g_attrItemOffset;
extern int g_viewDefOffset;
extern int g_viewStyleOffset;
extern int g_hiddenByCombinerOffset;
extern int g_isOriginalOffset;
extern uint32_t g_refreshVisualsSlot;
using SetWearableStyleFn = bool (*)(void* wearable, uint8_t style);
using SetHiddenByCombinerFn = void (*)(void* wearable, bool hidden);
extern SetWearableStyleFn g_SetWearableStyle;
extern SetHiddenByCombinerFn g_SetHiddenByCombiner;
using SkeletonSetModelFn = void (*)(void* skeleton, void* binding);
extern SkeletonSetModelFn g_SkeletonSetModel;
inline constexpr char kOwnPrefix[] = "dsl_own/";
inline constexpr size_t kOwnPrefixLen = sizeof(kOwnPrefix) - 1;

// --- config.cpp ---
inline bool EndsWithI(const char* s, size_t len, const char* suf, size_t sufLen) {
    return len > sufLen && _stricmp(s + len - sufLen, suf) == 0;
}
inline bool HasSwappableExt(const char* s, size_t len) {
    if (len >= 5 && (EndsWithI(s, len, ".vmdl", 5) || EndsWithI(s, len, ".vpcf", 5) || EndsWithI(s, len, ".vmat", 5)))
        return true;
    if (len >= 7 && (EndsWithI(s, len, ".vmdl_c", 7) || EndsWithI(s, len, ".vpcf_c", 7) || EndsWithI(s, len, ".vmat_c", 7)))
        return true;
    return false;
}
LONG CurrentUiState();
bool MenuShown();
void AddRule(Rules& rules, const std::string& from, const std::string& to, const std::string& heroes, RuleMode mode);
bool QuickAsset(const std::string& path);
bool QuickNpc(const std::string& npc);
void RebuildQuickAssets();
bool LoadQuickCatalog(const std::string& path);
bool LoadQuickRequests(const std::string& path);
bool RuleActive(const Rules& rules, const std::string& dst);
bool PersonaLookOn(const Rules& rules, const std::string& dst, bool persona);
bool IsHeroVmatRule(const Rules& rules, const std::string& dst);
const std::string* RuleFor(const Rules& rules, const std::string& dst, bool forRead = false);
bool IsAccountRule(const Rules& rules, const std::string& dst, const std::string* to);
bool IsPersonaRule(const Rules& rules, const std::string& dst, const std::string* to);
const char* InternAbilityIcon(const std::string& value);
AbilityIconDecision ResolveAbilityIconOverride(const std::string& npc, const char* rawAbility,
                                               bool personaShown, const char** outCustom);
struct PersonaPresetSnapshot {
    std::vector<PersonaDef> activePersonas;
    std::vector<PersonaDef> classicPersonas;
    std::set<int> personaHeroes;
    std::vector<WearItem> activeLoadout;
    std::vector<WearItem> activeWear;
    std::vector<WearItem> allLoadout;
    std::vector<WearItem> allWear;
    std::map<std::string, int> globalItems;
    std::vector<BodySlot> bodySlots;
    std::map<int, int> itemStyles;
    ULONGLONG appliedAt = 0;
};

inline bool IsPersonaSlotName(const std::string& slot) {
    return slot.size() > 10 && slot.compare(slot.size() - 10, 10, "_persona_1") == 0;
}

bool PersonaShownLocked(int hero);
PersonaPresetSnapshot SnapshotPersonaPreset();
void UpdatePersonaShown();
bool FileTime(const std::string& path, FILETIME& out);
int AttachType(std::string_view s);
bool LoadConfig(const std::string& path);
DWORD WINAPI WatchConfig(LPVOID);
DWORD WINAPI WriteEquips(LPVOID);
ULONGLONG NextPickTick();
void RecordPick(const char* payload, ULONGLONG tick = 0);
void RecordPicksBatch(const std::vector<std::pair<std::string, ULONGLONG>>& picks);

// --- resources.cpp ---
struct ResourceName {
    uint32_t length = 0;
    uint32_t alloc = 0xC00000C8u;
    char data[200] = {};
    uint64_t hash = 0;
    uint64_t type = 0;
    ~ResourceName() {
        if (g_Purge) g_Purge(this, 0);
    }
};
static_assert(sizeof(ResourceName) == 0xE0, "ResourceName layout");

using SetResourceNameFn = bool (*)(ResourceName* name, const char* path);
using BlockingLoadFn = void* (*)(void* rs, ResourceName* name, uintptr_t manifest);
using GetStatusFn = int (*)(void* rs, ResourceName* name);
using FindOrRegisterFn = void* (*)(void* rs, ResourceName* name, uintptr_t flag);
inline constexpr int kResourceResident = 3;
inline constexpr size_t kGetStatusSlot = 0x198 / 8;

inline int ResourceStatus(void* rs, ResourceName* name) {
    if (!rs || !name) return 0;
    auto status = reinterpret_cast<GetStatusFn>((*reinterpret_cast<void***>(rs))[kGetStatusSlot]);
    return status(rs, name);
}

extern SRWLOCK g_loadedAsLock;
extern std::unordered_map<std::string, std::string> g_loadedAs;
extern std::atomic<LONG> g_loadedAsVersion;
extern std::atomic<LONG> g_substituted;
extern std::atomic<DWORD> g_mainThread;
extern BlockingLoadFn g_BlockingLoad;
extern SetResourceNameFn g_SetResourceName;
extern FindOrRegisterFn g_OrigFindOrRegister;
extern thread_local bool t_inJitLoad;
bool IsSwappableResource(const char* name);
bool ResourceResidentNow(const std::string& resource);
bool PreloadsDone();
bool ModelsDone();
bool IsResident(const std::string& model);
void QueuePreloads(const Rules& rules, const std::set<std::string>& extra);
void RunPreloads(ULONGLONG budget = 30);
bool SetupResourceHooks(HMODULE rs);
bool SetupMeshHooks(HMODULE ms);
bool MeshCpuHooked();
bool ModelHasCpuMesh(const void* binding);
void NoteCpuMeshUpgrade(const std::string& model);
bool HasCpuMeshUpgrade(const std::string& model);
bool PersonaModelFor(const char* name, std::string& out);

// --- pe_scan.cpp ---
bool ModuleSection(HMODULE mod, const char* name, Section& out);
uint8_t* FindString(const Section& rdata, const char* s, bool prefix = false);
uint8_t* FindRipRef(const Section& text, const uint8_t* target);
uint8_t* FindCallTo(const Section& text, const uint8_t* target);
uint8_t* FunctionStart(uint8_t* p, size_t limit = 0x1000);
uint8_t* CallAfter(uint8_t* from, size_t len, const uint8_t* pattern, size_t n);
const uint8_t* const* FindVtableByRttiOffset(const uint8_t* base, const Section& text,
                                             const Section& rdata, const Section& data,
                                             const char* typeName, uint32_t wantOffset);
const uint8_t* const* FindVtableByRtti(const uint8_t* base, const Section& text,
                                       const Section& rdata, const Section& data, const char* typeName);
void ReadSchemaOffsets(const Section& rdata, const Section& data, SchemaField* want, size_t n);
int ReadSchemaClassSize(const Section& rdata, const Section& data, const char* cls);
uint8_t* FindMasked(const Section& text, const char* sig);
uint8_t* FindWild(const Section& s, const char* pattern, uint8_t* from = nullptr);
bool HasBytes(const uint8_t* from, size_t len, const uint8_t* pattern, size_t n);
uint8_t* BindingImpl(const Section& text, const Section& rdata, const char* name);
uint8_t* CallIn(uint8_t* from, size_t len, const uint8_t* pattern, size_t n);
void* EntityByIndex(int index);
EntityRef EntityRefAt(int index);
bool EntityRefCurrent(const EntityRef& ref);
int EntityIndexOf(const uint8_t* ent);
bool PlausiblePtr(const void* p);
bool IsReadableMem(const void* p, size_t size);
bool IsA(const void* obj, const char* cls, std::unordered_map<const void*, bool>& seen);

inline bool CachedIsA(const void* obj, const char* cls, std::unordered_map<const void*, bool>& seen, SRWLOCK& lock) {
    if (!PlausiblePtr(obj)) return false;
    const uint8_t* vt = ReadAt<const uint8_t*>(obj, 0);
    if (!PlausiblePtr(vt)) return false;
    {
        SharedLock guard(lock);
        auto it = seen.find(vt);
        if (it != seen.end()) return it->second;
    }
    UniqueLock guard(lock);
    return IsA(obj, cls, seen);
}
std::string ModelOf(const uint8_t* ent, const uint8_t** nodeOut);
void BuildWorldScan(WorldScan& out);
ModelRef CaptureModelRef(const EntityRef& entity);
bool ModelRefCurrent(const ModelRef& ref);
const char* UnitNameOf(const void* npc);
const char* DesignerNameOf(const uint8_t* ent);

template <typename Fn>
inline void ForEachRawWorldEntity(Fn&& fn) {
    uint8_t** chunks = g_entityList ? reinterpret_cast<uint8_t**>(*g_entityList) : nullptr;
    for (int c = 0; chunks && c < 64; c++) {
        uint8_t* chunk = chunks[c];
        if (!chunk) continue;
        for (int i = 0; i < 512; i++) {
            uint8_t* e = chunk + static_cast<size_t>(i) * off::entity::kChunkStride;
            const uint8_t* ent = ReadAt<const uint8_t*>(e, off::entity::kIdentityEntity);
            uint32_t handle = ReadAt<uint32_t>(e, off::entity::kIdentityHandle);
            int index = c * 512 + i;
            if (!ent || static_cast<int>(handle & 0x7fff) != index) continue;
            fn(index, handle, ent);
        }
    }
}

template <typename Fn>
inline void ForEachWorldEntity(Fn&& fn) {
    if (g_tickScan) {
        for (const auto& se : g_tickScan->entities) fn(se.index, se.handle, se.ent);
        return;
    }
    ForEachRawWorldEntity(std::forward<Fn>(fn));
}

template <typename Fn>
inline void ForEachWorldModel(Fn&& fn) {
    if (g_tickScan && g_tickScan->modelsValid) {
        for (const auto& m : g_tickScan->models) fn(m.index, m.handle, m.ent, m.node, m.model);
        return;
    }
    ForEachRawWorldEntity([&](int index, uint32_t handle, const uint8_t* ent) {
        const uint8_t* node = nullptr;
        std::string model = ModelOf(ent, &node);
        if (model.empty() || !node) return;
        fn(index, handle, ent, node, model);
    });
}

// --- loadout.cpp ---
void InvalidateEquippedSetCache();
void MaybeSendQuick(int kind, bool refresh = false);
bool ReconcileQuickNow();
bool QuickEquipped(const char* payload, ULONGLONG pickedAt = 0, int* resolvedDef = nullptr, bool notify = true);
void NotifyQuickEquippedBatch();
void ApplyQuickRequests(int kind);
void PersonaTick(int kind);
void PersonaPicked(const char* payload);
void ResetQuickLoopState(int kind);
void ResolvePersonaEvent(const Section& text);
void DispatchPersonaSelected(bool persona);
void ResolvePersonas(const Section& text, const Section& rdata, const Section& data);
void ResolveCosmeticPicker(const Section& text, const Section& rdata);
int SlotTypeOfIn(const std::string& name);
int SlotTypeOf(const std::string& slot);
int SlotIndexOf(int hero, int type);
int GetEquippedItemDef(int hero, int slot);
bool GetEquippedItemInfo(int hero, int slot, int& outDef, uint64_t& outItemId);
uint8_t* GetInventoryManager();
uint8_t* GetItemViewCtor();
bool IsItemDefVisible(void* itemDef);
void QuickUnequipSlot(int hero, int slot, int prevDef, ULONGLONG at);

// --- inventory.cpp ---
void ResolveNativeInventory(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void InventoryTick(int kind);
bool NativeInventoryActive();
int GetRealEquippedItemDef(int hero, int slot);
void SyncSkipModelCombine();

// --- particles.cpp ---
DWORD WINAPI ResolveItemHosts(LPVOID);
void RefreshItemHosts(bool force = false);
void MaybeSendItemHosts(int kind);
void ClearQuickParticles(bool onlyPresetGlows = false);
void ClearMatchEffects();
void ReleaseLiveBindings();
void ReleaseMatchParticleBindings();
void MatchParticlePreloadTick();
void PreloadPersonaModels();
bool IsLiveResident(const std::string& model);
bool IsLocalHeroNpc(const uint8_t* ent, int index);
std::string UncombinedName(const std::string& m);
void LiveModelTick();
void StyleTick();
void MatchGlowTick();
void AttackFxTick();
void ResetParticlesLoopState(int kind);
void OnParticlesMenuChanged(bool inMenu);
void RunWorldTick(int kind);
void ResolveParticles(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void ResolveProjectiles(const Section& text, const Section& rdata);

// --- taunts.cpp ---
void ResolveTaunts();
void ResolveStances(const Section& text, const Section& rdata, const Section& data);
void SetTextInputState(int kind, bool blocked);
void StartTaunt();
void MaybeTaunt();
void ResetTauntsOnMenuChange();

// --- ability_icons.cpp ---
void ResolveAbilityIcons(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void ResolveUiState(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void MaybeRefreshAbilityIcons(int kind);
void SetLocalNpc(const char* v);
void SetLocalHero(const char* v);
void ResetAbilityIconsOnMenuChange();

// --- map_visuals.cpp ---
void ResolveTerrainAndHud(const Section& text);
void ResolveShaders(const Section& text);
void ResolveWeather(HMODULE cl, const Section& text, const Section& rdata);
void HudSkinTick();
void ShaderTick();
void WeatherTick();
void ResetMapVisualsOnMenuChange();

// --- gameplay.cpp ---
void ResolveMatGroups(const Section& text, const Section& rdata);
void ResolveGems(const Section& text, const Section& rdata, const Section& data);
void MatGroupTick(bool force = false);
void GemTick();
bool GemFor(const uint8_t* ent, uint32_t& color, std::string* keyOut = nullptr);
void TrackGemEffect(void* npc, int32_t fx);
void OnGameplayMenuChanged(bool inMenu);

// --- panorama.cpp ---
void RunDynamicScript(void* panel, const char* tag, const std::string& script);
void SendDressedState(int kind, void* panel, const std::string& dressedObj, bool force = false);
void ResetDressedSentState(int kind);
void MaybeSendGlows(int kind);
void MaybeRefreshPreview();
DWORD WINAPI HookPanorama(LPVOID);

}  // namespace dsl
