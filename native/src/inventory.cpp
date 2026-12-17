#include "inventory_internal.h"
#include "econ_item_state.h"
#include "gc_proto.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cstring>
#include <unordered_set>

namespace dsl {

GetItemSchemaFn g_GetItemSchema = nullptr;
BSendMessageFn g_OrigBSendMessage = nullptr;
SendAndWaitFn g_OrigSendAndWait = nullptr;
std::atomic<LONG> g_nativeInvReady{0};
SRWLOCK g_invLock = SRWLOCK_INIT;
std::unordered_map<uint32_t, uint8_t*> g_virtualItems;

namespace {

constexpr uint32_t kVirtualBackpackBase = 50000u;

using FindTypeCacheFn    = void* (*)(void* soCache, int32_t typeId);
using InsertByIdFn       = int32_t (*)(void* mapById, const uint64_t* key, void* const* val, void* zero);
using SoUpdatedFn        = void (*)(void* inv, const void* soid, const void* obj, int32_t event);
using SoCacheSubFn       = void (*)(void* inv, const void* soid, void* soCache);
using SoCacheUnsubFn     = void (*)(void* inv, const void* soid);
using GetMaxItemCountFn  = int32_t (*)(void* inv);
using OnItemAddedFn      = bool (*)(void* inv, void* econItem, bool notify, bool fromUpdate, bool checkNew);
using PostInvUpdateFn    = void (*)(void* inv);
using IsStyleUnlockedFn  = bool (*)(void* item, uint8_t style);
using GetItemGemStateFn  = uint8_t (*)(void* mgr, const void* econIface);
using SerializeSoCacheFn = uint64_t (*)(void* self, void* outMsg, void* soCache);
using EconItemDtorFn     = void (*)(void* item, uint32_t flags);
using ParseMempoolFn     = bool (*)(void* item, void* unused, const void* utlBuf);

struct FakeUtlBuffer {
    uint32_t pad0 = 0;
    uint32_t flags = 1;
    const uint8_t* data = nullptr;
    uint64_t pad10 = 0;
    uint64_t pad18 = 0;
    int32_t size = 0;
    uint32_t pad24 = 0;
};
static_assert(offsetof(FakeUtlBuffer, flags) == 0x04);
static_assert(offsetof(FakeUtlBuffer, data) == 0x08);
static_assert(offsetof(FakeUtlBuffer, size) == 0x20);

struct ItemSocketSpec {
    bool hasPrismatic = false;
    bool hasPrismColor = false;
    PrismRgb prismColor{};
    bool hasEthereal = false;
    uint32_t etherealEffect = 0;
    std::vector<uint32_t> kinetics;
    bool hasEmptyCommon = false;

