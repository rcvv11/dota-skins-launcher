#include "inventory_internal.h"
#include "gc_proto.h"
#include "offsets.h"

#include <set>
#include <string>
#include <vector>

namespace dsl {

namespace {

// GC message IDs (without protobuf high bit 0x80000000).
constexpr uint32_t kMsgAdjustItemEquippedState = 1059;
constexpr uint32_t kMsgClientToGCEquipItems    = 2569;
constexpr uint32_t kMsgClientToGCSetItemStyle  = 2577;

thread_local bool* t_sendAndWaitHandled = nullptr;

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

    std::vector<std::pair<std::string, ULONGLONG>> pendingPicks;
    pendingPicks.reserve(changes.size());
    bool anyQuick = false;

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
        if (item) NotifyItemUpdated(inv, def, item);
        if (def && prevClass > 0 && prevSlot < off::loadout::kMaxSlots &&
            !equippingSlots.count({prevClass, prevSlot})) {
            const ULONGLONG itemTick = NextPickTick();
            QuickUnequipSlot(static_cast<int>(prevClass), static_cast<int>(prevSlot), static_cast<int>(def), itemTick);
            std::string payload = std::to_string(def) + "|@unequip";
            pendingPicks.emplace_back(std::move(payload), itemTick);
            Log("[*] Native unequip: item %u (hero %u slot %u)", def, prevClass, prevSlot);
        }
    }

    // 2. Handle equips.
    for (const auto& ch : changes) {
        if (IsEmptyItemId(ch.itemId) || ch.newClass == 0 || ch.newSlot >= off::loadout::kMaxSlots) continue;
        const uint32_t def = FindDefInTypeCache(inv, ch.itemId);
        if (!def) continue;

        uint8_t* displaced = nullptr;
        uint32_t displacedDef = 0;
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
                    displacedDef = kv.first;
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
        if (displaced) NotifyItemUpdated(inv, displacedDef, displaced);
        if (target) NotifyItemUpdated(inv, def, target);

        const ULONGLONG itemTick = NextPickTick();
        const bool isPersona = IsPersonaSlotForDef(static_cast<int>(ch.newClass), static_cast<int>(ch.newSlot), def);
        std::string payload = std::to_string(def) + "|@style=" + std::to_string(style);
        if (isPersona) payload += "\t@persona=1";
        anyQuick |= QuickEquipped(payload.c_str(), itemTick, nullptr, false);
        pendingPicks.emplace_back(std::move(payload), itemTick);
        Log("[*] Native equip: item %u style %u (hero %u slot %u%s)",
            def, style, ch.newClass, ch.newSlot, isPersona ? ", persona" : "");
    }

    if (!pendingPicks.empty()) RecordPicksBatch(pendingPicks);
    if (anyQuick) NotifyQuickEquippedBatch();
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
    if (item) NotifyItemUpdated(inv, def, item);

    const ULONGLONG tick = NextPickTick();
    const bool isPersona = equipped && IsPersonaSlotForDef(static_cast<int>(eqClass), static_cast<int>(eqSlot), def);
    std::string payload = std::to_string(def) + "|@style=" + std::to_string(style);
    if (isPersona) payload += "\t@persona=1";
    QuickEquipped(payload.c_str(), tick);
    RecordPick(payload.c_str(), tick);
    Log("[*] Native style: item %u -> style %u", def, style);
}

}  // namespace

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

    if (GcPacketLeaksVirtualId(isProto, pubData, cubData)) {
        Log("[!] GC firewall blocked msg %u (%u bytes) referencing virtual item or malformed framing", msgId, cubData);
        return false;
    }

    return g_OrigBSendMessage(gcClient, unMsgType, pubData, cubData);
}

}  // namespace dsl