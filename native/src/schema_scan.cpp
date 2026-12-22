#include "inventory_internal.h"
#include "offsets.h"

#include <algorithm>
#include <set>
#include <string>
#include <unordered_map>
#include <unordered_set>

namespace dsl {

namespace {

std::unordered_map<uint32_t, uint8_t> g_origSkipCombine;
SRWLOCK g_schemaVerifyLock = SRWLOCK_INIT;
std::atomic<int> g_schemaVerifyStatus{0};  // 0 = pending, 1 = ok, -1 = failed

std::string ReadSafeStringLower(const char* raw) {
    if (!IsReadableMem(raw, 1) || !raw[0]) return {};
    std::string out;
    out.reserve(32);
    for (size_t i = 0; i < 128; i++) {
        if (i > 0 && ((reinterpret_cast<uintptr_t>(raw + i) & 0xFFFu) == 0) && !IsReadableMem(raw + i, 1)) {
            return {};
        }
        unsigned char c = static_cast<unsigned char>(raw[i]);
        if (c == 0) break;
        out.push_back(static_cast<char>((c >= 'A' && c <= 'Z') ? (c - 'A' + 'a') : c));
    }
    return out;
}

std::string ReadDefStringLower(const uint8_t* itemDef, size_t offset) {
    if (!IsReadableMem(itemDef + offset, sizeof(const char*))) return {};
    return ReadSafeStringLower(ReadAt<const char*>(itemDef, offset));
}

std::string ReadDefStringLowerFast(const uint8_t* itemDef, size_t offset) {
    if (!PlausiblePtr(itemDef)) return {};
    const char* raw = ReadAt<const char*>(itemDef, offset);
    if (!PlausiblePtr(raw) || !raw[0]) return {};
    std::string out;
    out.reserve(32);
    for (size_t i = 0; i < 128 && raw[i]; i++) {
        unsigned char c = static_cast<unsigned char>(raw[i]);
        out.push_back(static_cast<char>((c >= 'A' && c <= 'Z') ? (c - 'A' + 'a') : c));
    }
    return out;
}

bool ContainsAnyToken(const std::string& value, const char* const* tokens, size_t count) {
    if (value.empty()) return false;
    for (size_t i = 0; i < count; i++) {
        if (value.find(tokens[i]) != std::string::npos) return true;
    }
    return false;
}

bool ItemDefMatchesAnyModel(const uint8_t* itemDef, const std::set<std::string>& models) {
    auto checkStr = [&](const char* raw) {
        if (!PlausiblePtr(raw) || !raw[0]) return false;
        std::string norm = Normalize(raw);
        if (norm.size() > 2 && norm.compare(norm.size() - 2, 2, "_c") == 0) norm.resize(norm.size() - 2);
        return models.count(norm) > 0;
    };
    if (checkStr(ReadAt<const char*>(itemDef, off::inventory::kDefModelPlayer))) return true;
    if (checkStr(ReadAt<const char*>(itemDef, off::inventory::kDefModelWorld))) return true;
    int32_t n = ReadAt<int32_t>(itemDef, off::inventory::kDefModelsCount);
    const char* const* arr = ReadAt<const char* const*>(itemDef, off::inventory::kDefModelsData);
    if (n > 0 && n < 64 && PlausiblePtr(arr)) {
        for (int32_t i = 0; i < n; i++) {
            if (checkStr(arr[i])) return true;
        }
    }
    return false;
}

}  // namespace

bool ShouldInjectDef(uint32_t def, const uint8_t* itemDef, const std::unordered_set<uint32_t>& quickNonDefault) {
    if (!def || !PlausiblePtr(itemDef)) return false;
    const int32_t loadoutSlot = ReadAt<int32_t>(itemDef, off::inventory::kDefLoadoutSlot);
    if (loadoutSlot < 0) return false;
    const uint8_t f108 = ReadAt<uint8_t>(itemDef, off::inventory::kDefFlags108);
    if ((f108 & 0x03u) != 0) return false;

    const uint8_t typeFlags = ReadAt<uint8_t>(itemDef, off::inventory::kDefTypeFlags);
    if ((typeFlags & 0xC0u) != 0) return false;  // supply_crate (treasures) and keys

    const std::string itemSlot = ReadDefStringLowerFast(itemDef, off::inventory::kDefItemSlot);
    if (itemSlot == "none") return false;

    const std::string itemClass = ReadDefStringLowerFast(itemDef, off::inventory::kDefItemClass);
    const std::string prefab = ReadDefStringLowerFast(itemDef, off::inventory::kDefPrefab);

    static constexpr const char* kBlockedClasses[] = {
        "supply_crate", "treasure", "chest", "crate", "capsule", "bundle", "gem",
        "sticker", "recipe", "ticket", "league", "consumable", "mystery_item",
        "retired_item", "player_card", "booster", "pass", "key", "pennant",
        "trophy", "relic", "charm", "spray", "emoticon", "chatwheel", "autograph",
        "fantasy",
    };
    if (ContainsAnyToken(itemClass, kBlockedClasses, sizeof(kBlockedClasses) / sizeof(kBlockedClasses[0]))) {
        return false;
    }
    if (itemSlot != "river_vial" && itemClass.find("tool") != std::string::npos) {
        return false;
    }

    static constexpr const char* kBlockedPrefabs[] = {
        "treasure", "chest", "crate", "capsule", "bundle", "key", "ticket",
        "league", "gem", "sticker", "consumable", "pennant", "recipe", "coupon",
        "booster", "pass", "relic", "charm", "trophy", "card", "spray",
        "emoticon", "chatwheel", "autograph", "default_item", "event_action",
        "mystery", "fantasy",
    };
    if (ContainsAnyToken(prefab, kBlockedPrefabs, sizeof(kBlockedPrefabs) / sizeof(kBlockedPrefabs[0]))) {
        return false;
    }
    if (itemSlot != "river_vial" && prefab.find("tool") != std::string::npos) {
        return false;
    }

    if (quickNonDefault.count(def) > 0) return true;
    const uint8_t f109 = ReadAt<uint8_t>(itemDef, off::inventory::kDefFlags109);
    if ((f109 & 0x10u) == 0 || !IsItemDefVisible(const_cast<uint8_t*>(itemDef))) return false;
    return !itemSlot.empty() || (typeFlags & 0x07u) != 0;
}

bool IsBaseSocketableDef(const uint8_t* itemDef) {
    if (!PlausiblePtr(itemDef)) return false;
    const int32_t heroId = ReadAt<int32_t>(itemDef, off::inventory::kDefHeroId);
    if (heroId <= 0) return false;
    const uint8_t typeFlags = ReadAt<uint8_t>(itemDef, off::inventory::kDefTypeFlags);
    if ((typeFlags & 0x02u) != 0) return false;  // taunts
    const std::string itemSlot = ReadDefStringLowerFast(itemDef, off::inventory::kDefItemSlot);
    static constexpr const char* kNonSocketableSlots[] = {
        "taunt", "taunt_persona_1", "voice", "persona_selector", "ability_effects", "loading_screen",
        "emoticon", "action_item", "cursor_pack", "music", "announcer", "mega_kills",
        "hud_skin", "terrain", "weather", "river_vial", "emblem", "versus_screen",
        "multikill_banner",
    };
    for (const char* s : kNonSocketableSlots) {
        if (itemSlot == s) return false;
    }
    return true;
}

bool AutoScanItemDefOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs) {
    auto getDef = [&](uint32_t def) -> const uint8_t* {
        auto it = schemaDefs.find(def);
        return (it != schemaDefs.end() && IsReadableMem(it->second, 0x290)) ? it->second : nullptr;
    };
    const uint8_t* d4098 = getDef(4098);  // Kimono of the Ebony Tower (Juggernaut=8, back, wearable, .vmdl)
    const uint8_t* d5957 = getDef(5957);  // Fractal Horns of Inner Abysm (TB=109, hero_base, wearable)
    const uint8_t* d5810 = getDef(5810);  // Blades of Voth Domosh (LC=104, hero_base, wearable)
    const uint8_t* d4041 = getDef(4041);  // Taunt: Beautiful Snowangel (prefab=taunt, typeFlags&0x02)
    if (!d4098 || !d5957 || !d5810) return false;

    bool changed = false;
    auto updateOff = [&](const char* name, size_t& target, size_t found) {
        if (found != target) {
            Log("[*] Auto-resolved CDOTAItemDefinition::%s: 0x%zX -> 0x%zX", name, target, found);
            target = found;
            changed = true;
        }
    };

    const size_t oldItemClass = off::inventory::kDefItemClass;
    const size_t oldModelWorld = off::inventory::kDefModelWorld;

    for (size_t off = 0x08; off <= 0x260; off += 8) {
        std::string s1 = ReadDefStringLower(d4098, off);
        std::string s2 = ReadDefStringLower(d5957, off);
        if (s1 == "wearable" && s2 == "wearable") {
            if (!d4041 || ReadDefStringLower(d4041, off) == "taunt") {
                updateOff("kDefPrefab", off::inventory::kDefPrefab, off);
            }
        } else if (s1 == "dota_item_wearable" && s2 == "dota_item_wearable") {
            updateOff("kDefItemClass", off::inventory::kDefItemClass, off);
        } else if (s1 == "back" && s2 == "hero_base") {
            updateOff("kDefItemSlot", off::inventory::kDefItemSlot, off);
        } else if (s1.find("lord_cape_kimono.vmdl") != std::string::npos) {
            updateOff("kDefModelWorld", off::inventory::kDefModelWorld, off);
        }
    }

    for (size_t off = 0x100; off <= 0x260; off += 4) {
        if (ReadAt<int32_t>(d4098, off) == 8 && ReadAt<int32_t>(d5957, off) == 109 &&
            ReadAt<int32_t>(d5810, off) == 104 && off >= 4 &&
            ReadAt<int32_t>(d4098, off - 4) >= 0 && ReadAt<int32_t>(d5957, off - 4) >= 0) {
            updateOff("kDefHeroId", off::inventory::kDefHeroId, off);
            updateOff("kDefLoadoutSlot", off::inventory::kDefLoadoutSlot, off - 4);
            break;
        }
    }

    if (d4041) {
        for (size_t off = 0x180; off <= 0x280; off++) {
            if ((ReadAt<uint8_t>(d4098, off) & 0xC3u) == 0x01u &&
                (ReadAt<uint8_t>(d5957, off) & 0xC3u) == 0x01u &&
                (ReadAt<uint8_t>(d5810, off) & 0xC3u) == 0x01u &&
                (ReadAt<uint8_t>(d4041, off) & 0xC3u) == 0x02u) {
                updateOff("kDefTypeFlags", off::inventory::kDefTypeFlags, off);
                break;
            }
        }
    }

    auto applyDelta = [&](const char* name, size_t& target, ptrdiff_t delta) {
        const ptrdiff_t next = static_cast<ptrdiff_t>(target) + delta;
        if (next >= 0 && next < 0x288) {
            updateOff(name, target, static_cast<size_t>(next));
        }
    };
    if (off::inventory::kDefItemClass != oldItemClass) {
        const ptrdiff_t delta = static_cast<ptrdiff_t>(off::inventory::kDefItemClass) - static_cast<ptrdiff_t>(oldItemClass);
        applyDelta("kDefFlags108", off::inventory::kDefFlags108, delta);
        applyDelta("kDefFlags109", off::inventory::kDefFlags109, delta);
        applyDelta("kDefVisuals", off::inventory::kDefVisuals, delta);
    }
    if (off::inventory::kDefModelWorld != oldModelWorld) {
        const ptrdiff_t delta = static_cast<ptrdiff_t>(off::inventory::kDefModelWorld) - static_cast<ptrdiff_t>(oldModelWorld);
        applyDelta("kDefModelsCount", off::inventory::kDefModelsCount, delta);
        applyDelta("kDefModelsData", off::inventory::kDefModelsData, delta);
    }
    return changed;
}