    bool Empty() const {
        return !hasPrismatic && !hasEthereal && kinetics.empty() && !hasEmptyCommon;
    }
    bool operator==(const ItemSocketSpec& o) const {
        return hasPrismatic == o.hasPrismatic && hasPrismColor == o.hasPrismColor &&
               prismColor == o.prismColor && hasEthereal == o.hasEthereal &&
               etherealEffect == o.etherealEffect && kinetics == o.kinetics &&
               hasEmptyCommon == o.hasEmptyCommon;
    }
    bool operator!=(const ItemSocketSpec& o) const { return !(*this == o); }
};

struct VirtualItemMeta {
    int32_t heroId = 0;
    bool baseSocketable = false;
    ItemSocketSpec sockets;
};

struct SocketConfigSnapshot {
    std::set<uint32_t> prismDefs;
    std::unordered_map<uint32_t, PrismRgb> prismPickByDef;
    std::unordered_map<uint32_t, uint32_t> ethPickByDef;
    std::unordered_map<int, int> kinHeroCounts;
    std::unordered_map<uint32_t, std::vector<uint32_t>> kinPickByDef;
};

void** g_pMemAlloc = nullptr;
const uint8_t* const* g_econItemVtSo = nullptr;
const uint8_t* const* g_econItemVtEcon = nullptr;
FindTypeCacheFn g_FindTypeCache = nullptr;
InsertByIdFn g_InsertById = nullptr;
SoUpdatedFn g_SoUpdated = nullptr;
OnItemAddedFn g_OnItemAdded = nullptr;
PostInvUpdateFn g_PostInvUpdate = nullptr;

SoCacheSubFn g_OrigSoCacheSub = nullptr;
SoCacheUnsubFn g_OrigSoCacheUnsub = nullptr;
GetMaxItemCountFn g_OrigGetMaxItemCount = nullptr;
IsStyleUnlockedFn g_OrigEconStyleUnlocked = nullptr;
IsStyleUnlockedFn g_OrigViewStyleUnlocked = nullptr;
GetItemGemStateFn g_OrigGetItemGemState = nullptr;
SerializeSoCacheFn g_OrigSerializeSoCache = nullptr;

std::atomic<LONG> g_injected{0};

// Lock ordering (non-recursive SRWLOCK):
//   1. g_injectLock -> g_typeCacheLock -> g_invLock
//   2. g_soNotifyLock -> g_invLock
// g_soNotifyLock is held shared across g_SoUpdated and exclusive in HookedSoCacheUnsubscribed
// so virtual CEconItem pointers stay valid during SO notifications; g_typeCacheLock is held
// exclusive across HookedSerializeSoCache while virtual items are temporarily hidden.
SRWLOCK g_injectLock = SRWLOCK_INIT;
SRWLOCK g_typeCacheLock = SRWLOCK_INIT;
SRWLOCK g_soNotifyLock = SRWLOCK_INIT;
thread_local int t_inSoNotify = 0;
thread_local int t_inTypeCacheWrite = 0;

void DestroyVirtualEconItem(uint8_t* item) {
    if (!item) return;
    if (g_econItemVtSo && g_econItemVtSo[0]) {
        reinterpret_cast<EconItemDtorFn>(const_cast<uint8_t*>(g_econItemVtSo[0]))(item, 1);
    }
}
std::unordered_map<uint32_t, VirtualItemMeta> g_virtualMeta;
std::atomic<LONG> g_lastSyncedPersonaVer{-1};
std::atomic<LONG> g_lastSyncedSocketVer{-1};
std::atomic<LONG> g_lastSkipRulesVer{-1};
std::atomic<LONG> g_lastSkipGlowsVer{-1};
std::atomic<LONG> g_lastSkipPersonaVer{-1};
std::atomic<LONG> g_lastSkipQuickVer{-1};

bool SameSoid(const uint8_t* inv, const void* soid) {
    if (!inv || !soid) return false;
    return ReadAt<uint64_t>(soid, 0) == ReadAt<uint64_t>(inv, off::inventory::kInvOwnerSoid) &&
           ReadAt<uint16_t>(soid, 0x0A) == ReadAt<uint16_t>(inv, off::inventory::kInvOwnerType);
}

// Protobuf reader/decoder helpers live in gc_proto.h / gc_proto.cpp.

// --- Preset state helpers ---

struct DesiredEquip {
    bool equipped = false;
    uint16_t heroClass = 0;
    uint16_t slot = 0xFFFFu;
    uint8_t style = 0;
};

std::unordered_map<uint32_t, DesiredEquip> BuildDesiredPresetMap() {
    std::unordered_map<uint32_t, DesiredEquip> desired;
    std::vector<WearItem> wear, loadout;
    std::map<std::string, int> globalItems;
    std::map<int, int> styles;
    std::vector<PersonaDef> activePersonas;
    {
        SharedLock lock(g_personaLock);
        wear = g_wearItems;
        loadout = g_loadoutItems;
        globalItems = g_globalItems;
        styles = g_itemStyles;
        for (const auto& kv : g_personaDefs) {
            auto p = g_personaPicked.find(kv.second.hero);
            bool on = (p != g_personaPicked.end()) ? p->second.on : (g_personaOn.count(kv.second.hero) > 0);
            if (on) activePersonas.push_back(kv.second);
        }
    }
    for (const auto& kv : styles) {
        if (kv.first > 0) desired[static_cast<uint32_t>(kv.first)].style = static_cast<uint8_t>(kv.second);
    }
    std::set<int> personaHeroes;
    const int personaType = SlotTypeOf("persona_selector");
    for (const auto& d : activePersonas) {
        personaHeroes.insert(d.hero);
        int slot = SlotIndexOf(d.hero, personaType);
        if (slot >= 0 && d.def > 0) {
            auto& e = desired[static_cast<uint32_t>(d.def)];
            e.equipped = true;
            e.heroClass = static_cast<uint16_t>(d.hero);
            e.slot = static_cast<uint16_t>(slot);
        }
    }
    auto applyWearList = [&](const std::vector<WearItem>& list, bool allowPersona) {
        for (const auto& w : list) {
            if (w.def <= 0) continue;
            bool isPSlot = w.slot.size() > 10 && w.slot.compare(w.slot.size() - 10, 10, "_persona_1") == 0;
            if (allowPersona) {
                if (isPSlot ? !personaHeroes.count(w.hero) : personaHeroes.count(w.hero)) continue;
            } else {
                if (personaHeroes.count(w.hero)) continue;
            }
            int slot = SlotIndexOf(w.hero, SlotTypeOf(w.slot));
            if (slot < 0) continue;
            auto& e = desired[static_cast<uint32_t>(w.def)];
            e.equipped = true;
            e.heroClass = static_cast<uint16_t>(w.hero);
            e.slot = static_cast<uint16_t>(slot);
            e.style = static_cast<uint8_t>(w.style);
        }
    };
    applyWearList(loadout, true);
    applyWearList(wear, false);
    for (const auto& g : globalItems) {
        if (g.second <= 0) continue;
        int slot = SlotIndexOf(1000, SlotTypeOf(g.first));
        if (slot < 0) continue;
        auto& e = desired[static_cast<uint32_t>(g.second)];
        e.equipped = true;
        e.heroClass = 1000;
        e.slot = static_cast<uint16_t>(slot);
    }
    return desired;
}


}  // namespace

uint8_t* LocalPlayerInventory() {
    uint8_t* mgr = GetInventoryManager();
    return mgr ? (mgr + off::inventory::kLocalInvOffset) : nullptr;
}

void* Tier0Alloc(size_t size) {
    if (!g_pMemAlloc || !*g_pMemAlloc) return nullptr;
    void* mgr = *g_pMemAlloc;
    using AllocFn = void* (*)(void*, size_t);
    return reinterpret_cast<AllocFn>((*reinterpret_cast<void***>(mgr))[1])(mgr, size);
}

void Tier0Free(void* ptr) {
    if (!ptr || !g_pMemAlloc || !*g_pMemAlloc) return;
    void* mgr = *g_pMemAlloc;
    using FreeFn = void (*)(void*, void*);
    reinterpret_cast<FreeFn>((*reinterpret_cast<void***>(mgr))[3])(mgr, ptr);
}

uint32_t PresetEquippedDefAt(uint32_t heroClass, uint32_t slot) {
    if (heroClass == 0 || slot >= off::loadout::kMaxSlots) return 0;
    const auto desired = BuildDesiredPresetMap();
    for (const auto& kv : desired) {
        if (kv.second.equipped &&
            kv.second.heroClass == static_cast<uint16_t>(heroClass) &&
            kv.second.slot == static_cast<uint16_t>(slot)) {
            return kv.first;
        }
    }
    return 0;
}

bool PresetSlotForDef(uint32_t def, uint16_t& outClass, uint16_t& outSlot) {
    outClass = 0;
    outSlot = 0xFFFFu;
    if (!def) return false;
    const auto desired = BuildDesiredPresetMap();
    auto it = desired.find(def);
    if (it == desired.end() || !it->second.equipped) return false;
    outClass = it->second.heroClass;
    outSlot = it->second.slot;
    return true;
}

bool IsPersonaSlotForDef(int hero, int slot, uint32_t def) {
    if (hero <= 0 || hero == 1000 || slot < 0) return false;
    std::string baseSlot;
    {
        SharedLock lock(g_quickLock);
        auto it = g_quickDefs.find(static_cast<int>(def));
        if (it != g_quickDefs.end()) {
            for (const auto& d : it->second) {
                if (d.hero == hero) {
                    baseSlot = d.slot;
                    break;
                }
            }
        }
    }
    if (baseSlot.empty()) return false;
    if (baseSlot.size() > 10 && baseSlot.compare(baseSlot.size() - 10, 10, "_persona_1") == 0) return true;
    int pSlot = SlotIndexOf(hero, SlotTypeOf(baseSlot + "_persona_1"));
    return pSlot >= 0 && pSlot == slot;
}

uint32_t FindDefInTypeCache(uint8_t* inv, uint64_t itemId) {
    if (IsVirtualItemId(itemId)) return VirtualItemDef(itemId);
    if (!inv || !g_FindTypeCache) return 0;
    void* soCache = ReadAt<void*>(inv, off::inventory::kInvSoCache);
    if (!soCache) return 0;
    CondSharedLock tcLock(g_typeCacheLock, t_inTypeCacheWrite == 0);
    void* tc = g_FindTypeCache(soCache, 1);
    if (!tc) return 0;
    int32_t count = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
    auto** data = ReadAt<uint8_t**>(tc, off::inventory::kTypeCacheData);
    if (count <= 0 || count > 200000 || !data) return 0;
    for (int32_t i = 0; i < count; i++) {
        uint8_t* obj = data[i];
        if (obj && ReadAt<uint64_t>(obj, off::inventory::kEconItemId) == itemId) {
            return ReadAt<uint32_t>(obj, off::inventory::kEconItemDef);
        }
    }
    return 0;
}

void NotifyItemUpdated(uint8_t* inv, uint32_t def, uint8_t* item) {
    if (!inv || !item || !def || !g_SoUpdated) return;
    CondSharedLock notifyLock(g_soNotifyLock, t_inSoNotify == 0);
    bool alive = false;
    {
        SharedLock lock(g_invLock);
        if (g_injected) {
            auto it = g_virtualItems.find(def);
            alive = (it != g_virtualItems.end() && it->second == item);
        }
    }
    if (!alive) return;
    ScopedDepth notifyDepth(t_inSoNotify);
    g_SoUpdated(inv, PtrAt(inv, off::inventory::kInvOwnerSoid), item, 4);
}

namespace {

// --- Virtual Inventory Injection ---

void PbVarint(std::vector<uint8_t>& out, uint64_t v) {
    while (v >= 0x80u) {
        out.push_back(static_cast<uint8_t>((v & 0x7Fu) | 0x80u));
        v >>= 7;
    }
    out.push_back(static_cast<uint8_t>(v));
}

void PbFieldVarint(std::vector<uint8_t>& out, uint32_t field, uint64_t v) {
    PbVarint(out, (static_cast<uint64_t>(field) << 3) | 0u);
    PbVarint(out, v);
}

void PbFieldBytes(std::vector<uint8_t>& out, uint32_t field, const std::vector<uint8_t>& bytes) {
    PbVarint(out, (static_cast<uint64_t>(field) << 3) | 2u);
    PbVarint(out, bytes.size());
    out.insert(out.end(), bytes.begin(), bytes.end());
}

std::vector<uint8_t> EncodeProtoItemSocket(uint32_t attrDef, uint32_t reqType, uint32_t gemDef) {
    std::vector<uint8_t> s;
    s.reserve(16);
    PbFieldVarint(s, 2, attrDef);
    PbFieldVarint(s, 3, reqType);
    PbFieldVarint(s, 5, gemDef);
    return s;
}

std::vector<uint8_t> EncodeSocketEmpty(uint32_t attrDef, uint32_t reqType) {
    std::vector<uint8_t> m;
    PbFieldBytes(m, 1, EncodeProtoItemSocket(attrDef, reqType, 0));
    return m;
}

std::vector<uint8_t> EncodeSocketEffect(uint32_t attrDef, uint32_t effectId) {
    std::vector<uint8_t> m;
    PbFieldBytes(m, 1, EncodeProtoItemSocket(attrDef, 1, 3000));
    PbFieldVarint(m, 2, effectId);
    return m;
}

std::vector<uint8_t> EncodeSocketColor(uint32_t attrDef, PrismRgb rgb) {
    std::vector<uint8_t> m;
    PbFieldBytes(m, 1, EncodeProtoItemSocket(attrDef, 2, 3001));
    PbFieldVarint(m, 2, rgb.r);
    PbFieldVarint(m, 3, rgb.g);
    PbFieldVarint(m, 4, rgb.b);
    return m;
}

std::vector<uint8_t> EncodeSocketAssetModifier(uint32_t attrDef, uint32_t assetMod) {
    std::vector<uint8_t> m;
    PbFieldBytes(m, 1, EncodeProtoItemSocket(attrDef, 0, 3005));
    PbFieldVarint(m, 2, assetMod);
    return m;
}

void AppendSocketAttr(std::vector<uint8_t>& proto, uint32_t attrDef, const std::vector<uint8_t>& valueBytes) {
    std::vector<uint8_t> attr;
    attr.reserve(valueBytes.size() + 8);
    PbFieldVarint(attr, 1, attrDef);
    PbFieldBytes(attr, 3, valueBytes);
    PbFieldBytes(proto, 12, attr);
}

std::vector<uint8_t> EncodeVirtualEconItemProto(uint64_t id, uint32_t accountId, uint32_t backpackPos, uint32_t def,
                                                uint8_t style,
                                                const std::vector<std::pair<uint16_t, uint16_t>>& equippedStates,
                                                const ItemSocketSpec& spec) {
    std::vector<uint8_t> out;
    out.reserve(128);
    PbFieldVarint(out, 1, id);
    PbFieldVarint(out, 2, accountId);
    PbFieldVarint(out, 3, backpackPos);
    PbFieldVarint(out, 4, def);
    PbFieldVarint(out, 5, 1);  // quantity
    PbFieldVarint(out, 6, 1);  // level
    PbFieldVarint(out, 7, 4);  // quality (Unique)
    PbFieldVarint(out, 8, 0);  // flags
    PbFieldVarint(out, 9, 0);  // origin

    uint32_t attrDef = 1;
    if (spec.hasPrismatic && attrDef <= 8) {
        auto bytes = spec.hasPrismColor ? EncodeSocketColor(attrDef, spec.prismColor) : EncodeSocketEmpty(attrDef, 2);
        AppendSocketAttr(out, attrDef, bytes);
        attrDef++;
    }
    if (spec.hasEthereal && attrDef <= 8) {
        auto bytes = spec.etherealEffect ? EncodeSocketEffect(attrDef, spec.etherealEffect) : EncodeSocketEmpty(attrDef, 1);
        AppendSocketAttr(out, attrDef, bytes);
        attrDef++;
    }
    for (uint32_t kid : spec.kinetics) {
        if (attrDef > 8) break;
        AppendSocketAttr(out, attrDef, EncodeSocketAssetModifier(attrDef, kid));
        attrDef++;
    }
    if (spec.hasEmptyCommon && attrDef <= 8) {
        AppendSocketAttr(out, attrDef, EncodeSocketEmpty(attrDef, 0));
        attrDef++;
    }

    PbFieldVarint(out, 15, style);
    PbFieldVarint(out, 16, id);
    for (const auto& eq : equippedStates) {
        std::vector<uint8_t> buf;
        PbFieldVarint(buf, 1, eq.first);
        PbFieldVarint(buf, 2, eq.second);
        PbFieldBytes(out, 18, buf);
    }
    return out;
}

void WriteVirtualEconItemBase(uint8_t* item, uint64_t id, uint32_t accountId, uint32_t backpackPos, uint32_t def,
                              uint8_t style, bool equipped, uint16_t eqClass, uint16_t eqSlot) {
    WriteAt<const void*>(item, off::inventory::kEconItemVtSo, g_econItemVtSo);
    WriteAt<const void*>(item, off::inventory::kEconItemVtEcon, g_econItemVtEcon);
    memset(item + 0x10, 0, off::inventory::kEconItemSize - 0x10);
    WriteAt<uint64_t>(item, off::inventory::kEconItemId, id);
    WriteAt<uint64_t>(item, off::inventory::kEconItemOrigId, id);
    WriteAt<uint32_t>(item, off::inventory::kEconItemAccount, accountId);
    WriteAt<uint32_t>(item, off::inventory::kEconItemPos, backpackPos);
    WriteAt<uint32_t>(item, off::inventory::kEconItemDef, def);
    WriteAt<uint8_t>(item, off::inventory::kEconItemLevel, 1);
    WriteAt<uint8_t>(item, off::inventory::kEconItemQuality, 4);
    WriteAt<uint8_t>(item, off::inventory::kEconItemStyle, style);
    if (equipped) {
        WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags, 0x01u);
        WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, eqClass);
        WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, eqSlot);
    } else {
        WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
    }
    WriteAt<uint16_t>(item, off::inventory::kEconItemQuantity, 1);
    WriteAt<uint16_t>(item, off::inventory::kEconItemInlineAttr, 0xFFFFu);
    WriteAt<void*>(item, off::inventory::kEconItemCustom, nullptr);
}

