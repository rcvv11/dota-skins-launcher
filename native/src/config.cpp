#include "state.h"

#include <charconv>
#include <cmath>
#include <cstdlib>
#include <memory>
#include <sstream>

namespace dsl {

namespace {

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
    // Legacy Rust launchers still write these obsolete rows.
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
                      c.globalItems != g_globalItems || c.itemStyles != g_itemStyles ||
                      c.appliedAt != g_loadoutAppliedAt;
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
    static bool first = true;
    if (!first) g_refreshPending.store(1, std::memory_order_release);
    first = false;
    Log("[+] Config %s: %zu replacements, %zu hidden folders",
        path.c_str(), fresh->replacements.size(), fresh->hiddenPrefixes.size());
}

}  // namespace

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

}  // namespace dsl