bool SchemaOffsetsFailed() {
    return g_schemaVerifyStatus.load(std::memory_order_acquire) < 0;
}

bool VerifySchemaOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs) {
    int st = g_schemaVerifyStatus.load(std::memory_order_acquire);
    if (st != 0) return st > 0;
    if (schemaDefs.size() < 1000) return false;

    UniqueLock lock(g_schemaVerifyLock);
    st = g_schemaVerifyStatus.load(std::memory_order_acquire);
    if (st != 0) return st > 0;

    auto checkAnchor = [&](uint32_t def, int32_t wantHero, const char* wantSlot, bool wantModel, bool wantVisuals, bool logFail) {
        const size_t minSpan = std::max({
            off::inventory::kDefHeroId + sizeof(int32_t),
            off::inventory::kDefLoadoutSlot + sizeof(int32_t),
            off::inventory::kDefTypeFlags + sizeof(uint8_t),
            off::inventory::kDefPrefab + sizeof(const char*),
            off::inventory::kDefItemSlot + sizeof(const char*),
            off::inventory::kDefModelWorld + sizeof(const char*),
            off::inventory::kDefModelsCount + sizeof(int32_t),
            off::inventory::kDefModelsData + sizeof(void*),
            off::inventory::kDefVisuals + sizeof(void*),
        });
        auto it = schemaDefs.find(def);
        if (it == schemaDefs.end() || !IsReadableMem(it->second, minSpan)) {
            if (logFail) Log("[-] Schema offset check failed: anchor def %u missing or unreadable", def);
            return false;
        }
        const uint8_t* d = it->second;
        const int32_t hero = ReadAt<int32_t>(d, off::inventory::kDefHeroId);
        const int32_t slotIdx = ReadAt<int32_t>(d, off::inventory::kDefLoadoutSlot);
        const uint8_t typeFlags = ReadAt<uint8_t>(d, off::inventory::kDefTypeFlags);
        const std::string prefab = ReadDefStringLower(d, off::inventory::kDefPrefab);
        const std::string itemSlot = ReadDefStringLower(d, off::inventory::kDefItemSlot);
        const std::string modelW = ReadDefStringLower(d, off::inventory::kDefModelWorld);
        bool hasVmdl = modelW.find(".vmdl") != std::string::npos;
        if (!hasVmdl) {
            int32_t n = ReadAt<int32_t>(d, off::inventory::kDefModelsCount);
            const char* const* arr = ReadAt<const char* const*>(d, off::inventory::kDefModelsData);
            if (n > 0 && n < 64 && IsReadableMem(arr, sizeof(const char*))) {
                std::string m0 = ReadSafeStringLower(arr[0]);
                hasVmdl = m0.find(".vmdl") != std::string::npos;
            }
        }
        const uint8_t* visuals = ReadAt<uint8_t*>(d, off::inventory::kDefVisuals);

        if (hero != wantHero || slotIdx < 0 || prefab != "wearable" || (typeFlags & 0xC0u) != 0 ||
            (wantSlot && itemSlot != wantSlot) ||
            (wantModel && !hasVmdl) ||
            (wantVisuals && !PlausiblePtr(visuals))) {
            if (logFail) {
                Log("[-] Schema offset mismatch on def %u: hero=%d (want %d) slotIdx=%d prefab='%s' itemSlot='%s' type=0x%02X hasVmdl=%d visuals=%p",
                    def, hero, wantHero, slotIdx, prefab.c_str(), itemSlot.c_str(), typeFlags, hasVmdl ? 1 : 0,
                    (const void*)visuals);
            }
            return false;
        }
        return true;
    };

    bool ok = checkAnchor(4098, 8, "back", true, false, false) && checkAnchor(5957, 109, nullptr, false, true, false);
    if (!ok) {
        AutoScanItemDefOffsets(schemaDefs);
        ok = checkAnchor(4098, 8, "back", true, false, true) && checkAnchor(5957, 109, nullptr, false, true, true);
    }
    if (!ok) {
        g_schemaVerifyStatus.store(-1, std::memory_order_release);
        Log("[-] Native inventory disabled due to schema offset mismatch (update offsets.h)");
        g_nativeInvReady.store(0, std::memory_order_release);
        return false;
    }
    g_schemaVerifyStatus.store(1, std::memory_order_release);
    Log("[+] Schema offsets verified (defs=%zu, anchors 4098/5957 ok)", schemaDefs.size());
    return true;
}

