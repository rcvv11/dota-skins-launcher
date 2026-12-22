#include "particles_internal.h"
#include "offsets.h"

#include <algorithm>
#include <cctype>
#include <iterator>

namespace dsl {

namespace {

// --- Live model swaps in match / strategy phase (CSkeletonInstance::SetModel) ---
std::map<std::string, void*> g_liveBindings;        // item model -> its binding (loaded once)
std::unordered_map<std::string, ULONGLONG> g_liveRetry;
// the models loaded so in this match (any thread asks, see PersonaModelFor)
Locked<std::set<std::string>> g_liveResident;

// Bodies changed live (a persona's body on a hero made with its own, or its own again)
std::set<uint32_t> g_bodyLive;
std::unordered_map<uint32_t, std::pair<std::string, std::string>> g_liveOrig;

void* LiveBinding(const std::string& model) {
    ResourceName name;
    if (!g_SetResourceName(&name, model.c_str())) return nullptr;
    auto it = g_liveBindings.find(model);
    if (it != g_liveBindings.end()) {
        if (it->second && ResourceStatus(g_ResourceSystem, &name) == kResourceResident && ReadAt<void*>(it->second, 0)) {
            return it->second;
        }
        Log("[*] Live model: %s was let go, loaded again", model.c_str());
        void* stale = it->second;
        g_liveBindings.erase(it);
        g_liveResident.Write()->erase(model);
        SafeReleaseBinding(stale);
    }
    const ULONGLONG now = GetTickCount64();
    auto retry = g_liveRetry.find(model);
    if (retry != g_liveRetry.end() && now < retry->second) return nullptr;
    void* binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    bool resident = binding && ResourceStatus(g_ResourceSystem, &name) == kResourceResident && ReadAt<void*>(binding, 0);
    Log("[%c] Live model: %s loaded %s", resident ? '+' : '-', model.c_str(), resident ? "" : "(not resident)");
    if (!resident || !TryRetainBinding(binding)) {
        g_liveRetry[model] = GetTickCount64() + 2000;
        return nullptr;
    }
    g_liveRetry.erase(model);
    g_liveBindings[model] = binding;
    g_liveResident.Write()->insert(model);
    return binding;
}

struct LiveSwap {
    const uint8_t* node;
    const uint8_t* ent;
    int index;
    uint32_t handle;
    std::string model, base, desired;
    bool wearable;
    int kind;  // 0 a model, 1 a body: a persona's put on live (or its own again)
};

bool LiveSwapCurrent(const LiveSwap& swap) {
    if (!EntityRefCurrent({(void*)swap.ent, swap.handle})) return false;
    const uint8_t* node = nullptr;
    return ModelOf(swap.ent, &node) == swap.model && node == swap.node;
}

bool IsHeroModelRule(const Rules& rules, const std::string& from, const std::string* to) {
    if (!to || to->size() < 6 || to->compare(to->size() - 5, 5, ".vmdl") != 0) return false;
    if (IsPersonaRule(rules, from, to) || IsAccountRule(rules, from, to)) return true;
    auto heroes = rules.heroes.find(from);
    return heroes != rules.heroes.end() &&
        std::find(heroes->second.begin(), heroes->second.end(), g_localNpc) != heroes->second.end();
}

const std::string* WearableModelFor(const Rules& rules, const uint8_t* ent) {
    if (g_attrManagerOffset <= 0 || g_attrItemOffset < 0 || g_viewDefOffset < 0 ||
        g_personaShownNpcs.count(g_localNpc)) return nullptr;
    auto hero = rules.wearableModels.find(g_localNpc);
    if (hero == rules.wearableModels.end()) return nullptr;
    thread_local std::unordered_map<const void*, bool> wearables;
    if (!IsA(ent, ".?AVC_DOTAWearableItem@@", wearables)) return nullptr;
    const uint8_t* definition = ent + g_attrManagerOffset + g_attrItemOffset + g_viewDefOffset;
    if (!PlausiblePtr(definition)) return nullptr;
    auto item = hero->second.find(ReadAt<uint16_t>(definition, 0));
    return item != hero->second.end() ? &item->second : nullptr;
}

}  // namespace

// The bindings kept for the match given back (the menu): the ones the game holds as well
void ReleaseLiveBindings() {
    for (auto& [model, binding] : g_liveBindings) {
        SafeReleaseBinding(binding);
    }
    g_liveBindings.clear();
    g_liveRetry.clear();
}

void ResetLiveModelsOnMenuChange() {
    ReleaseLiveBindings();
    g_liveOrig.clear();
    g_bodyLive.clear();
    g_liveResident.Write()->clear();
}

bool IsLiveResident(const std::string& model) {
    return g_liveResident.Read()->count(model) != 0;
}

bool PersonaModelFor(const char* name, std::string& out) {
    if (!name) return false;
    size_t len = strlen(name);
    bool compiled = len > 7 && _stricmp(name + len - 7, ".vmdl_c") == 0;
    if (!compiled && (len < 6 || _stricmp(name + len - 5, ".vmdl") != 0)) return false;
    std::string base = Normalize(name);
    if (compiled) base.resize(base.size() - 2);
    std::string to;
    {
        SharedLock lock(g_rulesLock);
        const std::string* r = RuleFor(*g_rules, base);
        if (r && IsPersonaRule(*g_rules, base, r) && r->size() > 5 && r->compare(r->size() - 5, 5, ".vmdl") == 0) to = *r;
    }
    if (to.empty() || !IsLiveResident(to) || !IsLiveResident(base)) return false;
    out = compiled ? to + "_c" : to;
    return true;
}

void PreloadPersonaModels() {
    if (g_inMenu || !g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return;
    std::vector<std::pair<std::string, std::string>> pairs;
    {
        SharedLock lock(g_rulesLock);
        for (auto& r : g_rules->matchReplacements) {
            const std::string& dst = r.first;
            if (dst.size() < 6 || dst.compare(dst.size() - 5, 5, ".vmdl") != 0) continue;
            const std::string* to = RuleFor(*g_rules, dst);
            if (to && IsPersonaRule(*g_rules, dst, to) && to->size() > 5 && to->compare(to->size() - 5, 5, ".vmdl") == 0)
                pairs.push_back({dst, *to});
        }
    }
    for (auto& pr : pairs) {
        LiveBinding(pr.first);
        LiveBinding(pr.second);
    }
    static size_t logged = (size_t)-1;
    if (pairs.size() != logged) {
        logged = pairs.size();
        Log("[*] Persona models for the match: %zu loaded with their originals", pairs.size());
    }
}

bool IsLocalHeroNpc(const uint8_t* ent, int index) {
    thread_local std::unordered_map<const void*, bool> npcs;
    if (!ent) return false;
    if (g_heroIndex > 0 && index == g_heroIndex) return true;
    if (g_localNpc.empty() || !IsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs)) return false;
    if (g_unitNameOffset > 0) {
        const char* unit = UnitNameOf(ent);
        if (unit && *unit) return g_localNpc == unit;
    }
    if (g_ih.ownerEntity < 0) return false;
    int owner = (int)(ReadAt<uint32_t>(ent, g_ih.ownerEntity) & 0x7fff);
    return g_heroIndex > 0 && owner == g_heroIndex;
}

// The model a hero's merged one is made of: "x_c_1.vmdl" -> "x.vmdl" (others as they are)
std::string UncombinedName(const std::string& m) {
    if (m.size() < 10 || m.compare(m.size() - 5, 5, ".vmdl") != 0) return m;
    size_t dot = m.size() - 5, i = dot;
    while (i > 0 && isdigit((unsigned char)m[i - 1])) i--;
    if (i == dot || i < 3 || m.compare(i - 3, 3, "_c_") != 0) return m;
    return m.substr(0, i - 3) + ".vmdl";
}

void LiveModelTick() {
    if (g_inMenu) {
        ResetLiveModelsOnMenuChange();  // the match's just-in-time manifest goes with it
        return;
    }
    if (!g_itemHostsReady || !g_entityList || !g_SkeletonSetModel || !g_BlockingLoad || !g_SetResourceName || !g_ResourceSystem) return;
    std::vector<LiveSwap> todo;
    std::set<uint32_t> seen;
    std::vector<EntityRef> originals;  // bodies made with a persona's model: shown with their pieces
    std::vector<EntityRef> unhide;     // pieces merged into a body put on live since
    thread_local std::unordered_map<const void*, bool> npcs;
    thread_local std::unordered_map<const void*, bool> wearables;
    std::set<std::string> baseNoMerge;
    {
        SharedLock lock(g_personaLock);
        baseNoMerge = g_noMerge;
    }
    std::string heroModelLog;
    {
        SharedLock rulesLock(g_rulesLock);
        // Bodies may already have been handed out under the replacement's name.
        const bool nativePreview = g_preGame && QuickNpc(g_localNpc);
        // Cache bodyModels and refit-expanded noMerge across ticks while rules & match state are unchanged.
        struct LiveRuleCache {
            const Rules* rules = nullptr;
            uint64_t epoch = 0;
            size_t repSz = 0, matchSz = 0, accSz = 0;
            LONG rulesVer = -1, personaVer = -1, quickVer = -1, inMenu = -1, preGame = -1;
            std::string localNpc;
            std::set<std::string> baseNoMerge;
            std::set<std::string> bodyModels;
            std::set<std::string> noMerge;
        };
        static LiveRuleCache ruleCache;
        if (ruleCache.rules != g_rules || ruleCache.epoch != g_rules->epoch ||
            ruleCache.repSz != g_rules->replacements.size() ||
            ruleCache.matchSz != g_rules->matchReplacements.size() ||
            ruleCache.accSz != g_rules->accountReplacements.size() ||
            ruleCache.rulesVer != g_rulesVersion || ruleCache.personaVer != g_personaVersion ||
            ruleCache.quickVer != g_quickVersion || ruleCache.inMenu != g_inMenu ||
            ruleCache.preGame != g_preGame || ruleCache.localNpc != g_localNpc ||
            ruleCache.baseNoMerge != baseNoMerge) {
            ruleCache.rules = g_rules;
            ruleCache.epoch = g_rules->epoch;
            ruleCache.repSz = g_rules->replacements.size();
            ruleCache.matchSz = g_rules->matchReplacements.size();
            ruleCache.accSz = g_rules->accountReplacements.size();
            ruleCache.rulesVer = g_rulesVersion;
            ruleCache.personaVer = g_personaVersion;
            ruleCache.quickVer = g_quickVersion;
            ruleCache.inMenu = g_inMenu;
            ruleCache.preGame = g_preGame;
            ruleCache.localNpc = g_localNpc;
            ruleCache.baseNoMerge = baseNoMerge;
            ruleCache.bodyModels.clear();
            ruleCache.noMerge = baseNoMerge;
            for (auto* swaps : {&g_rules->replacements, &g_rules->matchReplacements, &g_rules->accountReplacements})
                for (auto& r : *swaps) {
                    const std::string* to = RuleFor(*g_rules, r.first);
                    if (IsHeroModelRule(*g_rules, r.first, to)) ruleCache.bodyModels.insert(*to);
                    if (to && ruleCache.noMerge.count(r.first)) ruleCache.noMerge.insert(*to);
                }
        }
        const std::set<std::string>& bodyModels = ruleCache.bodyModels;
        const std::set<std::string>& noMerge = ruleCache.noMerge;
        ForEachWorldModel([&](int index, uint32_t handle, const uint8_t* ent, const uint8_t* node, const std::string& model) {
            seen.insert(handle);
            // the model its swap is looked up by: the one the game gave it
            std::string base = model;
            auto o = g_liveOrig.find(handle);
            if (o != g_liveOrig.end()) {
                if (model == o->second.first || model == o->second.second) base = o->second.first;
                else g_liveOrig.erase(o);  // the game gave it another model since
            }
            bool npc = IsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs);
            const std::string lookup = npc ? UncombinedName(base) : base;
            const std::string* to = RuleFor(*g_rules, lookup);
            if (!npc)
                if (const std::string* worn = WearableModelFor(*g_rules, ent)) to = worn;
            bool persona = to && IsPersonaRule(*g_rules, lookup, to);
            bool body = npc && IsHeroModelRule(*g_rules, lookup, to);
            bool restore = !to && g_liveOrig.count(handle);
            const uint8_t* parentNode = ReadAt<const uint8_t*>(node, g_ih.parent);
            if (nativePreview) {
                if (npc && (index >= 0x4000 || IsLocalHeroNpc(ent, index))) return;
                if (parentNode) {
                    const uint8_t* holder = ReadAt<const uint8_t*>(parentNode, g_ih.owner);
                    int holderIndex = EntityIndexOf(holder);
                    if (holderIndex >= 0x4000 || IsLocalHeroNpc(holder, holderIndex)) return;
                }
            }
            if (PlausiblePtr(parentNode) && !npc && g_hiddenByCombinerOffset > 0 && g_SetHiddenByCombiner &&
                IsA(ent, ".?AVC_DOTAWearableItem@@", wearables) &&
                ReadAt<uint8_t>(ent, g_hiddenByCombinerOffset)) {
                const uint8_t* holderEnt = ReadAt<const uint8_t*>(parentNode, g_ih.owner);
                const uint8_t* id = PlausiblePtr(holderEnt) ? ReadAt<const uint8_t*>(holderEnt, g_ih.entity) : nullptr;
                const int holder = PlausiblePtr(holderEnt) ? EntityIndexOf(holderEnt) : -1;
                const bool mine = holder >= 0x4000 || (PlausiblePtr(holderEnt) && IsLocalHeroNpc(holderEnt, holder));
                const uint8_t* holderModelNode = nullptr;
                if (mine && PlausiblePtr(id) && (g_bodyLive.count(ReadAt<uint32_t>(id, 0x10)) ||
                                   bodyModels.count(ModelOf(holderEnt, &holderModelNode))))
                    unhide.push_back({(void*)ent, handle});
                // a piece of your hero not merged into its model (see g_noMerge)
                else if (mine && (noMerge.count(model) || (to && noMerge.count(*to))))
                    unhide.push_back({(void*)ent, handle});
            }
            if (g_heroIndex > 0 && index == g_heroIndex) {
                // Defer logging until after `g_rulesLock` is released so disk I/O never runs under the lock.
                static std::string lastNote;
                std::string note = model + "|" + (to ? *to : std::string("-")) + (persona ? "|p" : "") +
                                   (parentNode ? "|parented" : "");
                if (note != lastNote) {
                    lastNote = note;
                    heroModelLog = std::string("[*] Your hero's model: ") + model + " (swap " +
                                   (to ? *to : std::string("none")) + (persona ? ", the persona's" : "") +
                                   (parentNode ? ", parented" : "") + ")";
                }
            }
            if (npc && (body || (restore && g_bodyLive.count(handle)))) {
                if (index < 0x4000 && !IsLocalHeroNpc(ent, index)) return;
                const std::string want = body ? *to : base;
                if (want.size() < 6 || want.compare(want.size() - 5, 5, ".vmdl") != 0) return;
                todo.push_back({node, ent, index, handle, model, base, want, false, 1});
                return;
            }
            if (npc && bodyModels.count(model) && (index >= 0x4000 || IsLocalHeroNpc(ent, index))) {
                originals.push_back({(void*)ent, handle});
                return;
            }
            if (!to && !restore) return;
            const std::string desired = to ? *to : base;
            if (desired.size() < 5 || desired.compare(desired.size() - 5, 5, ".vmdl") != 0) return;
            if (parentNode) {
                const uint8_t* holderEnt = ReadAt<const uint8_t*>(parentNode, g_ih.owner);
                int holder = EntityIndexOf(holderEnt);
                if (holder < 0x4000 && !IsLocalHeroNpc(holderEnt, holder)) return;
            } else {
                auto heroes = g_rules->heroes.find(base);
                if (heroes != g_rules->heroes.end() && !heroes->second.empty()) return;
            }
            todo.push_back({node, ent, index, handle, model, base, desired, parentNode != nullptr, 0});
        });
    }
    if (!heroModelLog.empty()) Log("%s", heroModelLog.c_str());
    for (auto it = g_liveOrig.begin(); it != g_liveOrig.end();) it = seen.count(it->first) ? std::next(it) : g_liveOrig.erase(it);
    for (auto it = g_bodyLive.begin(); it != g_bodyLive.end();) it = seen.count(*it) ? std::next(it) : g_bodyLive.erase(it);
    for (auto& w : unhide) if (EntityRefCurrent(w)) UnhideWearable(w.ent);
    if (!unhide.empty()) InvalidateTickScan();
    if (g_isOriginalOffset > 0)
        for (auto& ref : originals)
            if (EntityRefCurrent(ref) && ReadAt<uint8_t>(ref.ent, g_isOriginalOffset) != 1)
                WriteAt<uint8_t>(ref.ent, g_isOriginalOffset, 1);
    for (auto& s : todo) {
        if (!LiveSwapCurrent(s)) continue;
        if (s.kind == 1) {
            void* binding = LiveBinding(s.desired);
            if (!binding || !LiveSwapCurrent(s)) continue;
            bool on = s.desired != s.base;
            if (on) g_liveOrig[s.handle] = {s.base, s.desired};
            else g_liveOrig.erase(s.handle);
            if (g_isOriginalOffset > 0) {
                uint8_t want = on ? 1 : 0;
                if (ReadAt<uint8_t>(s.ent, g_isOriginalOffset) != want) WriteAt<uint8_t>(const_cast<uint8_t*>(s.ent), g_isOriginalOffset, want);
            }
            void* current = g_ih.modelHandle >= 0 ? ReadAt<void*>(s.node, g_ih.modelState + g_ih.modelHandle) : nullptr;
            if (on) g_bodyLive.insert(s.handle);
            else g_bodyLive.erase(s.handle);
            if (current == binding) continue;
            g_SkeletonSetModel((void*)s.node, binding);
            InvalidateTickScan();
            g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
            Log("[*] Live body: entity %d %s -> %s", s.index, s.model.c_str(), s.desired.c_str());
            continue;
        }
        std::string held = s.model;
        {
            SharedLock lock(g_loadedAsLock);
            auto f = g_loadedAs.find(s.model);
            if (f != g_loadedAs.end()) held = f->second;
        }
        if (g_ih.modelHandle < 0 && held == s.desired) continue;
        void* binding = LiveBinding(s.desired);
        if (!binding || !LiveSwapCurrent(s)) continue;
        // remembered while it wears a model of ours
        if (s.desired != s.base) g_liveOrig[s.handle] = {s.base, s.desired};
        else g_liveOrig.erase(s.handle);
        void* current = g_ih.modelHandle >= 0 ? ReadAt<void*>(s.node, g_ih.modelState + g_ih.modelHandle) : nullptr;
        if (current == binding) continue;
        g_SkeletonSetModel((void*)s.node, binding);
        InvalidateTickScan();
        g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
        static BoundedStringSet logged(512);
        std::string key = s.model + ">" + s.desired + (s.wearable ? "#" + std::to_string(s.index) : std::string());
        if (logged.Insert(std::move(key)))
            Log("[*] Live model: entity %d %s (read as %s) -> %s", s.index, s.model.c_str(), held.c_str(), s.desired.c_str());
    }
}

}  // namespace dsl
