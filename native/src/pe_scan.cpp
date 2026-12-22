#include "state.h"
#include "offsets.h"

#include <algorithm>
#include <cstdlib>
#include <cstring>

namespace dsl {

void** g_entityList = nullptr;
const Section* g_clientRdata = nullptr;
const Section* g_clientData = nullptr;
ItemHostOffsets g_ih{};
int g_unitNameOffset = -1;
std::atomic<int> g_heroIndex{-1};
static Locked<std::string> g_heroUnit;

std::string GetHeroUnit() {
    return *g_heroUnit.Read();
}

void SetHeroUnit(const std::string& unit) {
    *g_heroUnit.Write() = unit;
}
SkeletonSetModelFn g_SkeletonSetModel = nullptr;
WorldScan* g_tickScan = nullptr;
std::atomic<LONG> g_itemHostsReady{0};
int g_attrManagerOffset = -1;
int g_attrItemOffset = -1;
int g_viewDefOffset = -1;
int g_viewStyleOffset = -1;
int g_hiddenByCombinerOffset = -1;
int g_isOriginalOffset = -1;
uint32_t g_refreshVisualsSlot = 0;
SetWearableStyleFn g_SetWearableStyle = nullptr;
SetHiddenByCombinerFn g_SetHiddenByCombiner = nullptr;

bool ModuleSection(HMODULE mod, const char* name, Section& out) {
    if (!mod || !name) return false;
    auto* base = reinterpret_cast<uint8_t*>(mod);
    auto* dos = reinterpret_cast<IMAGE_DOS_HEADER*>(base);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew <= 0) return false;
    auto* nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return false;
    auto* sec = IMAGE_FIRST_SECTION(nt);
    for (int i = 0; i < nt->FileHeader.NumberOfSections; i++, sec++) {
        if (strncmp(reinterpret_cast<const char*>(sec->Name), name, 8) == 0) {
            out.start = base + sec->VirtualAddress;
            out.size = sec->Misc.VirtualSize;
            return true;
        }
    }
    return false;
}

uint8_t* FindString(const Section& rdata, const char* s, bool prefix) {
    const size_t n = strlen(s) + (prefix ? 0 : 1);
    for (size_t i = 1; i + n <= rdata.size; i++) {
        if (rdata.start[i - 1] == 0 && memcmp(rdata.start + i, s, n) == 0) {
            return rdata.start + i;
        }
    }
    return nullptr;
}

uint8_t* FindRipRef(const Section& text, const uint8_t* target) {
    if (!target) return nullptr;
    for (size_t i = 0; i + 7 <= text.size; i++) {
        uint8_t* p = text.start + i;
        if ((p[0] == 0x48 || p[0] == 0x4C) && (p[1] == 0x8D || p[1] == 0x8B) && (p[2] & 0xC7) == 0x05 &&
            p + 7 + ReadAt<int32_t>(p, 3) == target) {
            return p;
        }
    }
    return nullptr;
}

uint8_t* FindCallTo(const Section& text, const uint8_t* target) {
    if (!target) return nullptr;
    for (size_t i = 0; i + 5 <= text.size; i++) {
        uint8_t* p = text.start + i;
        if (p[0] == 0xE8 && p + 5 + ReadAt<int32_t>(p, 1) == target) return p;
    }
    return nullptr;
}

static bool IsReadableProtect(DWORD protect) {
    if (protect & (PAGE_GUARD | PAGE_NOACCESS)) return false;
    const DWORD access = protect & 0xFF;
    return access == PAGE_READONLY || access == PAGE_READWRITE ||
           access == PAGE_WRITECOPY || access == PAGE_EXECUTE_READ ||
           access == PAGE_EXECUTE_READWRITE || access == PAGE_EXECUTE_WRITECOPY;
}

