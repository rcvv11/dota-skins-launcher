#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cstring>
#include <unordered_set>

namespace dsl {

namespace {

// GC message IDs (without protobuf high bit 0x80000000).
constexpr uint32_t kMsgAdjustItemEquippedState = 1059;
constexpr uint32_t kMsgClientToGCEquipItems    = 2569;
constexpr uint32_t kMsgClientToGCSetItemStyle  = 2577;

constexpr uint32_t kVirtualBackpackBase = 50000u;

using GetItemSchemaFn    = void* (*)();
using FindTypeCacheFn    = void* (*)(void* soCache, int32_t typeId);
using InsertByIdFn       = int32_t (*)(void* mapById, const uint64_t* key, void* const* val, void* zero);
using SoUpdatedFn        = void (*)(void* inv, const void* soid, const void* obj, int32_t event);
using SoCacheSubFn       = void (*)(void* inv, const void* soid, void* soCache);
using SoCacheUnsubFn     = void (*)(void* inv, const void* soid);
using GetMaxItemCountFn  = int32_t (*)(void* inv);
using OnItemAddedFn      = bool (*)(void* inv, void* econItem, bool notify, bool fromUpdate, bool checkNew);
using PostInvUpdateFn    = void (*)(void* inv);
using BSendMessageFn     = bool (*)(void* gcClient, uint32_t msgType, const uint8_t* pubData, uint32_t cubData);
using SendAndWaitFn      = int32_t (*)(void* gcClient, void* msgOut, void* msgIn,
                                       uint32_t replyMsgType, int32_t bDontDisconnect, int32_t timeoutSecs);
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
GetItemSchemaFn g_GetItemSchema = nullptr;
FindTypeCacheFn g_FindTypeCache = nullptr;
InsertByIdFn g_InsertById = nullptr;
SoUpdatedFn g_SoUpdated = nullptr;
OnItemAddedFn g_OnItemAdded = nullptr;
PostInvUpdateFn g_PostInvUpdate = nullptr;

BSendMessageFn g_OrigBSendMessage = nullptr;
SendAndWaitFn g_OrigSendAndWait = nullptr;
SoCacheSubFn g_OrigSoCacheSub = nullptr;
SoCacheUnsubFn g_OrigSoCacheUnsub = nullptr;
GetMaxItemCountFn g_OrigGetMaxItemCount = nullptr;
IsStyleUnlockedFn g_OrigEconStyleUnlocked = nullptr;
IsStyleUnlockedFn g_OrigViewStyleUnlocked = nullptr;
GetItemGemStateFn g_OrigGetItemGemState = nullptr;
SerializeSoCacheFn g_OrigSerializeSoCache = nullptr;

thread_local bool* t_sendAndWaitHandled = nullptr;

volatile LONG g_nativeInvReady = 0;
volatile LONG g_injected = 0;

SRWLOCK g_invLock = SRWLOCK_INIT;
SRWLOCK g_typeCacheLock = SRWLOCK_INIT;
SRWLOCK g_soNotifyLock = SRWLOCK_INIT;
std::unordered_map<uint32_t, uint8_t*> g_virtualItems;
std::unordered_map<uint32_t, VirtualItemMeta> g_virtualMeta;
std::unordered_map<uint32_t, uint8_t> g_origSkipCombine;
LONG g_lastSyncedPersonaVer = -1;
LONG g_lastSyncedSocketVer = -1;
LONG g_lastSkipGlowsVer = -1;
LONG g_lastSkipPersonaVer = -1;

void* Tier0Alloc(size_t size) {
    if (!g_pMemAlloc || !*g_pMemAlloc) return nullptr;
    void* mgr = *g_pMemAlloc;
    using AllocFn = void* (*)(void*, size_t);
    return reinterpret_cast<AllocFn>((*reinterpret_cast<void***>(mgr))[1])(mgr, size);
}

uint8_t* LocalPlayerInventory() {
    uint8_t* mgr = GetInventoryManager();
    return mgr ? (mgr + off::inventory::kLocalInvOffset) : nullptr;
}

bool SameSoid(const uint8_t* inv, const void* soid) {
    if (!inv || !soid) return false;
    return ReadAt<uint64_t>(soid, 0) == ReadAt<uint64_t>(inv, off::inventory::kInvOwnerSoid) &&
           ReadAt<uint16_t>(soid, 0x0A) == ReadAt<uint16_t>(inv, off::inventory::kInvOwnerType);
}

// --- Minimal protobuf reader for GC firewall ---

bool ReadVarint(const uint8_t* data, size_t len, size_t& pos, uint64_t& out) {
    out = 0;
    int shift = 0;
    while (pos < len && shift < 64) {
        uint8_t b = data[pos++];
        out |= static_cast<uint64_t>(b & 0x7Fu) << shift;
        if ((b & 0x80u) == 0) return true;
        shift += 7;
    }
    return false;
}

bool PackedVarintsContainVirtualId(const uint8_t* data, size_t len) {
    if (!data || len < 5) return false;
    size_t pos = 0;
    bool hit = false;
    while (pos < len) {
        uint64_t v = 0;
        if (!ReadVarint(data, len, pos, v)) return false;
        if (IsVirtualItemId(v)) hit = true;
    }
    return hit;
}

bool PackedFixed64ContainsVirtualId(const uint8_t* data, size_t len) {
    if (!data || len < 8 || (len % 8) != 0) return false;
    for (size_t pos = 0; pos < len; pos += 8) {
        uint64_t v = 0;
        memcpy(&v, data + pos, 8);
        if (IsVirtualItemId(v)) return true;
    }
    return false;
}

// Fail-closed at top level (depth == 0) and on excessive nesting (> 16).
// Inside length-delimited fields (depth > 0), checks packed varints, packed
// fixed64, and nested submessages without false-positiving on UTF-8 strings.
bool ProtoContainsVirtualId(const uint8_t* data, size_t len, int depth = 0) {
    if (!data || !len) return false;
    if (depth > 16) return true;
    const bool failClosed = (depth == 0);
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (!ReadVarint(data, len, pos, tag)) return failClosed;
        const uint32_t wire = static_cast<uint32_t>(tag & 7u);
        if (wire == 0) {
            uint64_t v = 0;
            if (!ReadVarint(data, len, pos, v)) return failClosed;
            if (IsVirtualItemId(v)) return true;
        } else if (wire == 1) {
            if (pos + 8 > len) return failClosed;
            uint64_t v = 0;
            memcpy(&v, data + pos, 8);
            pos += 8;
            if (IsVirtualItemId(v)) return true;
        } else if (wire == 2) {
            uint64_t subLen = 0;
            if (!ReadVarint(data, len, pos, subLen) || subLen > len - pos) return failClosed;
            const uint8_t* sub = data + pos;
            const size_t n = static_cast<size_t>(subLen);
            if (PackedVarintsContainVirtualId(sub, n) ||
                PackedFixed64ContainsVirtualId(sub, n) ||
                (n >= 2 && ProtoContainsVirtualId(sub, n, depth + 1))) {
                return true;
            }
            pos += n;
        } else if (wire == 5) {
            if (pos + 4 > len) return failClosed;
            pos += 4;
        } else {
            return failClosed;
        }
    }
    return false;
}

bool RawContainsVirtualId(const uint8_t* data, size_t len) {
    if (!data || len < 8) return false;
    for (size_t i = 0; i + 8 <= len; i++) {
        uint64_t v = 0;
        memcpy(&v, data + i, 8);
        if (IsVirtualItemId(v)) return true;
    }
    return false;
}

struct EquipChange {
    uint64_t itemId = 0;
    uint32_t newClass = 0;
    uint32_t newSlot = 0xFFFFu;
    uint32_t styleIndex = 0xFFu;
};

bool DecodeAdjustEquip(const uint8_t* data, size_t len, EquipChange& out) {
    out = {};
    bool hasClass = false;
    bool hasSlot = false;
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (!ReadVarint(data, len, pos, tag)) return false;
        const uint32_t field = static_cast<uint32_t>(tag >> 3);
        const uint32_t wire = static_cast<uint32_t>(tag & 7u);
        if (wire == 0) {
            uint64_t v = 0;
            if (!ReadVarint(data, len, pos, v)) return false;
            if (field == 1) out.itemId = v;
            else if (field == 2) { out.newClass = static_cast<uint32_t>(v); hasClass = true; }
            else if (field == 3) { out.newSlot = static_cast<uint32_t>(v); hasSlot = true; }
            else if (field == 4) out.styleIndex = static_cast<uint32_t>(v);
        } else if (wire == 1) {
            if (pos + 8 > len) return false;
            pos += 8;
        } else if (wire == 2) {
            uint64_t n = 0;
            if (!ReadVarint(data, len, pos, n) || n > len - pos) return false;
            pos += static_cast<size_t>(n);
        } else if (wire == 5) {
            if (pos + 4 > len) return false;
            pos += 4;
        } else {
            return false;
        }
    }
    return out.itemId != 0 || (hasClass && hasSlot);
}

