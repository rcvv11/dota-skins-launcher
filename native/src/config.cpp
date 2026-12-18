#include "state.h"

#include <algorithm>
#include <atomic>
#include <charconv>
#include <cmath>
#include <cstdlib>
#include <memory>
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
SRWLOCK g_internedIconsLock = SRWLOCK_INIT;
std::set<std::string> g_internedAbilityIcons;
ULONGLONG g_quickRequestAfter = GetTickCount64();

void WriteGlowJs(JsonWriter& jw, const std::vector<std::string>& f) {
    jw.BeginObject();
    jw.Key("npc"); jw.String(f[1]);
    jw.Key("fx");  jw.String(f[2]);
    jw.Key("cps");
    jw.BeginArray();
    for (const auto& d : Split(f[3], ';')) {
        auto p = Split(d, ':');
        if (p.size() < 3 || p[0].empty()) continue;
        jw.BeginArray();
        jw.Int(atoi(p[0].c_str()));
        jw.String(p[1]);
        jw.String(p[2]);
        jw.EndArray();
    }
    jw.EndArray();
    if (f.size() > 4 && !f[4].empty()) {
        jw.Key("item");
        jw.String(Normalize(f[4]));
    }
    if (f.size() > 5) {
        jw.Key("parts");
        jw.BeginArray();
        for (const auto& part : Split(f[5], ',')) {
            if (!part.empty()) jw.String(part);
        }
        jw.EndArray();
    }
    if (f.size() > 6 && !f[6].empty()) {
        jw.Key("place");
        jw.Int(atoi(f[6].c_str()));
    }
    jw.EndObject();
}

float ParseFloatC(std::string_view sv) {
    while (!sv.empty() && (sv.front() == ' ' || sv.front() == '\t')) sv.remove_prefix(1);
    while (!sv.empty() && (sv.back() == ' ' || sv.back() == '\t')) sv.remove_suffix(1);
    if (sv.empty()) return 0.0f;
    if (sv.front() == '+') {
        sv.remove_prefix(1);
        if (sv.empty() || sv.front() == '-' || sv.front() == '+') return 0.0f;
    }
    float val = 0.0f;
    const char* end = sv.data() + sv.size();
    auto res = std::from_chars(sv.data(), end, val);
    return (res.ec == std::errc{} && res.ptr == end && std::isfinite(val)) ? val : 0.0f;
}

std::string LowerAscii(std::string_view sv) {
    std::string out(sv);
    for (char& ch : out) {
        if (ch >= 'A' && ch <= 'Z') ch = static_cast<char>(ch + ('a' - 'A'));
    }
    return out;
}