bool ApplyVirtualEconItemSockets(uint8_t* item, uint64_t id, uint32_t accountId, uint32_t backpackPos, uint32_t def,
                                 uint8_t style,
                                 const std::vector<std::pair<uint16_t, uint16_t>>& equippedStates,
                                 const ItemSocketSpec& spec, bool destroyOld) {
    if (destroyOld && g_econItemVtSo && g_econItemVtSo[0]) {
        reinterpret_cast<EconItemDtorFn>(const_cast<uint8_t*>(g_econItemVtSo[0]))(item, 0);
    }
    const bool firstEq = !equippedStates.empty();
    const uint16_t firstClass = firstEq ? equippedStates[0].first : 0;
    const uint16_t firstSlot = firstEq ? equippedStates[0].second : 0xFFFFu;
    if (spec.Empty() || !g_econItemVtSo || !g_econItemVtSo[2]) {
        WriteVirtualEconItemBase(item, id, accountId, backpackPos, def, style, firstEq, firstClass, firstSlot);
        return true;
    }
    WriteAt<const void*>(item, off::inventory::kEconItemVtSo, g_econItemVtSo);
    WriteAt<const void*>(item, off::inventory::kEconItemVtEcon, g_econItemVtEcon);
    memset(item + 0x10, 0, off::inventory::kEconItemSize - 0x10);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
    WriteAt<uint16_t>(item, off::inventory::kEconItemInlineAttr, 0xFFFFu);

    auto proto = EncodeVirtualEconItemProto(id, accountId, backpackPos, def, style, equippedStates, spec);
    FakeUtlBuffer buf;
    buf.flags = 1;
    buf.data = proto.data();
    buf.size = static_cast<int32_t>(proto.size());
    bool ok = reinterpret_cast<ParseMempoolFn>(const_cast<uint8_t*>(g_econItemVtSo[2]))(item, nullptr, &buf);
    if (!ok) {
        WriteVirtualEconItemBase(item, id, accountId, backpackPos, def, style, firstEq, firstClass, firstSlot);
    } else {
        WriteAt<uint8_t>(item, off::inventory::kEconItemStyle, style);
    }
    return ok;
}

SocketConfigSnapshot SnapshotSocketConfig() {
    SocketConfigSnapshot snap;
    SharedLock lock(g_glowsLock);
    snap.prismDefs = g_prismDefs;
    snap.prismPickByDef = g_prismPickByDef;
    snap.ethPickByDef = g_ethPickByDef;
    snap.kinHeroCounts = g_kinHeroCounts;
    snap.kinPickByDef = g_kinPickByDef;
    return snap;
}

ItemSocketSpec ComputeItemSocketSpec(uint32_t def, int32_t heroId, bool baseSocketable,
                                     const SocketConfigSnapshot& snap) {
    ItemSocketSpec spec;
    const bool isPrism = snap.prismDefs.count(def) > 0;
    const bool socketable = baseSocketable || isPrism;
    if (!socketable) return spec;

    if (isPrism) {
        spec.hasPrismatic = true;
        auto pit = snap.prismPickByDef.find(def);
        if (pit != snap.prismPickByDef.end()) {
            spec.hasPrismColor = true;
            spec.prismColor = pit->second;
        }
    }
    spec.hasEthereal = true;
    if (auto eit = snap.ethPickByDef.find(def); eit != snap.ethPickByDef.end()) {
        spec.etherealEffect = eit->second;
    }
    if (heroId > 0) {
        auto hit = snap.kinHeroCounts.find(heroId);
        int avail = (hit != snap.kinHeroCounts.end()) ? hit->second : 0;
        if (auto kit = snap.kinPickByDef.find(def); kit != snap.kinPickByDef.end()) {
            spec.kinetics = kit->second;
        }
        if (avail > 0 && static_cast<int>(spec.kinetics.size()) < avail) {
            spec.hasEmptyCommon = true;
        }
    }
    return spec;
}

uint8_t* CreateVirtualEconItem(uint32_t def, uint32_t accountId, uint32_t backpackPos, const DesiredEquip* eq,
                               const ItemSocketSpec& spec) {
    auto* item = static_cast<uint8_t*>(Tier0Alloc(off::inventory::kEconItemSize));
    if (!item) return nullptr;
    const uint64_t id = kVirtualItemIdTag | static_cast<uint64_t>(def);
    const uint8_t style = eq ? eq->style : 0;
    std::vector<std::pair<uint16_t, uint16_t>> equippedStates;
    if (eq && eq->equipped) {
        equippedStates.emplace_back(eq->heroClass, eq->slot);
    }
    ApplyVirtualEconItemSockets(item, id, accountId, backpackPos, def, style, equippedStates, spec, false);
    return item;
}