bool DecodeEquipItems(const uint8_t* data, size_t len, std::vector<EquipChange>& out) {
    out.clear();
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (!ReadVarint(data, len, pos, tag)) return false;
        const uint32_t field = static_cast<uint32_t>(tag >> 3);
        const uint32_t wire = static_cast<uint32_t>(tag & 7u);
        if (wire == 2 && field == 1) {
            uint64_t n = 0;
            if (!ReadVarint(data, len, pos, n) || n > len - pos) return false;
            EquipChange ch;
            if (DecodeAdjustEquip(data + pos, static_cast<size_t>(n), ch)) out.push_back(ch);
            pos += static_cast<size_t>(n);
        } else if (wire == 0) {
            uint64_t v = 0;
            if (!ReadVarint(data, len, pos, v)) return false;
        } else if (wire == 1) {
            if (pos + 8 > len) return false;
            pos += 8;
        } else if (wire == 2) {
            uint64_t n = 0;
            if (!ReadVarint(data, len, pos, n) || n > len - pos) return false;
            pos += static_cast<size_t>(n);
        } else if (wire == 5) {
            if (pos + 4 > len) return false;
            pos += 4;
        } else {
            return false;
        }
    }
    return !out.empty();
}

bool DecodeSetItemStyle(const uint8_t* data, size_t len, uint64_t& itemId, uint32_t& styleIndex) {
    itemId = 0;
    styleIndex = 0;
    size_t pos = 0;
    while (pos < len) {
        uint64_t tag = 0;
        if (!ReadVarint(data, len, pos, tag)) return false;
        const uint32_t field = static_cast<uint32_t>(tag >> 3);
        const uint32_t wire = static_cast<uint32_t>(tag & 7u);
        if (wire == 0) {
            uint64_t v = 0;
            if (!ReadVarint(data, len, pos, v)) return false;
            if (field == 1) itemId = v;
            else if (field == 2) styleIndex = static_cast<uint32_t>(v);
        } else if (wire == 1) {
            if (pos + 8 > len) return false;
            pos += 8;
        } else if (wire == 2) {
            uint64_t n = 0;
            if (!ReadVarint(data, len, pos, n) || n > len - pos) return false;
            pos += static_cast<size_t>(n);
        } else if (wire == 5) {
            if (pos + 4 > len) return false;
            pos += 4;
        } else {
            return false;
        }
    }
    return itemId != 0;
}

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
    void* tc = g_FindTypeCache(soCache, 1);
    if (!tc) return 0;
    int32_t count = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
    auto** data = ReadAt<uint8_t**>(tc, off::inventory::kTypeCacheData);
    if (count <= 0 || !data) return 0;
    for (int32_t i = 0; i < count; i++) {
        uint8_t* obj = data[i];
        if (obj && ReadAt<uint64_t>(obj, off::inventory::kEconItemId) == itemId) {
            return ReadAt<uint32_t>(obj, off::inventory::kEconItemDef);
        }
    }
    return 0;
}

