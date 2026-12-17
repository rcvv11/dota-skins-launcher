#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cctype>
#include <cstdlib>
#include <cstring>
#include <memory>

namespace dsl {

// --- Personas & loadout overrides ---
using GetItemInLoadoutFn = void* (*)(void* inventory, int hero, int slot, bool ignorePreview);
using PopulateHeroLoadoutFn = void (*)(uint8_t* loadout, int fillMode, int overrideCount, const void* overrides, const uint8_t* overrideStyles);
using PopulateHeroLoadoutWithViewsFn = void (*)(uint8_t* loadout, int fillMode, int overrideCount, const void* overrides, const uint8_t* overrideStyles, uint8_t copyAttrs);
using GetEquippedSetFn = void (*)(uint8_t* setMgr, int heroId, uint8_t* outSet, int arg3, int arg4, uint8_t persona);
using HeroSetDtorFn = void (*)(uint8_t* heroSet);
using EconItemSetViewFn = void (*)(void* econPanel, const void* view, int heroId, uint8_t overrideStyle, uint8_t showTooltip);
using HeroLoadoutDataFn = uint8_t* (*)(void* manager, int hero);
using ItemViewCtorFn = void (*)(void* view);
using ItemViewInitFn = void (*)(void* view, int def, int quality, int level, uint32_t account, void* attributes, uint8_t style);
static GetItemInLoadoutFn g_OrigGetItemInLoadout = nullptr;
static PopulateHeroLoadoutFn g_OrigPopulateHeroLoadout = nullptr;
static PopulateHeroLoadoutWithViewsFn g_OrigPopulateHeroLoadoutWithViews = nullptr;
static GetEquippedSetFn g_OrigGetEquippedSet = nullptr;
static HeroSetDtorFn g_HeroSetDtor = nullptr;
static EconItemSetViewFn g_OrigSetItemView = nullptr;
static HeroLoadoutDataFn g_HeroLoadoutData = nullptr;
static ItemViewCtorFn g_ItemViewCtor = nullptr;
static ItemViewInitFn g_ItemViewInit = nullptr;
static std::atomic<LONG> g_equippedSetGen{0};
static LONG g_equippedSetClearedGen = -1;
static int g_equippedSetClearedPhase = -1;
static SRWLOCK g_itemViewsLock = SRWLOCK_INIT;
static std::unordered_map<const void*, uint8_t> g_itemViewStyles;
void InvalidateEquippedSetCache() { g_equippedSetGen.fetch_add(1, std::memory_order_acq_rel); }
static uint8_t* g_inventoryManager = nullptr;
static const int kInventoryOffset = 0x120;
struct PersonaSlot {
    int slot;
    void* view;
    bool persona;
    // Empty => always override; otherwise override only matching equipped defs.
    std::set<int> replaceDefs;
    bool strategy = false;  // normalize a body-changing account item in the planning preview
    int def = 0;
    int style = 0;
};
struct PersonaTable { std::unordered_map<int, std::vector<PersonaSlot>> heroes; };
static SRWLOCK g_personaTableLock = SRWLOCK_INIT;
static std::shared_ptr<const PersonaTable> g_personaTable;

static bool ResolveLoadoutOverride(int hero, int slot, int wornDef, bool haveWornDef,
                                   void*& outView, int& outDef, int& outStyle, bool& outNeedsWornDef) {
    outView = nullptr;
    outDef = 0;
    outStyle = 0;
    outNeedsWornDef = false;
    bool menu = g_inMenu != 0;
    bool preGame = g_preGame != 0;
    if (menu || preGame) {
        SharedLock lock(g_quickLock);
        auto pick = g_quickPicks.find({hero, slot});
        if (pick != g_quickPicks.end()) {
            bool restore = pick->second.item.restoreAccount;
            void* view = pick->second.view;
            int def = pick->second.item.def;
            int style = pick->second.style;
            if (restore) return false;
            if (view || def > 0) {
                outView = view;
                outDef = def;
                outStyle = style;
                return true;
            }
            return false;
        }
    }
    SharedLock tableLock(g_personaTableLock);
    const PersonaTable* t = g_personaTable.get();
    if (!t) return false;
    auto it = t->heroes.find(hero);
    if (it == t->heroes.end()) return false;
    for (const auto& s : it->second) {
        if (s.slot != slot || !(menu || s.persona || (preGame && s.strategy))) continue;
        if (!s.replaceDefs.empty()) {
            if (!haveWornDef) {
                outNeedsWornDef = true;
                return false;
            }
            if (wornDef <= 0 || !s.replaceDefs.count(wornDef)) continue;
        }
        outView = s.view;
        outDef = s.def;
        outStyle = s.style;
        return true;
    }
    return false;
}

static void* HookedGetItemInLoadout(void* inventory, int hero, int slot, bool ignorePreview) {
    if (inventory == g_inventoryManager + kInventoryOffset) {
        void* view = nullptr;
        int def = 0, style = 0;
        bool needsWorn = false;
        auto matchesReal = [&](void* real) {
            if (!PlausiblePtr(real) || g_viewDefOffset < 0) return false;
            int realDef = *(const uint16_t*)((uint8_t*)real + g_viewDefOffset);
            if (realDef != def) return false;
            const auto* vt = ReadAt<const void* const*>(real, 0);
            if (PlausiblePtr(vt) && PlausiblePtr(vt[16])) {
                using GetStyleFn = uint8_t* (*)(const void*, uint8_t*);
                uint8_t realStyle = 0;
                reinterpret_cast<GetStyleFn>(const_cast<void*>(vt[16]))(real, &realStyle);
                if (realStyle != static_cast<uint8_t>(style)) return false;
            }
            return true;
        };
        if (ResolveLoadoutOverride(hero, slot, 0, false, view, def, style, needsWorn) && view) {
            if (NativeInventoryActive()) {
                void* real = g_OrigGetItemInLoadout(inventory, hero, slot, ignorePreview);
                if (matchesReal(real)) return real;
            }
            return view;
        }
        if (needsWorn) {
            void* worn = g_OrigGetItemInLoadout(inventory, hero, slot, ignorePreview);
            if (g_viewDefOffset < 0 || !PlausiblePtr(worn)) return worn;
            int wornDef = *(const uint16_t*)((uint8_t*)worn + g_viewDefOffset);
            if (ResolveLoadoutOverride(hero, slot, wornDef, true, view, def, style, needsWorn) && view) {
                if (NativeInventoryActive() && matchesReal(worn)) return worn;
                return view;
            }
            return worn;
        }
    }
    return g_OrigGetItemInLoadout(inventory, hero, slot, ignorePreview);
}

// Applies preset overrides to HeroLoadout (item_id = 0 forces in-place UpdateWearables).
static void ApplyPopulateLoadoutOverrides(uint8_t* loadout, bool writeStyles, bool writeViews, const bool prefilled[32]) {
    const int hero = ReadAt<int32_t>(loadout, off::loadout::kHeroId);
    if (hero <= 0 || hero == 1000) return;
    uint8_t* views = writeViews ? ReadAt<uint8_t*>(loadout, off::loadout::kViewsPtr) : nullptr;
    for (int slot = 0; slot < static_cast<int>(off::loadout::kMaxSlots); slot++) {
        if (prefilled[slot]) continue;
        const size_t entryOff = off::loadout::kSlotsArray + static_cast<size_t>(slot) * off::loadout::kSlotStride;
        const uint64_t existingId = ReadAt<uint64_t>(loadout, entryOff);
        const int wornDef = static_cast<int>(ReadAt<uint32_t>(loadout, entryOff + off::loadout::kSlotDefOffset));
        void* view = nullptr;
        int def = 0, style = 0;
        bool needsWorn = false;
        if (!ResolveLoadoutOverride(hero, slot, wornDef, true, view, def, style, needsWorn) || def <= 0) continue;
        if (NativeInventoryActive() && IsVirtualItemId(existingId) && wornDef == def) {
            if (writeStyles) WriteAt<uint8_t>(loadout, off::loadout::kStylesArray + static_cast<size_t>(slot), static_cast<uint8_t>(style));
            continue;
        }
        WriteAt<uint64_t>(loadout, entryOff, 0);
        WriteAt<uint32_t>(loadout, entryOff + off::loadout::kSlotDefOffset, static_cast<uint32_t>(def));
        if (writeStyles) WriteAt<uint8_t>(loadout, off::loadout::kStylesArray + static_cast<size_t>(slot), static_cast<uint8_t>(style));
        if (views && g_ItemViewInit) {
            g_ItemViewInit(views + static_cast<size_t>(slot) * off::econ_view::kSize,
                           def, 9999, 9999, 0, nullptr, static_cast<uint8_t>(style));
        }
    }
}

static void HookedPopulateHeroLoadout(uint8_t* loadout, int fillMode, int overrideCount, const void* overrides,
                                      const uint8_t* overrideStyles) {
    bool prefilled[32] = {};
    if (loadout && (fillMode == 1 || fillMode == 2) && overrideCount <= 0) {
        for (int s = 0; s < 32; s++) prefilled[s] = *(const uint32_t*)(loadout + 0x18 + s * 0x10) != 0;
    }
    g_OrigPopulateHeroLoadout(loadout, fillMode, overrideCount, overrides, overrideStyles);
    if (!loadout || (fillMode != 1 && fillMode != 2) || overrideCount > 0) return;
    ApplyPopulateLoadoutOverrides(loadout, true, false, prefilled);
}

static void HookedPopulateHeroLoadoutWithViews(uint8_t* loadout, int fillMode, int overrideCount, const void* overrides,
                                               const uint8_t* overrideStyles, uint8_t copyAttrs) {
    g_OrigPopulateHeroLoadoutWithViews(loadout, fillMode, overrideCount, overrides, overrideStyles, copyAttrs);
    if (!loadout || (fillMode != 1 && fillMode != 2) || overrideCount > 0) return;
    bool prefilled[32] = {};
    ApplyPopulateLoadoutOverrides(loadout, false, true, prefilled);
}

static bool ResolveOverrideStyleForDef(int heroId, int def, uint8_t& outStyle) {
    if (heroId <= 0 || def <= 0) return false;
    bool menu = g_inMenu != 0;
    bool preGame = g_preGame != 0;
    uint32_t quickSlotMask = 0;
    if (menu || preGame) {
        SharedLock lock(g_quickLock);
        for (const auto& kv : g_quickPicks) {
            if (kv.first.first != heroId) continue;
            if (kv.first.second >= 0 && kv.first.second < 32) quickSlotMask |= (1u << kv.first.second);
            if (!kv.second.item.restoreAccount && kv.second.item.def == def) {
                outStyle = (uint8_t)kv.second.style;
                return true;
            }
        }
    }
    SharedLock tableLock(g_personaTableLock);
    const PersonaTable* t = g_personaTable.get();
    if (!t) return false;
    auto it = t->heroes.find(heroId);
    if (it == t->heroes.end()) return false;
    for (const auto& s : it->second) {
        if (!(menu || s.persona || (preGame && s.strategy))) continue;
        if (!s.replaceDefs.empty()) continue;
        if (s.slot >= 0 && s.slot < 32 && (quickSlotMask & (1u << s.slot))) continue;
        if (s.def == def) {
            outStyle = (uint8_t)s.style;
            return true;
        }
    }
    return false;
}

// Clears CDOTAHeroSetManager::m_cachedSets (+0x50/+0x58, stride 0x60).
static void ClearEquippedSetCache(uint8_t* setMgr) {
    if (!setMgr || !g_HeroSetDtor) return;
    int32_t count = *(int32_t*)(setMgr + 0x50);
    uint8_t* elems = *(uint8_t**)(setMgr + 0x58);
    if (count <= 0 || count > 4096 || !elems) return;
    for (int32_t i = count - 1; i >= 0; i--)
        g_HeroSetDtor(elems + (size_t)i * 0x60 + 0x10);
    *(int32_t*)(setMgr + 0x50) = 0;
}

// Patches HeroEquippedSet::styles (+0x30/+0x38) for synthetic items (item_id == 0).
static void PatchEquippedSetStyles(int heroId, uint8_t* heroSet) {
    if (!heroSet || heroId <= 0) return;
    int32_t itemsCount = *(const int32_t*)(heroSet + 0x18);
    const uint8_t* items = *(const uint8_t* const*)(heroSet + 0x20);
    int32_t stylesCount = *(const int32_t*)(heroSet + 0x30);
    uint8_t* styles = *(uint8_t**)(heroSet + 0x38);
    if (itemsCount <= 0 || stylesCount <= 0 || !items || !styles) return;
    int32_t n = itemsCount < stylesCount ? itemsCount : stylesCount;
    if (n > 64) n = 64;
    for (int32_t i = 0; i < n; i++) {
        uint64_t itemId = *(const uint64_t*)(items + (size_t)i * 16);
        uint32_t itemDef = *(const uint32_t*)(items + (size_t)i * 16 + 8);
        if (itemId != 0 || itemDef == 0) continue;
        uint8_t style = 0;
        if (ResolveOverrideStyleForDef(heroId, (int)itemDef, style)) styles[i] = style;
    }
}

static void HookedGetEquippedSet(uint8_t* setMgr, int heroId, uint8_t* outSet, int arg3, int arg4, uint8_t persona) {
    LONG wantGen = g_equippedSetGen;
    int wantPhase = (g_inMenu ? 1 : 0) | (g_preGame ? 2 : 0);
    if (wantGen != g_equippedSetClearedGen || wantPhase != g_equippedSetClearedPhase) {
        g_equippedSetClearedGen = wantGen;
        g_equippedSetClearedPhase = wantPhase;
        ClearEquippedSetCache(setMgr);
    }
    g_OrigGetEquippedSet(setMgr, heroId, outSet, arg3, arg4, persona);
    PatchEquippedSetStyles(heroId, outSet);
}

// Preserve synthetic ItemView style when UpdatePanel passes overrideStyle = 0xFF.
static void HookedSetItemView(void* econPanel, const void* view, int heroId, uint8_t overrideStyle, uint8_t showTooltip) {
    if (view && overrideStyle == 0xFF) {
        SharedLock lock(g_itemViewsLock);
        auto it = g_itemViewStyles.find(view);
        if (it != g_itemViewStyles.end()) overrideStyle = it->second;
    }
    g_OrigSetItemView(econPanel, view, heroId, overrideStyle, showTooltip);
}

// The index of the hero's slot of a loadout type, -1 if it has none
int SlotIndexOf(int hero, int type) {
    uint8_t* data = g_HeroLoadoutData && type >= 0 ? g_HeroLoadoutData(g_inventoryManager, hero) : nullptr;
    if (!data) return -1;
    for (int i = 0; i < 32; i++)
        if (*(const int*)(data + 8 + i * 0x50) == type) return i;
    return -1;
}


int SlotTypeOf(const std::string& slot) {
    static SRWLOCK cacheLock = SRWLOCK_INIT;
    static std::map<std::string, int> cache;
    {
        SharedLock lock(cacheLock);
        auto c = cache.find(slot);
        if (c != cache.end()) return c->second;
    }
    std::string name = "DOTA_LOADOUT_TYPE_";
    for (char ch : slot) name += (char)toupper((unsigned char)ch);
    int type = SlotTypeOfIn(name);
    {
        UniqueLock lock(cacheLock);
        cache[slot] = type;
    }
    return type;
}

// One item view per item and style, kept for good (main thread)
static void* ItemView(int def, int style = 0) {
    static std::map<std::pair<int, int>, void*> views;
    auto it = views.find({def, style});
    if (it != views.end()) return it->second;
    void* view = nullptr;
    if (g_ItemViewCtor && g_ItemViewInit) {
        view = _aligned_malloc(0x200, 16);
        if (view) {
            memset(view, 0, 0x200);
            g_ItemViewCtor(view);
            // quality and level "any" (9999), as the game's previews
            g_ItemViewInit(view, def, 9999, 9999, 0, nullptr, (uint8_t)style);
            {
                UniqueLock lock(g_itemViewsLock);
                g_itemViewStyles[view] = (uint8_t)style;
            }
        }
    }
    views[{def, style}] = view;
    return view;
}

// Synthetic CEconItemView for hero 1000 global items (non-zero itemId required for switching).
static void* GlobalItemView(int def) {
    static std::map<int, void*> views;
    auto it = views.find(def);
    if (it != views.end()) return it->second;
    void* view = nullptr;
    if (g_ItemViewCtor && g_ItemViewInit) {
        view = _aligned_malloc(0x200, 16);
        if (view) {
            memset(view, 0, 0x200);
            g_ItemViewCtor(view);
            g_ItemViewInit(view, def, 9999, 9999, 0, nullptr, 0);
            *(uint64_t*)((uint8_t*)view + 0x18) = kVirtualItemIdTag | (uint64_t)(uint32_t)def;
        }
    }
    views[def] = view;
    return view;
}

static LONG g_quickSent[2] = {-1, -1};
void MaybeSendQuick(int kind, bool refresh) {
    void* panel = g_loopPanels[kind].load(std::memory_order_acquire);
    if ((!refresh && g_quickSent[kind] == g_quickVersion) || !panel || !g_uiEngine || !g_OrigRunScript) return;
    std::string heroes = "{";
    bool rebuild = false;
    {
        UniqueLock lock(g_quickLock);
        for (auto& npc : g_quickNpcs) heroes += (heroes.size() > 1 ? "," : "") + JsString(npc) + ":true";
        for (auto& entry : g_quickPicks) {
            QuickPick& p = entry.second;
            if (refresh && p.rebuildScene) {
                rebuild = true;
                p.rebuildScene = false;
            }
        }
    }
    heroes += "}";
    std::string script = "if (typeof DSLSetQuickHeroes === 'function') DSLSetQuickHeroes(" + heroes + ");";
    if (refresh)
        script += std::string("$.Schedule(0, function () { if (typeof DSLClearGlows === 'function') DSLClearGlows(); if (typeof DSLRefresh === 'function') DSLRefresh(") +
                  (rebuild ? "false" : "true") + "); });";
    static int runs = 0;
    std::string name = "dota_skins_quick_" + std::to_string(++runs) + ".js";
    g_quickSent[kind] = g_quickVersion;
    {
        ScopedBoolGuard scriptGuard(t_inOurScript);
        g_OrigRunScript(g_uiEngine, panel, script.c_str(), name.c_str(), 0);
    }
}

static bool ReconcileQuick(const std::vector<WearItem>& loadout, const PersonaTable* table, ULONGLONG appliedAt = 0,
                           bool* outAcknowledged = nullptr) {
    bool changed = false, acknowledged = false, timedOut = false;
    ULONGLONG now = GetTickCount64();
    {
        UniqueLock lock(g_quickLock);
        for (auto it = g_quickPicks.begin(); it != g_quickPicks.end();) {
            const auto& p = it->second;
            bool agrees = table && appliedAt >= p.at && (p.item.restoreAccount ? std::none_of(loadout.begin(), loadout.end(), [&](const WearItem& w) {
                return w.hero == p.item.hero && w.slot == p.item.slot;
            }) : std::any_of(loadout.begin(), loadout.end(), [&](const WearItem& w) {
                return w.hero == p.item.hero && w.slot == p.item.slot && w.def == p.item.def && w.style == p.style;
            }));
            if (agrees && !p.item.restoreAccount) {
                auto hero = table->heroes.find(p.item.hero);
                agrees = hero != table->heroes.end() && std::any_of(hero->second.begin(), hero->second.end(), [&](const PersonaSlot& s) {
                    return s.slot == p.slot && s.view == p.view;
                });
            }
            bool expired = !agrees && now >= p.at && now - p.at > 15000;
            if (agrees || expired) {
                acknowledged |= agrees;
                timedOut |= expired;
                changed = true;
                it = g_quickPicks.erase(it);
            } else ++it;
        }
        if (changed) RebuildQuickAssets();
    }
    if (changed) {
        InvalidateEquippedSetCache();
        ClearQuickParticles(acknowledged && !timedOut);
    }
    if (outAcknowledged) *outAcknowledged = acknowledged;
    if (acknowledged) g_refreshPending.store(0, std::memory_order_release);
    else if (changed) g_refreshPending.store(1, std::memory_order_release);
    return changed;
}


bool QuickEquipped(const char* payload, ULONGLONG pickedAt, int* resolvedDef, bool notify) {
    if (!payload || (!g_inMenu && !g_preGame) || CurrentUiState() == kUiLoading) return false;
    int def = atoi(payload), style = 0;
    auto skipped = [&](const char* reason) {
        Log("[*] Immediate equip skipped: item %d (%s)", def, reason);
        return false;
    };
    if (!g_OrigGetItemInLoadout || !g_inventoryManager) return skipped("inventory unavailable");
    if (const char* tag = strstr(payload, "@style=")) style = atoi(tag + 7);
    if (style < 0 || style > 255) return skipped("invalid style");
    ULONGLONG start = GetTickCount64();
    QuickDef item;
    std::vector<std::string> labels;
    std::string heroHint;
    if (const char* bar = strchr(payload, '|')) labels = Split(bar + 1, '\t');
    // Control commands handled exclusively by the launcher (allow item metadata tags like @style= / @persona=1 / @hero=).
    if (!labels.empty()) {
        const std::string& cmd = labels[0];
        if (cmd == "@gem" || cmd == "@eth" || cmd == "@ethcol" ||
            cmd == "@kin" || cmd == "@unequip" || cmd == "@persona") {
            return false;
        }
    }
    for (auto& label : labels) if (label.compare(0, 6, "@hero=") == 0) heroHint = HeroKey(label.substr(6));
    {
        SharedLock lock(g_quickLock);
        auto matchesHero = [&](const QuickDef& d) {
            if (heroHint.empty()) return true;
            auto hk = g_quickHeroKeys.find(d.hero);
            if (hk != g_quickHeroKeys.end() && hk->second.count(heroHint) > 0) return true;
            std::string suffix = d.npc.compare(0, 14, "npc_dota_hero_") == 0 ? d.npc.substr(14) : d.npc;
            return HeroKey(suffix) == heroHint || HeroKey(d.npc) == heroHint;
        };
        auto defs = g_quickDefs.find(def);
        if (defs != g_quickDefs.end()) {
            for (auto& d : defs->second) {
                if (matchesHero(d) && (!heroHint.empty() || defs->second.size() == 1 || d.hero == g_localHeroId)) {
                    item = d;
                    break;
                }
            }
        }
    }
    if (!item.hero) return skipped("item name not resolved");
    if (!g_inMenu && g_localHeroId > 0 && item.hero != g_localHeroId) return skipped("another hero");
    def = item.def;
    bool wantPersona = false;
    for (auto& label : labels) if (label == "@persona=1") wantPersona = true;
    bool isPersonaSlot = item.slot.size() > 10 &&
                         item.slot.compare(item.slot.size() - 10, 10, "_persona_1") == 0;
    bool personaShown = false;
    {
        SharedLock lock(g_rulesLock);
        personaShown = g_personaShownNpcs.count(item.npc) > 0;
    }
    if (wantPersona && !isPersonaSlot) {
        item.slot += "_persona_1";
        isPersonaSlot = true;
    } else if (personaShown && !isPersonaSlot) {
        return skipped("persona active");
    }
    int slot = SlotIndexOf(item.hero, SlotTypeOf(item.slot));
    if (slot < 0) return skipped("slot unavailable");
    void* view = item.restoreAccount ? nullptr : ItemView(def, style);
    int displayDef = def, displayStyle = style;
    if (!view && !item.restoreAccount) return skipped("item view unavailable");
    int previousDef = 0;
    bool alreadyApplied = false;
    {
        SharedLock lock(g_personaLock);
        for (const auto& worn : g_loadoutItems)
            if (worn.hero == item.hero && worn.slot == item.slot) previousDef = worn.def;
        alreadyApplied = pickedAt && g_loadoutAppliedAt >= pickedAt;
    }
    if (alreadyApplied) return false;
    if (!previousDef && g_viewDefOffset >= 0) {
        auto* account = (uint8_t*)g_OrigGetItemInLoadout(g_inventoryManager + kInventoryOffset, item.hero, slot, true);
        if (PlausiblePtr(account)) previousDef = *(const uint16_t*)(account + g_viewDefOffset);
    }
    if (item.restoreAccount) {
        bool selected = false;
        {
            SharedLock lock(g_personaLock);
            selected = std::any_of(g_loadoutItems.begin(), g_loadoutItems.end(), [&](const WearItem& w) {
                return w.hero == item.hero && w.slot == item.slot;
            });
        }
        bool pending = false;
        {
            SharedLock lock(g_quickLock);
            pending = g_quickPicks.count({item.hero, slot}) > 0;
        }
        if (!selected && !pending) return false;
        auto* account = (uint8_t*)g_OrigGetItemInLoadout(g_inventoryManager + kInventoryOffset, item.hero, slot, true);
        if (PlausiblePtr(account) && g_viewDefOffset >= 0) {
            int accountDef = *(const uint16_t*)(account + g_viewDefOffset);
            displayDef = accountDef;
            displayStyle = g_viewStyleOffset >= 0 ? account[g_viewStyleOffset] : 0;
            SharedLock lock(g_quickLock);
            auto owned = g_quickDefs.find(accountDef);
            if (owned != g_quickDefs.end()) for (auto& d : owned->second)
                if (d.hero == item.hero) item.assets.insert(d.assets.begin(), d.assets.end());
        }
    }
    {
        UniqueLock lock(g_quickLock);
        auto previous = g_quickPicks.find({item.hero, slot});
        if (previous != g_quickPicks.end() && pickedAt && previous->second.at >= pickedAt) {
            return false;
        }
        bool newBody = item.body;
        auto displayed = g_quickDefs.find(displayDef);
        if (displayed != g_quickDefs.end()) for (const auto& d : displayed->second)
            if (d.hero == item.hero) newBody |= d.body;
        bool oldBody = false;
        if (previous != g_quickPicks.end()) oldBody = previous->second.item.body;
        else {
            auto old = g_quickDefs.find(previousDef);
            if (old != g_quickDefs.end()) for (auto& d : old->second) if (d.hero == item.hero) oldBody |= d.body;
        }
        int oldDef = previous != g_quickPicks.end() ? (previous->second.displayDef ? previous->second.displayDef : previous->second.item.def) : previousDef;
        // Body-replacing items swap the hero skeleton, requiring a scene reload.
        bool rebuild = (oldDef != displayDef) && (newBody || oldBody);
        g_quickPicks[{item.hero, slot}] = {item, slot, style, view, pickedAt ? pickedAt : start, displayDef, displayStyle, rebuild, oldDef};
        RebuildQuickAssets();
    }
    InvalidateEquippedSetCache();
    if (notify) NotifyQuickEquippedBatch();
    if (resolvedDef) *resolvedDef = def;
    Log("[*] Immediate equip: hero %d slot %d item %d style %d in %llu ms", item.hero, slot, def, style,
        (unsigned long long)(GetTickCount64() - start));
    return true;
}

void NotifyQuickEquippedBatch() {
    ClearQuickParticles();
    ClearMatchEffects();
    MaybeSendQuick(g_inMenu ? kDash : kHud, true);
    MatGroupTick(true);
}

void ApplyQuickRequests(int kind) {
    std::vector<QuickRequest> requests;
    {
        UniqueLock lock(g_quickLock);
        requests.swap(g_quickRequests);
    }
    bool changed = false;
    for (const auto& request : requests) changed |= QuickEquipped(request.payload.c_str(), request.at, nullptr, false);
    if (changed) {
        ClearQuickParticles();
        ClearMatchEffects();
        MaybeSendQuick(kind, true);
        MatGroupTick(true);
    }
}


void PersonaTick(int kind) {
    static LONG built = 0;
    LONG v = g_personaVersion;
    if (!g_OrigGetItemInLoadout || v == built) return;
    void* panel = g_loopPanels[kind].load(std::memory_order_acquire);
    if (!g_uiEngine || !panel || !g_OrigRunScript) return;
    built = v;
    if (!g_inMenu) PreloadPersonaModels();
    std::vector<PersonaDef> wanted, classic;
    std::string keys;  // for the script: {HERO: 1}
    std::vector<WearItem> wear, loadout;
    std::map<std::string, int> globalItems;
    ULONGLONG appliedAt;
    std::vector<BodySlot> bodySlots;
    {
        SharedLock lock(g_personaLock);
        for (auto& d : g_personaDefs) {
            auto p = g_personaPicked.find(d.second.hero);
            bool on = p != g_personaPicked.end() ? p->second.on : g_personaOn.count(d.second.hero) > 0;
            if (!on) {
                if (d.second.classic > 0) classic.push_back(d.second);
                continue;
            }
            wanted.push_back(d.second);
            keys += (keys.empty() ? "" : ",") + JsString(d.first) + ":1";
        }
        wear = g_wearItems;
        loadout = g_loadoutItems;
        globalItems = g_globalItems;
        appliedAt = g_loadoutAppliedAt;
        bodySlots = g_bodySlots;
    }
    auto table = std::make_shared<PersonaTable>();
    std::set<int> personaHeroes;
    const int personaType = SlotTypeOf("persona_selector");
    for (auto& d : wanted) {
        int slot = SlotIndexOf(d.hero, personaType);
        void* view = slot >= 0 ? ItemView(d.def) : nullptr;
        if (view) table->heroes[d.hero].push_back({slot, view, true, {}, false, d.def, 0});
        personaHeroes.insert(d.hero);
        Log("[%c] Persona: hero %d wears persona item %d (type %d, slot %d, item %p)", view ? '+' : '-', d.hero, d.def, personaType, slot, view);
    }
    if (wanted.empty()) Log("[*] Persona: none worn");
    for (auto& d : classic) {
        int slot = SlotIndexOf(d.hero, personaType);
        void* view = slot >= 0 ? ItemView(d.classic) : nullptr;
        // (the menu's only: a match's hero is the server's)
        if (view) table->heroes[d.hero].push_back({slot, view, false, {}, false, d.classic, 0});
    }
    for (auto& w : loadout) {
        bool isPersonaSlot = w.slot.size() > 10 && w.slot.compare(w.slot.size() - 10, 10, "_persona_1") == 0;
        if (isPersonaSlot ? !personaHeroes.count(w.hero) : personaHeroes.count(w.hero)) continue;
        int slot = SlotIndexOf(w.hero, SlotTypeOf(w.slot));
        void* view = slot >= 0 ? ItemView(w.def, w.style) : nullptr;
        if (view) table->heroes[w.hero].push_back({slot, view, isPersonaSlot, {}, true, w.def, w.style});
    }
    // the dressed heroes' items (not over a persona shown: those are its classic look's)
    std::string dressed;
    std::set<std::string> dressedNpcs, ownGlows;
    for (auto& w : wear)
        if (w.ownGlows) ownGlows.insert(w.npc);
    for (auto& w : wear) {
        if (personaHeroes.count(w.hero)) continue;
        int type = SlotTypeOf(w.slot);
        int slot = SlotIndexOf(w.hero, type);
        void* view = slot >= 0 ? ItemView(w.def, w.style) : nullptr;
        if (view) table->heroes[w.hero].push_back({slot, view, false, {}, false, w.def, w.style});
        Log("[%c] Worn: hero %d %s item %d style %d (type %d, slot %d)", view ? '+' : '-', w.hero, w.slot.c_str(), w.def, w.style, type, slot);
        if (view) dressedNpcs.insert(w.npc);
    }
    std::set<int> wearHeroes;
    for (auto& w : wear) wearHeroes.insert(w.hero);
    for (auto& b : bodySlots) {
        if (g_viewDefOffset < 0 || personaHeroes.count(b.hero) || wearHeroes.count(b.hero)) continue;
        int slot = SlotIndexOf(b.hero, SlotTypeOf(b.slot));
        if (slot < 0) continue;
        void* view = ItemView(b.classic);
        if (view) table->heroes[b.hero].push_back({slot, view, false, b.bodies, true, b.classic, 0});
        Log("[%c] Body items: hero %d %s uses default item %d over %zu body definitions (slot %d)", view ? '+' : '-',
            b.hero, b.slot.c_str(), b.classic, b.bodies.size(), slot);
    }
    for (auto& g : globalItems) {
        int type = SlotTypeOf(g.first);
        int slot = SlotIndexOf(1000, type);
        void* view = slot >= 0 ? GlobalItemView(g.second) : nullptr;
        if (view) table->heroes[1000].push_back({slot, view, true, {}, false, g.second, 0});
        Log("[%c] Global: %s item %d (type %d, slot %d)", view ? '+' : '-', g.first.c_str(), g.second, type, slot);
    }
    if (!g_inMenu && g_localHeroId) {
        bool on = false;
        for (auto& d : wanted) on |= d.hero == g_localHeroId;
        static int sent = -1;
        static LONG sentFor = -1;
        if (sentFor != g_localHeroId || sent != (int)on) {
            if (sentFor == g_localHeroId) DispatchPersonaSelected(on);  // (not at the start: the wardrobe reads it then)
            sentFor = g_localHeroId;
            sent = on;
        }
    }
    std::shared_ptr<const PersonaTable> oldTable;
    {
        UniqueLock tableLock(g_personaTableLock);
        oldTable = std::move(g_personaTable);
        g_personaTable = table;
    }
    oldTable.reset();
    InvalidateEquippedSetCache();
    bool acknowledged = false;
    ReconcileQuick(loadout, table.get(), appliedAt, &acknowledged);
    bool quickPending = false;
    {
        SharedLock lock(g_quickLock);
        quickPending = !g_quickPicks.empty();
    }
    MaybeSendQuick(kind);
    static int runs = 0;
    std::string name = "dota_skins_persona_" + std::to_string(++runs) + ".js";
    for (auto& n : ownGlows) dressedNpcs.erase(n);
    for (const auto& n : dressedNpcs) dressed += (dressed.empty() ? "" : ",") + JsString(n) + ":1";
    bool lookChanged = false;
    {
        UniqueLock lock(g_personaLock);
        lookChanged = g_personaKeysJs != "{" + keys + "}" || g_dressedJs != "{" + dressed + "}";
        g_personaKeysJs = "{" + keys + "}";
        g_dressedJs = "{" + dressed + "}";
    }
    static std::map<std::string, int> lastGlobalItems;
    bool globalChanged = globalItems != lastGlobalItems;
    lastGlobalItems = globalItems;
    std::string script = "DSLDressed = {" + dressed + "};";
    if (lookChanged || !acknowledged)
        script += "if (typeof DSLClearGlows === 'function') DSLClearGlows();";
    if (lookChanged || globalChanged || (!acknowledged && !quickPending && (g_inMenu || g_preGame)))
        script += "$.DispatchEvent('DOTALoadoutChanged');";
    {
        ScopedBoolGuard scriptGuard(t_inOurScript);
        g_OrigRunScript(g_uiEngine, panel, script.c_str(), name.c_str(), 0);
    }
}


void PersonaPicked(const char* payload) {
    const char* bar = payload ? strchr(payload, '|') : nullptr;
    if (!bar || strncmp(bar + 1, "@persona\t", 9) != 0) return;
    auto f = Split(bar + 10, '\t');
    if (f.size() < 2) return;
    // (the message ends with a line break)
    for (auto& s : f) {
        while (!s.empty() && (s.back() == ' ' || s.back() == '\n' || s.back() == '\r')) s.pop_back();
    }
    bool on = f[1] == "on";
    bool known = false;
    int hero = 0;
    {
        UniqueLock lock(g_personaLock);
        auto d = g_personaDefs.find(HeroKey(f[0]));
        if (d != g_personaDefs.end()) {
            g_personaPicked[d->second.hero] = {on, GetTickCount64()};
            hero = d->second.hero;
            known = true;
        }
    }
    Log("[*] Persona %s for %s%s", on ? "on" : "off", f[0].c_str(), known ? "" : " (no persona known for it)");
    if (known) {
        bool removed = false;
        {
            UniqueLock lock(g_quickLock);
            for (auto it = g_quickPicks.begin(); it != g_quickPicks.end();) {
                if (it->second.item.hero == hero) { it = g_quickPicks.erase(it); removed = true; }
                else ++it;
            }
            if (removed) RebuildQuickAssets();
        }
        if (removed) { InvalidateEquippedSetCache(); ClearQuickParticles(); MaybeSendQuick(g_inMenu ? kDash : kHud); }
        UpdatePersonaShown();
        g_personaVersion.fetch_add(1, std::memory_order_acq_rel);
    }
}


// (see SlotTypeOf)
int SlotTypeOfIn(const std::string& name) {
    const uint8_t* s = g_clientRdata ? FindString(*g_clientRdata, name.c_str(), false) : nullptr;
    if (!s) return -1;
    for (const Section* sec : {g_clientRdata, g_clientData}) {
        for (size_t i = 0; sec && i + 16 <= sec->size; i += 8)
            if (*(const uint8_t* const*)(sec->start + i) == s) return *(const int*)(sec->start + i + 8);
    }
    return -1;
}


// --- DOTAPersonaSelected UI event dispatch (0x20-byte event, look at +0x18) ---
using UiAllocFn = void* (*)(size_t);
static UiAllocFn g_UiAlloc = nullptr;
static void** g_UiEngineRef = nullptr;
static const uint16_t* g_PersonaSelectedId = nullptr;
static void* g_PersonaSelectedVt = nullptr;


void ResolvePersonaEvent(const Section& text) {
    // the switch's handler, its classic branch: the persona taken off (mov eax,20h; mov rdx,r14;
    // mov r8d,ebx; mov rcx,r15; mov edx,[rdx+rax]; call), then mov rsi,[engine]; test rsi,rsi;
    // jz; mov rax,[rsi]; mov ecx,20h; mov rbp,[rax+178h]; call alloc; mov rbx,rax; test rax,rax;
    // jz; movzx ecx,[event id]; lea rax,<base vtable>; mov [rbx+8],cx
    uint8_t* p = FindWild(text, "B8 20 00 00 00 49 8B D6 44 8B C3 49 8B CF 8B 14 02 E8 ?? ?? ?? ?? "
                                "48 8B 35 ?? ?? ?? ?? 48 85 F6 0F 84 ?? ?? ?? ?? 48 8B 06 B9 20 00 00 00 48 8B A8 78 01 00 00 "
                                "E8 ?? ?? ?? ?? 48 8B D8 48 85 C0 74 ?? 0F B7 0D ?? ?? ?? ?? 48 8D 05 ?? ?? ?? ?? 66 89 4B 08");
    if (p) p += 22;
    if (p) {
        g_UiEngineRef = (void**)(p + 7 + ReadAt<int32_t>(p, 3));
        g_UiAlloc = (UiAllocFn)(p + 36 + ReadAt<int32_t>(p, 32));
        g_PersonaSelectedId = (const uint16_t*)(p + 51 + ReadAt<int32_t>(p, 47));
        // the event's own vtable: lea rax,<vtable>; mov [rbx],rax (after the panel handle)
        Section rest{p + 58, 0x80};
        if (uint8_t* v = FindWild(rest, "48 8D 05 ?? ?? ?? ?? 48 89 03")) g_PersonaSelectedVt = v + 7 + ReadAt<int32_t>(v, 3);
    }
    bool ok = g_UiEngineRef && g_UiAlloc && g_PersonaSelectedId && g_PersonaSelectedVt;
    if (!ok) g_UiAlloc = nullptr;
    Log("[%c] Persona event: engine %p, alloc %p, id %p, vtable %p", ok ? '+' : '-', (void*)g_UiEngineRef, (void*)g_UiAlloc,
        (void*)g_PersonaSelectedId, g_PersonaSelectedVt);
}

// Main thread only (the UI's)
void DispatchPersonaSelected(bool persona) {
    if (!g_UiAlloc || !g_UiEngineRef || !*g_UiEngineRef) return;
    void* engine = *g_UiEngineRef;
    uint8_t* ev = (uint8_t*)g_UiAlloc(0x20);
    if (!ev) return;
    memset(ev, 0, 0x20);
    WriteAt<void*>(ev, 0, g_PersonaSelectedVt);
    WriteAt<uint16_t>(ev, 8, *g_PersonaSelectedId);
    WriteAt<uint64_t>(ev, 0xC, 0xFFFFFFFF00000000ull);  // no panel
    ev[0x18] = persona ? 1 : 0;
    using DispatchFn = void (*)(void* engine, void** event);
    void* evp = ev;
    (*(DispatchFn**)engine)[0x178 / 8](engine, &evp);
    Log("[*] Persona event sent to the game: %s", persona ? "persona" : "classic");
}


static void ResolveEquippedSetTargets(const Section& text, uint8_t* heroLoadoutData,
                                      uint8_t*& outGetSet, uint8_t*& outDtor, uint8_t*& outSetItemView) {
    outGetSet = nullptr;
    outDtor = nullptr;
    outSetItemView = nullptr;
    // CDOTAHeroSetManager::GetEquippedSet
    uint8_t* getSet = FindMasked(text,
        "44 89 4C 24 20 4C 89 44 24 18 48 89 4C 24 08 "
        "53 55 56 41 55 41 56 41 57 48 81 EC F8 00 00 00 "
        "8B F2 4C 8B F1 45 33 FF 49 8D 48 08 48 8D 15 ?? ?? ?? ?? "
        "45 89 38 41 8B E9 49 8B D8 FF 15 ?? ?? ?? ?? "
        "4C 89 7B 10 44 89 7B 18 44 89 7B 30 44 89 7B 48 "
        "E8 ?? ?? ?? ?? 8B D6 48 8B C8 E8 ?? ?? ?? ??");
    if (getSet && heroLoadoutData && getSet + 0x60 + ReadAt<int32_t>(getSet, 0x5C) == heroLoadoutData) {
        size_t rem = (size_t)((text.start + text.size) - getSet);
        size_t scan = rem < 0x500 ? rem : 0x500;
        Section body{getSet, scan};
        uint8_t* cacheScan = FindMasked(body, "49 8B 56 58 49 63 46 50");
        size_t strideWindow = cacheScan ? std::min<size_t>(0x60, scan - (size_t)(cacheScan - getSet)) : 0;
        uint8_t* strideCheck = cacheScan ? FindMasked(Section{cacheScan, strideWindow}, "48 83 C2 60") : nullptr;
        uint8_t* dtorCall = FindMasked(body, "49 8D 4F 50 E8 ?? ?? ?? ?? 48 8D 8C 24 90 00 00 00 E8 ?? ?? ?? ??");
        if (cacheScan && strideCheck && dtorCall) {
            outGetSet = getSet;
            outDtor = dtorCall + 22 + ReadAt<int32_t>(dtorCall, 18);
        }
    }
    // CDOTAEconItem::SetItemView
    outSetItemView = FindMasked(text,
        "48 89 5C 24 08 48 89 74 24 10 57 48 81 EC 00 01 00 00 "
        "44 89 41 38 41 0F B6 D9 48 8B F9 48 85 D2 75 22 "
        "48 8D 4C 24 20 E8 ?? ?? ?? ?? 48 8B D0 48 8D 4F 40 E8 ?? ?? ?? ?? "
        "48 8D 4C 24 20 E8 ?? ?? ?? ?? EB 15 "
        "48 83 C1 40 E8 ?? ?? ?? ?? 0F B6 D3 48 8D 4F 40 E8 ?? ?? ?? ??");
}

void ResolvePersonas(const Section& text, const Section& rdata, const Section& data) {
    static Section keptRdata, keptData;
    keptRdata = rdata;
    keptData = data;
    g_clientRdata = &keptRdata;
    g_clientData = &keptData;
    // mov [rsp+18h],rbp; mov [rsp+10h],edx; push rsi; push rdi; push r14; sub rsp,20h;
    // movsxd rsi,r8d; movzx ebp,r9b; mov rdi,rcx; cmp esi,1Fh; ja; lea r14,[manager];
    // mov rcx,r14; call <hero loadout data>; ...
    uint8_t* get = FindMasked(text,
        "48 89 6C 24 18 89 54 24 10 56 57 41 56 48 83 EC 20 49 63 F0 41 0F B6 E9 48 8B F9 83 FE 1F "
        "0F 87 ?? ?? ?? ?? 4C 8D 35 ?? ?? ?? ?? 49 8B CE E8 ?? ?? ?? ?? 48 85 C0 0F 84 ?? ?? ?? ?? "
        "48 89 5C 24 40 8B 5C 24 48 40 84 ED");
    g_ItemViewCtor = (ItemViewCtorFn)FindMasked(text,
        "48 89 5C 24 08 48 89 74 24 10 57 48 83 EC 20 33 F6 48 8D 05 ?? ?? ?? ?? 48 89 71 08 48 8B F9 "
        "89 71 10 48 89 01 48 89 71 18 48 89 71 20 66 89 71 30 48 89 71 48 48 89 71 50 48 83 C1 58 E8");
    g_ItemViewInit = (ItemViewInitFn)FindMasked(text,
        "40 53 48 83 EC 40 0F B6 84 24 80 00 00 00 48 8B D9 88 44 24 30 48 8B 44 24 78 48 89 44 24 28 "
        "8B 44 24 70 89 44 24 20 E8 ?? ?? ?? ?? 48 8B 8B D0 00 00 00");
    if (get) {
        g_inventoryManager = get + 0x2B + ReadAt<int32_t>(get, 0x27);
        g_HeroLoadoutData = (HeroLoadoutDataFn)(get + 0x33 + ReadAt<int32_t>(get, 0x2F));
    }
    // the first 17 bytes (to sub rsp) have no RIP-relative instructions
    bool ok = get && g_ItemViewCtor && g_ItemViewInit &&
              InstallHook(get, (void*)&HookedGetItemInLoadout, (void**)&g_OrigGetItemInLoadout);
    if (!ok) g_OrigGetItemInLoadout = nullptr;
    Log("[%c] Personas: GetItemInLoadout %p, inventory manager %p, hero loadout data %p, item view %p / %p",
        ok ? '+' : '-', (void*)get, (void*)g_inventoryManager, (void*)g_HeroLoadoutData, (void*)g_ItemViewCtor,
        (void*)g_ItemViewInit);
    // PopulateHeroLoadout & PopulateHeroLoadoutWithViews
    uint8_t* pop = FindMasked(text,
        "4C 89 4C 24 20 89 54 24 10 48 89 4C 24 08 55 53 41 54 "
        "48 8D 6C 24 E0 48 81 EC 20 01 00 00 83 39 00 4C 8B E1 41 8B D8 "
        "0F 8E ?? ?? ?? ?? E8 ?? ?? ?? ?? 41 8B 14 24 48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ??");
    if (pop && (!g_inventoryManager || pop + 0x3D + ReadAt<int32_t>(pop, 0x39) != g_inventoryManager ||
                pop + 0x42 + ReadAt<int32_t>(pop, 0x3E) != (uint8_t*)g_HeroLoadoutData))
        pop = nullptr;
    bool popOk = pop && InstallHook(pop, (void*)&HookedPopulateHeroLoadout, (void**)&g_OrigPopulateHeroLoadout);
    if (!popOk) g_OrigPopulateHeroLoadout = nullptr;
    uint8_t* popViews = FindMasked(text,
        "4C 89 4C 24 20 89 54 24 10 48 89 4C 24 08 41 55 41 56 41 57 "
        "48 81 EC 90 00 00 00 83 39 00 4D 8B E9 45 8B F0 4C 8B F9 "
        "0F 8E ?? ?? ?? ?? 4C 89 64 24 70 E8 ?? ?? ?? ?? 41 8B 17 48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ??");
    if (popViews && (!g_inventoryManager || popViews + 0x41 + ReadAt<int32_t>(popViews, 0x3D) != g_inventoryManager ||
                     popViews + 0x46 + ReadAt<int32_t>(popViews, 0x42) != (uint8_t*)g_HeroLoadoutData))
        popViews = nullptr;
    bool popViewsOk = popViews && g_ItemViewInit &&
                      InstallHook(popViews, (void*)&HookedPopulateHeroLoadoutWithViews, (void**)&g_OrigPopulateHeroLoadoutWithViews);
    if (!popViewsOk) g_OrigPopulateHeroLoadoutWithViews = nullptr;
    Log("[%c] Loadout populate: PopulateHeroLoadout %p %s, PopulateHeroLoadoutWithViews %p %s",
        (popOk && popViewsOk) ? '+' : '-', (void*)pop, popOk ? "hooked" : "NOT hooked",
        (void*)popViews, popViewsOk ? "hooked" : "NOT hooked");
    uint8_t *getSet = nullptr, *setDtor = nullptr, *setView = nullptr;
    ResolveEquippedSetTargets(text, (uint8_t*)g_HeroLoadoutData, getSet, setDtor, setView);
    g_HeroSetDtor = (HeroSetDtorFn)setDtor;
    bool getSetOk = getSet && g_HeroSetDtor &&
                    InstallHook(getSet, (void*)&HookedGetEquippedSet, (void**)&g_OrigGetEquippedSet);
    if (!getSetOk) g_OrigGetEquippedSet = nullptr;
    bool setViewOk = setView &&
                     InstallHook(setView, (void*)&HookedSetItemView, (void**)&g_OrigSetItemView);
    if (!setViewOk) g_OrigSetItemView = nullptr;
    Log("[%c] Equipped set tooltips: GetEquippedSet %p (dtor %p) %s, SetItemView %p %s",
        (getSetOk && setViewOk) ? '+' : '-', (void*)getSet, (void*)g_HeroSetDtor,
        getSetOk ? "hooked" : "NOT hooked", (void*)setView, setViewOk ? "hooked" : "NOT hooked");
}


// --- Cosmetic Picker: classify public items as virtual-Owned ---
struct PickerOwnedInstance {
    uint64_t itemId;
    uint64_t unk08;
    uint64_t unk10;
    uint32_t origin;
    uint32_t pad1C;
};
static_assert(sizeof(PickerOwnedInstance) == 0x20, "PickerOwnedInstance size");

using OnItemSearchCompleteFn = void (*)(void* picker, void* result);
using GetFullSetsFn = void (*)(void* picker, void* outVec);
using UpdateOwnedClassesFn = void (*)(void* card);
using CardOnLoadoutChangedFn = void (*)(void* card);
using IsItemVisibleFn = uint8_t (*)(void* itemDef);
using MakePanoramaSymbolFn = uint16_t* (*)(uint16_t* out, const char* name);

static OnItemSearchCompleteFn g_OrigOnItemSearchComplete = nullptr;
static GetFullSetsFn g_OrigGetFullSets = nullptr;
static UpdateOwnedClassesFn g_OrigUpdateOwnedClasses = nullptr;
static CardOnLoadoutChangedFn g_OrigCardOnLoadoutChanged = nullptr;
static IsItemVisibleFn g_IsItemVisible = nullptr;
static MakePanoramaSymbolFn g_MakePanoramaSymbol = nullptr;
static int g_pickerVecItemsOff = -1;
static uint16_t g_symDslVirtual = 0;
static uint16_t g_symOwned = 0;

static void HookedOnItemSearchComplete(void* picker, void* result) {
    if (NativeInventoryActive()) {
        g_OrigOnItemSearchComplete(picker, result);
        return;
    }
    struct SavedOwned {
        uint8_t* item;
        int32_t count;
        void* ptr;
        int32_t cap;
        int32_t flags;
    };
    static PickerOwnedInstance s_fakeOwned = {};
    std::vector<SavedOwned> saved;
    if (result && g_pickerVecItemsOff > 0) {
        uint8_t* vec = (uint8_t*)result + g_pickerVecItemsOff;
        int32_t count = *(int32_t*)vec;
        uint8_t* data = *(uint8_t**)(vec + 8);
        if (count > 0 && count < 100000 && data) {
            saved.reserve((size_t)count);
            for (int32_t i = 0; i < count; i++) {
                uint8_t* item = data + (size_t)i * 0x40;
                int32_t ownedCount = *(int32_t*)(item + 0x08);
                uint8_t bAvailable = *(uint8_t*)(item + 0x38);
                uint8_t bIsDefault = *(uint8_t*)(item + 0x39);
                uint8_t* pItemDef = *(uint8_t**)(item + 0x30);
                if (bIsDefault != 0 || ownedCount > 0 || !pItemDef) continue;
                bool show = (bAvailable != 0);
                if (!show) {
                    uint8_t f108 = ReadAt<uint8_t>(pItemDef, off::inventory::kDefFlags108);
                    uint8_t f109 = ReadAt<uint8_t>(pItemDef, off::inventory::kDefFlags109);
                    if ((f108 & 3) == 0 && (f109 & 0x10) != 0)
                        show = g_IsItemVisible ? (g_IsItemVisible(pItemDef) != 0) : true;
                }
                if (!show) continue;
                saved.push_back({
                    item,
                    ownedCount,
                    *(void**)(item + 0x10),
                    *(int32_t*)(item + 0x18),
                    *(int32_t*)(item + 0x1C),
                });
                *(int32_t*)(item + 0x08) = 1;
                *(void**)(item + 0x10) = &s_fakeOwned;
                *(int32_t*)(item + 0x18) = 1;
                *(int32_t*)(item + 0x1C) = 0x40000000; // CUtlMemory external buffer marker
            }
        }
    }
    g_OrigOnItemSearchComplete(picker, result);
    for (const auto& s : saved) {
        *(int32_t*)(s.item + 0x08) = s.count;
        *(void**)(s.item + 0x10) = s.ptr;
        *(int32_t*)(s.item + 0x18) = s.cap;
        *(int32_t*)(s.item + 0x1C) = s.flags;
    }
}

static void HookedGetFullSets(void* picker, void* outVec) {
    g_OrigGetFullSets(picker, outVec);
    if (!outVec) return;
    int32_t count = *(int32_t*)outVec;
    uint8_t* data = *(uint8_t**)((uint8_t*)outVec + 8);
    if (count <= 0 || count >= 100000 || !data) return;
    for (int32_t i = 0; i < count; i++) {
        int32_t* avail = (int32_t*)(data + (size_t)i * 0x78);
        if (*avail == 3 || *avail == 4) *avail = 2; // Purchasable / Unavailable -> Owned
    }
}

static void HookedUpdateOwnedClasses(void* card) {
    g_OrigUpdateOwnedClasses(card);
    if (!card || !g_MakePanoramaSymbol) return;
    uint8_t* p = (uint8_t*)card;
    void* panel = *(void**)(p + 0x08);
    if (!panel) return;
    if (!g_symDslVirtual) {
        uint16_t sym = 0;
        g_MakePanoramaSymbol(&sym, "DSLVirtual");
        g_symDslVirtual = sym;
    }
    if (!g_symOwned) {
        uint16_t sym = 0;
        g_MakePanoramaSymbol(&sym, "Owned");
        g_symOwned = sym;
    }
    int32_t setsCount = *(int32_t*)(p + 0x1D0);
    uint8_t isDefault = *(uint8_t*)(p + 0x88);
    int32_t itemIdsCount = *(int32_t*)(p + 0x1E8);
    uint64_t itemId = *(uint64_t*)(p + 0x78);
    bool isVirtualItem = (setsCount == 0 && isDefault == 0 && itemIdsCount > 0 && itemId == 0);
    bool isVirtualSet = (setsCount > 0 && *(uint8_t*)(p + 0x202) == 0 &&
                         *(uint8_t*)(p + 0x203) != 0 && *(uint8_t*)(p + 0x20D) != 0);
    bool isVirtual = isVirtualItem || isVirtualSet;
    if (isVirtual && *(int32_t*)(p + 0x9C) == 2)
        *(int32_t*)(p + 0x9C) = 1;
    using SetHasClassFn = void (*)(void* panel, uint16_t sym, uint8_t has);
    void** vt = *(void***)panel;
    if (isVirtualSet && g_symOwned)
        ((SetHasClassFn)vt[0x500 / 8])(panel, g_symOwned, 1);
    if (g_symDslVirtual)
        ((SetHasClassFn)vt[0x500 / 8])(panel, g_symDslVirtual, isVirtual ? 1 : 0);
}

// Skip Steam inventory reconciliation for virtual-owned cards (placeholder itemId == 0).
static void HookedCardOnLoadoutChanged(void* card) {
    if (card) {
        uint8_t* p = (uint8_t*)card;
        int32_t setsCount = *(int32_t*)(p + 0x1D0);
        uint8_t isDefault = *(uint8_t*)(p + 0x88);
        int32_t itemIdsCount = *(int32_t*)(p + 0x1E8);
        uint64_t* itemIds = *(uint64_t**)(p + 0x1F0);
        if (setsCount == 0 && isDefault == 0 && itemIdsCount == 1 && itemIds && itemIds[0] == 0)
            return;
    }
    g_OrigCardOnLoadoutChanged(card);
}

void ResolveCosmeticPicker(const Section& text, const Section& rdata) {
    auto inText = [&](uint8_t* p) { return p && p >= text.start && p < text.start + text.size; };

    // 1. OnItemSearchComplete via "AbilityCosmeticPickerGroup" -> PopulateAbilityEffects -> unique caller
    static const uint8_t kSearchProlog[15] = {
        0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x6C, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20,
    };
    uint8_t* abRef = FindRipRef(text, FindString(rdata, "AbilityCosmeticPickerGroup"));
    uint8_t* popAb = FunctionStart(abRef, 0x1000);
    uint8_t* callAb = popAb ? FindCallTo(text, popAb) : nullptr;
    uint8_t* onSearch = callAb ? FunctionStart(callAb, 0x200) : nullptr;
    if (onSearch && inText(onSearch + sizeof(kSearchProlog)) &&
        memcmp(onSearch, kSearchProlog, sizeof(kSearchProlog)) == 0) {
        for (uint8_t* p = callAb - 16; p < callAb; p++) {
            if (p[0] == 0x48 && p[1] == 0x8D && p[2] == 0x95) {
                g_pickerVecItemsOff = ReadAt<int32_t>(p, 3);
                break;
            }
        }
        if (abRef && inText(abRef + 0x400)) {
            static const uint8_t kVisTest[7] = {0xF6, 0x81, 0x09, 0x01, 0x00, 0x00, 0x10};
            for (uint8_t* p = abRef; p < abRef + 0x400; p++) {
                if (memcmp(p, kVisTest, sizeof(kVisTest)) == 0 && p[7] == 0x74 && p[9] == 0xE8) {
                    uint8_t* fn = p + 9 + 5 + ReadAt<int32_t>(p, 10);
                    if (inText(fn)) g_IsItemVisible = (IsItemVisibleFn)fn;
                    break;
                }
            }
        }
    } else {
        onSearch = nullptr;
    }

    // 2. GetFullSets via unique string "NoSavedSets" inside PopulateFullSets
    static const uint8_t kFullSetsProlog[15] = {
        0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56,
    };
    uint8_t* nsRef = FindRipRef(text, FindString(rdata, "NoSavedSets"));
    uint8_t* getFullSets = nullptr;
    if (nsRef && nsRef >= text.start + 0x800) {
        for (uint8_t* p = nsRef - 0x800; p < nsRef - 24; p++) {
            if (p[0] == 0xC7 && p[1] == 0x44 && p[2] == 0x24 &&
                p[4] == 0x04 && p[5] == 0x00 && p[6] == 0x00 && p[7] == 0x00 &&
                p[8] == 0x48 && p[9] == 0x8B && p[10] == 0xCB &&
                p[11] == 0xC7 && p[12] == 0x44 && p[13] == 0x24 &&
                p[15] == 0x02 && p[16] == 0x00 && p[17] == 0x00 && p[18] == 0x00) {
                for (uint8_t* q = p + 19; q < p + 64 && q + 5 <= nsRef; q++) {
                    if (q[0] == 0xE8) {
                        uint8_t* tgt = q + 5 + ReadAt<int32_t>(q, 1);
                        if (inText(tgt + sizeof(kFullSetsProlog)) &&
                            memcmp(tgt, kFullSetsProlog, sizeof(kFullSetsProlog)) == 0)
                            getFullSets = tgt;
                        break;
                    }
                }
                break;
            }
        }
    }

    // 3. CDOTAEconItemAnimated::UpdateOwnedClasses + MakePanoramaSymbol via "ActivateBehavior_Equip" & "NotPublic"
    static const uint8_t kUpdOwnedProlog[18] = {
        0x40, 0x53, 0x57, 0x41, 0x56, 0x48, 0x83, 0xEC, 0x20,
        0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00,
    };
    static const uint8_t kSetHasClass500[6] = {0xFF, 0x90, 0x00, 0x05, 0x00, 0x00};
    uint8_t* actRef = FindRipRef(text, FindString(rdata, "ActivateBehavior_Equip"));
    const uint8_t* notPub = FindString(rdata, "NotPublic");
    uint8_t* updOwned = nullptr;
    if (actRef && notPub && inText(actRef + 0x350)) {
        for (uint8_t* p = actRef; p < actRef + 0x350; p++) {
            if (p[0] != 0xE8) continue;
            uint8_t* tgt = p + 5 + ReadAt<int32_t>(p, 1);
            if (!inText(tgt) || !inText(tgt + 0x550)) continue;
            if (memcmp(tgt, kUpdOwnedProlog, sizeof(kUpdOwnedProlog)) != 0) continue;
            uint8_t* npRef = FindRipRef(Section{tgt, 0x550}, notPub);
            if (!npRef || !inText(npRef + 20)) continue;
            // lea rdx,[NotPublic] (7) + lea rcx,[rip+disp32] (7) + call MakePanoramaSymbol (5)
            uint8_t* symCall = npRef + 14;
            if (npRef[7] == 0x48 && npRef[8] == 0x8D && npRef[9] == 0x0D && symCall[0] == 0xE8) {
                uint8_t* makeSym = symCall + 5 + ReadAt<int32_t>(symCall, 1);
                bool has500 = false;
                for (uint8_t* v = tgt; v < tgt + 0x450; v++) {
                    if (memcmp(v, kSetHasClass500, sizeof(kSetHasClass500)) == 0) { has500 = true; break; }
                }
                if (inText(makeSym) && has500) {
                    updOwned = tgt;
                    g_MakePanoramaSymbol = (MakePanoramaSymbolFn)makeSym;
                }
            }
            break;
        }
    }

    // 4. CDOTAEconItemAnimated::OnLoadoutChanged via "DOTALoadoutChanged" event ID registered in card ctor
    static const uint8_t kCardLoadoutProlog[20] = {
        0x48, 0x89, 0x4C, 0x24, 0x08,
        0x57,
        0x48, 0x81, 0xEC, 0xA0, 0x00, 0x00, 0x00,
        0x80, 0xB9, 0xCD, 0x00, 0x00, 0x00, 0x00,
    };
    uint8_t* cardLoadout = nullptr;
    uint8_t* lcRef = FindRipRef(text, FindString(rdata, "DOTALoadoutChanged"));
    uint8_t* lcEvtVar = nullptr;
    if (lcRef && inText(lcRef + 32)) {
        for (uint8_t* p = lcRef; p < lcRef + 32; p++) {
            if (p[0] == 0x48 && p[1] == 0x8D && p[2] == 0x0D) {
                lcEvtVar = p + 7 + ReadAt<int32_t>(p, 3);
                break;
            }
        }
    }
    if (lcEvtVar && updOwned && updOwned >= text.start + 0x30000) {
        for (uint8_t* p = updOwned - 0x30000; p + 7 < updOwned; p++) {
            if (p[0] == 0x0F && p[1] == 0xB7 && p[2] == 0x15 &&
                p + 7 + ReadAt<int32_t>(p, 3) == lcEvtVar) {
                for (uint8_t* q = p - 1; q >= p - 28 && q >= text.start; q--) {
                    if (q[0] == 0x48 && q[1] == 0x8D && q[2] == 0x15) {
                        uint8_t* tgt = q + 7 + ReadAt<int32_t>(q, 3);
                        if (inText(tgt + sizeof(kCardLoadoutProlog)) &&
                            memcmp(tgt, kCardLoadoutProlog, sizeof(kCardLoadoutProlog)) == 0)
                            cardLoadout = tgt;
                        break;
                    }
                }
                if (cardLoadout) break;
            }
        }
    }

    bool okUpd = updOwned && g_MakePanoramaSymbol &&
                 InstallHook(updOwned, (void*)&HookedUpdateOwnedClasses,
                             (void**)&g_OrigUpdateOwnedClasses);
    if (!okUpd) g_OrigUpdateOwnedClasses = nullptr;
    bool okLoadout = okUpd && cardLoadout &&
                     InstallHook(cardLoadout, (void*)&HookedCardOnLoadoutChanged,
                                 (void**)&g_OrigCardOnLoadoutChanged);
    if (!okLoadout) g_OrigCardOnLoadoutChanged = nullptr;
    bool okSearch = okLoadout && onSearch && g_pickerVecItemsOff > 0 &&
                    InstallHook(onSearch, (void*)&HookedOnItemSearchComplete,
                                (void**)&g_OrigOnItemSearchComplete);
    if (!okSearch) g_OrigOnItemSearchComplete = nullptr;
    bool okSets = okLoadout && getFullSets &&
                  InstallHook(getFullSets, (void*)&HookedGetFullSets,
                              (void**)&g_OrigGetFullSets);
    if (!okSets) g_OrigGetFullSets = nullptr;
    Log("[%c] CosmeticPicker Owned: search %p (vec +0x%X, vis %p), sets %p, card %p (sym %p), loadout %p",
        (okUpd && okLoadout && okSearch && okSets) ? '+' : '-', (void*)onSearch, g_pickerVecItemsOff,
        (void*)g_IsItemVisible, (void*)getFullSets, (void*)updOwned, (void*)g_MakePanoramaSymbol,
        (void*)cardLoadout);
}



bool ReconcileQuickNow() {
    return ReconcileQuick({}, nullptr);
}

void ResetQuickLoopState(int kind) {
    if (kind >= 0 && kind < 2) g_quickSent[kind] = -1;
}

bool GetEquippedItemInfo(int hero, int slot, int& outDef, uint64_t& outItemId) {
    outDef = 0;
    outItemId = 0;
    if (!hero || slot < 0 || !g_OrigGetItemInLoadout || !g_inventoryManager || g_viewDefOffset < 0) return false;
    const auto* worn = reinterpret_cast<const uint8_t*>(
        g_OrigGetItemInLoadout(g_inventoryManager + kInventoryOffset, hero, slot, true));
    if (!PlausiblePtr(worn)) return false;
    outDef = ReadAt<uint16_t>(worn, static_cast<size_t>(g_viewDefOffset));
    const auto* vt = ReadAt<const void* const*>(worn, 0);
    if (PlausiblePtr(vt) && PlausiblePtr(vt[14])) {
        using GetItemIdFn = uint64_t* (*)(const void*, uint64_t*);
        reinterpret_cast<GetItemIdFn>(const_cast<void*>(vt[14]))(worn, &outItemId);
    }
    return outDef > 0;
}

int GetEquippedItemDef(int hero, int slot) {
    int def = 0;
    uint64_t id = 0;
    return GetEquippedItemInfo(hero, slot, def, id) ? def : 0;
}

uint8_t* GetInventoryManager() {
    return g_inventoryManager;
}

uint8_t* GetItemViewCtor() {
    return reinterpret_cast<uint8_t*>(g_ItemViewCtor);
}

bool IsItemDefVisible(void* itemDef) {
    return !g_IsItemVisible || (itemDef && g_IsItemVisible(itemDef) != 0);
}

void QuickUnequipSlot(int hero, int slot, int prevDef, ULONGLONG at) {
    if (hero <= 0 || slot < 0 || hero == 1000) {
        InvalidateEquippedSetCache();
        if (g_inMenu || g_preGame) MaybeSendQuick(g_inMenu ? kDash : kHud, true);
        return;
    }
    QuickDef qdef;
    qdef.hero = hero;
    qdef.restoreAccount = true;
    bool prevBody = false;
    {
        SharedLock lock(g_quickLock);
        auto it = g_quickDefs.find(prevDef);
        if (it != g_quickDefs.end()) {
            for (const auto& d : it->second) {
                if (d.hero == hero) {
                    qdef.npc = d.npc;
                    qdef.slot = d.slot;
                    qdef.assets = d.assets;
                    prevBody = d.body;
                    break;
                }
            }
        }
    }
    if (!qdef.slot.empty()) {
        int pSlot = SlotIndexOf(hero, SlotTypeOf(qdef.slot + "_persona_1"));
        if (pSlot >= 0 && pSlot == slot) qdef.slot += "_persona_1";
        QuickPick pick;
        pick.item = std::move(qdef);
        pick.slot = slot;
        pick.at = at ? at : GetTickCount64();
        pick.rebuildScene = prevBody;
        pick.previousDef = prevDef;
        {
            UniqueLock lock(g_quickLock);
            g_quickPicks[{hero, slot}] = std::move(pick);
            RebuildQuickAssets();
        }
        g_quickVersion.fetch_add(1, std::memory_order_acq_rel);
    }
    InvalidateEquippedSetCache();
    ClearQuickParticles();
    if (g_inMenu || g_preGame) MaybeSendQuick(g_inMenu ? kDash : kHud, true);
}

}  // namespace dsl