bool SyncSkipModelCombine() {
    if (SchemaOffsetsFailed()) return false;
    GetItemSchemaFn getSchema = g_GetItemSchema.load(std::memory_order_acquire);
    if (!getSchema) return false;
    void* schema = getSchema();
    if (!schema) return false;

    const int32_t maxIdx = ReadAt<int32_t>(schema, off::inventory::kSchemaItemsMax);
    const uint32_t flags = ReadAt<uint32_t>(schema, off::inventory::kSchemaItemsFlags);
    const uint8_t* entries = (flags & 0x7FFFFFFFu) ? ReadAt<const uint8_t*>(schema, off::inventory::kSchemaItemsData) : nullptr;
    if (maxIdx <= 0 || maxIdx > 200000 || !entries) return false;

    std::unordered_map<uint32_t, const uint8_t*> schemaDefs;
    schemaDefs.reserve(static_cast<size_t>(maxIdx));
    for (int32_t i = 0; i < maxIdx; i++) {
        const uint8_t* e = entries + static_cast<size_t>(i) * off::inventory::kSchemaItemStride;
        if (ReadAt<int32_t>(e, 0x10) < -1) continue;
        schemaDefs[ReadAt<uint32_t>(e, 0x00)] = ReadAt<const uint8_t*>(e, 0x08);
    }
    if (!VerifySchemaOffsets(schemaDefs)) return false;

    std::set<std::string> wanted;
    std::unordered_set<uint32_t> wantedDefs;
    {
        SharedLock lock(g_personaLock);
        wanted = g_noMerge;
    }
    {
        SharedLock lock(g_rulesLock);
        auto addVmdlKeys = [&](const std::unordered_map<std::string, std::string>& m) {
            for (const auto& kv : m) {
                const std::string& p = kv.first;
                if (p.size() > 5 && p.compare(p.size() - 5, 5, ".vmdl") == 0) {
                    wanted.insert(p);
                }
            }
        };
        if (g_rules) {
            addVmdlKeys(g_rules->replacements);
            addVmdlKeys(g_rules->matchReplacements);
            addVmdlKeys(g_rules->accountReplacements);
            for (const auto& heroEntry : g_rules->wearableModels) {
                for (const auto& defEntry : heroEntry.second) {
                    if (defEntry.first > 0) wantedDefs.insert(static_cast<uint32_t>(defEntry.first));
                }
            }
        }
    }
    {
        SharedLock lock(g_glowsLock);
        for (const auto& d : g_glowDefs) {
            if (d.place == 3 && !d.item.empty()) wanted.insert(d.item);
        }
    }
    {
        SharedLock lock(g_quickLock);
        for (const auto& kv : g_quickPicks) {
            if (kv.second.item.def > 0) wantedDefs.insert(static_cast<uint32_t>(kv.second.item.def));
            if (kv.second.previousDef > 0) wantedDefs.insert(static_cast<uint32_t>(kv.second.previousDef));
        }
    }

    std::unordered_set<uint32_t> activeDefs;
    bool flipped = false;
    for (const auto& kv : schemaDefs) {
        const uint32_t def = kv.first;
        const uint8_t* itemDef = kv.second;
        if (!PlausiblePtr(itemDef)) continue;
        uint8_t* visuals = ReadAt<uint8_t*>(itemDef, off::inventory::kDefVisuals);
        if (!PlausiblePtr(visuals)) continue;

        const bool wantSkip = (wantedDefs.count(def) > 0) ||
                              (!wanted.empty() && ItemDefMatchesAnyModel(itemDef, wanted));
        if (wantSkip) {
            activeDefs.insert(def);
            if (!g_origSkipCombine.count(def)) {
                g_origSkipCombine[def] = visuals[off::inventory::kVisualsSkipCombine];
            }
            if (visuals[off::inventory::kVisualsSkipCombine] == 0) {
                visuals[off::inventory::kVisualsSkipCombine] = 1;
                flipped = true;
            }
        } else {
            auto it = g_origSkipCombine.find(def);
            if (it != g_origSkipCombine.end()) {
                if (visuals[off::inventory::kVisualsSkipCombine] != it->second) {
                    visuals[off::inventory::kVisualsSkipCombine] = it->second;
                    flipped = true;
                }
                g_origSkipCombine.erase(it);
            }
        }
    }
    if (flipped) {
        Log("[+] SkipModelCombine synced: %zu active definitions", activeDefs.size());
        if (g_inMenu) g_refreshPending.store(1, std::memory_order_release);
    }
    return true;
}

}  // namespace dsl