void InjectVirtualInventory(uint8_t* inv, void* soCache, bool alreadySubscribed) {
    if (!g_nativeInvReady || !inv || !soCache || !g_GetItemSchema || !g_FindTypeCache) return;
    UniqueLock injectLock(g_injectLock);
    if (alreadySubscribed && g_injected.load(std::memory_order_acquire) != 0) return;
    const ULONGLONG t0 = GetTickCount64();
    void* schema = g_GetItemSchema();
    if (!schema) return;

    const int32_t maxIdx = ReadAt<int32_t>(schema, off::inventory::kSchemaItemsMax);
    const uint32_t flags = ReadAt<uint32_t>(schema, off::inventory::kSchemaItemsFlags);
    const uint8_t* entries = (flags & 0x7FFFFFFFu) ? ReadAt<const uint8_t*>(schema, off::inventory::kSchemaItemsData) : nullptr;
    if (maxIdx <= 0 || maxIdx > 200000 || !entries) return;

    const uint64_t ownerSteamId = ReadAt<uint64_t>(inv, off::inventory::kInvOwnerSoid);
    const uint32_t accountId = static_cast<uint32_t>(ownerSteamId & 0xFFFFFFFFu);

    std::unordered_map<uint32_t, const uint8_t*> schemaDefs;
    schemaDefs.reserve(static_cast<size_t>(maxIdx));
    for (int32_t i = 0; i < maxIdx; i++) {
        const uint8_t* e = entries + static_cast<size_t>(i) * off::inventory::kSchemaItemStride;
        if (ReadAt<int32_t>(e, 0x10) < -1) continue;
        schemaDefs[ReadAt<uint32_t>(e, 0x00)] = ReadAt<const uint8_t*>(e, 0x08);
    }
    if (!VerifySchemaOffsets(schemaDefs)) return;

    std::unordered_set<uint32_t> quickNonDefault;
    {
        SharedLock lock(g_quickLock);
        for (const auto& kv : g_quickDefs) {
            for (const auto& d : kv.second) {
                if (!d.restoreAccount && d.def > 0) {
                    quickNonDefault.insert(static_cast<uint32_t>(d.def));
                    break;
                }
            }
        }
    }

    std::unordered_set<uint32_t> realOwnedDefs;
    std::unordered_map<uint32_t, uint8_t*> existingVirtual;
    std::vector<uint8_t*> discardedVirtual;
    uint32_t nextPos = kVirtualBackpackBase;

    void* tc = nullptr;
    {
        UniqueLock tcLock(g_typeCacheLock);
        ScopedDepth tcDepth(t_inTypeCacheWrite);
        tc = g_FindTypeCache(soCache, 1);
        if (tc) {
            int32_t count = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
            auto** data = ReadAt<uint8_t**>(tc, off::inventory::kTypeCacheData);
            int32_t writeIdx = 0;
            for (int32_t i = 0; i < count && data; i++) {
                uint8_t* obj = data[i];
                if (!obj) {
                    data[writeIdx++] = obj;
                    continue;
                }
                uint64_t id = ReadAt<uint64_t>(obj, off::inventory::kEconItemId);
                uint32_t def = ReadAt<uint32_t>(obj, off::inventory::kEconItemDef);
                uint32_t pos = ReadAt<uint32_t>(obj, off::inventory::kEconItemPos) & 0x3FFFFFFFu;
                if (pos >= nextPos && pos < 0x3F000000u) nextPos = pos + 1;
                if (IsVirtualItemId(id)) {
                    auto sit = schemaDefs.find(def);
                    const bool allowed = !alreadySubscribed
                        ? (sit != schemaDefs.end() && ShouldInjectDef(def, sit->second, quickNonDefault))
                        : true;
                    if (!allowed) {
                        discardedVirtual.push_back(obj);
                        continue;
                    }
                    existingVirtual[def] = obj;
                } else {
                    realOwnedDefs.insert(def);
                }
                data[writeIdx++] = obj;
            }
            if (data && writeIdx != count) {
                WriteAt<int32_t>(tc, off::inventory::kTypeCacheCount, writeIdx);
            }
        }
    }
    for (uint8_t* obj : discardedVirtual) {
        DestroyVirtualEconItem(obj);
    }

    const LONG socketVer = g_socketConfigVersion;
    const auto socketSnap = SnapshotSocketConfig();
    auto desired = BuildDesiredPresetMap();
    std::vector<uint32_t> toAdd;
    toAdd.reserve(16384);
    for (const auto& kv : schemaDefs) {
        const uint32_t def = kv.first;
        const uint8_t* itemDef = kv.second;
        if (realOwnedDefs.count(def) || existingVirtual.count(def)) continue;
        if (!ShouldInjectDef(def, itemDef, quickNonDefault)) continue;
        toAdd.push_back(def);
    }

    using CacheAddCleanFn = bool (*)(void* cache, void* obj);
    using TcAddCleanFn    = bool (*)(void* tc, void* obj);
    using TcEnsureCapFn   = void (*)(void* tc, int32_t cap);

    std::unordered_map<uint32_t, VirtualItemMeta> newMeta;
    newMeta.reserve(existingVirtual.size() + toAdd.size());
    for (const auto& kv : existingVirtual) {
        auto sit = schemaDefs.find(kv.first);
        VirtualItemMeta m;
        if (sit != schemaDefs.end() && PlausiblePtr(sit->second)) {
            m.heroId = ReadAt<int32_t>(sit->second, off::inventory::kDefHeroId);
            m.baseSocketable = IsBaseSocketableDef(sit->second);
        }
        newMeta.emplace(kv.first, std::move(m));
    }

    std::vector<uint8_t*> created;
    created.reserve(toAdd.size());
    size_t socketedCount = 0;
    for (uint32_t def : toAdd) {
        auto dit = desired.find(def);
        auto sit = schemaDefs.find(def);
        VirtualItemMeta meta;
        if (sit != schemaDefs.end() && PlausiblePtr(sit->second)) {
            meta.heroId = ReadAt<int32_t>(sit->second, off::inventory::kDefHeroId);
            meta.baseSocketable = IsBaseSocketableDef(sit->second);
        }
        meta.sockets = ComputeItemSocketSpec(def, meta.heroId, meta.baseSocketable, socketSnap);
        uint8_t* item = CreateVirtualEconItem(def, accountId, nextPos++,
                                              dit != desired.end() ? &dit->second : nullptr, meta.sockets);
        if (item) {
            if (!meta.sockets.Empty()) socketedCount++;
            created.push_back(item);
            newMeta[def] = std::move(meta);
        }
    }

    std::vector<uint8_t*> added;
    std::vector<uint8_t*> failed;
    added.reserve(created.size());
    if (!created.empty()) {
        UniqueLock tcLock(g_typeCacheLock);
        ScopedDepth tcDepth(t_inTypeCacheWrite);
        tc = g_FindTypeCache(soCache, 1);
        size_t startIdx = 0;
        if (!tc) {
            auto addClean = reinterpret_cast<CacheAddCleanFn>((*reinterpret_cast<void***>(soCache))[3]);
            if (addClean(soCache, created[0])) {
                added.push_back(created[0]);
            } else {
                failed.push_back(created[0]);
            }
            startIdx = 1;
            tc = g_FindTypeCache(soCache, 1);
        }
        if (tc) {
            const int32_t curCount = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
            auto ensureCap = reinterpret_cast<TcEnsureCapFn>((*reinterpret_cast<void***>(tc))[5]);
            auto tcAddClean = reinterpret_cast<TcAddCleanFn>((*reinterpret_cast<void***>(tc))[2]);
            ensureCap(tc, curCount + static_cast<int32_t>(created.size() - startIdx));
            for (size_t i = startIdx; i < created.size(); i++) {
                if (tcAddClean(tc, created[i])) {
                    added.push_back(created[i]);
                } else {
                    failed.push_back(created[i]);
                }
            }
        } else {
            for (size_t i = startIdx; i < created.size(); i++) {
                failed.push_back(created[i]);
            }
        }
    }
    for (uint8_t* item : failed) {
        newMeta.erase(ReadAt<uint32_t>(item, off::inventory::kEconItemDef));
        DestroyVirtualEconItem(item);
    }

    size_t totalVirtual = 0;
    {
        UniqueLock lock(g_invLock);
        g_virtualItems = std::move(existingVirtual);
        g_virtualMeta = std::move(newMeta);
        for (uint8_t* item : added) {
            g_virtualItems[ReadAt<uint32_t>(item, off::inventory::kEconItemDef)] = item;
        }
        totalVirtual = g_virtualItems.size();
    }

    if (alreadySubscribed && !added.empty() && g_InsertById && g_OnItemAdded) {
        void* mapById = PtrAt(inv, off::inventory::kInvMapById);
        for (uint8_t* item : added) {
            uint64_t id = ReadAt<uint64_t>(item, off::inventory::kEconItemId);
            void* ptr = item;
            g_InsertById(mapById, &id, &ptr, nullptr);
            g_OnItemAdded(inv, item, false, false, false);
        }
        if (g_PostInvUpdate) g_PostInvUpdate(inv);
    }

    if (added.empty() && totalVirtual == 0) {
        Log("[*] Native inventory: schema not ready yet (maxIdx=%d, real=%zu), will retry",
            maxIdx, realOwnedDefs.size());
        return;
    }

    g_lastSyncedPersonaVer.store(g_personaVersion.load(std::memory_order_acquire), std::memory_order_release);
    g_lastSyncedSocketVer.store(socketVer, std::memory_order_release);
    g_injected.store(1, std::memory_order_release);
    InvalidateEquippedSetCache();
    Log("[+] Native inventory: injected %zu virtual items (%zu socketed, %zu real preserved, %s, %llu ms)",
        added.size(), socketedCount, realOwnedDefs.size(), alreadySubscribed ? "mid-session" : "on-subscribe",
        static_cast<unsigned long long>(GetTickCount64() - t0));
}