uint8_t* FunctionStart(uint8_t* p, size_t limit) {
    if (!p || limit == 0) return nullptr;
    MEMORY_BASIC_INFORMATION mbi{};
    if (!VirtualQuery(p, &mbi, sizeof(mbi)) || !mbi.BaseAddress ||
        mbi.State != MEM_COMMIT || !IsReadableProtect(mbi.Protect)) {
        return nullptr;
    }
    const uintptr_t pAddr = reinterpret_cast<uintptr_t>(p);
    const uintptr_t wantFloor = (pAddr > limit) ? (pAddr - limit) : 0;
    const uintptr_t allocBase = reinterpret_cast<uintptr_t>(mbi.AllocationBase);
    const uintptr_t targetPageFloor = std::max(wantFloor >= 2 ? wantFloor - 2 : 0, allocBase);
    uintptr_t readableBase = reinterpret_cast<uintptr_t>(mbi.BaseAddress);
    // VirtualQuery rounds mbi.BaseAddress down to p's 4 KB page; walk preceding
    // committed readable pages in the same allocation so cross-page functions resolve.
    constexpr uintptr_t kPageSize = 4096;
    while (readableBase > targetPageFloor && readableBase >= allocBase + kPageSize) {
        const uintptr_t prevPage = readableBase - kPageSize;
        MEMORY_BASIC_INFORMATION prev{};
        if (!VirtualQuery(reinterpret_cast<void*>(prevPage), &prev, sizeof(prev)) ||
            prev.State != MEM_COMMIT || !IsReadableProtect(prev.Protect)) {
            break;
        }
        readableBase = prevPage;
    }
    const uintptr_t minAddr = readableBase + 2;
    if (pAddr >= minAddr) {
        const uintptr_t floor = std::max(wantFloor, minAddr);
        for (uint8_t* q = p; reinterpret_cast<uintptr_t>(q) >= floor; q--) {
            if (q[-1] == 0xCC && q[-2] == 0xCC && q[0] != 0xCC) return q;
        }
    }
    // Fallback for functions further than `limit` from CC CC padding or with <2 pad bytes.
    // Unwind UNW_FLAG_CHAININFO chains so split unwind regions resolve to the function entry.
    DWORD64 imageBase = 0;
    if (PRUNTIME_FUNCTION rf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(p), &imageBase, nullptr)) {
        constexpr uint8_t kUnwFlagChainInfo = 0x4;
        const RUNTIME_FUNCTION* cur = rf;
        for (int hops = 0; hops < 16 && imageBase && cur && cur->UnwindData; hops++) {
            const auto* info = reinterpret_cast<const uint8_t*>(imageBase + cur->UnwindData);
            if (!IsReadableMem(info, 4)) break;
            if (((info[0] >> 3) & kUnwFlagChainInfo) == 0) break;
            const uint32_t alignedCodes = (static_cast<uint32_t>(info[2]) + 1u) & ~1u;
            const uint8_t* chainPtr = info + 4 + static_cast<size_t>(alignedCodes) * 2;
            if (!IsReadableMem(chainPtr, sizeof(RUNTIME_FUNCTION))) break;
            cur = reinterpret_cast<const RUNTIME_FUNCTION*>(chainPtr);
        }
        if (imageBase && cur && cur->BeginAddress) {
            return reinterpret_cast<uint8_t*>(imageBase + cur->BeginAddress);
        }
    }
    return nullptr;
}

uint8_t* CallAfter(uint8_t* from, size_t len, const uint8_t* pattern, size_t n) {
    if (!from || !pattern || n == 0 || n > SIZE_MAX - 4 || len < n + 4) return nullptr;
    for (size_t i = 0; i + n + 4 <= len; i++) {
        uint8_t* p = from + i;
        if (memcmp(p, pattern, n) == 0) return p + n + 4 + ReadAt<int32_t>(p, n);
    }
    return nullptr;
}