GlowDef GlowDefOf(const std::vector<std::string>& f) {
    GlowDef d;
    d.npc = f[1];
    d.fx = Normalize(f[2]);
    d.item = f.size() > 4 ? Normalize(f[4]) : std::string();
    d.hasParts = f.size() > 5;
    if (d.hasParts) {
        for (const auto& p : Split(f[5], ',')) {
            if (!p.empty()) d.parts.push_back(Normalize(p));
        }
    }
    d.place = f.size() > 6 ? atoi(f[6].c_str()) : 0;
    for (const auto& s : Split(f[3], ';')) {
        auto p = Split(s, ':');
        if (p.size() < 3 || p[0].empty()) continue;
        GlowCp c{};
        c.cp = atoi(p[0].c_str());
        c.attach = AttachType(p[1]);
        c.world = (p[1] == "PATTACH_WORLDORIGIN");
        if (c.world) {
            auto v = Split(p[2], ',');
            for (int k = 0; k < 3; k++) {
                c.vec[k] = (v.size() == 3) ? ParseFloatC(v[k]) : 0.0f;
            }
        } else {
            c.parent = !p[2].empty() && p[2][0] == '^';
            c.att = c.parent ? p[2].substr(1) : p[2];
        }
        d.cps.push_back(std::move(c));
    }
    return d;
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
    std::istringstream file(content);
    std::vector<QuickRequest> requests;
    ULONGLONG latest = g_quickRequestAfter;
    const ULONGLONG now = GetTickCount64();
    std::string line;
    while (std::getline(file, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        size_t bar = line.find('|');
        if (bar == std::string::npos) continue;
        ULONGLONG at = strtoull(line.c_str(), nullptr, 10);
        if (at <= g_quickRequestAfter || at > now || now - at >= 15000) continue;
        requests.push_back({at, line.substr(bar + 1)});
        latest = std::max(latest, at);
    }
    {
        UniqueLock lock(g_quickLock);
        g_quickRequests.insert(g_quickRequests.end(), requests.begin(), requests.end());
    }
    g_quickRequestAfter = latest;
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
        SharedLock lock(g_internedIconsLock);
        auto it = g_internedAbilityIcons.find(value);
        if (it != g_internedAbilityIcons.end()) return it->c_str();
    }
    UniqueLock lock(g_internedIconsLock);
    return g_internedAbilityIcons.insert(value).first->c_str();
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

namespace {

struct ParsedConfig {
    std::unique_ptr<Rules> fresh{new Rules()};
    JsonWriter glowsJw, gemColorsJw, gemItemsJw, ethGemsJw;

    std::map<std::string, std::pair<std::string, std::string>> gemPicks;
    struct EthPickEntry { std::string key; int eff = 0; std::string color; };
    std::map<std::string, EthPickEntry> ethPicks;
    std::map<std::string, std::vector<std::pair<int, std::string>>> kinGems;
    std::map<std::string, std::vector<int>> kinPicks;
    std::map<std::string, std::string> taunts;
    std::map<int, std::string> tauntDefs;
    std::map<std::string, int> tauntHeroes;
    std::set<std::string> itemKeys;
    std::set<std::string> glowFiles;
    std::vector<GlowDef> glowDefs;
    std::string attackFx;
    LONG weather = -1;
    LONG river = -1;
    std::string terrainFrom, terrainTo, hudSkin;
    std::string shaders[kShaderKinds];
    std::unordered_map<std::string, std::string> matGroups;
    std::unordered_map<std::string, MeshMask> meshMasks;
    std::unordered_map<std::string, uint32_t> gems;
    std::unordered_map<std::string, PrismRgb> prismPalette;
    std::set<uint32_t> prismDefs;
    std::vector<std::pair<uint32_t, std::string>> prismPickNames;
    std::unordered_map<uint32_t, uint32_t> ethPickByDef;
    std::unordered_map<int, int> kinHeroCounts;
    std::unordered_map<uint32_t, std::vector<uint32_t>> kinPickByDef;
    std::unordered_map<int, std::vector<uint32_t>> kinPickByHero;
    std::map<std::string, PersonaDef> personaDefs;
    std::set<int> personaOn;
    std::vector<WearItem> wearItems;
    std::vector<WearItem> loadoutItems;
    std::map<std::string, int> globalItems;
    ULONGLONG appliedAt = 0;
    std::vector<BodySlot> bodySlots;
    std::set<std::string> noMerge;
    std::map<int, int> itemStyles;
    std::vector<ActMod> actMods;
    std::map<std::pair<std::string, bool>, std::unordered_map<std::string, std::string>> abilityIcons;
    std::string lang = "ru";

    ParsedConfig() {
        glowsJw.BeginArray();
        gemColorsJw.BeginArray();
        gemItemsJw.BeginArray();
        ethGemsJw.BeginArray();
    }
};

using DirectiveFn = void (*)(ParsedConfig&, std::string_view, std::string_view);

void ParseWearEntry(std::vector<WearItem>& out, std::string_view sv) {
    auto f = Split(sv, '|');
    if (f.size() >= 5 && atoi(f[0].c_str()) > 0 && atoi(f[3].c_str()) > 0) {
        out.push_back({atoi(f[0].c_str()), f[1], f[2], atoi(f[3].c_str()),
                       atoi(f[4].c_str()), f.size() > 5 && f[5] == "1"});
    }
}

void HandleLang(ParsedConfig& c, std::string_view sv, std::string_view) { c.lang.assign(sv); }
void HandleApplied(ParsedConfig& c, std::string_view sv, std::string_view) { c.appliedAt = strtoull(std::string(sv).c_str(), nullptr, 10); }
void HandleIgnored(ParsedConfig&, std::string_view, std::string_view) {}

void HandleSlotModel(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 3) return;
    std::string model = Normalize(f[1]);
    if (model.size() <= 5 || model.compare(model.size() - 5, 5, ".vmdl") != 0) return;
    for (const auto& d : Split(f[2], ',')) {
        if (int def = atoi(d.c_str()); def > 0) c.fresh->wearableModels[Normalize(f[0])].emplace(def, model);
    }
}

void HandleAccountSwap(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 3 && !f[0].empty()) AddRule(*c.fresh, f[1], f[2], f[0], kRuleAccount);
}

