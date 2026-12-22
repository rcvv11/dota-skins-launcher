#include "inventory_internal.h"
#include "econ_item_state.h"
#include "gc_proto.h"
#include "offsets.h"

#include <set>
#include <string>
#include <utility>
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
        if (IsEconItemEquippedAt(kv.second, static_cast<uint16_t>(heroClass), static_cast<uint16_t>(slot))) {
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
    struct ClearedItem {
        uint32_t def = 0;
        uint8_t* item = nullptr;
        std::vector<std::pair<uint16_t, uint16_t>> prevSlots;
    };
    for (const auto& ch : changes) {
        const bool slotClear = IsEmptyItemId(ch.itemId) && ch.newClass > 0 && ch.newSlot < off::loadout::kMaxSlots;
        const bool idClear = IsVirtualItemId(ch.itemId) && (ch.newClass == 0 || ch.newSlot >= off::loadout::kMaxSlots);
        if (!slotClear && !idClear) continue;

        std::vector<ClearedItem> cleared;
        {
            UniqueLock lock(g_invLock);
            if (slotClear) {
                const auto wantClass = static_cast<uint16_t>(ch.newClass);
                const auto wantSlot = static_cast<uint16_t>(ch.newSlot);
                for (const auto& kv : g_virtualItems) {
                    if (UnequipEconItemSlot(kv.second, wantClass, wantSlot)) {
                        cleared.push_back({kv.first, kv.second, {{wantClass, wantSlot}}});
                    }
                }
            } else {
                const uint32_t def = VirtualItemDef(ch.itemId);
                auto it = g_virtualItems.find(def);
                if (it != g_virtualItems.end()) {
                    auto prevSlots = ReadEconItemAllEquipped(it->second);
                    ClearEconItemEquipped(it->second);
                    cleared.push_back({def, it->second, std::move(prevSlots)});
                }
            }
        }
        for (const auto& cl : cleared) {
            if (cl.item) NotifyItemUpdated(inv, cl.def, cl.item);
            bool recorded = false;
            for (const auto& ps : cl.prevSlots) {
                if (ps.first == 0 || ps.second >= off::loadout::kMaxSlots) continue;
                if (equippingSlots.count({ps.first, ps.second})) continue;
                const ULONGLONG itemTick = NextPickTick();
                QuickUnequipSlot(static_cast<int>(ps.first), static_cast<int>(ps.second), static_cast<int>(cl.def), itemTick);
                if (!recorded) {
                    std::string payload = std::to_string(cl.def) + "|@unequip";
                    pendingPicks.emplace_back(std::move(payload), itemTick);
                    recorded = true;
                }
                Log("[*] Native unequip: item %u (hero %u slot %u)", cl.def, ps.first, ps.second);
            }
        }
    }

    // 2. Handle equips.
    for (const auto& ch : changes) {
        if (IsEmptyItemId(ch.itemId) || ch.newClass == 0 || ch.newSlot >= off::loadout::kMaxSlots) continue;
        const uint32_t def = FindDefInTypeCache(inv, ch.itemId);
        if (!def) continue;

        std::vector<std::pair<uint32_t, uint8_t*>> displaced;
        uint8_t* target = nullptr;
        uint8_t style = (ch.styleIndex != 0xFFu) ? static_cast<uint8_t>(ch.styleIndex) : 0;

        {
            UniqueLock lock(g_invLock);
            const auto wantClass = static_cast<uint16_t>(ch.newClass);
            const auto wantSlot = static_cast<uint16_t>(ch.newSlot);
            for (const auto& kv : g_virtualItems) {
                if (kv.first == def) continue;
                if (UnequipEconItemSlot(kv.second, wantClass, wantSlot)) {
                    displaced.emplace_back(kv.first, kv.second);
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
                    EquipEconItemSlot(target, wantClass, wantSlot, Tier0Alloc, Tier0Free);
                }
            }
        }
        for (const auto& d : displaced) NotifyItemUpdated(inv, d.first, d.second);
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
            equipped = ReadEconItemEquipped(item, eqClass, eqSlot);
        }
    }
    if (item) NotifyItemUpdated(inv, def, item);

    if (equipped) {
        const ULONGLONG tick = NextPickTick();
        const bool isPersona = IsPersonaSlotForDef(static_cast<int>(eqClass), static_cast<int>(eqSlot), def);
        std::string payload = std::to_string(def) + "|@style=" + std::to_string(style);
        if (isPersona) payload += "\t@persona=1";
        QuickEquipped(payload.c_str(), tick);
        RecordPick(payload.c_str(), tick);
    }
    Log("[*] Native style: item %u -> style %u%s", def, style, equipped ? "" : " (unequipped)");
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