void NotifyItemUpdated(uint8_t* inv, uint8_t* item) {
    if (!inv || !item || !g_SoUpdated) return;
    SharedLock notifyLock(g_soNotifyLock);
    bool alive = false;
    {
        SharedLock lock(g_invLock);
        if (g_injected) {
            const uint32_t def = ReadAt<uint32_t>(item, off::inventory::kEconItemDef);
            auto it = g_virtualItems.find(def);
            alive = (it != g_virtualItems.end() && it->second == item);
        }
    }
    if (!alive) return;
    g_SoUpdated(inv, PtrAt(inv, off::inventory::kInvOwnerSoid), item, 4);
}

bool IsEmptyItemId(uint64_t id) {
    return id == 0 || id == ~0ull;
}

bool HasEquippedVirtualAt(uint32_t heroClass, uint32_t slot) {
    if (heroClass == 0 || slot >= off::loadout::kMaxSlots) return false;
    SharedLock lock(g_invLock);
    for (const auto& kv : g_virtualItems) {
        uint8_t* item = kv.second;
        if ((ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) &&
            ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass) == static_cast<uint16_t>(heroClass) &&
            ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot) == static_cast<uint16_t>(slot)) {
            return true;
        }
    }
    return false;
}

void HandleVirtualEquipBatch(const std::vector<EquipChange>& changes) {
    uint8_t* inv = LocalPlayerInventory();
    if (!inv) return;

    // Track (class, slot) pairs being equipped so we do not emit a redundant @unequip.
    std::set<std::pair<uint32_t, uint32_t>> equippingSlots;
    for (const auto& ch : changes) {
        if (!IsEmptyItemId(ch.itemId) && ch.newClass > 0 && ch.newSlot < off::loadout::kMaxSlots) {
            equippingSlots.insert({ch.newClass, ch.newSlot});
        }
    }

    const ULONGLONG tick = NextPickTick();

    // 1. Handle unequips (both slot-clear item_id=0 and item-id unequip with class=0 / slot=0xFFFF).
    for (const auto& ch : changes) {
        const bool slotClear = IsEmptyItemId(ch.itemId) && ch.newClass > 0 && ch.newSlot < off::loadout::kMaxSlots;
        const bool idClear = IsVirtualItemId(ch.itemId) && (ch.newClass == 0 || ch.newSlot >= off::loadout::kMaxSlots);
        if (!slotClear && !idClear) continue;

        uint8_t* item = nullptr;
        uint32_t def = 0;
        uint16_t prevClass = 0;
        uint16_t prevSlot = 0xFFFFu;
        {
            UniqueLock lock(g_invLock);
            if (slotClear) {
                for (const auto& kv : g_virtualItems) {
                    uint8_t* cand = kv.second;
                    if ((ReadAt<uint8_t>(cand, off::inventory::kEconItemBitFlags) & 0x01u) &&
                        ReadAt<uint16_t>(cand, off::inventory::kEconItemEqClass) == static_cast<uint16_t>(ch.newClass) &&
                        ReadAt<uint16_t>(cand, off::inventory::kEconItemEqSlot) == static_cast<uint16_t>(ch.newSlot)) {
                        item = cand;
                        def = kv.first;
                        prevClass = static_cast<uint16_t>(ch.newClass);
                        prevSlot = static_cast<uint16_t>(ch.newSlot);
                        WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags,
                                         ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & ~0x01u);
                        WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, 0);
                        WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
                        break;
                    }
                }
            } else {
                def = VirtualItemDef(ch.itemId);
                auto it = g_virtualItems.find(def);
                if (it != g_virtualItems.end()) {
                    item = it->second;
                    prevClass = ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass);
                    prevSlot = ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot);
                    WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags,
                                     ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & ~0x01u);
                    WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, 0);
                    WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
                }
            }
        }
        if (item) NotifyItemUpdated(inv, item);
        if (def && prevClass > 0 && prevSlot < off::loadout::kMaxSlots &&
            !equippingSlots.count({prevClass, prevSlot})) {
            QuickUnequipSlot(static_cast<int>(prevClass), static_cast<int>(prevSlot), static_cast<int>(def), tick);
            std::string payload = std::to_string(def) + "|@unequip";
            RecordPick(payload.c_str(), tick);
            Log("[*] Native unequip: item %u (hero %u slot %u)", def, prevClass, prevSlot);
        }
    }

    // 2. Handle equips.
    for (const auto& ch : changes) {
        if (IsEmptyItemId(ch.itemId) || ch.newClass == 0 || ch.newSlot >= off::loadout::kMaxSlots) continue;
        const uint32_t def = FindDefInTypeCache(inv, ch.itemId);
        if (!def) continue;

        uint8_t* displaced = nullptr;
        uint8_t* target = nullptr;
        uint8_t style = (ch.styleIndex != 0xFFu) ? static_cast<uint8_t>(ch.styleIndex) : 0;

        {
            UniqueLock lock(g_invLock);
            for (const auto& kv : g_virtualItems) {
                uint8_t* cand = kv.second;
                if (kv.first == def) continue;
                if ((ReadAt<uint8_t>(cand, off::inventory::kEconItemBitFlags) & 0x01u) &&
                    ReadAt<uint16_t>(cand, off::inventory::kEconItemEqClass) == static_cast<uint16_t>(ch.newClass) &&
                    ReadAt<uint16_t>(cand, off::inventory::kEconItemEqSlot) == static_cast<uint16_t>(ch.newSlot)) {
                    WriteAt<uint8_t>(cand, off::inventory::kEconItemBitFlags,
                                     ReadAt<uint8_t>(cand, off::inventory::kEconItemBitFlags) & ~0x01u);
                    WriteAt<uint16_t>(cand, off::inventory::kEconItemEqClass, 0);
                    WriteAt<uint16_t>(cand, off::inventory::kEconItemEqSlot, 0xFFFFu);
                    displaced = cand;
                    break;
                }
            }
            if (IsVirtualItemId(ch.itemId)) {
                auto it = g_virtualItems.find(def);
                if (it != g_virtualItems.end()) {
                    target = it->second;
                    if (ch.styleIndex != 0xFFu) {
                        WriteAt<uint8_t>(target, off::inventory::kEconItemStyle, static_cast<uint8_t>(ch.styleIndex));
                    }
                    style = ReadAt<uint8_t>(target, off::inventory::kEconItemStyle);
                    WriteAt<uint8_t>(target, off::inventory::kEconItemBitFlags,
                                     ReadAt<uint8_t>(target, off::inventory::kEconItemBitFlags) | 0x01u);
                    WriteAt<uint16_t>(target, off::inventory::kEconItemEqClass, static_cast<uint16_t>(ch.newClass));
                    WriteAt<uint16_t>(target, off::inventory::kEconItemEqSlot, static_cast<uint16_t>(ch.newSlot));
                }
            }
        }
        if (displaced) NotifyItemUpdated(inv, displaced);
        if (target) NotifyItemUpdated(inv, target);

        const bool isPersona = IsPersonaSlotForDef(static_cast<int>(ch.newClass), static_cast<int>(ch.newSlot), def);
        std::string payload = std::to_string(def) + "|@style=" + std::to_string(style);
        if (isPersona) payload += "\t@persona=1";
        QuickEquipped(payload.c_str(), tick);
        RecordPick(payload.c_str(), tick);
        Log("[*] Native equip: item %u style %u (hero %u slot %u%s)",
            def, style, ch.newClass, ch.newSlot, isPersona ? ", persona" : "");
    }
}

