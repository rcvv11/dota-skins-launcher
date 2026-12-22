#pragma once

#include "types.h"

namespace dsl {

extern void* g_ResourceSystem;
inline constexpr char kOwnPrefix[] = "dsl_own/";
inline constexpr size_t kOwnPrefixLen = sizeof(kOwnPrefix) - 1;

// --- resources.cpp ---
struct ResourceName {
    uint32_t length = 0;
    uint32_t alloc = 0xC00000C8u;
    char data[200] = {};
    uint64_t hash = 0;
    uint64_t type = 0;
    ~ResourceName() {
        if (g_Purge) g_Purge(this, 0);
    }
};
static_assert(sizeof(ResourceName) == 0xE0, "ResourceName layout");

using SetResourceNameFn = bool (*)(ResourceName* name, const char* path);
using BlockingLoadFn = void* (*)(void* rs, ResourceName* name, uintptr_t manifest);
using GetStatusFn = int (*)(void* rs, ResourceName* name);
using FindOrRegisterFn = void* (*)(void* rs, ResourceName* name, uintptr_t flag);
inline constexpr int kResourceResident = 3;
inline constexpr size_t kGetStatusSlot = 0x198 / 8;

inline int ResourceStatus(void* rs, ResourceName* name) {
    if (!rs || !name) return 0;
    auto status = reinterpret_cast<GetStatusFn>(ReadAt<void**>(rs, 0)[kGetStatusSlot]);
    return status(rs, name);
}

extern SRWLOCK g_loadedAsLock;
extern std::unordered_map<std::string, std::string> g_loadedAs;
extern std::atomic<LONG> g_loadedAsVersion;
extern std::atomic<LONG> g_substituted;
extern std::atomic<DWORD> g_mainThread;
extern BlockingLoadFn g_BlockingLoad;
extern SetResourceNameFn g_SetResourceName;
extern FindOrRegisterFn g_OrigFindOrRegister;
extern thread_local bool t_inJitLoad;
bool IsSwappableResource(const char* name);
bool ResourceResidentNow(const std::string& resource);
bool PreloadsDone();
bool ModelsDone();
bool IsResident(const std::string& model);
void QueuePreloads(const Rules& rules, const std::set<std::string>& extra);
void RunPreloads(ULONGLONG budget = 30);
bool SetupResourceHooks(HMODULE rs);
bool SetupMeshHooks(HMODULE ms);
bool MeshCpuHooked();
bool ModelHasCpuMesh(const void* binding);
void NoteCpuMeshUpgrade(const std::string& model);
bool HasCpuMeshUpgrade(const std::string& model);
bool PersonaModelFor(const char* name, std::string& out);

}  // namespace dsl