void HandleGlobalItem(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    int def = f.size() >= 2 ? atoi(f[1].c_str()) : 0;
    if (f.size() >= 2 && !f[0].empty() && def > 0) c.globalItems[Normalize(f[0])] = def;
}

void HandlePersonaDef(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 3 && atoi(f[1].c_str()) > 0 && atoi(f[2].c_str()) > 0) {
        c.personaDefs[f[0]] = {
            atoi(f[1].c_str()),
            atoi(f[2].c_str()),
            f.size() > 3 ? Normalize(f[3]) : std::string(),
            f.size() > 4 ? atoi(f[4].c_str()) : 0
        };
    }
}

void HandlePersona(ParsedConfig& c, std::string_view sv, std::string_view) {
    if (int hero = atoi(std::string(sv).c_str())) c.personaOn.insert(hero);
}

void HandleLoadout(ParsedConfig& c, std::string_view sv, std::string_view) { ParseWearEntry(c.loadoutItems, sv); }
void HandleWear(ParsedConfig& c, std::string_view sv, std::string_view) { ParseWearEntry(c.wearItems, sv); }

void HandleBodySlot(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 4 || atoi(f[0].c_str()) <= 0 || atoi(f[2].c_str()) <= 0) return;
    BodySlot b{atoi(f[0].c_str()), f[1], atoi(f[2].c_str()), {}};
    for (const auto& d : Split(f[3], ',')) {
        if (int def = atoi(d.c_str())) b.bodies.insert(def);
    }
    if (!b.bodies.empty()) c.bodySlots.push_back(std::move(b));
}

void HandleItemStyle(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 2 && atoi(f[0].c_str()) > 0) c.itemStyles[atoi(f[0].c_str())] = atoi(f[1].c_str());
}

void HandleNoMerge(ParsedConfig& c, std::string_view sv, std::string_view) { c.noMerge.insert(Normalize(std::string(sv))); }

void HandleActMod(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 4 && !f[0].empty() && !f[2].empty()) {
        c.actMods.push_back({f[0], atoi(f[1].c_str()), f[2], f[3] == "1"});
    }
}

void HandleAbilityIcon(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 4 && !f[0].empty() && !f[1].empty() && !f[2].empty()) {
        std::string npc = Normalize(f[0]);
        std::string ability = Normalize(f[1]);
        std::string mod = (f[2] == "-") ? std::string("-") : Normalize(f[2]);
        c.abilityIcons[{npc, f[3] == "1"}][ability] = std::move(mod);
    }
}

void HandleTerrain(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 2) {
        c.terrainFrom = Normalize(f[0]);
        c.terrainTo = Normalize(f[1]);
    }
}

void HandleGem(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 2 && !f[0].empty() && f[1].size() == 6) {
        uint32_t rgb = static_cast<uint32_t>(strtoul(f[1].c_str(), nullptr, 16));
        c.gems[Normalize(f[0])] = ((rgb >> 16) & 0xFF) | (rgb & 0xFF00) | ((rgb & 0xFF) << 16) | 0xFF000000u;
    }
}