void HandleVirtualSetStyle(uint64_t itemId, uint32_t styleIndex) {
    uint8_t* inv = LocalPlayerInventory();
    if (!inv || !IsVirtualItemId(itemId)) return;
    const uint32_t def = VirtualItemDef(itemId);
    const uint8_t style = static_cast<uint8_t>(styleIndex & 0xFFu);

    uint8_t* item = nullptr;
    uint16_t eqClass = 0;
    uint16_t eqSlot = 0xFFFFu;
    bool equipped = false;
    {
        UniqueLock lock(g_invLock);
        auto it = g_virtualItems.find(def);
        if (it != g_virtualItems.end()) {
            item = it->second;
            WriteAt<uint8_t>(item, off::inventory::kEconItemStyle, style);
            equipped = (ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0;
            eqClass = ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass);
            eqSlot = ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot);
        }
    }
    if (item) NotifyItemUpdated(inv, item);

    const ULONGLONG tick = NextPickTick();
    const bool isPersona = equipped && IsPersonaSlotForDef(static_cast<int>(eqClass), static_cast<int>(eqSlot), def);
    std::string payload = std::to_string(def) + "|@style=" + std::to_string(style);
    if (isPersona) payload += "\t@persona=1";
    QuickEquipped(payload.c_str(), tick);
    RecordPick(payload.c_str(), tick);
    Log("[*] Native style: item %u -> style %u", def, style);
}

// --- GC Safety Firewall ---

int32_t HookedSendAndWait(void* gcClient, void* msgOut, void* msgIn,
                          uint32_t replyMsgType, int32_t bDontDisconnect, int32_t timeoutSecs) {
    bool handled = false;
    t_sendAndWaitHandled = &handled;
    int32_t ret = g_OrigSendAndWait(gcClient, msgOut, msgIn, replyMsgType, bDontDisconnect, timeoutSecs);
    if (t_sendAndWaitHandled == &handled) t_sendAndWaitHandled = nullptr;
    return (ret == 1 && handled) ? 0 : ret;
}

