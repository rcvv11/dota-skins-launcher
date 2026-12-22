#include "gc_proto.h"

#include <cstring>

namespace dsl {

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

bool ProtoContainsVirtualId(const uint8_t* data, size_t len, int depth) {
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
                RawContainsVirtualId(sub, n) ||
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

bool GcPacketLeaksVirtualId(bool isProto, const uint8_t* pubData, uint32_t cubData) {
    if (cubData == 0) return false;
    if (!pubData) return true;  // fail closed on null pointer with non-zero length
    if (!isProto) return RawContainsVirtualId(pubData, cubData);
    if (cubData < 8) return true;  // fail closed on truncated proto header

    uint32_t hl = 0;
    memcpy(&hl, pubData + 4, sizeof(hl));
    if (8ull + hl > cubData) return true;  // fail closed on overflowing header length

    const uint8_t* hdr = pubData + 8;
    const uint8_t* body = pubData + 8 + hl;
    const size_t bodyLen = cubData - 8 - hl;
    return ProtoContainsVirtualId(hdr, hl) || ProtoContainsVirtualId(body, bodyLen);
}

bool DecodeAdjustEquip(const uint8_t* data, size_t len, EquipChange& out) {
    out = {};
    if (!data && len > 0) return false;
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
    if (!data && len > 0) return false;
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

bool FilterEquipItemsBody(const uint8_t* data, size_t len,
                          bool (*keep)(const EquipChange&, void*), void* ctx,
                          std::vector<uint8_t>& outBody, size_t& outKeptCount) {
    outBody.clear();
    outKeptCount = 0;
    if (!data && len > 0) return false;
    outBody.reserve(len);
    size_t pos = 0;
    while (pos < len) {
        const size_t fieldStart = pos;
        uint64_t tag = 0;
        if (!ReadVarint(data, len, pos, tag)) return false;
        const uint32_t field = static_cast<uint32_t>(tag >> 3);
        const uint32_t wire = static_cast<uint32_t>(tag & 7u);
        if (wire == 2 && field == 1) {
            uint64_t n = 0;
            if (!ReadVarint(data, len, pos, n) || n > len - pos) return false;
            const size_t subStart = pos;
            pos += static_cast<size_t>(n);
            EquipChange ch;
            if (!DecodeAdjustEquip(data + subStart, static_cast<size_t>(n), ch)) return false;
            if (keep && keep(ch, ctx)) {
                outBody.insert(outBody.end(), data + fieldStart, data + pos);
                outKeptCount++;
            }
        } else if (wire == 0) {
            uint64_t v = 0;
            if (!ReadVarint(data, len, pos, v)) return false;
            outBody.insert(outBody.end(), data + fieldStart, data + pos);
        } else if (wire == 1) {
            if (pos + 8 > len) return false;
            pos += 8;
            outBody.insert(outBody.end(), data + fieldStart, data + pos);
        } else if (wire == 2) {
            uint64_t n = 0;
            if (!ReadVarint(data, len, pos, n) || n > len - pos) return false;
            pos += static_cast<size_t>(n);
            outBody.insert(outBody.end(), data + fieldStart, data + pos);
        } else if (wire == 5) {
            if (pos + 4 > len) return false;
            pos += 4;
            outBody.insert(outBody.end(), data + fieldStart, data + pos);
        } else {
            return false;
        }
    }
    return true;
}

bool DecodeSetItemStyle(const uint8_t* data, size_t len, uint64_t& itemId, uint32_t& styleIndex) {
    itemId = 0;
    styleIndex = 0;
    if (!data && len > 0) return false;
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

}  // namespace dsl