void HandleGemColor(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 2 || f[0].empty()) return;
    c.gemColorsJw.BeginArray();
    c.gemColorsJw.String(f[0]);
    c.gemColorsJw.String(f[1]);
    c.gemColorsJw.EndArray();
    if (f[1].size() == 6) {
        uint32_t rgb = static_cast<uint32_t>(strtoul(f[1].c_str(), nullptr, 16));
        c.prismPalette[Normalize(f[0])] = {
            static_cast<uint8_t>((rgb >> 16) & 0xFF),
            static_cast<uint8_t>((rgb >> 8) & 0xFF),
            static_cast<uint8_t>(rgb & 0xFF)
        };
    }
}

void HandleGemItem(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.empty() || f[0].empty()) return;
    c.gemItemsJw.BeginArray();
    c.gemItemsJw.String(f[0]);
    c.gemItemsJw.String(f.size() >= 2 ? f[1] : "");
    c.gemItemsJw.EndArray();
    if (f.size() >= 3 && !f[2].empty()) {
        if (uint32_t def = static_cast<uint32_t>(strtoul(f[2].c_str(), nullptr, 10))) c.prismDefs.insert(def);
    }
}

void HandleGemPick(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 2 || f[0].empty()) return;
    c.gemPicks[LowerAscii(f[0])] = {f[0], f[1]};
    if (f.size() >= 3 && !f[2].empty()) {
        if (uint32_t def = static_cast<uint32_t>(strtoul(f[2].c_str(), nullptr, 10))) {
            c.prismPickNames.emplace_back(def, Normalize(f[1]));
        }
    }
}

void HandleEthGem(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 2 || f[0].empty() || f[1].empty()) return;
    c.ethGemsJw.BeginArray();
    c.ethGemsJw.Int(atoi(f[0].c_str()));
    c.ethGemsJw.String(f[1]);
    c.ethGemsJw.String(f.size() >= 3 ? f[2] : "");
    c.ethGemsJw.Int(f.size() >= 4 && f[3] == "1" ? 1 : 0);
    c.ethGemsJw.Int(f.size() >= 5 && f[4] == "1" ? 1 : 0);
    c.ethGemsJw.EndArray();
}

void HandleEthPick(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 2 || f[0].empty()) return;
    int eff = atoi(f[1].c_str());
    c.ethPicks[LowerAscii(f[0])] = {f[0], eff, f.size() >= 3 ? f[2] : std::string()};
    if (f.size() >= 4 && !f[3].empty() && eff > 0) {
        if (uint32_t def = static_cast<uint32_t>(strtoul(f[3].c_str(), nullptr, 10))) {
            c.ethPickByDef[def] = static_cast<uint32_t>(eff);
        }
    }
}

void HandleKinGem(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 3 || f[0].empty() || f[1].empty() || f[2].empty()) return;
    c.kinGems[Normalize(f[0])].emplace_back(atoi(f[1].c_str()), f[2]);
    if (f.size() >= 4 && !f[3].empty()) {
        if (int hid = atoi(f[3].c_str()); hid > 0) c.kinHeroCounts[hid]++;
    }
}

void HandleKinPick(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 2 || f[0].empty()) return;
    auto& dst = c.kinPicks[Normalize(f[0])];
    int hid = (f.size() >= 3 && !f[2].empty()) ? atoi(f[2].c_str()) : 0;
    for (const auto& s : Split(f[1], ',')) {
        if (s.empty()) continue;
        int id = atoi(s.c_str());
        dst.push_back(id);
        if (hid > 0 && id >= 0) c.kinPickByHero[hid].push_back(static_cast<uint32_t>(id));
    }
}

void HandleKinItem(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() < 2 || f[0].empty()) return;
    if (uint32_t def = static_cast<uint32_t>(strtoul(f[0].c_str(), nullptr, 10))) {
        auto& dst = c.kinPickByDef[def];
        for (const auto& s : Split(f[1], ',')) {
            if (!s.empty()) dst.push_back(static_cast<uint32_t>(strtoul(s.c_str(), nullptr, 10)));
        }
    }
}

void HandleMeshMask(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 4 && !f[0].empty()) {
        MeshMask m{strtoull(f[1].c_str(), nullptr, 10),
                   strtoull(f[2].c_str(), nullptr, 10),
                   strtoull(f[3].c_str(), nullptr, 10)};
        if (m.clear && m.set) c.meshMasks[Normalize(f[0])] = m;
    }
}