bool HookedBSendMessage(void* gcClient, uint32_t unMsgType, const uint8_t* pubData, uint32_t cubData) {
    // Consume before any yield or re-entry so suspended jobs never collide on the same OS thread.
    bool* const waitHandled = t_sendAndWaitHandled;
    t_sendAndWaitHandled = nullptr;

    const bool isProto = (unMsgType & 0x80000000u) != 0;
    const uint32_t msgId = unMsgType & 0x7FFFFFFFu;

    const uint8_t* hdr = nullptr;
    size_t hdrLen = 0;
    const uint8_t* body = nullptr;
    size_t bodyLen = 0;
    if (isProto && pubData && cubData >= 8) {
        uint32_t hl = ReadAt<uint32_t>(pubData, 4);
        if (8ull + hl <= cubData) {
            hdr = pubData + 8;
            hdrLen = hl;
            body = pubData + 8 + hl;
            bodyLen = cubData - 8 - hl;
        }
    }

    if (isProto && body && bodyLen > 0) {
        if (msgId == kMsgClientToGCEquipItems || msgId == kMsgAdjustItemEquippedState) {
            std::vector<EquipChange> changes;
            if (msgId == kMsgClientToGCEquipItems) {
                DecodeEquipItems(body, bodyLen, changes);
            } else {
                EquipChange single;
                if (DecodeAdjustEquip(body, bodyLen, single)) changes.push_back(single);
            }
            bool hasVirtual = false;
            for (const auto& ch : changes) {
                if (IsVirtualItemId(ch.itemId) ||
                    (IsEmptyItemId(ch.itemId) && HasEquippedVirtualAt(ch.newClass, ch.newSlot))) {
                    hasVirtual = true;
                    break;
                }
            }
            if (hasVirtual || ProtoContainsVirtualId(hdr, hdrLen) || ProtoContainsVirtualId(body, bodyLen)) {
                if (!changes.empty()) HandleVirtualEquipBatch(changes);
                if (waitHandled) {
                    *waitHandled = true;
                    return false;
                }
                return true;
            }
            // If equipping a real item into a slot holding a virtual item, clear the virtual item locally too.
            for (const auto& ch : changes) {
                if (!IsEmptyItemId(ch.itemId) && !IsVirtualItemId(ch.itemId) &&
                    HasEquippedVirtualAt(ch.newClass, ch.newSlot)) {
                    HandleVirtualEquipBatch({EquipChange{0, ch.newClass, ch.newSlot, 0xFFu}});
                }
            }
        } else if (msgId == kMsgClientToGCSetItemStyle) {
            uint64_t itemId = 0;
            uint32_t styleIndex = 0;
            if (DecodeSetItemStyle(body, bodyLen, itemId, styleIndex) && IsVirtualItemId(itemId)) {
                HandleVirtualSetStyle(itemId, styleIndex);
                if (waitHandled) {
                    *waitHandled = true;
                    return false;
                }
                return true;
            }
        }
    }

    const bool leaksVirtual = isProto
        ? (ProtoContainsVirtualId(hdr, hdrLen) || ProtoContainsVirtualId(body, bodyLen))
        : RawContainsVirtualId(pubData, cubData);
    if (leaksVirtual) {
        Log("[!] GC firewall blocked msg %u (%u bytes) referencing virtual item", msgId, cubData);
        return false;
    }

    return g_OrigBSendMessage(gcClient, unMsgType, pubData, cubData);
}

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
                                                uint8_t style, bool equipped, uint16_t eqClass, uint16_t eqSlot,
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
    if (equipped) {
        std::vector<uint8_t> eq;
        PbFieldVarint(eq, 1, eqClass);
        PbFieldVarint(eq, 2, eqSlot);
        PbFieldBytes(out, 18, eq);
    }
    return out;
}

void WriteVirtualEconItemBase(uint8_t* item, uint64_t id, uint32_t accountId, uint32_t backpackPos, uint32_t def,
                              uint8_t style, bool equipped, uint16_t eqClass, uint16_t eqSlot) {
    memset(item, 0, off::inventory::kEconItemSize);
    WriteAt<const void*>(item, off::inventory::kEconItemVtSo, g_econItemVtSo);
    WriteAt<const void*>(item, off::inventory::kEconItemVtEcon, g_econItemVtEcon);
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
                                 uint8_t style, bool equipped, uint16_t eqClass, uint16_t eqSlot,
                                 const ItemSocketSpec& spec, bool destroyOld) {
    if (destroyOld && g_econItemVtSo && g_econItemVtSo[0]) {
        reinterpret_cast<EconItemDtorFn>(const_cast<uint8_t*>(g_econItemVtSo[0]))(item, 0);
    }
    if (spec.Empty() || !g_econItemVtSo || !g_econItemVtSo[2]) {
        WriteVirtualEconItemBase(item, id, accountId, backpackPos, def, style, equipped, eqClass, eqSlot);
        return true;
    }
    memset(item, 0, off::inventory::kEconItemSize);
    WriteAt<const void*>(item, off::inventory::kEconItemVtSo, g_econItemVtSo);
    WriteAt<const void*>(item, off::inventory::kEconItemVtEcon, g_econItemVtEcon);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
    WriteAt<uint16_t>(item, off::inventory::kEconItemInlineAttr, 0xFFFFu);

    auto proto = EncodeVirtualEconItemProto(id, accountId, backpackPos, def, style, equipped, eqClass, eqSlot, spec);
    FakeUtlBuffer buf;
    buf.flags = 1;
    buf.data = proto.data();
    buf.size = static_cast<int32_t>(proto.size());
    bool ok = reinterpret_cast<ParseMempoolFn>(const_cast<uint8_t*>(g_econItemVtSo[2]))(item, nullptr, &buf);
    if (!ok) {
        WriteVirtualEconItemBase(item, id, accountId, backpackPos, def, style, equipped, eqClass, eqSlot);
    } else {
        WriteAt<uint8_t>(item, off::inventory::kEconItemStyle, style);
        uint8_t bf = ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags);
        if (equipped) {
            WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags, bf | 0x01u);
            WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, eqClass);
            WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, eqSlot);
        } else {
            WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags, bf & ~0x01u);
            WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, 0);
            WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
        }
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
    const bool equipped = eq && eq->equipped;
    const uint16_t eqClass = equipped ? eq->heroClass : 0;
    const uint16_t eqSlot = equipped ? eq->slot : 0xFFFFu;
    ApplyVirtualEconItemSockets(item, id, accountId, backpackPos, def, style, equipped, eqClass, eqSlot, spec, false);
    return item;
}

