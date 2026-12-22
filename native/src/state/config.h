#pragma once

#include "types.h"

namespace dsl {

// --- Shared state (defined in config_state.cpp) ---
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

// --- config.cpp / config_state.cpp ---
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

// Advance the observed version only after successfully reading that version.
struct ConfigVersion {
    FILETIME time{};
    bool loaded = false;
    bool refresh(const std::string& path, bool (*read)(const std::string&));
};
bool LoadStartupConfig();
DWORD WINAPI WatchConfig(LPVOID);
DWORD WINAPI WriteEquips(LPVOID);
ULONGLONG NextPickTick();
void RecordPick(const char* payload, ULONGLONG tick = 0);
void RecordPicksBatch(const std::vector<std::pair<std::string, ULONGLONG>>& picks);

}  // namespace dsl