void HandleMatGroup(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 2 && !f[0].empty() && !f[1].empty()) c.matGroups[Normalize(f[0])] = f[1];
}

void HandleShader(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    int kind = f.size() < 2 ? -1
             : f[0] == "map" ? kShaderMap
             : f[0] == "portrait" ? kShaderPortrait
             : f[0] == "post" ? kShaderPost : -1;
    if (kind >= 0) {
        c.shaders[kind] = Normalize(f[1]);
        if (!c.shaders[kind].empty()) c.glowFiles.insert(c.shaders[kind]);
    }
}

void HandleHudSkin(ParsedConfig& c, std::string_view sv, std::string_view) { c.hudSkin = Normalize(std::string(sv)); }
void HandleWeather(ParsedConfig& c, std::string_view sv, std::string_view) { c.weather = atoi(std::string(sv).c_str()); }
void HandleRiver(ParsedConfig& c, std::string_view sv, std::string_view) { c.river = atoi(std::string(sv).c_str()); }

void HandleAttack(ParsedConfig& c, std::string_view sv, std::string_view) {
    c.attackFx = Normalize(std::string(sv));
    if (!c.attackFx.empty()) c.glowFiles.insert(c.attackFx);
}

void HandleTauntDef(ParsedConfig& c, std::string_view sv, std::string_view) {
    size_t bar = sv.find('|');
    if (bar == std::string_view::npos) return;
    int def = atoi(std::string(sv.substr(0, bar)).c_str());
    if (def > 0) c.tauntDefs[def] = std::string(sv.substr(bar + 1));
}

void HandleTauntHero(ParsedConfig& c, std::string_view sv, std::string_view) {
    auto f = Split(sv, '|');
    if (f.size() >= 2 && atoi(f[1].c_str()) > 0) c.tauntHeroes[f[0]] = atoi(f[1].c_str());
}

void HandleTaunt(ParsedConfig& c, std::string_view sv, std::string_view) {
    size_t bar = sv.find('|');
    if (bar != std::string_view::npos) {
        c.taunts[std::string(sv.substr(0, bar))] = std::string(sv.substr(bar + 1));
    }
}

void HandleGlow(ParsedConfig& c, std::string_view, std::string_view fullLine) {
    auto f = Split(fullLine, '|');
    if (f.size() < 4) return;
    if (!(f.size() > 6 && f[6] == "2")) WriteGlowJs(c.glowsJw, f);
    if (f.size() > 4 && !f[4].empty()) c.itemKeys.insert(Normalize(f[4]));
    if (!f[2].empty()) c.glowFiles.insert(Normalize(f[2]));
    c.glowDefs.push_back(GlowDefOf(f));
    if (f.size() > 5) {
        for (const auto& part : Split(f[5], ',')) {
            if (!part.empty()) c.glowFiles.insert(Normalize(part));
        }
    }
}

struct ConfigDirective {
    const char* prefix;
    DirectiveFn handler;
};