std::string ReadDefStringLower(const uint8_t* itemDef, size_t offset) {
    if (!IsReadableMem(itemDef + offset, sizeof(const char*))) return {};
    const char* raw = ReadAt<const char*>(itemDef, offset);
    if (!IsReadableMem(raw, 1) || !raw[0]) return {};
    std::string out;
    out.reserve(32);
    for (size_t i = 0; i < 128; i++) {
        if ((i == 0 || ((reinterpret_cast<uintptr_t>(raw + i) & 0xFFFu) == 0)) && !IsReadableMem(raw + i, 1)) {
            return {};
        }
        unsigned char c = static_cast<unsigned char>(raw[i]);
        if (c == 0) break;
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

bool ShouldInjectDef(uint32_t def, const uint8_t* itemDef, const std::unordered_set<uint32_t>& quickNonDefault) {
    if (!def || !PlausiblePtr(itemDef)) return false;
    const int32_t loadoutSlot = ReadAt<int32_t>(itemDef, off::inventory::kDefLoadoutSlot);
    if (loadoutSlot < 0) return false;
    const uint8_t f108 = ReadAt<uint8_t>(itemDef, off::inventory::kDefFlags108);
    if ((f108 & 0x03u) != 0) return false;

    const uint8_t typeFlags = ReadAt<uint8_t>(itemDef, off::inventory::kDefTypeFlags);
    if ((typeFlags & 0xC0u) != 0) return false;  // supply_crate (treasures) and keys

    const std::string itemSlot = ReadDefStringLower(itemDef, off::inventory::kDefItemSlot);
    if (itemSlot == "none") return false;

    const std::string itemClass = ReadDefStringLower(itemDef, off::inventory::kDefItemClass);
    const std::string prefab = ReadDefStringLower(itemDef, off::inventory::kDefPrefab);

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
    const std::string itemSlot = ReadDefStringLower(itemDef, off::inventory::kDefItemSlot);
    static constexpr const char* kNonSocketableSlots[] = {
        "taunt", "voice", "persona_selector", "ability_effects", "loading_screen",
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

    if (off::inventory::kDefItemClass != oldItemClass) {
        const ptrdiff_t delta = static_cast<ptrdiff_t>(off::inventory::kDefItemClass) - static_cast<ptrdiff_t>(oldItemClass);
        updateOff("kDefFlags108", off::inventory::kDefFlags108, static_cast<size_t>(static_cast<ptrdiff_t>(off::inventory::kDefFlags108) + delta));
        updateOff("kDefFlags109", off::inventory::kDefFlags109, static_cast<size_t>(static_cast<ptrdiff_t>(off::inventory::kDefFlags109) + delta));
        updateOff("kDefVisuals", off::inventory::kDefVisuals, static_cast<size_t>(static_cast<ptrdiff_t>(off::inventory::kDefVisuals) + delta));
    }
    if (off::inventory::kDefModelWorld != oldModelWorld) {
        const ptrdiff_t delta = static_cast<ptrdiff_t>(off::inventory::kDefModelWorld) - static_cast<ptrdiff_t>(oldModelWorld);
        updateOff("kDefModelsCount", off::inventory::kDefModelsCount, static_cast<size_t>(static_cast<ptrdiff_t>(off::inventory::kDefModelsCount) + delta));
        updateOff("kDefModelsData", off::inventory::kDefModelsData, static_cast<size_t>(static_cast<ptrdiff_t>(off::inventory::kDefModelsData) + delta));
    }
    return changed;
}

bool VerifySchemaOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs) {
    static int status = 0;  // 0 = pending, 1 = ok, -1 = failed
    if (status != 0) return status > 0;
    if (schemaDefs.size() < 1000) return false;

    auto checkAnchor = [&](uint32_t def, int32_t wantHero, const char* wantSlot, bool wantModel, bool wantVisuals, bool logFail) {
        auto it = schemaDefs.find(def);
        if (it == schemaDefs.end() || !PlausiblePtr(it->second)) {
            if (logFail) Log("[-] Schema offset check failed: anchor def %u missing", def);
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
            if (n > 0 && n < 64 && PlausiblePtr(arr) && PlausiblePtr(arr[0])) {
                std::string m0 = Normalize(arr[0]);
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
        status = -1;
        Log("[-] Native inventory disabled due to schema offset mismatch (update offsets.h)");
        InterlockedExchange(&g_nativeInvReady, 0);
        return false;
    }
    status = 1;
    Log("[+] Schema offsets verified (defs=%zu, anchors 4098/5957 ok)", schemaDefs.size());
    return true;
}

void InjectVirtualInventory(uint8_t* inv, void* soCache, bool alreadySubscribed) {
    if (!g_nativeInvReady || !inv || !soCache || !g_GetItemSchema || !g_FindTypeCache) return;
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
    uint32_t nextPos = kVirtualBackpackBase;

    void* tc = nullptr;
    {
        UniqueLock tcLock(g_typeCacheLock);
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
                    if (!allowed) continue;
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

    if (!created.empty()) {
        UniqueLock tcLock(g_typeCacheLock);
        tc = g_FindTypeCache(soCache, 1);
        size_t startIdx = 0;
        if (!tc) {
            auto addClean = reinterpret_cast<CacheAddCleanFn>((*reinterpret_cast<void***>(soCache))[3]);
            addClean(soCache, created[0]);
            startIdx = 1;
            tc = g_FindTypeCache(soCache, 1);
        }
        if (tc) {
            const int32_t curCount = ReadAt<int32_t>(tc, off::inventory::kTypeCacheCount);
            auto ensureCap = reinterpret_cast<TcEnsureCapFn>((*reinterpret_cast<void***>(tc))[5]);
            auto tcAddClean = reinterpret_cast<TcAddCleanFn>((*reinterpret_cast<void***>(tc))[2]);
            ensureCap(tc, curCount + static_cast<int32_t>(created.size() - startIdx));
            for (size_t i = startIdx; i < created.size(); i++) {
                tcAddClean(tc, created[i]);
            }
        }
    }

    {
        UniqueLock lock(g_invLock);
        g_virtualItems = std::move(existingVirtual);
        g_virtualMeta = std::move(newMeta);
        for (uint8_t* item : created) {
            g_virtualItems[ReadAt<uint32_t>(item, off::inventory::kEconItemDef)] = item;
        }
    }

    if (alreadySubscribed && !created.empty() && g_InsertById && g_OnItemAdded) {
        void* mapById = PtrAt(inv, off::inventory::kInvMapById);
        for (uint8_t* item : created) {
            uint64_t id = ReadAt<uint64_t>(item, off::inventory::kEconItemId);
            void* ptr = item;
            g_InsertById(mapById, &id, &ptr, nullptr);
            g_OnItemAdded(inv, item, false, false, false);
        }
        if (g_PostInvUpdate) g_PostInvUpdate(inv);
    }

    if (created.empty() && g_virtualItems.empty()) {
        Log("[*] Native inventory: schema not ready yet (maxIdx=%d, real=%zu), will retry",
            maxIdx, realOwnedDefs.size());
        return;
    }

    g_lastSyncedPersonaVer = g_personaVersion;
    g_lastSyncedSocketVer = socketVer;
    InterlockedExchange(&g_injected, 1);
    InvalidateEquippedSetCache();
    Log("[+] Native inventory: injected %zu virtual items (%zu socketed, %zu real preserved, %s)",
        created.size(), socketedCount, realOwnedDefs.size(), alreadySubscribed ? "mid-session" : "on-subscribe");
}

void VirtualInventorySyncGems(uint8_t* inv) {
    if (!g_injected || !inv || !g_SoUpdated) return;
    const auto snap = SnapshotSocketConfig();
    std::vector<uint8_t*> changed;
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
            const bool equipped = (ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0;
            const uint16_t eqClass = equipped ? ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass) : 0;
            const uint16_t eqSlot = equipped ? ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot) : 0xFFFFu;

            ApplyVirtualEconItemSockets(item, id, accountId, backpackPos, def, style, equipped, eqClass, eqSlot,
                                        nextSpec, true);
            mit->second.sockets = std::move(nextSpec);
            changed.push_back(item);
        }
    }
    for (uint8_t* item : changed) NotifyItemUpdated(inv, item);
    if (!changed.empty()) {
        InvalidateEquippedSetCache();
        Log("[+] Native sockets synced: %zu item(s) updated", changed.size());
    }
}

void VirtualInventorySyncPreset(uint8_t* inv) {
    if (!g_injected || !inv || !g_SoUpdated) return;
    auto desired = BuildDesiredPresetMap();
    std::vector<uint8_t*> changed;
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

            const bool curEq = (ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0;
            const uint16_t curClass = ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass);
            const uint16_t curSlot = ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot);
            const uint8_t curStyle = ReadAt<uint8_t>(item, off::inventory::kEconItemStyle);

            if (curEq == wantEq && curClass == wantClass && curSlot == wantSlot && curStyle == wantStyle) {
                continue;
            }
            uint8_t bf = ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags);
            bf = wantEq ? (bf | 0x01u) : (bf & ~0x01u);
            WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags, bf);
            WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, wantClass);
            WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, wantSlot);
            WriteAt<uint8_t>(item, off::inventory::kEconItemStyle, wantStyle);
            changed.push_back(item);
        }
    }
    for (uint8_t* item : changed) NotifyItemUpdated(inv, item);
    if (!changed.empty()) InvalidateEquippedSetCache();
}

