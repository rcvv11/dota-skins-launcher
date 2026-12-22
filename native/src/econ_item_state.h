#pragma once

#include "offsets.h"

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <utility>
#include <vector>

namespace dsl {

using EconAllocFn = void* (*)(size_t);
using EconFreeFn = void (*)(void*);

// CEconItem stores equipped (class, slot) pairs in one of two layouts:
//  - When m_pCustomData == nullptr: single inline pair at kEconItemEqClass / kEconItemEqSlot
//    gated by bit 0 of kEconItemBitFlags.
//  - When m_pCustomData != nullptr: CUtlVector<EquippedInstance_t> at m_pCustomData + kCustomEqVec
//    (inline fields are ignored by the engine whenever m_pCustomData is non-null).
inline std::vector<std::pair<uint16_t, uint16_t>> ReadEconItemAllEquipped(const uint8_t* item) {
    std::vector<std::pair<uint16_t, uint16_t>> out;
    if (!item) return out;
    const uint8_t* custom = ReadAt<const uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        const uint8_t* vec = custom + off::inventory::kCustomEqVec;
        const int32_t count = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
        const uint8_t* data = ReadAt<const uint8_t*>(vec, off::inventory::kUtlVecData);
        if (count <= 0 || count > 256 || !data) return out;
        out.reserve(static_cast<size_t>(count));
        for (int32_t i = 0; i < count; i++) {
            const size_t offBytes = static_cast<size_t>(i) * 4u;
            out.emplace_back(ReadAt<uint16_t>(data, offBytes), ReadAt<uint16_t>(data, offBytes + 2u));
        }
        return out;
    }
    if ((ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0) {
        out.emplace_back(ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass),
                         ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot));
    }
    return out;
}

inline bool ReadEconItemEquipped(const uint8_t* item, uint16_t& outClass, uint16_t& outSlot) {
    outClass = 0;
    outSlot = 0xFFFFu;
    if (!item) return false;
    const uint8_t* custom = ReadAt<const uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        const uint8_t* vec = custom + off::inventory::kCustomEqVec;
        const int32_t count = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
        const uint8_t* data = ReadAt<const uint8_t*>(vec, off::inventory::kUtlVecData);
        if (count <= 0 || count > 256 || !data) return false;
        outClass = ReadAt<uint16_t>(data, 0);
        outSlot = ReadAt<uint16_t>(data, 2);
        return true;
    }
    if ((ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) == 0) return false;
    outClass = ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass);
    outSlot = ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot);
    return true;
}

inline bool IsEconItemEquippedAt(const uint8_t* item, uint16_t heroClass, uint16_t slot) {
    if (!item) return false;
    const uint8_t* custom = ReadAt<const uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        const uint8_t* vec = custom + off::inventory::kCustomEqVec;
        const int32_t count = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
        const uint8_t* data = ReadAt<const uint8_t*>(vec, off::inventory::kUtlVecData);
        if (count <= 0 || count > 256 || !data) return false;
        for (int32_t i = 0; i < count; i++) {
            const size_t offBytes = static_cast<size_t>(i) * 4u;
            if (ReadAt<uint16_t>(data, offBytes) == heroClass &&
                ReadAt<uint16_t>(data, offBytes + 2u) == slot) {
                return true;
            }
        }
        return false;
    }
    return (ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0 &&
           ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass) == heroClass &&
           ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot) == slot;
}

inline void ClearInlineEquippedFields(uint8_t* item) {
    WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags,
                     ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & ~0x01u);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, 0);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, 0xFFFFu);
}

inline bool ClearEconItemEquipped(uint8_t* item) {
    if (!item) return false;
    uint8_t* custom = ReadAt<uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        uint8_t* vec = custom + off::inventory::kCustomEqVec;
        const int32_t count = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
        WriteAt<int32_t>(vec, off::inventory::kUtlVecCount, 0);
        ClearInlineEquippedFields(item);
        return count > 0;
    }
    const bool was = (ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0;
    ClearInlineEquippedFields(item);
    return was;
}

inline bool UnequipEconItemSlot(uint8_t* item, uint16_t heroClass, uint16_t slot) {
    if (!item) return false;
    uint8_t* custom = ReadAt<uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        uint8_t* vec = custom + off::inventory::kCustomEqVec;
        const int32_t count = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
        uint8_t* data = ReadAt<uint8_t*>(vec, off::inventory::kUtlVecData);
        ClearInlineEquippedFields(item);
        if (count <= 0 || count > 256 || !data) return false;
        int32_t writeIdx = 0;
        bool removed = false;
        for (int32_t i = 0; i < count; i++) {
            const size_t srcOff = static_cast<size_t>(i) * 4u;
            const uint16_t c = ReadAt<uint16_t>(data, srcOff);
            const uint16_t s = ReadAt<uint16_t>(data, srcOff + 2u);
            if (c == heroClass && s == slot) {
                removed = true;
                continue;
            }
            if (writeIdx != i) {
                const size_t dstOff = static_cast<size_t>(writeIdx) * 4u;
                WriteAt<uint16_t>(data, dstOff, c);
                WriteAt<uint16_t>(data, dstOff + 2u, s);
            }
            writeIdx++;
        }
        if (removed) {
            WriteAt<int32_t>(vec, off::inventory::kUtlVecCount, writeIdx);
        }
        return removed;
    }
    if ((ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags) & 0x01u) != 0 &&
        ReadAt<uint16_t>(item, off::inventory::kEconItemEqClass) == heroClass &&
        ReadAt<uint16_t>(item, off::inventory::kEconItemEqSlot) == slot) {
        ClearInlineEquippedFields(item);
        return true;
    }
    return false;
}