constexpr ConfigDirective kConfigDirectives[] = {
    {"lang|",        &HandleLang},
    {"applied|",     &HandleApplied},
    {"slotmodel|",   &HandleSlotModel},
    {"accountswap|", &HandleAccountSwap},
    {"globalitem|",  &HandleGlobalItem},
    {"personadef|",  &HandlePersonaDef},
    {"persona|",     &HandlePersona},
    {"loadout|",     &HandleLoadout},
    {"wear|",        &HandleWear},
    {"bodyslot|",    &HandleBodySlot},
    {"itemstyle|",   &HandleItemStyle},
    {"nomerge|",     &HandleNoMerge},
    {"actmod|",      &HandleActMod},
    {"abilityicon|", &HandleAbilityIcon},
    {"slotdef|",     &HandleIgnored},
    {"picked|",      &HandleIgnored},
    {"restart|",     &HandleIgnored},
    {"terrain|",     &HandleTerrain},
    {"gem|",         &HandleGem},
    {"gemcolor|",    &HandleGemColor},
    {"gemitem|",     &HandleGemItem},
    {"gempick|",     &HandleGemPick},
    {"ethgem|",      &HandleEthGem},
    {"ethpick|",     &HandleEthPick},
    {"kingem|",      &HandleKinGem},
    {"kinpick|",     &HandleKinPick},
    {"kinitem|",     &HandleKinItem},
    {"meshmask|",    &HandleMeshMask},
    {"matgroup|",    &HandleMatGroup},
    {"shader|",      &HandleShader},
    {"hudskin|",     &HandleHudSkin},
    {"weather|",     &HandleWeather},
    {"river|",       &HandleRiver},
    {"attack|",      &HandleAttack},
    {"tauntdef|",    &HandleTauntDef},
    {"taunthero|",   &HandleTauntHero},
    {"taunt|",       &HandleTaunt},
    {"glow|",        &HandleGlow},
};

void DispatchConfigLine(ParsedConfig& cfg, std::string_view line) {
    for (const auto& d : kConfigDirectives) {
        std::string_view sv = line;
        if (ConsumePrefix(sv, d.prefix)) {
            d.handler(cfg, sv, line);
            return;
        }
    }
    auto rule = Split(line, '|');
    if (rule.size() >= 2) {
        RuleMode mode = rule.size() > 3 && rule[3] == "match" ? kRuleMatch
                      : rule.size() > 3 && rule[3] == "menu"  ? kRuleMenu
                      : kRuleAlways;
        AddRule(*cfg.fresh, rule[0], rule[1], rule.size() > 2 ? rule[2] : std::string(), mode);
    }
}