const uint8_t* const* FindVtableByRttiOffset(const uint8_t* base, const Section& text,
                                             const Section& rdata, const Section& data,
                                             const char* typeName, uint32_t wantOffset) {
    if (!base || !typeName || !typeName[0]) return nullptr;
    const uint8_t* name = FindString(data, typeName);
    if (!name || name < data.start + 0x10) return nullptr;
    const uint8_t* td = name - 0x10;
    const int32_t tdRva = static_cast<int32_t>(td - base);
    const uint8_t* col = nullptr;
    for (size_t i = 0; i + 0x18 <= rdata.size; i += 4) {
        const uint8_t* p = rdata.start + i;
        if (ReadAt<uint32_t>(p, 0) == 1 && ReadAt<uint32_t>(p, 4) == wantOffset && ReadAt<uint32_t>(p, 8) == 0 &&
            ReadAt<int32_t>(p, 0x0C) == tdRva && ReadAt<int32_t>(p, 0x14) == static_cast<int32_t>(p - base)) {
            if (col) return nullptr;
            col = p;
        }
    }
    if (!col) return nullptr;
    for (size_t i = 0; i + 16 <= rdata.size; i += 8) {
        if (ReadAt<const uint8_t*>(rdata.start, i) != col) continue;
        const auto* vt = reinterpret_cast<const uint8_t* const*>(rdata.start + i + 8);
        if (vt[0] >= text.start && vt[0] < text.start + text.size) return vt;
    }
    return nullptr;
}

const uint8_t* const* FindVtableByRtti(const uint8_t* base, const Section& text,
                                       const Section& rdata, const Section& data, const char* typeName) {
    return FindVtableByRttiOffset(base, text, rdata, data, typeName, 0);
}

void ReadSchemaOffsets(const Section& rdata, const Section& data, SchemaField* want, size_t n) {
    const uint8_t* rlo = rdata.start;
    const uint8_t* rhi = rdata.start + rdata.size;
    const uint8_t* dlo = data.start;
    const uint8_t* dhi = data.start + data.size;
    for (size_t i = 0; i + 0x30 <= data.size; i += 8) {
        const uint8_t* h = data.start + i;
        const uint8_t* name = ReadAt<const uint8_t*>(h, 0);
        if (name < rlo || name >= rhi) continue;
        const int32_t size = ReadAt<int32_t>(h, 0x18);
        const uint16_t count = ReadAt<uint16_t>(h, 0x1C);
        const uint8_t* fields = ReadAt<const uint8_t*>(h, 0x28);
        if (size <= 0 || size > 0x100000 || count == 0 || count > 4096) continue;
        if (fields < dlo || fields + static_cast<size_t>(count) * 0x20 > dhi) continue;
        for (size_t w = 0; w < n; w++) {
            if (*want[w].out >= 0 || strcmp(reinterpret_cast<const char*>(name), want[w].cls) != 0) continue;
            for (uint16_t f = 0; f < count; f++) {
                const uint8_t* fname = ReadAt<const uint8_t*>(fields, static_cast<size_t>(f) * 0x20);
                if (fname >= rlo && fname < rhi && strcmp(reinterpret_cast<const char*>(fname), want[w].field) == 0) {
                    *want[w].out = ReadAt<int32_t>(fields, static_cast<size_t>(f) * 0x20 + 0x10);
                    break;
                }
            }
        }
    }
}

int ReadSchemaClassSize(const Section& rdata, const Section& data, const char* cls) {
    if (!cls || !cls[0]) return -1;
    const uint8_t* rlo = rdata.start;
    const uint8_t* rhi = rdata.start + rdata.size;
    const uint8_t* dlo = data.start;
    const uint8_t* dhi = data.start + data.size;
    for (size_t i = 0; i + 0x30 <= data.size; i += 8) {
        const uint8_t* h = data.start + i;
        const uint8_t* name = ReadAt<const uint8_t*>(h, 0);
        if (name < rlo || name >= rhi) continue;
        const int32_t size = ReadAt<int32_t>(h, 0x18);
        const uint16_t count = ReadAt<uint16_t>(h, 0x1C);
        const uint8_t* fields = ReadAt<const uint8_t*>(h, 0x28);
        if (size <= 0 || size > 0x100000 || count == 0 || count > 4096) continue;
        if (fields < dlo || fields + static_cast<size_t>(count) * 0x20 > dhi) continue;
        if (strcmp(reinterpret_cast<const char*>(name), cls) == 0) return size;
    }
    return -1;
}