void VirtualInventorySyncGems(uint8_t* inv) {
    if (!g_injected || !inv || !g_SoUpdated) return;
    const auto snap = SnapshotSocketConfig();
    std::vector<std::pair<uint32_t, uint8_t*>> changed;
    {
        UniqueLock lock(g_invLock);
        for (const auto& kv : g_virtualItems) {
            const uint32_t def = kv.first;
            uint8_t* item = kv.second;
            auto mit = g_virtualMeta.find(def);
            if (mit == g_virtualMeta.end()) continue;
            auto nextSpec = ComputeItemSocketSpec(def, mit->second.heroId, mit->second.baseSocketable, snap);
            if (nextSpec == mit->second.sockets) continue;

            const uint64_t id = ReadAt<uint64_t>(item, off::inventory::kEconItemId);
            const uint32_t accountId = ReadAt<uint32_t>(item, off::inventory::kEconItemAccount);
            const uint32_t backpackPos = ReadAt<uint32_t>(item, off::inventory::kEconItemPos);
            const uint8_t style = ReadAt<uint8_t>(item, off::inventory::kEconItemStyle);
            const auto equippedStates = ReadEconItemAllEquipped(item);

            ApplyVirtualEconItemSockets(item, id, accountId, backpackPos, def, style, equippedStates,
                                        nextSpec, true);
            mit->second.sockets = std::move(nextSpec);
            changed.emplace_back(def, item);
        }
    }
    for (const auto& kv : changed) NotifyItemUpdated(inv, kv.first, kv.second);
    if (!changed.empty()) {
        InvalidateEquippedSetCache();
        Log("[+] Native sockets synced: %zu item(s) updated", changed.size());
    }
}

void VirtualInventorySyncPreset(uint8_t* inv) {
    if (!g_injected || !inv || !g_SoUpdated) return;
    auto desired = BuildDesiredPresetMap();
    std::vector<std::pair<uint32_t, uint8_t*>> changed;
    {
        UniqueLock lock(g_invLock);
        for (const auto& kv : g_virtualItems) {
            uint32_t def = kv.first;
            uint8_t* item = kv.second;
            auto dit = desired.find(def);
            const bool wantEq = (dit != desired.end() && dit->second.equipped);
            const uint16_t wantClass = wantEq ? dit->second.heroClass : 0;
            const uint16_t wantSlot = wantEq ? dit->second.slot : 0xFFFFu;
            const uint8_t wantStyle = (dit != desired.end()) ? dit->second.style : 0;

            const auto curSlots = ReadEconItemAllEquipped(item);
            const uint8_t curStyle = ReadAt<uint8_t>(item, off::inventory::kEconItemStyle);
            const bool eqMatches = wantEq
                ? IsEconItemEquippedAt(item, wantClass, wantSlot)
                : curSlots.empty();

            if (eqMatches && curStyle == wantStyle) {
                continue;
            }
            if (!eqMatches) {
                if (!SetEconItemEquipped(item, wantEq, wantClass, wantSlot, Tier0Alloc, Tier0Free)) {
                    continue;
                }
            }
            WriteAt<uint8_t>(item, off::inventory::kEconItemStyle, wantStyle);
            changed.emplace_back(def, item);
        }
    }
    for (const auto& kv : changed) NotifyItemUpdated(inv, kv.first, kv.second);
    if (!changed.empty()) InvalidateEquippedSetCache();
}

// --- Inventory & Style Hooks ---

// Strip virtual items from TypeCache 1 while serializing cache_<id>_1.soc so
// disk cache never persists virtual items into unpatched Dota 2 sessions.
uint64_t HookedSerializeSoCache(void* self, void* outMsg, void* soCache) {
    if (!soCache || !g_FindTypeCache) return g_OrigSerializeSoCache(self, outMsg, soCache);

    UniqueLock tcLock(g_typeCacheLock);
    ScopedDepth tcDepth(t_inTypeCacheWrite);
    void* tc = g_FindTypeCache(soCache, 1);
    if (!tc) return g_OrigSerializeSoCache(self, outMsg, soCache);

    const int32_t origCount = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
    auto** data = ReadAt<uint8_t**>(tc, off::inventory::kTypeCacheData);
    if (origCount <= 0 || !data) return g_OrigSerializeSoCache(self, outMsg, soCache);

    std::vector<uint8_t*> savedVirtual;
    int32_t realCount = 0;
    for (int32_t i = 0; i < origCount; i++) {
        uint8_t* obj = data[i];
        if (obj && IsVirtualItemId(ReadAt<uint64_t>(obj, off::inventory::kEconItemId))) {
            savedVirtual.push_back(obj);
        } else {
            data[realCount++] = obj;
        }
    }
    if (savedVirtual.empty()) return g_OrigSerializeSoCache(self, outMsg, soCache);

    WriteAt<int32_t>(tc, off::inventory::kTypeCacheCount, realCount);
    uint64_t ret = g_OrigSerializeSoCache(self, outMsg, soCache);
    for (size_t i = 0; i < savedVirtual.size(); i++) {
        data[realCount + static_cast<int32_t>(i)] = savedVirtual[i];
    }
    WriteAt<int32_t>(tc, off::inventory::kTypeCacheCount, origCount);
    Log("[+] Native inventory: stripped %zu virtual items before saving .soc cache (%d real kept)",
        savedVirtual.size(), realCount);
    return ret;
}

void HookedSoCacheSubscribed(void* inv, const void* soid, void* soCache) {
    uint8_t* local = LocalPlayerInventory();
    if (local && inv == local && soCache && SameSoid(local, soid)) {
        InjectVirtualInventory(local, soCache, false);
    }
    g_OrigSoCacheSub(inv, soid, soCache);
}

void HookedSoCacheUnsubscribed(void* inv, const void* soid) {
    uint8_t* local = LocalPlayerInventory();
    if (local && inv == local && SameSoid(local, soid)) {
        CondUniqueLock notifyLock(g_soNotifyLock, t_inSoNotify == 0);
        {
            UniqueLock lock(g_invLock);
            g_virtualItems.clear();
            g_virtualMeta.clear();
            g_injected.store(0, std::memory_order_release);
        }
        g_OrigSoCacheUnsub(inv, soid);
        return;
    }
    g_OrigSoCacheUnsub(inv, soid);
}

int32_t HookedGetMaxItemCount(void* inv) {
    int32_t base = g_OrigGetMaxItemCount(inv);
    if (inv == LocalPlayerInventory() && g_injected) {
        SharedLock lock(g_invLock);
        base += static_cast<int32_t>(g_virtualItems.size());
    }
    return base;
}

bool HookedEconStyleUnlocked(void* econIface, uint8_t style) {
    if (PlausiblePtr(econIface) && IsVirtualItemId(ReadAt<uint64_t>(econIface, 0x08))) return true;
    return g_OrigEconStyleUnlocked(econIface, style);
}