void CommitParsedConfig(ParsedConfig& c, const std::string& path) {
    c.glowsJw.EndArray();
    c.gemColorsJw.EndArray();
    c.gemItemsJw.EndArray();
    c.ethGemsJw.EndArray();

    JsonWriter gemPicksJw;
    gemPicksJw.BeginObject();
    for (const auto& e : c.gemPicks) {
        gemPicksJw.Key(e.second.first);
        gemPicksJw.String(e.second.second);
    }
    gemPicksJw.EndObject();

    JsonWriter ethPicksJw;
    ethPicksJw.BeginObject();
    for (const auto& e : c.ethPicks) {
        ethPicksJw.Key(e.second.key);
        ethPicksJw.BeginArray();
        ethPicksJw.Int(e.second.eff);
        ethPicksJw.String(e.second.color);
        ethPicksJw.EndArray();
    }
    ethPicksJw.EndObject();

    JsonWriter kinGemsJw;
    kinGemsJw.BeginObject();
    for (const auto& e : c.kinGems) {
        kinGemsJw.Key(e.first);
        kinGemsJw.BeginArray();
        for (const auto& g : e.second) {
            kinGemsJw.BeginArray();
            kinGemsJw.Int(g.first);
            kinGemsJw.String(g.second);
            kinGemsJw.EndArray();
        }
        kinGemsJw.EndArray();
    }
    kinGemsJw.EndObject();

    JsonWriter kinPicksJw;
    kinPicksJw.BeginObject();
    for (const auto& e : c.kinPicks) {
        kinPicksJw.Key(e.first);
        kinPicksJw.BeginArray();
        for (int id : e.second) kinPicksJw.Int(id);
        kinPicksJw.EndArray();
    }
    kinPicksJw.EndObject();

    std::unordered_map<std::string, std::string> itemModels;
    for (const auto& k : c.itemKeys) itemModels[k] = k;
    for (auto* map : {&c.fresh->replacements, &c.fresh->matchReplacements}) {
        for (const auto& r : *map) {
            if (c.itemKeys.count(r.second)) itemModels.emplace(r.first, r.second);
        }
    }

    Rules* fresh = c.fresh.release();
    Rules* old = nullptr;
    {
        UniqueLock lock(g_rulesLock);
        g_lang = (c.lang == "en") ? "en" : "ru";
        old = g_rules;
        g_rules = fresh;
        g_rulesHasOtherExt.store(fresh->hasOtherExt ? 1 : 0, std::memory_order_release);
    }
    g_rulesVersion.fetch_add(1, std::memory_order_acq_rel);

    {
        bool abChanged = false;
        {
            UniqueLock lock(g_abilityIconsLock);
            abChanged = (c.abilityIcons != g_abilityIcons);
            g_abilityIcons.swap(c.abilityIcons);
        }
        if (abChanged) g_abilityIconsVersion.fetch_add(1, std::memory_order_acq_rel);
    }

    {
        UniqueLock lock(g_glowsLock);
        g_glowsJs = c.glowsJw.Take();
        g_itemModels.swap(itemModels);
        g_glowDefs.swap(c.glowDefs);
        g_attackFx = std::move(c.attackFx);
        g_terrainFrom = std::move(c.terrainFrom);
        g_terrainTo = std::move(c.terrainTo);
        g_hudSkin = std::move(c.hudSkin);
        for (int k = 0; k < kShaderKinds; k++) g_shaders[k] = std::move(c.shaders[k]);
        g_matGroups.swap(c.matGroups);
        g_meshMasks.swap(c.meshMasks);
        if (g_gems != c.gems) {
            g_gems.swap(c.gems);
            g_gemsVersion.fetch_add(1, std::memory_order_acq_rel);
        }
        std::unordered_map<uint32_t, PrismRgb> prismPickByDef;
        for (const auto& kv : c.prismPickNames) {
            auto pit = c.prismPalette.find(kv.second);
            if (pit != c.prismPalette.end()) prismPickByDef[kv.first] = pit->second;
        }
        bool socketsChanged = c.prismDefs != g_prismDefs || prismPickByDef != g_prismPickByDef ||
                              c.ethPickByDef != g_ethPickByDef || c.kinHeroCounts != g_kinHeroCounts ||
                              c.kinPickByDef != g_kinPickByDef || c.kinPickByHero != g_kinPickByHero;
        g_prismDefs.swap(c.prismDefs);
        g_prismPickByDef.swap(prismPickByDef);
        g_ethPickByDef.swap(c.ethPickByDef);
        g_kinHeroCounts.swap(c.kinHeroCounts);
        g_kinPickByDef.swap(c.kinPickByDef);
        g_kinPickByHero.swap(c.kinPickByHero);
        if (socketsChanged) g_socketConfigVersion.fetch_add(1, std::memory_order_acq_rel);
        g_gemColorsJs = c.gemColorsJw.Take();
        g_gemPicksJs = gemPicksJw.Take();
        g_gemItemsJs = c.gemItemsJw.Take();
        g_ethGemsJs = c.ethGemsJw.Take();
        g_ethPicksJs = ethPicksJw.Take();
        g_kinGemsJs = kinGemsJw.Take();
        g_kinPicksJs = kinPicksJw.Take();
        g_weatherWanted.store(c.weather >= 0 && c.weather <= 9 ? c.weather : -1, std::memory_order_release);
        g_riverWanted.store(c.river >= 0 && c.river <= 7 ? c.river : -1, std::memory_order_release);
    }

    {
        UniqueLock lock(g_tauntLock);
        g_taunts.swap(c.taunts);
        g_tauntDefs.swap(c.tauntDefs);
        g_tauntHeroes.swap(c.tauntHeroes);
    }

    {
        bool changed = false;
        {
            UniqueLock lock(g_personaLock);
            changed = c.personaDefs != g_personaDefs || c.personaOn != g_personaOn || c.wearItems != g_wearItems ||
                      c.bodySlots != g_bodySlots || c.loadoutItems != g_loadoutItems ||
                      c.globalItems != g_globalItems || c.appliedAt != g_loadoutAppliedAt;
            g_personaDefs.swap(c.personaDefs);
            g_personaOn.swap(c.personaOn);
            g_wearItems.swap(c.wearItems);
            g_loadoutItems.swap(c.loadoutItems);
            g_globalItems.swap(c.globalItems);
            g_loadoutAppliedAt = c.appliedAt;
            g_bodySlots.swap(c.bodySlots);
            g_noMerge.swap(c.noMerge);
            g_itemStyles.swap(c.itemStyles);
            g_actMods.swap(c.actMods);
            g_actModsCount.store(static_cast<LONG>(g_actMods.size()), std::memory_order_release);
            const ULONGLONG now = GetTickCount64();
            for (auto it = g_personaPicked.begin(); it != g_personaPicked.end();) {
                bool agrees = (g_personaOn.count(it->first) > 0) == it->second.on;
                if (agrees || now - it->second.at > 15000) {
                    if (!agrees) changed = true;
                    it = g_personaPicked.erase(it);
                } else {
                    ++it;
                }
            }
        }
        UpdatePersonaShown();
        if (changed) g_personaVersion.fetch_add(1, std::memory_order_acq_rel);
    }

    g_glowsVersion.fetch_add(1, std::memory_order_acq_rel);
    static bool first = true;
    if (!first) g_refreshPending.store(1, std::memory_order_release);
    first = false;

    std::set<std::string> preload = c.glowFiles;
    if (old) {
        for (const auto& r : old->replacements) {
            auto nowIt = fresh->replacements.find(r.first);
            if ((nowIt == fresh->replacements.end() || nowIt->second != r.second) &&
                IsSwappableResource(r.first.c_str())) {
                preload.insert(r.first);
            }
        }
    }
    delete old;
    QueuePreloads(*fresh, preload);
    Log("[+] Config %s: %zu replacements, %zu hidden folders",
        path.c_str(), fresh->replacements.size(), fresh->hiddenPrefixes.size());
}

}  // namespace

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