inline bool EnsureCustomEqCapacity(uint8_t* vec, int32_t minCap, EconAllocFn allocFn, EconFreeFn freeFn) {
    uint8_t* oldData = ReadAt<uint8_t*>(vec, off::inventory::kUtlVecData);
    const int32_t oldCap = ReadAt<int32_t>(vec, off::inventory::kUtlVecCap);
    if (oldData && oldCap >= minCap) return true;
    if (!allocFn || minCap <= 0 || minCap > 256) return false;

    const int32_t oldCount = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
    const int32_t copyCount = (oldData && oldCount > 0 && oldCount <= oldCap && oldCount <= 256) ? oldCount : 0;
    int32_t newCap = (oldCap > 0 && oldCap < 128) ? oldCap * 2 : (oldCap >= 128 ? 256 : 4);
    if (newCap < minCap) newCap = minCap;
    if (newCap > 256) newCap = 256;

    void* mem = allocFn(static_cast<size_t>(newCap) * 4u);
    if (!mem) return false;
    if (copyCount > 0) {
        std::memcpy(mem, oldData, static_cast<size_t>(copyCount) * 4u);
    }

    const uint32_t oldFlags = ReadAt<uint32_t>(vec, off::inventory::kUtlVecFlags);
    uint32_t newFlags = oldFlags & 0x3FFFFFFFu;
    if (newFlags == 0) newFlags = 1u;

    // Publish new buffer before freeing the old one so vec never holds a dangling pointer.
    WriteAt<uint8_t*>(vec, off::inventory::kUtlVecData, static_cast<uint8_t*>(mem));
    WriteAt<int32_t>(vec, off::inventory::kUtlVecCap, newCap);
    WriteAt<uint32_t>(vec, off::inventory::kUtlVecFlags, newFlags);
    if (oldData && (oldFlags & 0xC0000000u) == 0 && freeFn) {
        freeFn(oldData);
    }
    return true;
}

inline bool EquipEconItemSlot(uint8_t* item, uint16_t heroClass, uint16_t slot,
                              EconAllocFn allocFn, EconFreeFn freeFn) {
    if (!item) return false;
    uint8_t* custom = ReadAt<uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        uint8_t* vec = custom + off::inventory::kCustomEqVec;
        ClearInlineEquippedFields(item);
        int32_t count = ReadAt<int32_t>(vec, off::inventory::kUtlVecCount);
        uint8_t* data = ReadAt<uint8_t*>(vec, off::inventory::kUtlVecData);
        if (!data || count < 0 || count > 256) count = 0;
        if (data) {
            for (int32_t i = 0; i < count; i++) {
                const size_t offBytes = static_cast<size_t>(i) * 4u;
                if (ReadAt<uint16_t>(data, offBytes) == heroClass &&
                    ReadAt<uint16_t>(data, offBytes + 2u) == slot) {
                    return true;
                }
            }
        }
        if (count >= 256) return false;
        if (!EnsureCustomEqCapacity(vec, count + 1, allocFn, freeFn)) return false;
        data = ReadAt<uint8_t*>(vec, off::inventory::kUtlVecData);
        const size_t dstOff = static_cast<size_t>(count) * 4u;
        WriteAt<uint16_t>(data, dstOff, heroClass);
        WriteAt<uint16_t>(data, dstOff + 2u, slot);
        WriteAt<int32_t>(vec, off::inventory::kUtlVecCount, count + 1);
        return true;
    }
    const uint8_t bf = ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags);
    WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags, bf | 0x01u);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, heroClass);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, slot);
    return true;
}

inline bool SetEconItemEquipped(uint8_t* item, bool equipped, uint16_t heroClass, uint16_t slot,
                                EconAllocFn allocFn, EconFreeFn freeFn) {
    if (!item) return false;
    if (!equipped) {
        ClearEconItemEquipped(item);
        return true;
    }
    uint8_t* custom = ReadAt<uint8_t*>(item, off::inventory::kEconItemCustom);
    if (custom) {
        uint8_t* vec = custom + off::inventory::kCustomEqVec;
        ClearInlineEquippedFields(item);
        if (!EnsureCustomEqCapacity(vec, 1, allocFn, freeFn)) return false;
        uint8_t* data = ReadAt<uint8_t*>(vec, off::inventory::kUtlVecData);
        WriteAt<uint16_t>(data, 0, heroClass);
        WriteAt<uint16_t>(data, 2, slot);
        WriteAt<int32_t>(vec, off::inventory::kUtlVecCount, 1);
        return true;
    }
    const uint8_t bf = ReadAt<uint8_t>(item, off::inventory::kEconItemBitFlags);
    WriteAt<uint8_t>(item, off::inventory::kEconItemBitFlags, bf | 0x01u);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqClass, heroClass);
    WriteAt<uint16_t>(item, off::inventory::kEconItemEqSlot, slot);
    return true;
}

}  // namespace dsl