struct PresetUnequip {
    uint32_t def;
    uint16_t hero;
    uint16_t slot;
};

static void EmitPresetUnequips(const std::vector<PresetUnequip>& presetUnequips) {
    if (presetUnequips.empty()) return;
    std::vector<std::pair<std::string, ULONGLONG>> pendingPicks;
    pendingPicks.reserve(presetUnequips.size());
    for (const auto& u : presetUnequips) {
        const ULONGLONG tick = NextPickTick();
        QuickUnequipSlot(static_cast<int>(u.hero), static_cast<int>(u.slot), static_cast<int>(u.def), tick);
        pendingPicks.emplace_back(std::to_string(u.def) + "|@unequip", tick);
        Log("[*] Preset unequip: item %u (hero %u slot %u)", u.def, u.hero, u.slot);
    }
    RecordPicksBatch(pendingPicks);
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
            bool anyVirtualId = ProtoContainsVirtualId(hdr, hdrLen) || ProtoContainsVirtualId(body, bodyLen);
            for (const auto& ch : changes) {
                if (IsVirtualItemId(ch.itemId)) {
                    anyVirtualId = true;
                    break;
                }
            }
            if (anyVirtualId) {
                if (msgId == kMsgClientToGCEquipItems && !changes.empty() && !ProtoContainsVirtualId(hdr, hdrLen)) {
                    // Mixed batch (e.g. Equip Set with owned + virtual items): forward real items
                    // in a stripped packet to GC while applying virtual items locally.
                    auto keepReal = [](const EquipChange& ch, void*) -> bool {
                        if (IsVirtualItemId(ch.itemId)) return false;
                        if (IsEmptyItemId(ch.itemId)) {
                            const bool validSlot = ch.newClass > 0 && ch.newSlot < off::loadout::kMaxSlots;
                            if (!validSlot) return false;
                            if (HasEquippedVirtualAt(ch.newClass, ch.newSlot) &&
                                GetRealEquippedItemDef(static_cast<int>(ch.newClass), static_cast<int>(ch.newSlot)) == 0) {
                                return false;
                            }
                        }
                        return true;
                    };
                    std::vector<uint8_t> realBody;
                    size_t keptReal = 0;
                    if (FilterEquipItemsBody(body, bodyLen, keepReal, nullptr, realBody, keptReal) &&
                        keptReal > 0 && !ProtoContainsVirtualId(realBody.data(), realBody.size())) {
                        std::vector<uint8_t> rebuilt;
                        rebuilt.reserve(8 + hdrLen + realBody.size());
                        rebuilt.insert(rebuilt.end(), pubData, pubData + 8 + hdrLen);
                        rebuilt.insert(rebuilt.end(), realBody.begin(), realBody.end());
                        if (!GcPacketLeaksVirtualId(true, rebuilt.data(), static_cast<uint32_t>(rebuilt.size()))) {
                            std::vector<EquipChange> localVirtual;
                            localVirtual.reserve(changes.size());
                            std::vector<PresetUnequip> presetUnequips;
                            uint8_t* inv = LocalPlayerInventory();
                            for (const auto& ch : changes) {
                                const bool validSlot = ch.newClass > 0 && ch.newSlot < off::loadout::kMaxSlots;
                                if (IsVirtualItemId(ch.itemId)) {
                                    localVirtual.push_back(ch);
                                } else if (IsEmptyItemId(ch.itemId)) {
                                    if (!validSlot) continue;
                                    if (HasEquippedVirtualAt(ch.newClass, ch.newSlot)) {
                                        localVirtual.push_back(ch);
                                    } else if (uint32_t presetDef = PresetEquippedDefAt(ch.newClass, ch.newSlot)) {
                                        presetUnequips.push_back({presetDef, static_cast<uint16_t>(ch.newClass), static_cast<uint16_t>(ch.newSlot)});
                                    }
                                } else if (validSlot) {
                                    if (HasEquippedVirtualAt(ch.newClass, ch.newSlot)) {
                                        localVirtual.push_back(EquipChange{0, ch.newClass, ch.newSlot, 0xFFu});
                                    } else if (uint32_t presetDef = PresetEquippedDefAt(ch.newClass, ch.newSlot)) {
                                        uint32_t realDef = FindDefInTypeCache(inv, ch.itemId);
                                        if (presetDef != realDef) {
                                            presetUnequips.push_back({presetDef, static_cast<uint16_t>(ch.newClass), static_cast<uint16_t>(ch.newSlot)});
                                        }
                                    }
                                } else {
                                    uint32_t realDef = FindDefInTypeCache(inv, ch.itemId);
                                    uint16_t pClass = 0, pSlot = 0xFFFFu;
                                    if (realDef && PresetSlotForDef(realDef, pClass, pSlot)) {
                                        presetUnequips.push_back({realDef, pClass, pSlot});
                                    }
                                }
                            }
                            EmitPresetUnequips(presetUnequips);
                            if (!localVirtual.empty()) HandleVirtualEquipBatch(localVirtual);
                            return g_OrigBSendMessage(gcClient, unMsgType, rebuilt.data(),
                                                      static_cast<uint32_t>(rebuilt.size()));
                        }
                    }
                }
                if (!changes.empty()) HandleVirtualEquipBatch(changes);
                if (waitHandled) {
                    *waitHandled = true;
                    return false;
                }
                return true;
            }

            // Packet has no virtual IDs: clear any virtual or preset item occupying the affected slots,
            // and still forward to GC whenever a real item is equipped/unequipped.
            std::vector<EquipChange> virtualClears;
            std::vector<PresetUnequip> presetUnequips;
            bool anyRealAction = false;
            uint8_t* inv = LocalPlayerInventory();

            for (const auto& ch : changes) {
                const bool validSlot = ch.newClass > 0 && ch.newSlot < off::loadout::kMaxSlots;
                if (IsEmptyItemId(ch.itemId)) {
                    if (!validSlot) continue;
                    if (HasEquippedVirtualAt(ch.newClass, ch.newSlot)) {
                        virtualClears.push_back(ch);
                        if (GetRealEquippedItemDef(static_cast<int>(ch.newClass), static_cast<int>(ch.newSlot)) != 0) {
                            anyRealAction = true;
                        }
                    } else {
                        anyRealAction = true;
                        if (uint32_t presetDef = PresetEquippedDefAt(ch.newClass, ch.newSlot)) {
                            presetUnequips.push_back({presetDef, static_cast<uint16_t>(ch.newClass), static_cast<uint16_t>(ch.newSlot)});
                        }
                    }
                } else {
                    anyRealAction = true;
                    if (validSlot) {
                        if (HasEquippedVirtualAt(ch.newClass, ch.newSlot)) {
                            virtualClears.push_back(EquipChange{0, ch.newClass, ch.newSlot, 0xFFu});
                        } else if (uint32_t presetDef = PresetEquippedDefAt(ch.newClass, ch.newSlot)) {
                            uint32_t realDef = FindDefInTypeCache(inv, ch.itemId);
                            if (presetDef != realDef) {
                                presetUnequips.push_back({presetDef, static_cast<uint16_t>(ch.newClass), static_cast<uint16_t>(ch.newSlot)});
                            }
                        }
                    } else {
                        uint32_t realDef = FindDefInTypeCache(inv, ch.itemId);
                        uint16_t pClass = 0, pSlot = 0xFFFFu;
                        if (realDef && PresetSlotForDef(realDef, pClass, pSlot)) {
                            presetUnequips.push_back({realDef, pClass, pSlot});
                        }
                    }
                }
            }

            EmitPresetUnequips(presetUnequips);
            if (!virtualClears.empty()) {
                HandleVirtualEquipBatch(virtualClears);
                if (!anyRealAction) {
                    if (waitHandled) {
                        *waitHandled = true;
                        return false;
                    }
                    return true;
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