bool LoadConfig(const std::string& path) {
    std::string content;
    if (!ReadFileUtf8(path, content)) return false;
    std::istringstream file(content);
    ParsedConfig parsed;
    std::string line;
    while (std::getline(file, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        if (line.empty() || line[0] == '#') continue;
        DispatchConfigLine(parsed, line);
    }
    CommitParsedConfig(parsed, path);
    return true;
}

DWORD WINAPI WatchConfig(LPVOID) {
    const std::string cfg = g_appDir + "model_swap.cfg";
    const std::string catalog = g_appDir + "equip_catalog.cfg";
    const std::string requests = g_appDir + "quick_picks.cfg";

    FILETIME last{};
    FILETIME catalogTime{};
    FILETIME requestTime{};
    FileTime(catalog, catalogTime);
    FileTime(cfg, last);

    std::wstring wideDir = Utf8ToWide(g_appDir);
    HANDLE dirWatch = wideDir.empty() ? INVALID_HANDLE_VALUE : FindFirstChangeNotificationW(
        wideDir.c_str(), FALSE, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE);

    while (true) {
        if (dirWatch != INVALID_HANDLE_VALUE && g_shutdownEvent) {
            HANDLE handles[2] = {g_shutdownEvent, dirWatch};
            DWORD w = WaitForMultipleObjects(2, handles, FALSE, 500);
            if (w == WAIT_OBJECT_0) break;
            if (w == WAIT_OBJECT_0 + 1) {
                FindNextChangeNotification(dirWatch);
                Sleep(10);  // coalesce atomic temp-file rename
            }
        } else if (g_shutdownEvent) {
            if (WaitForSingleObject(g_shutdownEvent, 100) == WAIT_OBJECT_0) break;
        } else {
            Sleep(100);
        }

        FILETIME now{};
        if (FileTime(catalog, now) && CompareFileTime(&now, &catalogTime) != 0) {
            if (LoadQuickCatalog(catalog)) catalogTime = now;
        }
        if (FileTime(requests, now) && CompareFileTime(&now, &requestTime) != 0) {
            if (LoadQuickRequests(requests)) requestTime = now;
        }
        if (FileTime(cfg, now) && CompareFileTime(&now, &last) != 0) {
            Sleep(10);
            if (LoadConfig(cfg)) last = now;
        }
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

namespace {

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
        MoveFileUtf8(tmp, path);
    }
    return 0;
}

}  // namespace dsl