namespace {
std::vector<int> ParseHexPattern(const char* sig) {
    std::vector<int> bytes;
    if (!sig) return bytes;
    for (const char* c = sig; *c;) {
        if (*c == ' ') { c++; continue; }
        if (c[0] == '?') { bytes.push_back(-1); c += c[1] == '?' ? 2 : 1; continue; }
        if (!c[1]) break;
        char hex[3] = {c[0], c[1], '\0'};
        bytes.push_back(static_cast<int>(strtoul(hex, nullptr, 16)));
        c += 2;
    }
    return bytes;
}
}  // namespace

uint8_t* FindMasked(const Section& text, const char* sig) {
    std::vector<int> bytes = ParseHexPattern(sig);
    if (bytes.empty()) return nullptr;
    uint8_t* found = nullptr;
    for (size_t i = 0; i + bytes.size() <= text.size; i++) {
        size_t k = 0;
        while (k < bytes.size() && (bytes[k] < 0 || text.start[i + k] == bytes[k])) k++;
        if (k < bytes.size()) continue;
        if (found) return nullptr;
        found = text.start + i;
    }
    return found;
}

uint8_t* FindWild(const Section& s, const char* pattern, uint8_t* from) {
    std::vector<int> bytes = ParseHexPattern(pattern);
    if (bytes.empty()) return nullptr;
    size_t i = (from && from >= s.start) ? static_cast<size_t>(from - s.start) : 0;
    for (; i + bytes.size() <= s.size; i++) {
        size_t k = 0;
        while (k < bytes.size() && (bytes[k] < 0 || s.start[i + k] == bytes[k])) k++;
        if (k == bytes.size()) return s.start + i;
    }
    return nullptr;
}

bool HasBytes(const uint8_t* from, size_t len, const uint8_t* pattern, size_t n) {
    for (size_t i = 0; from && i + n <= len; i++) {
        if (memcmp(from + i, pattern, n) == 0) return true;
    }
    return false;
}

uint8_t* BindingImpl(const Section& text, const Section& rdata, const char* name) {
    const uint8_t* s = FindString(rdata, name);
    for (size_t i = 0; s && i + 7 <= text.size; i++) {
        uint8_t* p = text.start + i;
        if (!((p[0] == 0x48 || p[0] == 0x4C) && p[1] == 0x8D && (p[2] & 0xC7) == 0x05 &&
              p + 7 + ReadAt<int32_t>(p, 3) == s)) {
            continue;
        }
        if (i < 7) continue;
        uint8_t* floor = (i >= 0x28) ? (p - 0x28) : text.start;
        for (uint8_t* q = p - 7; q >= floor; q--) {
            if (q[0] != 0x48 || q[1] != 0x8D || q[2] != 0x05) continue;
            uint8_t* impl = q + 7 + ReadAt<int32_t>(q, 3);
            if (impl >= text.start && impl < text.start + text.size) return impl;
            break;
        }
    }
    return nullptr;
}

uint8_t* CallIn(uint8_t* from, size_t len, const uint8_t* pattern, size_t n) {
    return from ? CallAfter(from, len, pattern, n) : nullptr;
}

void* EntityByIndex(int index) {
    if (!g_entityList || index < 0) return nullptr;
    auto** chunks = reinterpret_cast<uint8_t**>(*g_entityList);
    if (!chunks) return nullptr;
    const int c = index >> 9;
    if (c > 0x3f || !chunks[c]) return nullptr;
    uint8_t* e = chunks[c] + static_cast<size_t>(index & 0x1ff) * off::entity::kChunkStride;
    if ((ReadAt<uint32_t>(e, off::entity::kIdentityHandle) & 0x7fff) != static_cast<uint32_t>(index)) {
        return nullptr;
    }
    return ReadAt<void*>(e, off::entity::kIdentityEntity);
}