bool HookedViewStyleUnlocked(void* view, uint8_t style) {
    if (PlausiblePtr(view)) {
        uint64_t id = ReadAt<uint64_t>(view, 0x18);
        if (IsVirtualItemId(id)) return true;
    }
    return g_OrigViewStyleUnlocked(view, style);
}

// Suppress empty-socket badge (state 1) on virtual items so only filled gems (2/3) show an icon.
uint8_t HookedGetItemGemState(void* mgr, const void* econIface) {
    uint8_t state = g_OrigGetItemGemState(mgr, econIface);
    if (state == 1 && PlausiblePtr(econIface)) {
        const auto* vt = ReadAt<const void* const*>(econIface, 0);
        if (PlausiblePtr(vt) && PlausiblePtr(vt[14])) {
            using GetItemIdFn = uint64_t* (*)(const void*, uint64_t*);
            uint64_t itemId = 0;
            reinterpret_cast<GetItemIdFn>(const_cast<void*>(vt[14]))(econIface, &itemId);
            if (IsVirtualItemId(itemId)) return 0;
        }
    }
    return state;
}

}  // namespace

void ResolveNativeInventory(const uint8_t* base, const Section& text, const Section& rdata, const Section& data) {
    auto inText = [&](const uint8_t* p) { return p && p >= text.start && p < text.start + text.size; };

    HMODULE tier0 = GetModuleHandleA("tier0.dll");
    g_pMemAlloc = tier0 ? reinterpret_cast<void**>(GetProcAddress(tier0, "g_pMemAlloc")) : nullptr;

    g_econItemVtSo = FindVtableByRttiOffset(base, text, rdata, data, ".?AVCEconItem@@", 0);
    g_econItemVtEcon = FindVtableByRttiOffset(base, text, rdata, data, ".?AVCEconItem@@", 8);

    auto updateInvOff = [](const char* name, size_t& target, size_t found) {
        if (found != target) {
            Log("[*] Auto-resolved %s: 0x%zX -> 0x%zX", name, target, found);
            target = found;
        }
    };

    // Resolve kEconItemSize, kEconItemInlineAttr, and GetItemSchema from CEconItem::dtor (vt0[0]).
    if (g_econItemVtSo && inText(g_econItemVtSo[0])) {
        const uint8_t* dtor = g_econItemVtSo[0];
        uint8_t* innerDtor = nullptr;
        for (size_t i = 0; i + 5 <= 0x28 && inText(dtor + i + 5); i++) {
            if (!innerDtor && dtor[i] == 0xE8) {
                uint8_t* tgt = const_cast<uint8_t*>(dtor + i + 5 + ReadAt<int32_t>(dtor, i + 1));
                if (inText(tgt)) innerDtor = tgt;
            }
            // test bl, 1; je +rel8; mov edx, sizeof(CEconItem)
            if (i + 10 <= 0x2C && dtor[i] == 0xF6 && dtor[i + 1] == 0xC3 && dtor[i + 2] == 0x01 &&
                dtor[i + 3] == 0x74 && dtor[i + 5] == 0xBA) {
                uint32_t sz = ReadAt<uint32_t>(dtor, i + 6);
                if (sz >= 0x40 && sz <= 0x200) updateInvOff("kEconItemSize", off::inventory::kEconItemSize, sz);
            }
        }
        if (innerDtor && inText(innerDtor + 0x80)) {
            static const uint8_t kAttrPrefix[] = {0xBE, 0xFF, 0xFF, 0x00, 0x00, 0x66, 0x39, 0x73};
            for (size_t i = 0; i + sizeof(kAttrPrefix) + 1 + 0x30 <= 0x80; i++) {
                if (memcmp(innerDtor + i, kAttrPrefix, sizeof(kAttrPrefix)) != 0) continue;
                uint8_t attrOff = innerDtor[i + sizeof(kAttrPrefix)];
                if (attrOff >= 0x20 && attrOff < off::inventory::kEconItemSize) {
                    updateInvOff("kEconItemInlineAttr", off::inventory::kEconItemInlineAttr, attrOff);
                }
                for (size_t j = i + sizeof(kAttrPrefix) + 1; j < i + sizeof(kAttrPrefix) + 0x29; j++) {
                    if (innerDtor[j] == 0xE8) {
                        uint8_t* tgt = innerDtor + j + 5 + ReadAt<int32_t>(innerDtor, j + 1);
                        if (inText(tgt)) g_GetItemSchema = reinterpret_cast<GetItemSchemaFn>(tgt);
                        break;
                    }
                }
                break;
            }
        }
    }

    // Resolve kEconItemBitFlags/EqClass/EqSlot/Custom/Style from DeserializeFromProtoBufItem (via vt0[2]).
    if (g_econItemVtSo && inText(g_econItemVtSo[2]) && inText(g_econItemVtSo[2] + 0x80)) {
        const uint8_t* parseFn = g_econItemVtSo[2];
        uint8_t* deserFn = nullptr;
        int calls = 0;
        for (size_t i = 0; i + 5 <= 0x78; i++) {
            if (parseFn[i] == 0xE8) {
                uint8_t* tgt = const_cast<uint8_t*>(parseFn + i + 5 + ReadAt<int32_t>(parseFn, i + 1));
                if (inText(tgt)) {
                    calls++;
                    if (calls == 3) { deserFn = tgt; break; }
                }
            }
        }
        if (deserFn && inText(deserFn + 0x120)) {
            for (size_t i = 0; i + 8 <= 0x120; i++) {
                // and byte ptr [rdi + bitFlags], 0xFC; mov [rdi + custom], r12
                if (deserFn[i] == 0x80 && deserFn[i + 1] == 0x67 && deserFn[i + 3] == 0xFC) {
                    uint8_t bf = deserFn[i + 2];
                    if (bf >= 0x20 && static_cast<size_t>(bf) + 4 < off::inventory::kEconItemSize) {
                        updateInvOff("kEconItemBitFlags", off::inventory::kEconItemBitFlags, bf);
                        updateInvOff("kEconItemEqClass", off::inventory::kEconItemEqClass, bf + 1);
                        updateInvOff("kEconItemEqSlot", off::inventory::kEconItemEqSlot, bf + 3);
                    }
                    if (deserFn[i + 4] == 0x4C && deserFn[i + 5] == 0x89 && deserFn[i + 6] == 0x67) {
                        uint8_t cust = deserFn[i + 7];
                        if (cust >= 0x30 && cust < off::inventory::kEconItemSize) {
                            updateInvOff("kEconItemCustom", off::inventory::kEconItemCustom, cust);
                        }
                    }
                }
                // mov al, 0xFF; mov [rdi + style], al
                if (deserFn[i] == 0xB0 && deserFn[i + 1] == 0xFF && deserFn[i + 2] == 0x88 && deserFn[i + 3] == 0x47) {
                    uint8_t st = deserFn[i + 4];
                    if (st >= 0x20 && st < off::inventory::kEconItemSize) {
                        updateInvOff("kEconItemStyle", off::inventory::kEconItemStyle, st);
                    }
                }
            }
            // Resolve kCustomEqVec from equipped_state loop: mov rax,[rdi+custom]; ...; lea r9,[rax+vecOff].
            if (inText(deserFn + 0x3A0)) {
                const uint8_t custByte = static_cast<uint8_t>(off::inventory::kEconItemCustom);
                bool foundVec = false;
                for (size_t i = 0x120; i + 24 <= 0x3A0 && !foundVec; i++) {
                    if (deserFn[i] == 0x48 && deserFn[i + 1] == 0x8B && deserFn[i + 2] == 0x47 &&
                        deserFn[i + 3] == custByte) {
                        for (size_t j = i + 4; j + 4 <= i + 24; j++) {
                            if (deserFn[j] == 0x4C && deserFn[j + 1] == 0x8D && deserFn[j + 2] == 0x48) {
                                uint8_t vecOff = deserFn[j + 3];
                                if (vecOff >= 0x10 && vecOff <= 0x40) {
                                    updateInvOff("kCustomEqVec", off::inventory::kCustomEqVec, vecOff);
                                    foundVec = true;
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    const uint8_t* const* invVt = FindVtableByRtti(base, text, rdata, data, ".?AVCDOTAPlayerInventory@@");
    uint8_t* fnSoSub = nullptr;
    uint8_t* fnSoUnsub = nullptr;
    uint8_t* fnMaxItems = nullptr;
    if (invVt) {
        g_SoUpdated = reinterpret_cast<SoUpdatedFn>(const_cast<uint8_t*>(invVt[1]));
        fnSoSub = const_cast<uint8_t*>(invVt[3]);
        fnSoUnsub = const_cast<uint8_t*>(invVt[5]);
        fnMaxItems = const_cast<uint8_t*>(invVt[8]);
        g_OnItemAdded = reinterpret_cast<OnItemAddedFn>(const_cast<uint8_t*>(invVt[15]));
        g_PostInvUpdate = reinterpret_cast<PostInvUpdateFn>(const_cast<uint8_t*>(invVt[20]));
    }

    // Resolve FindTypeCache from GetMaxItemCount (mov edx, 7; call FindTypeCache).
    if (inText(fnMaxItems) && inText(fnMaxItems + 0x40)) {
        static const uint8_t kFindTc[] = {0xBA, 0x07, 0x00, 0x00, 0x00, 0xE8};
        uint8_t* tgt = CallIn(fnMaxItems, 0x40, kFindTc, sizeof(kFindTc));
        if (inText(tgt)) g_FindTypeCache = reinterpret_cast<FindTypeCacheFn>(tgt);
    }

    // Resolve InsertByID from CPlayerInventory::SOCacheSubscribed (mov rax,[rbx+0x10]; mov [rsp+...],rax; call).
    if (inText(fnSoSub) && inText(fnSoSub + 0x30)) {
        uint8_t* baseSub = nullptr;
        for (size_t i = 0; i + 5 <= 0x30; i++) {
            if (fnSoSub[i] == 0xE8) {
                uint8_t* tgt = fnSoSub + i + 5 + ReadAt<int32_t>(fnSoSub, i + 1);
                if (inText(tgt)) { baseSub = tgt; break; }
            }
        }
        if (baseSub && inText(baseSub + 0x160)) {
            for (size_t i = 0; i + 0x30 <= 0x160; i++) {
                if (baseSub[i] != 0x48 || baseSub[i + 1] != 0x8D || baseSub[i + 2] != 0x4F) continue;
                uint8_t mapOff = baseSub[i + 3];
                for (size_t j = i + 4; j + 17 <= i + 0x30; j++) {
                    if (baseSub[j] == 0x48 && baseSub[j + 1] == 0x8B && baseSub[j + 2] == 0x43 && baseSub[j + 3] == 0x10 &&
                        baseSub[j + 4] == 0x48 && baseSub[j + 5] == 0x89 && baseSub[j + 6] == 0x84 && baseSub[j + 7] == 0x24 &&
                        baseSub[j + 12] == 0xE8) {
                        uint8_t* tgt = baseSub + j + 12 + 5 + ReadAt<int32_t>(baseSub, j + 13);
                        if (inText(tgt)) {
                            g_InsertById = reinterpret_cast<InsertByIdFn>(tgt);
                            if (mapOff >= 0x20 && mapOff <= 0x80) {
                                updateInvOff("kInvMapById", off::inventory::kInvMapById, mapOff);
                            }
                        }
                        break;
                    }
                }
                if (g_InsertById) break;
            }
        }
    }
    if (!g_InsertById && invVt && inText(invVt[0]) && inText(invVt[0] + 0xA0)) {
        // Fallback: CPlayerInventory::SOCreated (lea rdx,[rsp+0x30]; call InsertByID).
        static const uint8_t kCreatedCall[] = {0x48, 0x8D, 0x54, 0x24, 0x30, 0xE8};
        uint8_t* tgt = CallIn(const_cast<uint8_t*>(invVt[0]), 0xA0, kCreatedCall, sizeof(kCreatedCall));
        if (inText(tgt)) g_InsertById = reinterpret_cast<InsertByIdFn>(tgt);
    }

    // Resolve CGCClient::BSendMessage (hard requirement before any virtual item injection).
    uint8_t* sendRef = FindRipRef(text, FindString(rdata, "Trying to send message type %u (%s) before GC connection established.", true));
    uint8_t* fnSend = FunctionStart(sendRef, 0x200);
    if (fnSend && (!inText(fnSend) || fnSend >= sendRef)) {
        fnSend = nullptr;
    }

    // Resolve BYieldingSendMsgAndWaitForReply via BYieldingWaitForMsg's timeout string so
    // locally handled virtual equip/style requests do not time out and trigger GC reconnect.
    uint8_t* fnSendAndWait = nullptr;
    if (uint8_t* waitRef = FindRipRef(text, FindString(rdata, "Timed out waiting %d secs for reply msg %u (%s) from GC.", true))) {
        DWORD64 imgBase = 0;
        PRUNTIME_FUNCTION waitRf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(waitRef), &imgBase, nullptr);
        uint8_t* fnWait = (waitRf && imgBase)
            ? (reinterpret_cast<uint8_t*>(imgBase) + waitRf->BeginAddress)
            : FunctionStart(waitRef, 0x200);
        if (inText(fnWait)) {
            uint8_t* bestFn = nullptr;
            uint32_t bestSize = 0xFFFFFFFFu;
            for (size_t i = 0; i + 5 <= text.size; i++) {
                uint8_t* p = text.start + i;
                if (p[0] != 0xE8 || p + 5 + ReadAt<int32_t>(p, 1) != fnWait) continue;
                DWORD64 callerImg = 0;
                PRUNTIME_FUNCTION rf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(p), &callerImg, nullptr);
                if (!rf || !callerImg) continue;
                uint8_t* callerFn = reinterpret_cast<uint8_t*>(callerImg) + rf->BeginAddress;
                const uint32_t fnSize = rf->EndAddress - rf->BeginAddress;
                if (!inText(callerFn) || fnSize < 0x40 || fnSize > 0x180) continue;
                if (fnSize < bestSize) {
                    bestFn = callerFn;
                    bestSize = fnSize;
                }
            }
            fnSendAndWait = bestFn;
        }
    }

    // Resolve SerializeSOCache via unique "cache_%u_%u.soc" -> SaveSOCache -> SerializeSOCache.
    uint8_t* fnSerializeSoCache = nullptr;
    if (uint8_t* socFmt = FindString(rdata, "cache_%u_%u.soc")) {
        static const uint8_t kSaveCall[] = {0x4C, 0x8B, 0xCF, 0xE8};  // mov r9, rdi; call SaveSOCache
        for (size_t i = 0; i + 7 <= text.size && !fnSerializeSoCache; i++) {
            uint8_t* p = text.start + i;
            if ((p[0] == 0x48 || p[0] == 0x4C) && p[1] == 0x8D && (p[2] & 0xC7) == 0x05 &&
                p + 7 + ReadAt<int32_t>(p, 3) == socFmt) {
                uint8_t* fnSave = CallIn(p, 0xC0, kSaveCall, sizeof(kSaveCall));
                if (!inText(fnSave) || !inText(fnSave + 0xD0)) continue;
                for (size_t j = 0; j + 0x30 <= 0xD0; j++) {
                    if (fnSave[j] == 0x4C && fnSave[j + 1] == 0x8B && fnSave[j + 2] == 0xC7) {
                        for (size_t k = j + 3; k + 5 <= j + 0x30; k++) {
                            if (fnSave[k] == 0xE8) {
                                uint8_t* tgt = fnSave + k + 5 + ReadAt<int32_t>(fnSave, k + 1);
                                if (inText(tgt)) fnSerializeSoCache = tgt;
                                break;
                            }
                        }
                        if (fnSerializeSoCache) break;
                    }
                }
            }
        }
    }

    const bool coreResolved = g_pMemAlloc && g_econItemVtSo && g_econItemVtEcon && g_GetItemSchema &&
                              g_FindTypeCache && g_InsertById && g_SoUpdated && g_OnItemAdded &&
                              fnSoSub && fnSoUnsub && fnMaxItems && fnSend && fnSerializeSoCache &&
                              GetInventoryManager();

    // Install GC firewall FIRST; abort native inventory if hooking BSendMessage fails.
    bool sendHooked = coreResolved &&
                      InstallHook(fnSend, reinterpret_cast<void*>(&HookedBSendMessage),
                                  reinterpret_cast<void**>(&g_OrigBSendMessage));
    if (!sendHooked) {
        g_OrigBSendMessage = nullptr;
        Log("[-] Native inventory disabled (core=%d send=%p soc=%p mem=%p schema=%p tc=%p ins=%p)",
            coreResolved ? 1 : 0, (void*)fnSend, (void*)fnSerializeSoCache, (void*)g_pMemAlloc,
            (void*)g_GetItemSchema, (void*)g_FindTypeCache, (void*)g_InsertById);
        return;
    }

    bool sendWaitHooked = fnSendAndWait &&
                          InstallHook(fnSendAndWait, reinterpret_cast<void*>(&HookedSendAndWait),
                                      reinterpret_cast<void**>(&g_OrigSendAndWait));

    bool socHooked = InstallHook(fnSerializeSoCache, reinterpret_cast<void*>(&HookedSerializeSoCache),
                                 reinterpret_cast<void**>(&g_OrigSerializeSoCache));
    bool subHooked = socHooked &&
                     InstallHook(fnSoSub, reinterpret_cast<void*>(&HookedSoCacheSubscribed),
                                 reinterpret_cast<void**>(&g_OrigSoCacheSub));
    bool unsubHooked = socHooked &&
                       InstallHook(fnSoUnsub, reinterpret_cast<void*>(&HookedSoCacheUnsubscribed),
                                   reinterpret_cast<void**>(&g_OrigSoCacheUnsub));
    bool maxHooked = socHooked &&
                     InstallHook(fnMaxItems, reinterpret_cast<void*>(&HookedGetMaxItemCount),
                                 reinterpret_cast<void**>(&g_OrigGetMaxItemCount));

    // Unlock all styles on virtual CEconItem and CEconItemView objects.
    auto looksLikeStyleCheck = [&](const uint8_t* fn) {
        if (!inText(fn) || !inText(fn + 0x20)) return false;
        for (size_t i = 0; i + 3 <= 0x1C; i++) {
            // movzx reg, dl (0F B6 xx where rm==2: 0xC2/0xCA/0xD2/0xDA/0xE2/0xEA/0xF2/0xFA)
            if (fn[i] == 0x0F && fn[i + 1] == 0xB6 && (fn[i + 2] & 0xC7u) == 0xC2u) return true;
        }
        return false;
    };
    bool econStyleOk = false;
    if (g_econItemVtEcon) {
        uint8_t* fn = const_cast<uint8_t*>(g_econItemVtEcon[0xB8 / 8]);
        if (looksLikeStyleCheck(fn)) {
            econStyleOk = InstallHook(fn, reinterpret_cast<void*>(&HookedEconStyleUnlocked),
                                      reinterpret_cast<void**>(&g_OrigEconStyleUnlocked));
        }
    }
    bool viewStyleOk = false;
    if (uint8_t* viewCtor = GetItemViewCtor(); inText(viewCtor) && inText(viewCtor + 0x20)) {
        for (size_t i = 0; i + 7 <= 0x20; i++) {
            if (viewCtor[i] == 0x48 && viewCtor[i + 1] == 0x8D && viewCtor[i + 2] == 0x05) {
                const auto* viewVt = reinterpret_cast<const uint8_t* const*>(
                    viewCtor + i + 7 + ReadAt<int32_t>(viewCtor, i + 3));
                uint8_t* fn = const_cast<uint8_t*>(viewVt[0xB8 / 8]);
                if (looksLikeStyleCheck(fn)) {
                    viewStyleOk = InstallHook(fn, reinterpret_cast<void*>(&HookedViewStyleUnlocked),
                                              reinterpret_cast<void**>(&g_OrigViewStyleUnlocked));
                }
                break;
            }
        }
    }

    bool gemStateOk = false;
    if (uint8_t* emptySockRef = FindRipRef(text, FindString(rdata, "HasEmptySockets"))) {
        for (size_t back = 5; back <= 16 && emptySockRef - back >= text.start; back++) {
            uint8_t* p = emptySockRef - back;
            if (p[0] == 0xE8) {
                uint8_t* fnGemState = p + 5 + ReadAt<int32_t>(p, 1);
                if (inText(fnGemState)) {
                    gemStateOk = InstallHook(fnGemState, reinterpret_cast<void*>(&HookedGetItemGemState),
                                             reinterpret_cast<void**>(&g_OrigGetItemGemState));
                }
                break;
            }
        }
    }

    if (subHooked && unsubHooked && maxHooked) {
        g_nativeInvReady.store(1, std::memory_order_release);
    }
    Log("[%c] Native inventory: firewall=%p sendWait=%d soc=%p sub=%d unsub=%d max=%d styleUnlock=%d/%d gemState=%d schema=%p",
        g_nativeInvReady ? '+' : '-', (void*)fnSend, sendWaitHooked ? 1 : 0, (void*)fnSerializeSoCache,
        subHooked ? 1 : 0, unsubHooked ? 1 : 0, maxHooked ? 1 : 0, econStyleOk ? 1 : 0, viewStyleOk ? 1 : 0,
        gemStateOk ? 1 : 0, (void*)g_GetItemSchema);
}

void InventoryTick(int kind) {
    if (g_GetItemSchema) {
        const LONG rVer = g_rulesVersion.load(std::memory_order_acquire);
        const LONG gVer = g_glowsVersion.load(std::memory_order_acquire);
        const LONG pVer = g_personaVersion.load(std::memory_order_acquire);
        const LONG qVer = g_quickVersion.load(std::memory_order_acquire);
        if (g_lastSkipRulesVer.load(std::memory_order_acquire) != rVer ||
            g_lastSkipGlowsVer.load(std::memory_order_acquire) != gVer ||
            g_lastSkipPersonaVer.load(std::memory_order_acquire) != pVer ||
            g_lastSkipQuickVer.load(std::memory_order_acquire) != qVer) {
            g_lastSkipRulesVer.store(rVer, std::memory_order_release);
            g_lastSkipGlowsVer.store(gVer, std::memory_order_release);
            g_lastSkipPersonaVer.store(pVer, std::memory_order_release);
            g_lastSkipQuickVer.store(qVer, std::memory_order_release);
            SyncSkipModelCombine();
        }
    }
    if (!g_nativeInvReady) return;
    uint8_t* inv = LocalPlayerInventory();
    if (!inv) return;

    if (!g_injected) {
        if (ReadAt<uint8_t>(inv, off::inventory::kInvGotCache) != 0) {
            void* soCache = ReadAt<void*>(inv, off::inventory::kInvSoCache);
            if (soCache) {
                InjectVirtualInventory(inv, soCache, true);
                void* panel = g_loopPanels[kind].load(std::memory_order_acquire);
                if (g_injected && g_uiEngine && panel && g_OrigRunScript) {
                    ScopedBoolGuard scriptGuard(t_inOurScript);
                    g_OrigRunScript(g_uiEngine, panel,
                                    "$.DispatchEvent('DOTALoadoutChanged');", "dota_skins_inv_ready.js", 0);
                }
            }
        }
        return;
    }

    if (g_lastSyncedPersonaVer.load(std::memory_order_acquire) != g_personaVersion.load(std::memory_order_acquire)) {
        g_lastSyncedPersonaVer.store(g_personaVersion.load(std::memory_order_acquire), std::memory_order_release);
        VirtualInventorySyncPreset(inv);
    }
    if (g_lastSyncedSocketVer.load(std::memory_order_acquire) != g_socketConfigVersion.load(std::memory_order_acquire)) {
        g_lastSyncedSocketVer.store(g_socketConfigVersion.load(std::memory_order_acquire), std::memory_order_release);
        VirtualInventorySyncGems(inv);
    }
}

bool NativeInventoryActive() {
    return g_nativeInvReady != 0 && g_injected != 0;
}

int GetRealEquippedItemDef(int hero, int slot) {
    if (hero <= 0 || slot < 0) return 0;
    int viewDef = 0;
    uint64_t viewId = 0;
    if (GetEquippedItemInfo(hero, slot, viewDef, viewId) && viewId != 0 && !IsVirtualItemId(viewId)) {
        return viewDef;
    }
    if (!NativeInventoryActive() || !g_FindTypeCache) return 0;
    uint8_t* inv = LocalPlayerInventory();
    if (!inv) return 0;
    void* soCache = ReadAt<void*>(inv, off::inventory::kInvSoCache);
    if (!soCache) return 0;
    CondSharedLock tcLock(g_typeCacheLock, t_inTypeCacheWrite == 0);
    void* tc = g_FindTypeCache(soCache, 1);
    if (!tc) return 0;
    int32_t count = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
    auto** data = ReadAt<uint8_t**>(tc, off::inventory::kTypeCacheData);
    if (count <= 0 || count > 200000 || !data) return 0;
    for (int32_t i = 0; i < count; i++) {
        uint8_t* obj = data[i];
        if (!obj) continue;
        uint64_t id = ReadAt<uint64_t>(obj, off::inventory::kEconItemId);
        if (id == 0 || IsVirtualItemId(id)) continue;
        if (IsEconItemEquippedAt(obj, static_cast<uint16_t>(hero), static_cast<uint16_t>(slot))) {
            return static_cast<int>(ReadAt<uint32_t>(obj, off::inventory::kEconItemDef));
        }
    }
    return 0;
}

}  // namespace dsl