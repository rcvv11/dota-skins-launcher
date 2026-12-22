#pragma once

#include "types.h"

namespace dsl {

// --- Shared engine pointers & entity state ---
extern void** g_entityList;
extern const Section* g_clientRdata;
extern const Section* g_clientData;
extern ItemHostOffsets g_ih;
extern int g_unitNameOffset;
extern std::atomic<int> g_heroIndex;
std::string GetHeroUnit();
void SetHeroUnit(const std::string& unit);
extern WorldScan* g_tickScan;
extern std::atomic<LONG> g_itemHostsReady;
extern int g_attrManagerOffset;
extern int g_attrItemOffset;
extern int g_viewDefOffset;
extern int g_viewStyleOffset;
extern int g_hiddenByCombinerOffset;
extern int g_isOriginalOffset;
extern uint32_t g_refreshVisualsSlot;
using SetWearableStyleFn = bool (*)(void* wearable, uint8_t style);
using SetHiddenByCombinerFn = void (*)(void* wearable, bool hidden);
extern SetWearableStyleFn g_SetWearableStyle;
extern SetHiddenByCombinerFn g_SetHiddenByCombiner;
using SkeletonSetModelFn = void (*)(void* skeleton, void* binding);
extern SkeletonSetModelFn g_SkeletonSetModel;

// --- pe_scan.cpp ---
inline bool InSection(const Section& sec, const void* ptr, size_t len = 1) {
    if (!sec.start || !ptr || len > sec.size) return false;
    const auto base = reinterpret_cast<uintptr_t>(sec.start);
    const auto addr = reinterpret_cast<uintptr_t>(ptr);
    return addr >= base && (addr - base) <= (sec.size - len);
}

inline void InvalidateTickScan() {
    if (g_tickScan) {
        g_tickScan->entitiesValid = false;
        g_tickScan->modelsValid = false;
    }
}

bool ModuleSection(HMODULE mod, const char* name, Section& out);
uint8_t* FindString(const Section& rdata, const char* s, bool prefix = false);
uint8_t* FindRipRef(const Section& text, const uint8_t* target);
uint8_t* FindCallTo(const Section& text, const uint8_t* target);
uint8_t* FunctionStart(uint8_t* p, size_t limit = 0x1000);
uint8_t* CallAfter(uint8_t* from, size_t len, const uint8_t* pattern, size_t n);
const uint8_t* const* FindVtableByRttiOffset(const uint8_t* base, const Section& text,
                                             const Section& rdata, const Section& data,
                                             const char* typeName, uint32_t wantOffset);
const uint8_t* const* FindVtableByRtti(const uint8_t* base, const Section& text,
                                       const Section& rdata, const Section& data, const char* typeName);
void ReadSchemaOffsets(const Section& rdata, const Section& data, SchemaField* want, size_t n);
int ReadSchemaClassSize(const Section& rdata, const Section& data, const char* cls);
uint8_t* FindMasked(const Section& text, const char* sig);
uint8_t* FindWild(const Section& s, const char* pattern, uint8_t* from = nullptr);
bool HasBytes(const uint8_t* from, size_t len, const uint8_t* pattern, size_t n);
uint8_t* BindingImpl(const Section& text, const Section& rdata, const char* name);
uint8_t* CallIn(uint8_t* from, size_t len, const uint8_t* pattern, size_t n);
void* EntityByIndex(int index);
EntityRef EntityRefAt(int index);
bool EntityRefCurrent(const EntityRef& ref);
int EntityIndexOf(const uint8_t* ent);
bool PlausiblePtr(const void* p);
bool IsReadableMem(const void* p, size_t size);
bool IsA(const void* obj, const char* cls, std::unordered_map<const void*, bool>& seen);

inline bool CachedIsA(const void* obj, const char* cls, std::unordered_map<const void*, bool>& seen, SRWLOCK& lock) {
    if (!PlausiblePtr(obj)) return false;
    const uint8_t* vt = ReadAt<const uint8_t*>(obj, 0);
    if (!PlausiblePtr(vt)) return false;
    {
        SharedLock guard(lock);
        auto it = seen.find(vt);
        if (it != seen.end()) return it->second;
    }
    UniqueLock guard(lock);
    return IsA(obj, cls, seen);
}
std::string ModelOf(const uint8_t* ent, const uint8_t** nodeOut);
void BuildWorldScan(WorldScan& out);
ModelRef CaptureModelRef(const EntityRef& entity);
bool ModelRefCurrent(const ModelRef& ref);
const char* UnitNameOf(const void* npc);
const char* DesignerNameOf(const uint8_t* ent);

template <typename Fn>
inline void ForEachRawWorldEntity(Fn&& fn) {
    uint8_t** chunks = g_entityList ? reinterpret_cast<uint8_t**>(*g_entityList) : nullptr;
    for (int c = 0; chunks && c < 64; c++) {
        uint8_t* chunk = chunks[c];
        if (!chunk) continue;
        for (int i = 0; i < 512; i++) {
            uint8_t* e = chunk + static_cast<size_t>(i) * off::entity::kChunkStride;
            const uint8_t* ent = ReadAt<const uint8_t*>(e, off::entity::kIdentityEntity);
            uint32_t handle = ReadAt<uint32_t>(e, off::entity::kIdentityHandle);
            int index = c * 512 + i;
            if (!ent || static_cast<int>(handle & 0x7fff) != index) continue;
            fn(index, handle, ent);
        }
    }
}

template <typename Fn>
inline void ForEachWorldEntity(Fn&& fn) {
    if (g_tickScan && g_tickScan->entitiesValid) {
        for (const auto& se : g_tickScan->entities) {
            if (!EntityRefCurrent({const_cast<uint8_t*>(se.ent), se.handle})) continue;
            fn(se.index, se.handle, se.ent);
        }
        return;
    }
    ForEachRawWorldEntity(std::forward<Fn>(fn));
}

template <typename Fn>
inline void ForEachWorldModel(Fn&& fn) {
    if (g_tickScan && g_tickScan->modelsValid) {
        for (const auto& m : g_tickScan->models) {
            if (!EntityRefCurrent({const_cast<uint8_t*>(m.ent), m.handle})) continue;
            fn(m.index, m.handle, m.ent, m.node, m.model);
        }
        return;
    }
    ForEachRawWorldEntity([&](int index, uint32_t handle, const uint8_t* ent) {
        const uint8_t* node = nullptr;
        std::string model = ModelOf(ent, &node);
        if (model.empty() || !node) return;
        fn(index, handle, ent, node, model);
    });
}

}  // namespace dsl