EntityRef EntityRefAt(int index) {
    if (!g_entityList || index < 0 || index >= 0x8000) return {};
    auto** chunks = reinterpret_cast<uint8_t**>(*g_entityList);
    if (!chunks || !chunks[index >> 9]) return {};
    const uint8_t* entry = chunks[index >> 9] + static_cast<size_t>(index & 0x1ff) * off::entity::kChunkStride;
    const uint32_t handle = ReadAt<uint32_t>(entry, off::entity::kIdentityHandle);
    if ((handle & 0x7fff) != static_cast<uint32_t>(index)) return {};
    return {ReadAt<void*>(entry, off::entity::kIdentityEntity), handle};
}

bool EntityRefCurrent(const EntityRef& ref) {
    if (!ref.ent || ref.handle == 0xFFFFFFFFu) return false;
    EntityRef now = EntityRefAt(static_cast<int>(ref.handle & 0x7fff));
    return now.ent == ref.ent && now.handle == ref.handle;
}

int EntityIndexOf(const uint8_t* ent) {
    if (!ent || g_ih.entity < 0) return -1;
    const uint8_t* id = ReadAt<const uint8_t*>(ent, static_cast<size_t>(g_ih.entity));
    return id ? static_cast<int>(ReadAt<uint32_t>(id, off::entity::kIdentityHandle) & 0x7fff) : -1;
}

bool PlausiblePtr(const void* p) {
    const uintptr_t v = reinterpret_cast<uintptr_t>(p);
    return v >= 0x10000ULL && v < 0x00007FFFFFFFFFFFULL;
}

bool IsReadableMem(const void* p, size_t size) {
    if (!PlausiblePtr(p) || size == 0) return false;
    const uintptr_t addr = reinterpret_cast<uintptr_t>(p);
    if (addr + size < addr) return false;
    MEMORY_BASIC_INFORMATION mbi{};
    if (!VirtualQuery(p, &mbi, sizeof(mbi))) return false;
    if (mbi.State != MEM_COMMIT || !IsReadableProtect(mbi.Protect)) return false;
    const uintptr_t end = reinterpret_cast<uintptr_t>(mbi.BaseAddress) + mbi.RegionSize;
    return (addr + size) <= end;
}

bool IsA(const void* obj, const char* cls, std::unordered_map<const void*, bool>& seen) {
    if (!PlausiblePtr(obj)) return false;
    const uint8_t* vt = ReadAt<const uint8_t*>(obj, 0);
    if (!PlausiblePtr(vt)) return false;
    auto it = seen.find(vt);
    if (it != seen.end()) return it->second;
    bool is = false;
    const uint8_t* col = IsReadableMem(vt - 8, 8) ? ReadAt<const uint8_t*>(vt - 8, 0) : nullptr;
    if (col && IsReadableMem(col, 0x18) && ReadAt<uint32_t>(col, 0) == 1) {
        const uint8_t* base = col - ReadAt<int32_t>(col, 0x14);
        const uint8_t* hier = base + ReadAt<int32_t>(col, 0x10);
        if (IsReadableMem(hier, 0x10)) {
            const uint32_t n = ReadAt<uint32_t>(hier, 8);
            const auto* bases = reinterpret_cast<const int32_t*>(base + ReadAt<int32_t>(hier, 0x0C));
            for (uint32_t i = 0; i < n && i < 64 && IsReadableMem(bases + i, 4); i++) {
                const uint8_t* bcd = base + bases[i];
                if (!IsReadableMem(bcd, 4)) break;
                const char* name = reinterpret_cast<const char*>(base + ReadAt<int32_t>(bcd, 0) + 0x10);
                if (IsReadableMem(name, 1) && strcmp(name, cls) == 0) {
                    is = true;
                    break;
                }
            }
        }
    }
    seen.emplace(vt, is);
    return is;
}

