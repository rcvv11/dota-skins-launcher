#include "state.h"

#include <algorithm>
#include <atomic>
#include <cstdlib>
#include <cstring>
#include <sstream>

namespace dsl {

// --- Shared state definitions ---
Rules* g_rules = new Rules();
std::atomic<LONG> g_rulesHasOtherExt{0};
std::atomic<LONG> g_rulesVersion{0};
std::string g_lang = "ru";
std::string g_localNpc;
std::set<std::string> g_personaNpcs;
std::set<std::string> g_personaShownNpcs;
SRWLOCK g_rulesLock = SRWLOCK_INIT;

std::atomic<LONG> g_inMenu{1};
std::atomic<LONG> g_preGame{1};
std::atomic<LONG> g_uiState{-1};
std::atomic<const volatile LONG*> g_clientUiState{nullptr};

SRWLOCK g_quickLock = SRWLOCK_INIT;
std::vector<QuickRequest> g_quickRequests;
std::unordered_map<int, std::vector<QuickDef>> g_quickDefs;
std::unordered_map<int, std::set<std::string>> g_quickHeroKeys;
std::map<std::pair<int, int>, std::unordered_map<std::string, std::string>> g_quickAbilityIcons;
std::map<std::pair<int, std::string>, std::set<std::string>> g_quickSlotAbilities;
std::map<std::pair<int, int>, QuickPick> g_quickPicks;
std::set<std::string> g_quickAssets;
std::set<std::string> g_quickNpcs;
std::set<std::string> g_quickParticlesReady;
std::atomic<LONG> g_quickVersion{0};

SRWLOCK g_glowsLock = SRWLOCK_INIT;
std::atomic<LONG> g_glowsVersion{0};
std::string g_glowsJs = "[]";
std::unordered_map<std::string, std::string> g_itemModels;
std::vector<GlowDef> g_glowDefs;
std::string g_attackFx;
std::atomic<LONG> g_weatherWanted{-1};
std::atomic<LONG> g_riverWanted{-1};
std::string g_terrainFrom;
std::string g_terrainTo;
std::string g_hudSkin;
std::string g_shaders[kShaderKinds];
std::unordered_map<std::string, std::string> g_matGroups;
std::unordered_map<std::string, MeshMask> g_meshMasks;
std::unordered_map<std::string, uint32_t> g_gems;
std::atomic<LONG> g_gemsVersion{0};
std::set<uint32_t> g_prismDefs;
std::unordered_map<uint32_t, PrismRgb> g_prismPickByDef;
std::unordered_map<uint32_t, uint32_t> g_ethPickByDef;
std::unordered_map<int, int> g_kinHeroCounts;
std::unordered_map<uint32_t, std::vector<uint32_t>> g_kinPickByDef;
std::unordered_map<int, std::vector<uint32_t>> g_kinPickByHero;
std::atomic<LONG> g_socketConfigVersion{0};
std::string g_gemColorsJs = "[]";
std::string g_gemPicksJs = "{}";
std::string g_gemItemsJs = "[]";
std::string g_ethGemsJs = "[]";
std::string g_ethPicksJs = "{}";
std::string g_kinGemsJs = "{}";
std::string g_kinPicksJs = "{}";
std::atomic<LONG> g_refreshPending{0};

SRWLOCK g_tauntLock = SRWLOCK_INIT;
std::map<std::string, std::string> g_taunts;
std::map<int, std::string> g_tauntDefs;
std::map<std::string, int> g_tauntHeroes;

SRWLOCK g_personaLock = SRWLOCK_INIT;
std::atomic<LONG> g_personaVersion{0};
std::map<std::string, PersonaDef> g_personaDefs;
std::set<int> g_personaOn;
std::map<int, PersonaPick> g_personaPicked;
std::vector<WearItem> g_wearItems;
std::vector<WearItem> g_loadoutItems;
std::map<std::string, int> g_globalItems;
ULONGLONG g_loadoutAppliedAt = 0;
std::vector<BodySlot> g_bodySlots;
std::map<int, int> g_itemStyles;
std::set<std::string> g_noMerge;
std::string g_dressedJs = "{}";
std::vector<ActMod> g_actMods;
std::atomic<LONG> g_actModsCount{0};
std::atomic<LONG> g_localHeroId{0};

SRWLOCK g_abilityIconsLock = SRWLOCK_INIT;
std::map<std::pair<std::string, bool>, std::unordered_map<std::string, std::string>> g_abilityIcons;
std::atomic<LONG> g_abilityIconsVersion{0};

SRWLOCK g_equipsLock = SRWLOCK_INIT;
std::vector<EquipEvent> g_equips;
HANDLE g_equipsEvent = nullptr;

namespace {

Locked<std::set<std::string>> g_internedAbilityIcons;
ULONGLONG g_quickRequestAfter = GetTickCount64();

// Initialized before the watcher starts, then owned exclusively by the watcher.
ConfigVersion catalogVersion, configVersion;

constexpr size_t kMaxEquipHistory = 64;

void AppendPickLocked(const char* payload, ULONGLONG tick) {
    if (!payload) return;
    uint32_t def = static_cast<uint32_t>(strtoul(payload, nullptr, 10));
    const char* bar = strchr(payload, '|');
    std::string labels = bar ? bar + 1 : "";
    g_equips.push_back({tick ? tick : NextPickTick(), 0, 0, def, std::move(labels)});
    if (g_equips.size() > kMaxEquipHistory) {
        g_equips.erase(g_equips.begin(), g_equips.begin() + static_cast<ptrdiff_t>(g_equips.size() - kMaxEquipHistory));
    }
}

}  // namespace

bool FileTime(const std::string& path, FILETIME& out) {
    WIN32_FILE_ATTRIBUTE_DATA data;
    std::wstring wp = Utf8ToWide(path);
    if (wp.empty() || !GetFileAttributesExW(wp.c_str(), GetFileExInfoStandard, &data)) return false;
    out = data.ftLastWriteTime;
    return true;
}

int AttachType(std::string_view s) {
    static const char* const kNames[] = {
        "PATTACH_ABSORIGIN", "PATTACH_ABSORIGIN_FOLLOW", "PATTACH_CUSTOMORIGIN",
        "PATTACH_CUSTOMORIGIN_FOLLOW", "PATTACH_POINT", "PATTACH_POINT_FOLLOW",
        "PATTACH_EYES_FOLLOW", "PATTACH_OVERHEAD_FOLLOW", "PATTACH_WORLDORIGIN",
        "PATTACH_ROOTBONE_FOLLOW", "PATTACH_RENDERORIGIN_FOLLOW", "PATTACH_MAIN_VIEW",
        "PATTACH_WATERWAKE", "PATTACH_CENTER_FOLLOW", "PATTACH_CUSTOM_GAME_STATE_1",
        "PATTACH_HEALTHBAR"
    };
    for (int i = 0; i < static_cast<int>(sizeof(kNames) / sizeof(kNames[0])); i++) {
        if (s == kNames[i]) return i;
    }
    return 1;  // PATTACH_ABSORIGIN_FOLLOW
}

LONG CurrentUiState() {
    if (const volatile LONG* p = g_clientUiState.load(std::memory_order_acquire)) {
        LONG state = *p;
        if (state >= 0 && state <= 3) return state;
    }
    return g_uiState;
}

bool MenuShown() {
    LONG s = CurrentUiState();
    return g_inMenu && s != kUiLoading && s != kUiInGame;
}

void AddRule(Rules& rules, const std::string& from, const std::string& to,
             const std::string& heroes, RuleMode mode) {
    std::string f = Normalize(from), t = Normalize(to);
    if (f.empty() || t.empty() || f == t) return;
    rules.epoch++;
    if (f == "hide") {
        if (t.back() != '/') t += '/';
        rules.hiddenPrefixes.push_back(std::move(t));
    } else if (t == "keep") {
        rules.keep.insert(std::move(f));
    } else {
        if (!HasSwappableExt(f.c_str(), f.size())) {
            rules.hasOtherExt = true;
            g_rulesHasOtherExt.store(1, std::memory_order_release);
        }
        if (mode == kRuleAccount) {
            if (rules.accountReplacements.emplace(f, t).second) {
                for (const auto& h : Split(heroes, ',')) {
                    if (!h.empty()) rules.accountHeroes[f].push_back(Normalize(h));
                }
            }
        } else if (mode == kRuleMatch) {
            if (rules.matchReplacements.emplace(f, t).second) {
                for (const auto& h : Split(heroes, ',')) {
                    if (!h.empty()) rules.matchHeroes[f].push_back(Normalize(h));
                }
                if (!rules.heroes.count(f)) rules.heroes[f] = rules.matchHeroes[f];
            }
        } else if (rules.replacements.emplace(f, t).second) {
            auto& list = rules.heroes[f];
            list.clear();
            for (const auto& h : Split(heroes, ',')) {
                if (!h.empty()) list.push_back(Normalize(h));
            }
            if (mode == kRuleMenu) rules.menuOnly.insert(f);
        }
    }
}

bool QuickAsset(const std::string& path) {
    if (!g_inMenu && !g_preGame) return false;
    SharedLock lock(g_quickLock);
    std::string_view sv(path);
    ConsumePrefix(sv, "dsl_own/");
    return g_quickAssets.count(std::string(sv)) > 0;
}

bool QuickNpc(const std::string& npc) {
    if (!g_inMenu && !g_preGame) return false;
    SharedLock lock(g_quickLock);
    return g_quickNpcs.count(npc) > 0;
}

void RebuildQuickAssets() {
    g_quickAssets.clear();
    g_quickParticlesReady.clear();
    g_quickNpcs.clear();
    for (const auto& p : g_quickPicks) {
        g_quickNpcs.insert(p.second.item.npc);
        g_quickAssets.insert(p.second.item.assets.begin(), p.second.item.assets.end());
    }
    g_quickVersion.fetch_add(1, std::memory_order_acq_rel);
}

bool LoadQuickCatalog(const std::string& path) {
    std::string content;
    if (!ReadFileUtf8(path, content)) return false;
    std::istringstream file(content);
    std::unordered_map<int, std::vector<QuickDef>> defs;
    std::unordered_map<int, std::set<std::string>> heroKeys;
    std::map<std::pair<int, int>, std::unordered_map<std::string, std::string>> abilityIcons;
    std::map<std::pair<int, std::string>, std::set<std::string>> slotAbilities;

    std::string line;
    while (std::getline(file, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        auto f = Split(line, '|');
        if (f.empty()) continue;
        if (f[0] == "quickhero" && f.size() >= 3) {
            int hero = atoi(f[1].c_str());
            if (hero > 0 && !f[2].empty()) heroKeys[hero].insert(HeroKey(f[2]));
        } else if (f[0] == "quickui" && f.size() >= 4) {
            int hero = atoi(f[2].c_str());
            if (hero > 0 && !f[3].empty()) heroKeys[hero].insert(HeroKey(f[3]));
        } else if (f[0] == "quickabilityicon" && f.size() >= 7) {
            int def = atoi(f[1].c_str()), hero = atoi(f[2].c_str()), style = atoi(f[4].c_str());
            std::string slot = Normalize(f[3]), ability = Normalize(f[5]), mod = Normalize(f[6]);
            if (def > 0 && hero > 0 && !slot.empty() && !ability.empty() && !mod.empty()) {
                abilityIcons[{def, style}][ability] = mod;
                slotAbilities[{hero, slot}].insert(ability);
            }
        } else if (f[0] == "quickdef" && f.size() >= 6) {
            QuickDef d;
            d.def = atoi(f[1].c_str());
            d.hero = atoi(f[2].c_str());
            d.npc = Normalize(f[3]);
            d.slot = Normalize(f[4]);
            d.restoreAccount = f.size() > 6 && atoi(f[6].c_str()) == 1;
            d.body = f.size() > 7 && atoi(f[7].c_str()) == 1;
            for (const auto& asset : Split(f[5], ',')) {
                if (!asset.empty()) d.assets.insert(Normalize(asset));
            }
            if (d.def > 0 && d.hero > 0 && !d.npc.empty() && !d.slot.empty()) {
                defs[d.def].push_back(std::move(d));
            }
        }
    }
    if (defs.empty()) return false;

    const size_t defCount = defs.size();
    const size_t heroCount = heroKeys.size();
    const size_t abCount = abilityIcons.size();
    {
        UniqueLock lock(g_quickLock);
        g_quickDefs.swap(defs);
        g_quickHeroKeys.swap(heroKeys);
        g_quickAbilityIcons.swap(abilityIcons);
        g_quickSlotAbilities.swap(slotAbilities);
    }
    Log("[+] Immediate equip catalog: %zu definitions, %zu heroes, %zu ability-icon entries",
        defCount, heroCount, abCount);
    return true;
}

bool LoadQuickRequests(const std::string& path) {
    std::string content;
    if (!ReadFileUtf8(path, content)) return false;
    static std::set<std::string> seenAtLast;
    std::istringstream file(content);
    std::vector<QuickRequest> requests;
    ULONGLONG latest = g_quickRequestAfter;
    std::set<std::string> nextSeen = seenAtLast;
    const ULONGLONG now = GetTickCount64();
    std::string line;
    while (std::getline(file, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        size_t bar = line.find('|');
        if (bar == std::string::npos) continue;
        ULONGLONG at = strtoull(line.c_str(), nullptr, 10);
        if (at < g_quickRequestAfter || at > now || now - at >= 15000) continue;
        std::string payload = line.substr(bar + 1);
        if (at == g_quickRequestAfter && seenAtLast.count(payload) > 0) continue;
        if (at > latest) {
            latest = at;
            nextSeen.clear();
            nextSeen.insert(payload);
        } else if (at == latest) {
            if (!nextSeen.insert(payload).second) continue;
        }
        requests.push_back({at, std::move(payload)});
    }
    if (!requests.empty()) {
        UniqueLock lock(g_quickLock);
        g_quickRequests.insert(g_quickRequests.end(), requests.begin(), requests.end());
    }
    g_quickRequestAfter = latest;
    seenAtLast.swap(nextSeen);
    return true;
}

bool RuleActive(const Rules& rules, const std::string& dst) {
    if (g_inMenu) return true;
    auto h = rules.heroes.find(dst);
    if (h == rules.heroes.end() || h->second.empty()) return true;
    for (const auto& npc : h->second) {
        if (npc == g_localNpc) return true;
    }
    return false;
}

bool PersonaLookOn(const Rules& rules, const std::string& dst, bool persona) {
    for (auto* map : {&rules.matchHeroes, &rules.heroes}) {
        auto h = map->find(dst);
        if (h == map->end()) continue;
        for (const auto& npc : h->second) {
            if (g_personaNpcs.count(npc)) return (g_personaShownNpcs.count(npc) > 0) == persona;
        }
    }
    return persona;
}

bool IsHeroVmatRule(const Rules& rules, const std::string& dst) {
    if (dst.size() <= 5 || _stricmp(dst.c_str() + dst.size() - 5, ".vmat") != 0) return false;
    auto h = rules.heroes.find(dst);
    return h != rules.heroes.end() && !h->second.empty();
}

const std::string* RuleFor(const Rules& rules, const std::string& dst, bool forRead) {
    if (QuickAsset(dst)) return nullptr;
    if (g_inMenu && IsHeroVmatRule(rules, dst)) return nullptr;
    const std::string* to = nullptr;
    const bool isModel = dst.size() > 5 && dst.compare(dst.size() - 5, 5, ".vmdl") == 0;
    if (!g_inMenu) {
        auto m = rules.matchReplacements.find(dst);
        if (m != rules.matchReplacements.end() && !(forRead && isModel) && PersonaLookOn(rules, dst, true)) {
            to = &m->second;
        }
    }
    if (!to) {
        auto it = rules.replacements.find(dst);
        if (it != rules.replacements.end() && (!rules.menuOnly.count(dst) || PersonaLookOn(rules, dst, false))) {
            to = &it->second;
        }
    }
    if (to && RuleActive(rules, dst)) return to;
    if (!g_inMenu && !(forRead && isModel) && !g_personaShownNpcs.count(g_localNpc)) {
        auto a = rules.accountReplacements.find(dst);
        auto heroes = rules.accountHeroes.find(dst);
        if (a != rules.accountReplacements.end() && heroes != rules.accountHeroes.end()) {
            for (const auto& npc : heroes->second) {
                if (npc == g_localNpc) return &a->second;
            }
        }
    }
    return nullptr;
}

bool IsAccountRule(const Rules& rules, const std::string& dst, const std::string* to) {
    auto a = rules.accountReplacements.find(dst);
    return to && a != rules.accountReplacements.end() && a->second == *to;
}

bool IsPersonaRule(const Rules& rules, const std::string& dst, const std::string* to) {
    auto m = rules.matchReplacements.find(dst);
    return to && m != rules.matchReplacements.end() && &m->second == to;
}

const char* InternAbilityIcon(const std::string& value) {
    if (value.empty()) return nullptr;
    {
        auto interned = g_internedAbilityIcons.Read();
        auto it = interned->find(value);
        if (it != interned->end()) return it->c_str();
    }
    return g_internedAbilityIcons.Write()->insert(value).first->c_str();
}

AbilityIconDecision ResolveAbilityIconOverride(const std::string& npc, const char* rawAbility,
                                               bool personaShown, const char** outCustom) {
    if (outCustom) *outCustom = nullptr;
    if (npc.empty() || !rawAbility || !rawAbility[0]) return AbilityIconDecision::KeepOrig;
    std::string ability = Normalize(rawAbility);

    if (!personaShown) {
        bool quickCustom = false, quickReset = false, quickRestore = false;
        std::string quickMod;
        {
            SharedLock lock(g_quickLock);
            for (const auto& kv : g_quickPicks) {
                const QuickPick& pick = kv.second;
                if (pick.item.npc != npc) continue;
                auto sa = g_quickSlotAbilities.find({pick.item.hero, pick.item.slot});
                if (sa == g_quickSlotAbilities.end() || sa->second.count(ability) == 0) continue;
                if (pick.item.restoreAccount) {
                    quickRestore = true;
                    continue;
                }
                bool matched = false;
                for (int st : {pick.style, -1}) {
                    auto it = g_quickAbilityIcons.find({pick.item.def, st});
                    if (it == g_quickAbilityIcons.end()) continue;
                    auto ab = it->second.find(ability);
                    if (ab != it->second.end() && !ab->second.empty()) {
                        quickCustom = true;
                        quickMod = ab->second;
                        matched = true;
                        break;
                    }
                }
                if (!matched) quickReset = true;
            }
        }
        if (quickCustom) {
            if (outCustom) *outCustom = InternAbilityIcon(quickMod);
            return AbilityIconDecision::Custom;
        }
        if (quickRestore) return AbilityIconDecision::KeepOrig;
        if (quickReset) return AbilityIconDecision::ForceDefault;
    }

    std::string mod;
    bool found = false;
    {
        SharedLock lock(g_abilityIconsLock);
        auto hero = g_abilityIcons.find({npc, personaShown});
        if (hero != g_abilityIcons.end()) {
            auto ab = hero->second.find(ability);
            if (ab != hero->second.end()) {
                mod = ab->second;
                found = true;
            }
        }
    }
    if (!found) return AbilityIconDecision::KeepOrig;
    if (mod.empty() || mod == "-") return AbilityIconDecision::ForceDefault;
    if (outCustom) *outCustom = InternAbilityIcon(mod);
    return AbilityIconDecision::Custom;
}

bool PersonaShownLocked(int hero) {
    auto p = g_personaPicked.find(hero);
    return p != g_personaPicked.end() ? p->second.on : g_personaOn.count(hero) > 0;
}

void UpdatePersonaShown() {
    std::set<std::string> all, shown;
    std::map<std::string, int> ids;
    {
        SharedLock lock(g_personaLock);
        for (const auto& d : g_personaDefs) {
            if (d.second.npc.empty()) continue;
            all.insert(d.second.npc);
            ids[d.second.npc] = d.second.hero;
            if (PersonaShownLocked(d.second.hero)) shown.insert(d.second.npc);
        }
    }
    {
        UniqueLock lock(g_rulesLock);
        g_personaNpcs.swap(all);
        g_personaShownNpcs.swap(shown);
        auto id = ids.find(g_localNpc);
        g_localHeroId.store(id != ids.end() ? id->second : 0, std::memory_order_release);
    }
}

PersonaPresetSnapshot SnapshotPersonaPreset() {
    PersonaPresetSnapshot snap;
    {
        SharedLock lock(g_personaLock);
        for (const auto& kv : g_personaDefs) {
            auto p = g_personaPicked.find(kv.second.hero);
            const bool on = (p != g_personaPicked.end()) ? p->second.on : (g_personaOn.count(kv.second.hero) > 0);
            if (on) {
                snap.activePersonas.push_back(kv.second);
                snap.personaHeroes.insert(kv.second.hero);
            } else if (kv.second.classic > 0) {
                snap.classicPersonas.push_back(kv.second);
            }
        }
        snap.allWear = g_wearItems;
        snap.allLoadout = g_loadoutItems;
        snap.globalItems = g_globalItems;
        snap.bodySlots = g_bodySlots;
        snap.itemStyles = g_itemStyles;
        snap.appliedAt = g_loadoutAppliedAt;
    }
    snap.activeLoadout.reserve(snap.allLoadout.size());
    for (const auto& w : snap.allLoadout) {
        const bool isPersonaSlot = IsPersonaSlotName(w.slot);
        if (isPersonaSlot ? !snap.personaHeroes.count(w.hero) : snap.personaHeroes.count(w.hero)) continue;
        snap.activeLoadout.push_back(w);
    }
    snap.activeWear.reserve(snap.allWear.size());
    for (const auto& w : snap.allWear) {
        if (snap.personaHeroes.count(w.hero)) continue;
        snap.activeWear.push_back(w);
    }
    return snap;
}

bool ConfigVersion::refresh(const std::string& path, bool (*read)(const std::string&)) {
    FILETIME observed{};
    if (!FileTime(path, observed)) {
        loaded = false;
        return false;
    }
    if (loaded && CompareFileTime(&time, &observed) == 0) return true;
    if (!read(path)) return false;
    // A replacement during the read will be noticed on the next poll.
    time = observed;
    loaded = true;
    return true;
}

bool LoadStartupConfig() {
    catalogVersion.refresh(g_appDir + "equip_catalog.cfg", LoadQuickCatalog);
    return configVersion.refresh(g_appDir + "model_swap.cfg", LoadConfig);
}

DWORD WINAPI WatchConfig(LPVOID) {
    const std::string cfg = g_appDir + "model_swap.cfg";
    const std::string catalog = g_appDir + "equip_catalog.cfg";
    const std::string requests = g_appDir + "quick_picks.cfg";

    ConfigVersion requestsVersion;

    std::wstring wideDir = Utf8ToWide(g_appDir);
    auto openDirWatch = [&]() -> HANDLE {
        return wideDir.empty() ? INVALID_HANDLE_VALUE
                               : FindFirstChangeNotificationW(
                                     wideDir.c_str(), FALSE,
                                     FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE);
    };
    HANDLE dirWatch = openDirWatch();
    ULONGLONG lastReopenAt = 0;

    while (true) {
        if (dirWatch != INVALID_HANDLE_VALUE && g_shutdownEvent) {
            HANDLE handles[2] = {g_shutdownEvent, dirWatch};
            DWORD w = WaitForMultipleObjects(2, handles, FALSE, 500);
            if (w == WAIT_OBJECT_0) break;
            if (w == WAIT_OBJECT_0 + 1) {
                if (!FindNextChangeNotification(dirWatch)) {
                    FindCloseChangeNotification(dirWatch);
                    dirWatch = INVALID_HANDLE_VALUE;
                    Sleep(250);
                } else {
                    Sleep(10);  // coalesce atomic temp-file rename
                }
            } else if (w == WAIT_FAILED) {
                FindCloseChangeNotification(dirWatch);
                dirWatch = INVALID_HANDLE_VALUE;
                Sleep(250);
            }
        } else if (g_shutdownEvent) {
            if (WaitForSingleObject(g_shutdownEvent, 100) == WAIT_OBJECT_0) break;
            const ULONGLONG now = GetTickCount64();
            if (!wideDir.empty() && now - lastReopenAt >= 3000) {
                lastReopenAt = now;
                dirWatch = openDirWatch();
            }
        } else {
            Sleep(100);
        }

        catalogVersion.refresh(catalog, LoadQuickCatalog);
        requestsVersion.refresh(requests, LoadQuickRequests);
        configVersion.refresh(cfg, LoadConfig);
    }

    if (dirWatch != INVALID_HANDLE_VALUE) FindCloseChangeNotification(dirWatch);
    return 0;
}

ULONGLONG NextPickTick() {
    static std::atomic<ULONGLONG> last{0};
    ULONGLONG prev = last.load(std::memory_order_relaxed);
    for (;;) {
        const ULONGLONG now = GetTickCount64();
        const ULONGLONG next = (now > prev) ? now : (prev + 1);
        if (last.compare_exchange_weak(prev, next, std::memory_order_relaxed)) return next;
    }
}

void RecordPick(const char* payload, ULONGLONG tick) {
    if (!payload) return;
    {
        UniqueLock lock(g_equipsLock);
        AppendPickLocked(payload, tick);
    }
    if (g_equipsEvent) SetEvent(g_equipsEvent);
}

void RecordPicksBatch(const std::vector<std::pair<std::string, ULONGLONG>>& picks) {
    if (picks.empty()) return;
    {
        UniqueLock lock(g_equipsLock);
        for (const auto& [payload, tick] : picks) {
            AppendPickLocked(payload.c_str(), tick);
        }
    }
    if (g_equipsEvent) SetEvent(g_equipsEvent);
}

// Event-driven writer: sleeps indefinitely on g_equipsEvent instead of busy-polling Sleep(30).
DWORD WINAPI WriteEquips(LPVOID) {
    const std::string path = g_appDir + "equips.txt";
    const std::string tmp = path + ".tmp";

    while (true) {
        if (g_equipsEvent && g_shutdownEvent) {
            HANDLE handles[2] = {g_shutdownEvent, g_equipsEvent};
            DWORD w = WaitForMultipleObjects(2, handles, FALSE, INFINITE);
            if (w == WAIT_OBJECT_0) break;
            if (w == WAIT_FAILED) {
                Sleep(250);
                continue;
            }
        } else {
            Sleep(100);
        }

        std::vector<EquipEvent> all;
        {
            SharedLock lock(g_equipsLock);
            all = g_equips;
        }
        FILE* f = OpenFileUtf8(tmp, L"w");
        if (!f) continue;
        for (const auto& e : all) {
            fprintf(f, "%llu|%u|%llu|%u|%s\n", e.tick, e.cls, e.from, e.def, e.labels.c_str());
        }
        fclose(f);
        for (int attempt = 0; attempt < 5; attempt++) {
            if (MoveFileUtf8(tmp, path)) break;
            Sleep(10);
        }
    }
    return 0;
}

}  // namespace dsl
