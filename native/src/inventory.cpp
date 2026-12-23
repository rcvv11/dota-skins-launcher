#include "inventory_internal.h"
#include "econ_item_state.h"
#include "gc_proto.h"
#include "offsets.h"

#include <cstring>
#include <unordered_set>

namespace dsl {

std::atomic<GetItemSchemaFn> g_GetItemSchema{nullptr};
BSendMessageFn g_OrigBSendMessage = nullptr;
SendAndWaitFn g_OrigSendAndWait = nullptr;
std::atomic<LONG> g_nativeInvReady{0};
SRWLOCK g_invLock = SRWLOCK_INIT;
std::unordered_map<uint32_t, uint8_t*> g_virtualItems;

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

namespace {

constexpr uint32_t kVirtualBackpackBase = 50000u;

using EconItemDtorFn = void (*)(void* item, uint32_t flags);
using ParseMempoolFn = bool (*)(void* item, void* unused, const void* utlBuf);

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

std::atomic<LONG> g_injected{0};

// Lock ordering (non-recursive SRWLOCK):
//   g_injectLock -> g_soNotifyLock -> g_typeCacheLock -> g_invLock
// g_soNotifyLock is held exclusively (re-entrancy-guarded per thread via `Tls().inSoNotify`)
// across g_SoUpdated, HookedSoCacheUnsubscribed, and the commit phase of InjectVirtualInventory
// so virtual CEconItem pointers and soCache stay valid across SO callbacks and unsubscribes.
// g_typeCacheLock is held exclusively across HookedSerializeSoCache, TypeCache writes, and
// VirtualInventorySyncGems in-place rebuilds so .soc serialization never observes half-built items.
SRWLOCK g_injectLock = SRWLOCK_INIT;
SRWLOCK g_typeCacheLock = SRWLOCK_INIT;
SRWLOCK g_soNotifyLock = SRWLOCK_INIT;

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
    const PersonaPresetSnapshot snap = SnapshotPersonaPreset();
    for (const auto& kv : snap.itemStyles) {
        if (kv.first > 0) desired[static_cast<uint32_t>(kv.first)].style = static_cast<uint8_t>(kv.second);
    }
    const int personaType = SlotTypeOf("persona_selector");
    for (const auto& d : snap.activePersonas) {
        int slot = SlotIndexOf(d.hero, personaType);
        if (slot >= 0 && d.def > 0) {
            auto& e = desired[static_cast<uint32_t>(d.def)];
            e.equipped = true;
            e.heroClass = static_cast<uint16_t>(d.hero);
            e.slot = static_cast<uint16_t>(slot);
        }
    }
    auto applyWearList = [&](const std::vector<WearItem>& list) {
        for (const auto& w : list) {
            if (w.def <= 0) continue;
            int slot = SlotIndexOf(w.hero, SlotTypeOf(w.slot));
            if (slot < 0) continue;
            auto& e = desired[static_cast<uint32_t>(w.def)];
            e.equipped = true;
            e.heroClass = static_cast<uint16_t>(w.hero);
            e.slot = static_cast<uint16_t>(slot);
            e.style = static_cast<uint8_t>(w.style);
        }
    };
    applyWearList(snap.activeLoadout);
    applyWearList(snap.activeWear);
    for (const auto& g : snap.globalItems) {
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
    return reinterpret_cast<AllocFn>(ReadAt<void**>(mgr, 0)[1])(mgr, size);
}

void Tier0Free(void* ptr) {
    if (!ptr || !g_pMemAlloc || !*g_pMemAlloc) return;
    void* mgr = *g_pMemAlloc;
    using FreeFn = void (*)(void*, void*);
    reinterpret_cast<FreeFn>(ReadAt<void**>(mgr, 0)[3])(mgr, ptr);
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
    CondSharedLock tcLock(g_typeCacheLock, Tls().inTypeCacheWrite == 0);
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
    CondUniqueLock notifyLock(g_soNotifyLock, Tls().inSoNotify == 0);
    bool alive = false;
    {
        SharedLock lock(g_invLock);
        if (g_injected) {
            auto it = g_virtualItems.find(def);
            alive = (it != g_virtualItems.end() && it->second == item);
        }
    }
    if (!alive) return;
    ScopedDepth notifyDepth(Tls().inSoNotify);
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
    if ((spec.Empty() && equippedStates.size() <= 1) || !g_econItemVtSo || !g_econItemVtSo[2]) {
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
        if (g_econItemVtSo && g_econItemVtSo[0]) {
            reinterpret_cast<EconItemDtorFn>(const_cast<uint8_t*>(g_econItemVtSo[0]))(item, 0);
        }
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
    GetItemSchemaFn getSchema = g_GetItemSchema.load(std::memory_order_acquire);
    if (!g_nativeInvReady || !inv || !soCache || !getSchema || !g_FindTypeCache) return;
    UniqueLock injectLock(g_injectLock);
    if (alreadySubscribed && g_injected.load(std::memory_order_acquire) != 0) return;
    const ULONGLONG t0 = GetTickCount64();
    void* schema = getSchema();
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
        CondUniqueLock notifyLock(g_soNotifyLock, Tls().inSoNotify == 0);
        ScopedDepth notifyDepth(Tls().inSoNotify);
        if (alreadySubscribed &&
            (ReadAt<uint8_t>(inv, off::inventory::kInvGotCache) == 0 ||
             ReadAt<void*>(inv, off::inventory::kInvSoCache) != soCache)) {
            return;
        }
        UniqueLock tcLock(g_typeCacheLock);
        ScopedDepth tcDepth(Tls().inTypeCacheWrite);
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

    const LONG personaVer = g_personaVersion.load(std::memory_order_acquire);
    const LONG socketVer = g_socketConfigVersion.load(std::memory_order_acquire);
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
    size_t totalVirtual = 0;
    bool aborted = false;
    {
        CondUniqueLock notifyLock(g_soNotifyLock, Tls().inSoNotify == 0);
        ScopedDepth notifyDepth(Tls().inSoNotify);
        if (alreadySubscribed &&
            (ReadAt<uint8_t>(inv, off::inventory::kInvGotCache) == 0 ||
             ReadAt<void*>(inv, off::inventory::kInvSoCache) != soCache)) {
            aborted = true;
            failed.swap(created);
        } else {
            {
                UniqueLock tcLock(g_typeCacheLock);
                ScopedDepth tcDepth(Tls().inTypeCacheWrite);
                if (!created.empty()) {
                    tc = g_FindTypeCache(soCache, 1);
                    size_t startIdx = 0;
                    if (!tc) {
                        auto addClean = reinterpret_cast<CacheAddCleanFn>(ReadAt<void**>(soCache, 0)[3]);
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
                        auto ensureCap = reinterpret_cast<TcEnsureCapFn>(ReadAt<void**>(tc, 0)[5]);
                        auto tcAddClean = reinterpret_cast<TcAddCleanFn>(ReadAt<void**>(tc, 0)[2]);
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
                }
                {
                    UniqueLock lock(g_invLock);
                    g_virtualItems = std::move(existingVirtual);
                    g_virtualMeta = std::move(newMeta);
                    for (uint8_t* item : added) {
                        g_virtualItems[ReadAt<uint32_t>(item, off::inventory::kEconItemDef)] = item;
                    }
                    totalVirtual = g_virtualItems.size();
                }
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
        }
    }
    for (uint8_t* item : failed) {
        DestroyVirtualEconItem(item);
    }
    if (aborted) return;

    if (added.empty() && totalVirtual == 0) {
        Log("[*] Native inventory: schema not ready yet (maxIdx=%d, real=%zu), will retry",
            maxIdx, realOwnedDefs.size());
        return;
    }

    g_lastSyncedPersonaVer.store(personaVer, std::memory_order_release);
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
        UniqueLock tcLock(g_typeCacheLock);
        ScopedDepth tcDepth(Tls().inTypeCacheWrite);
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

}  // namespace

// --- Inventory & Style Hooks ---

// Strip virtual items from TypeCache 1 while serializing cache_<id>_1.soc so
// disk cache never persists virtual items into unpatched Dota 2 sessions.
uint64_t HookedSerializeSoCache(void* self, void* outMsg, void* soCache) {
    if (!soCache || !g_FindTypeCache) return g_OrigSerializeSoCache(self, outMsg, soCache);

    UniqueLock tcLock(g_typeCacheLock);
    ScopedDepth tcDepth(Tls().inTypeCacheWrite);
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
        CondUniqueLock notifyLock(g_soNotifyLock, Tls().inSoNotify == 0);
        ScopedDepth notifyDepth(Tls().inSoNotify);
        {
            CondUniqueLock tcLock(g_typeCacheLock, Tls().inTypeCacheWrite == 0);
            ScopedDepth tcDepth(Tls().inTypeCacheWrite);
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

void InventoryTick(int kind) {
    if (g_GetItemSchema.load(std::memory_order_acquire) && !SchemaOffsetsFailed()) {
        const LONG rVer = g_rulesVersion.load(std::memory_order_acquire);
        const LONG gVer = g_glowsVersion.load(std::memory_order_acquire);
        const LONG pVer = g_personaVersion.load(std::memory_order_acquire);
        const LONG qVer = g_quickVersion.load(std::memory_order_acquire);
        if (g_lastSkipRulesVer.load(std::memory_order_acquire) != rVer ||
            g_lastSkipGlowsVer.load(std::memory_order_acquire) != gVer ||
            g_lastSkipPersonaVer.load(std::memory_order_acquire) != pVer ||
            g_lastSkipQuickVer.load(std::memory_order_acquire) != qVer) {
            if (SyncSkipModelCombine()) {
                g_lastSkipRulesVer.store(rVer, std::memory_order_release);
                g_lastSkipGlowsVer.store(gVer, std::memory_order_release);
                g_lastSkipPersonaVer.store(pVer, std::memory_order_release);
                g_lastSkipQuickVer.store(qVer, std::memory_order_release);
            }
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
                    ScopedBoolGuard scriptGuard(Tls().inOurScript);
                    const std::string readyScript = OBF_LIT("$.DispatchEvent('DOTALoadoutChanged');");
                    const std::string readyName = OBF_LIT(UI_JSN("inv_ready.js"));
                    g_OrigRunScript(g_uiEngine, panel, readyScript.c_str(), readyName.c_str(), 0);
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
    CondSharedLock tcLock(g_typeCacheLock, Tls().inTypeCacheWrite == 0);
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