std::string ModelOf(const uint8_t* ent, const uint8_t** nodeOut) {
    if (!ent || !g_itemHostsReady || g_ih.body < 0 || g_ih.sceneNode < 0 ||
        g_ih.skeleton < 0 || g_ih.modelState < 0 || g_ih.modelName < 0) {
        return {};
    }
    thread_local std::unordered_map<const void*, bool> entities, skeletons;
    thread_local std::unordered_map<const char*, std::pair<std::string, std::string>> modelCache;
    if (!IsA(ent, ".?AVC_BaseEntity@@", entities)) return {};
    const uint8_t* body = ReadAt<const uint8_t*>(ent, static_cast<size_t>(g_ih.body));
    if (!PlausiblePtr(body)) return {};
    const uint8_t* node = ReadAt<const uint8_t*>(body, static_cast<size_t>(g_ih.sceneNode));
    if (!PlausiblePtr(node) || node != body + g_ih.skeleton || !IsA(node, ".?AVCSkeletonInstance@@", skeletons)) {
        return {};
    }
    if (nodeOut) *nodeOut = node;
    const size_t nameOff = static_cast<size_t>(g_ih.modelState + g_ih.modelName);
    const char* name = ReadAt<const char*>(node, nameOff);
    if (!PlausiblePtr(name) || !name[0]) return {};
    auto cached = modelCache.find(name);
    if (cached != modelCache.end() && strcmp(cached->second.first.c_str(), name) == 0) {
        return cached->second.second;
    }
    std::string raw(name, strnlen(name, 260));
    std::string model = Normalize(raw);
    if (model.size() > 2 && model.compare(model.size() - 2, 2, "_c") == 0) model.resize(model.size() - 2);
    if (model.compare(0, kOwnPrefixLen, kOwnPrefix) == 0) model.erase(0, kOwnPrefixLen);
    if (modelCache.size() >= 2048) modelCache.clear();
    modelCache[name] = {std::move(raw), model};
    return model;
}

void BuildWorldScan(WorldScan& out) {
    out.entities.clear();
    out.models.clear();
    out.entitiesValid = false;
    out.modelsValid = false;
    if (!g_itemHostsReady || !g_entityList) return;
    ForEachRawWorldEntity([&](int index, uint32_t handle, const uint8_t* ent) {
        out.entities.push_back({index, handle, ent});
        const uint8_t* node = nullptr;
        std::string model = ModelOf(ent, &node);
        if (!model.empty() && node) {
            out.models.push_back({index, handle, ent, node, std::move(model)});
        }
    });
    out.entitiesValid = true;
    out.modelsValid = true;
}

ModelRef CaptureModelRef(const EntityRef& entity) {
    if (!EntityRefCurrent(entity)) return {};
    ModelRef ref;
    ref.entity = entity;
    ref.model = ModelOf(static_cast<const uint8_t*>(entity.ent), &ref.node);
    if (ref.model.empty() || !ref.node) return {};
    if (g_ih.modelHandle >= 0) {
        ref.binding = ReadAt<void*>(ref.node, static_cast<size_t>(g_ih.modelState + g_ih.modelHandle));
        if (!PlausiblePtr(ref.binding) || !ReadAt<void*>(ref.binding, 0)) {
            return {};
        }
    }
    return ref;
}

bool ModelRefCurrent(const ModelRef& ref) {
    if (!ref.node || !EntityRefCurrent(ref.entity)) return false;
    ModelRef now = CaptureModelRef(ref.entity);
    return now.node == ref.node && now.model == ref.model && now.binding == ref.binding;
}

const char* UnitNameOf(const void* npc) {
    if (!PlausiblePtr(npc) || g_unitNameOffset < 0) return nullptr;
    const char* s = ReadAt<const char*>(npc, static_cast<size_t>(g_unitNameOffset));
    return PlausiblePtr(s) ? s : nullptr;
}

const char* DesignerNameOf(const uint8_t* ent) {
    if (!PlausiblePtr(ent) || g_ih.entity < 0 || g_ih.designerName < 0) return nullptr;
    const uint8_t* id = ReadAt<const uint8_t*>(ent, static_cast<size_t>(g_ih.entity));
    if (!PlausiblePtr(id)) return nullptr;
    const char* name = ReadAt<const char*>(id, static_cast<size_t>(g_ih.designerName));
    return PlausiblePtr(name) ? name : nullptr;
}

}  // namespace dsl