// --- Inventory & Style Hooks ---

// Strip virtual items from TypeCache 1 while serializing cache_<id>_1.soc so
// disk cache never persists virtual items into unpatched Dota 2 sessions.
uint64_t HookedSerializeSoCache(void* self, void* outMsg, void* soCache) {
    if (!soCache || !g_FindTypeCache) return g_OrigSerializeSoCache(self, outMsg, soCache);

    UniqueLock tcLock(g_typeCacheLock);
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
        UniqueLock notifyLock(g_soNotifyLock);
        {
            UniqueLock lock(g_invLock);
            g_virtualItems.clear();
            g_virtualMeta.clear();
            InterlockedExchange(&g_injected, 0);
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

void SyncSkipModelCombine() {
    if (!g_GetItemSchema) return;
    void* schema = g_GetItemSchema();
    if (!schema) return;

    std::set<std::string> wanted;
    {
        SharedLock lock(g_personaLock);
        wanted = g_noMerge;
    }
    {
        SharedLock lock(g_glowsLock);
        for (const auto& d : g_glowDefs) {
            if (d.place == 3 && !d.item.empty()) wanted.insert(d.item);
        }
    }

    const int32_t maxIdx = ReadAt<int32_t>(schema, off::inventory::kSchemaItemsMax);
    const uint32_t flags = ReadAt<uint32_t>(schema, off::inventory::kSchemaItemsFlags);
    const uint8_t* entries = (flags & 0x7FFFFFFFu) ? ReadAt<const uint8_t*>(schema, off::inventory::kSchemaItemsData) : nullptr;
    if (maxIdx <= 0 || maxIdx > 200000 || !entries) return;

    std::unordered_set<uint32_t> activeDefs;
    bool flipped = false;
    for (int32_t i = 0; i < maxIdx; i++) {
        const uint8_t* e = entries + static_cast<size_t>(i) * off::inventory::kSchemaItemStride;
        if (ReadAt<int32_t>(e, 0x10) < -1) continue;
        const uint32_t def = ReadAt<uint32_t>(e, 0x00);
        const uint8_t* itemDef = ReadAt<const uint8_t*>(e, 0x08);
        if (!PlausiblePtr(itemDef)) continue;
        uint8_t* visuals = ReadAt<uint8_t*>(itemDef, off::inventory::kDefVisuals);
        if (!PlausiblePtr(visuals)) continue;

        if (!wanted.empty() && ItemDefMatchesAnyModel(itemDef, wanted)) {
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
        InterlockedExchange(&g_refreshPending, 1);
    }
}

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
        InterlockedExchange(&g_nativeInvReady, 1);
    }
    Log("[%c] Native inventory: firewall=%p sendWait=%d soc=%p sub=%d unsub=%d max=%d styleUnlock=%d/%d gemState=%d schema=%p",
        g_nativeInvReady ? '+' : '-', (void*)fnSend, sendWaitHooked ? 1 : 0, (void*)fnSerializeSoCache,
        subHooked ? 1 : 0, unsubHooked ? 1 : 0, maxHooked ? 1 : 0, econStyleOk ? 1 : 0, viewStyleOk ? 1 : 0,
        gemStateOk ? 1 : 0, (void*)g_GetItemSchema);
}

void InventoryTick(int kind) {
    if (g_GetItemSchema && (g_lastSkipGlowsVer != g_glowsVersion || g_lastSkipPersonaVer != g_personaVersion)) {
        g_lastSkipGlowsVer = g_glowsVersion;
        g_lastSkipPersonaVer = g_personaVersion;
        SyncSkipModelCombine();
    }
    if (!g_nativeInvReady) return;
    uint8_t* inv = LocalPlayerInventory();
    if (!inv) return;

    if (!g_injected) {
        if (ReadAt<uint8_t>(inv, off::inventory::kInvGotCache) != 0) {
            void* soCache = ReadAt<void*>(inv, off::inventory::kInvSoCache);
            if (soCache) {
                InjectVirtualInventory(inv, soCache, true);
                if (g_injected && g_uiEngine && g_loopPanels[kind] && g_OrigRunScript) {
                    static int runs = 0;
                    std::string name = "dota_skins_inv_ready_" + std::to_string(++runs) + ".js";
                    t_inOurScript = true;
                    g_OrigRunScript(g_uiEngine, g_loopPanels[kind],
                                    "$.DispatchEvent('DOTALoadoutChanged');", name.c_str(), 0);
                    t_inOurScript = false;
                }
            }
        }
        return;
    }

    if (g_lastSyncedPersonaVer != g_personaVersion) {
        g_lastSyncedPersonaVer = g_personaVersion;
        VirtualInventorySyncPreset(inv);
    }
    if (g_lastSyncedSocketVer != g_socketConfigVersion) {
        g_lastSyncedSocketVer = g_socketConfigVersion;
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
        if ((ReadAt<uint8_t>(obj, off::inventory::kEconItemBitFlags) & 0x01u) &&
            ReadAt<uint16_t>(obj, off::inventory::kEconItemEqClass) == static_cast<uint16_t>(hero) &&
            ReadAt<uint16_t>(obj, off::inventory::kEconItemEqSlot) == static_cast<uint16_t>(slot)) {
            return static_cast<int>(ReadAt<uint32_t>(obj, off::inventory::kEconItemDef));
        }
    }
    return 0;
}

}  // namespace dsl
