#pragma once

#include <cstddef>
#include <cstdint>
#include <vector>

namespace dsl {

inline constexpr uint64_t kVirtualItemIdTag  = 0x000D510000000000ULL;
inline constexpr uint64_t kVirtualItemIdMask = 0xFFFFFFFFFF000000ULL;

inline bool IsVirtualItemId(uint64_t id) { return (id & kVirtualItemIdMask) == kVirtualItemIdTag; }
inline uint32_t VirtualItemDef(uint64_t id) { return static_cast<uint32_t>(id & 0x00FFFFFFULL); }
inline bool IsEmptyItemId(uint64_t id) { return id == 0 || id == ~0ull; }

struct EquipChange {
    uint64_t itemId = 0;
    uint32_t newClass = 0;
    uint32_t newSlot = 0xFFFFu;
    uint32_t styleIndex = 0xFFu;
};

bool ReadVarint(const uint8_t* data, size_t len, size_t& pos, uint64_t& out);
bool PackedVarintsContainVirtualId(const uint8_t* data, size_t len);
bool PackedFixed64ContainsVirtualId(const uint8_t* data, size_t len);

// Fail-closed at top level (depth == 0) and on excessive nesting (> 16).
// Inside length-delimited fields (depth > 0), checks packed varints, packed
// fixed64, and nested submessages without false-positiving on UTF-8 strings.
bool ProtoContainsVirtualId(const uint8_t* data, size_t len, int depth = 0);
bool RawContainsVirtualId(const uint8_t* data, size_t len);

// Evaluates a full GC message buffer for virtual item IDs.
// Fails closed on malformed/truncated protobuf framing (cubData < 8 or 8 + hdrLen > cubData).
bool GcPacketLeaksVirtualId(bool isProto, const uint8_t* pubData, uint32_t cubData);

bool DecodeAdjustEquip(const uint8_t* data, size_t len, EquipChange& out);
bool DecodeEquipItems(const uint8_t* data, size_t len, std::vector<EquipChange>& out);
bool FilterEquipItemsBody(const uint8_t* data, size_t len,
                          bool (*keep)(const EquipChange&, void*), void* ctx,
                          std::vector<uint8_t>& outBody, size_t& outKeptCount);
bool DecodeSetItemStyle(const uint8_t* data, size_t len, uint64_t& itemId, uint32_t& styleIndex);

}  // namespace dsl
