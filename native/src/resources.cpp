#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <cstring>

namespace dsl {

void* g_ResourceSystem = nullptr;
SRWLOCK g_loadedAsLock = SRWLOCK_INIT;
std::unordered_map<std::string, std::string> g_loadedAs;
std::atomic<LONG> g_loadedAsVersion{0};
std::atomic<LONG> g_substituted{0};
std::atomic<DWORD> g_mainThread{0};

SetResourceNameFn g_SetResourceName = nullptr;
BlockingLoadFn g_BlockingLoad = nullptr;
FindOrRegisterFn g_OrigFindOrRegister = nullptr;

namespace {

using InitForFileReadFn = void (*)(void* self, void* binding, uintptr_t priority, uintptr_t flag, const char* fileName);
using GetFileNameFn = void (*)(void* rs, void* binding, void* outName, uintptr_t zero);

InitForFileReadFn g_OrigInitForFileRead = nullptr;

SRWLOCK g_preloadLock = SRWLOCK_INIT;
std::set<std::string> g_preloadQueue;
std::set<std::string> g_resident;

SRWLOCK g_notedPersonaLock = SRWLOCK_INIT;
std::set<std::string> g_notedPersona;

using LoadEmbeddedMeshesFn = bool (*)(void* self, uint8_t* model, void* a3, void* a4, void* a5, void* a6);
LoadEmbeddedMeshesFn g_OrigLoadEmbeddedMeshes = nullptr;
std::atomic<LONG> g_meshCpuHooked{0};

SRWLOCK g_cpuMeshLock = SRWLOCK_INIT;
std::set<std::string> g_cpuMeshUpgraded;

bool NeedsCpuMeshPath(const char* p) {
    if (!PlausiblePtr(p) || !p[0]) return false;
    if (_strnicmp(p, OwnPrefix().c_str(), kOwnPrefixLen) == 0) p += kOwnPrefixLen;
    return _strnicmp(p, "models/items/", 13) == 0 ||
           _strnicmp(p, "models/heroes/", 14) == 0 ||
           _strnicmp(p, "models/courier/", 15) == 0 ||
           _strnicmp(p, "models/creeps/", 14) == 0 ||
           _strnicmp(p, "models\\items\\", 13) == 0 ||
           _strnicmp(p, "models\\heroes\\", 14) == 0;
}

bool HookedLoadEmbeddedMeshes(void* self, uint8_t* model, void* a3, void* a4, void* a5, void* a6) {
    if (PlausiblePtr(model)) {
        const char* name = ReadAt<const char*>(model, off::mesh::kModelNamePtr);
        if (NeedsCpuMeshPath(name)) {
            model[off::mesh::kModelFlagsHiByte] |= 0x01;
        }
    }
    return g_OrigLoadEmbeddedMeshes(self, model, a3, a4, a5, a6);
}

bool FindReplacementFile(const Rules& rules, const std::string& base, bool compiled, std::string& out) {
    if (const std::string* to = RuleFor(rules, base, true)) {
        out = compiled ? *to + "_c" : *to;
        return true;
    }
    constexpr std::string_view kVmdl = ".vmdl";
    if (base.size() > kVmdl.size() &&
        base.compare(base.size() - kVmdl.size(), kVmdl.size(), kVmdl) == 0 &&
        !rules.keep.count(base)) {
        for (const auto& prefix : rules.hiddenPrefixes) {
            if (base.compare(0, prefix.size(), prefix) == 0) {
                out = HiddenModel() + (compiled ? "_c" : "");
                return true;
            }
        }
    }
    return false;
}

bool FindReplacementFile(const char* fileName, std::string& out) {
    std::string name = Normalize(fileName);
    const bool compiled = name.size() > 2 && name.compare(name.size() - 2, 2, "_c") == 0;
    std::string base = compiled ? name.substr(0, name.size() - 2) : name;
    SharedLock lock(g_rulesLock);
    return FindReplacementFile(*g_rules, base, compiled, out);
}

void RememberRead(const char* fileName, const std::string& replacement) {
    if (!fileName) return;
    const size_t rawLen = strlen(fileName);
    if (rawLen < 7 || !HasSwappableExt(fileName, rawLen) ||
        _strnicmp(fileName, OwnPrefix().c_str(), kOwnPrefixLen) == 0) {
        return;
    }
    std::string name = Normalize(fileName);
    if (name.size() < 7 || name.compare(name.size() - 2, 2, "_c") != 0 ||
        name.compare(0, kOwnPrefixLen, OwnPrefix().c_str()) == 0) {
        return;
    }
    name.resize(name.size() - 2);
    if (!IsSwappableResource(name.c_str())) return;

    std::string held = replacement.empty() ? name : Normalize(replacement);
    if (held.size() > 2 && held.compare(held.size() - 2, 2, "_c") == 0) held.resize(held.size() - 2);

    bool changed = false;
    {
        UniqueLock lock(g_loadedAsLock);
        auto it = g_loadedAs.find(name);
        changed = (it == g_loadedAs.end() || it->second != held);
        g_loadedAs[name] = std::move(held);
    }
    if (changed) g_loadedAsVersion.fetch_add(1, std::memory_order_acq_rel);
}

bool ReadAsOther(const std::string& name) {
    SharedLock lock(g_loadedAsLock);
    auto f = g_loadedAs.find(name);
    return f != g_loadedAs.end() && f->second != name;
}

void HookedInitForFileRead(void* self, void* binding, uintptr_t priority, uintptr_t flag, const char* fileName) {
    StackBufferString nameBuf;
    const char* cur = fileName;
    if (!cur || !cur[0]) {
        auto getName = ReadAt<GetFileNameFn*>(g_ResourceSystem, 0)[0x180 / 8];
        getName(g_ResourceSystem, binding, &nameBuf, 0);
        cur = BufStr_Get(&nameBuf);
    }
    if (!cur || !cur[0]) return g_OrigInitForFileRead(self, binding, priority, flag, fileName);

    if (_strnicmp(cur, OwnPrefix().c_str(), kOwnPrefixLen) == 0) {
        const char* real = cur + kOwnPrefixLen;
        Log("[+] %s: its own file %s", cur, real);
        return g_OrigInitForFileRead(self, binding, priority, flag, real);
    }

    const size_t len = strlen(cur);
    const bool swappable = HasSwappableExt(cur, len);
    if (!swappable && !g_rulesHasOtherExt) {
        return g_OrigInitForFileRead(self, binding, priority, flag, fileName);
    }

    std::string replacement;
    const bool swapped = FindReplacementFile(cur, replacement);
    if (swappable) RememberRead(cur, swapped ? replacement : std::string());
    if (swapped) {
        Log("[+] %s -> %s", cur, replacement.c_str());
        return g_OrigInitForFileRead(self, binding, priority, flag, replacement.c_str());
    }
    g_OrigInitForFileRead(self, binding, priority, flag, fileName);
}

void LoadStandInNow(void* rs, ResourceName* name) {
    if (MenuShown() || Tls().inJitLoad || !g_BlockingLoad || GetCurrentThreadId() != g_mainThread) return;
    const char* cur = BufStr_Get(name);
    if (!cur) return;
    static const std::string kStandInPrefix = OBF_LIT("models/items/slot_proxy/");
    // Also accept the v5 placeholder path so a hot-applied update works until
    // Dota restarts and loads the new schema.
    const bool standIn = _strnicmp(cur, kStandInPrefix.c_str(), kStandInPrefix.size()) == 0 ||
                         OBF_STARTS_WITH_I(cur, "models/items/dota_skins_slots/");
    if (!standIn) return;
    if (ResourceStatus(rs, name) == kResourceResident) return;
    {
        ScopedBoolGuard jitGuard(Tls().inJitLoad);
        g_BlockingLoad(rs, name, 0);
    }
    Log("[%c] Stand-in %s loaded for the match",
        ResourceStatus(rs, name) == kResourceResident ? '+' : '-', cur);
}

void* HookedFindOrRegister(void* rs, ResourceName* name, uintptr_t flag) {
    if (!name) return g_OrigFindOrRegister(rs, name, flag);
    const char* cur = BufStr_Get(name);
    const size_t len = strlen(cur);
    if (len <= 5) return g_OrigFindOrRegister(rs, name, flag);

    const bool isVmdl = EndsWithI(cur, len, ".vmdl", 5) || EndsWithI(cur, len, ".vmdl_c", 7);
    const bool isVmat = !isVmdl && (EndsWithI(cur, len, ".vmat", 5) || EndsWithI(cur, len, ".vmat_c", 7));
    const bool isVpcf = !isVmdl && !isVmat && (EndsWithI(cur, len, ".vpcf", 5) || EndsWithI(cur, len, ".vpcf_c", 7));
    if (!isVmdl && !isVmat && !isVpcf) return g_OrigFindOrRegister(rs, name, flag);

    if (isVmdl) LoadStandInNow(rs, name);

    if (isVmdl && (g_inMenu || g_preGame) && g_SetResourceName && g_BlockingLoad &&
        !Tls().inJitLoad && GetCurrentThreadId() == g_mainThread && CurrentUiState() != kUiLoading) {
        std::string path = Normalize(cur);
        if (path.size() > 2 && path.compare(path.size() - 2, 2, "_c") == 0) path.resize(path.size() - 2);
        if (path.size() > 5 && path.compare(0, kOwnPrefixLen, OwnPrefix().c_str()) != 0 &&
            path.compare(path.size() - 5, 5, ".vmdl") == 0 && QuickAsset(path)) {
            if (!ReadAsOther(path) && !HasCpuMeshUpgrade(path)) return g_OrigFindOrRegister(rs, name, flag);
            std::string own = OwnPrefix() + path;
            ResourceName other;
            if (g_SetResourceName(&other, own.c_str())) {
                void* binding = nullptr;
                {
                    ScopedBoolGuard jitGuard(Tls().inJitLoad);
                    binding = g_BlockingLoad(rs, &other, 0);
                }
                if (binding && ResourceStatus(rs, &other) == kResourceResident) {
                    UniqueLock lock(g_preloadLock);
                    g_resident.insert(std::move(own));
                    return binding;
                }
            }
        }
    }

    if (isVmdl && g_SetResourceName && !g_inMenu && !g_preGame && CurrentUiState() != kUiLoading) {
        std::string repl;
        if (PersonaModelFor(cur, repl)) {
            ResourceName other;
            if (g_SetResourceName(&other, repl.c_str())) {
                void* r = g_OrigFindOrRegister(rs, &other, flag);
                if (r) {
                    std::string from = Normalize(cur);
                    bool first = false;
                    {
                        UniqueLock lock(g_notedPersonaLock);
                        first = g_notedPersona.insert(from).second;
                    }
                    if (first) Log("[*] Persona model handed out: %s -> %s", from.c_str(), repl.c_str());
                    return r;
                }
            }
        }
    }

    if (g_SetResourceName && IsSwappableResource(cur)) {
        std::string repl;
        const bool material = EndsWithI(cur, len, ".vmat", 5);
        const bool menu = MenuShown();
        if ((menu || material) && FindReplacementFile(cur, repl) && IsResident(repl)) {
            std::string use = repl;
            if (isVmdl && HasCpuMeshUpgrade(repl)) {
                std::string own = OwnPrefix() + repl;
                if (ResourceResidentNow(own)) use = std::move(own);
            }
            ResourceName other;
            if (g_SetResourceName(&other, use.c_str())) {
                void* r = g_OrigFindOrRegister(rs, &other, flag);
                if (r) { g_substituted.fetch_add(1, std::memory_order_relaxed); return r; }
            }
        } else if (_strnicmp(cur, OwnPrefix().c_str(), kOwnPrefixLen) != 0 && !FindReplacementFile(cur, repl)) {
            std::string n = Normalize(cur);
            std::string own = OwnPrefix() + n;
            const bool wantOwn = (menu && ReadAsOther(n) && IsResident(own)) ||
                                 (isVmdl && !Tls().inJitLoad && HasCpuMeshUpgrade(n) && ResourceResidentNow(own));
            if (wantOwn) {
                ResourceName other;
                if (g_SetResourceName(&other, own.c_str())) {
                    void* r = g_OrigFindOrRegister(rs, &other, flag);
                    if (r) { g_substituted.fetch_add(1, std::memory_order_relaxed); return r; }
                }
            }
        }
    }
    return g_OrigFindOrRegister(rs, name, flag);
}

constexpr uint8_t kFindOrRegisterSig[] = {
    0x48, 0x89, 0x5C, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20, 0x57, 0x48, 0x81, 0xEC, 0xA0, 0x00,
    0x00, 0x00, 0xF7, 0x02, 0xFF, 0xFF, 0xFF, 0x3F, 0x41, 0x0F, 0xB6, 0xF8, 0x48, 0x8B, 0xDA, 0x48, 0x8B, 0xF1
};

constexpr uint8_t kInitForFileReadSig[] = {
    0x48, 0x89, 0x5C, 0x24, 0x18, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55,
    0x48, 0x8D, 0x6C, 0x24, 0xC0, 0x48, 0x81, 0xEC, 0x40, 0x01, 0x00, 0x00,
    0x48, 0x8B, 0x9D, 0x90, 0x00, 0x00, 0x00, 0x45, 0x33, 0xED,
    0x44, 0x89, 0x6C, 0x24, 0x70, 0x45, 0x0F, 0xB6, 0xE1
};

constexpr uint8_t kBlockingLoadSig[] = {
    0x40, 0x53, 0x55, 0x57, 0x48, 0x81, 0xEC, 0x80, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x01, 0x49, 0x8B,
    0xE8, 0x48, 0x8B, 0xFA, 0x48, 0x8B, 0xD9, 0xFF, 0x90, 0x98, 0x01, 0x00, 0x00
};

constexpr uint8_t kSetNameSig[] = {
    0x48, 0x89, 0x5C, 0x24, 0x10, 0x57, 0x48, 0x83, 0xEC, 0x30, 0x8B, 0x41, 0x04, 0x48, 0x8D, 0x79,
    0x08, 0x48, 0x8B, 0xD9, 0xA9, 0xFF, 0xFF, 0xFF, 0x3F, 0x76, 0x0F, 0x0F, 0xBA, 0xE0, 0x1E
};

}  // namespace

bool ResourceResidentNow(const std::string& resource) {
    if (!g_SetResourceName || !g_ResourceSystem) return false;
    ResourceName name;
    if (!g_SetResourceName(&name, resource.c_str())) return false;
    return ResourceStatus(g_ResourceSystem, &name) == kResourceResident;
}

bool IsSwappableResource(const char* name) {
    const size_t len = strlen(name);
    return len > 5 && (_stricmp(name + len - 5, ".vmdl") == 0 ||
                       _stricmp(name + len - 5, ".vpcf") == 0 ||
                       _stricmp(name + len - 5, ".vmat") == 0);
}

void QueuePreloads(const Rules& rules, const std::set<std::string>& extra) {
    {
        UniqueLock lock(g_preloadLock);
        g_preloadQueue.insert(NullParticle());
        for (const auto& r : rules.replacements) {
            if (IsSwappableResource(r.second.c_str())) g_preloadQueue.insert(r.second);
        }
        for (const auto& r : rules.accountReplacements) {
            if (IsSwappableResource(r.second.c_str())) g_preloadQueue.insert(r.second);
        }
        for (const auto& hero : rules.wearableModels) {
            for (const auto& item : hero.second) g_preloadQueue.insert(item.second);
        }
        for (const auto& t : extra) {
            if (IsSwappableResource(t.c_str())) g_preloadQueue.insert(t);
        }
    }
    if (!g_inMenu) return;

    std::vector<std::string> own;
    {
        SharedLock lock(g_loadedAsLock);
        for (const auto& l : g_loadedAs) {
            if (l.second != l.first && !rules.replacements.count(l.first)) {
                own.push_back(OwnPrefix() + l.first);
            }
        }
    }
    if (!own.empty()) {
        UniqueLock lock(g_preloadLock);
        for (auto& o : own) g_preloadQueue.insert(std::move(o));
    }
}

bool PreloadsDone() {
    SharedLock lock(g_preloadLock);
    return g_preloadQueue.empty();
}

bool ModelsDone() {
    SharedLock lock(g_preloadLock);
    for (const auto& m : g_preloadQueue) {
        const size_t n = m.size();
        if (n > 5 && (_stricmp(m.c_str() + n - 5, ".vmdl") == 0 ||
                      _stricmp(m.c_str() + n - 5, ".vmat") == 0)) {
            return false;
        }
    }
    return true;
}

bool IsResident(const std::string& model) {
    bool tracked = false;
    {
        SharedLock lock(g_preloadLock);
        tracked = (g_resident.count(model) != 0);
    }
    return tracked && ResourceResidentNow(model);
}

void RunPreloads(ULONGLONG budget) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return;
    const ULONGLONG start = GetTickCount64();
    while (GetTickCount64() - start < budget) {
        std::string model;
        {
            UniqueLock lock(g_preloadLock);
            if (!g_preloadQueue.empty()) {
                model = *g_preloadQueue.begin();
                g_preloadQueue.erase(g_preloadQueue.begin());
            }
        }
        if (model.empty()) return;

        ResourceName name;
        if (!g_SetResourceName(&name, model.c_str())) continue;
        const bool loaded = (ResourceStatus(g_ResourceSystem, &name) == kResourceResident);
        if (!loaded) {
            ScopedBoolGuard jitGuard(Tls().inJitLoad);
            g_BlockingLoad(g_ResourceSystem, &name, 0);
        }
        const bool ok = loaded || ResourceStatus(g_ResourceSystem, &name) == kResourceResident;
        if (!loaded) Log("[%c] Preload %s", ok ? '+' : '-', model.c_str());

        UniqueLock lock(g_preloadLock);
        if (ok) g_resident.insert(std::move(model));
        else g_resident.erase(model);
    }
}

bool SetupResourceHooks(HMODULE rs) {
    uint8_t* target = FindPattern(rs, kInitForFileReadSig, sizeof(kInitForFileReadSig));
    if (!target) {
        Log("[-] InitForFileRead signature not found (game updated?)");
        return false;
    }

    Section text{};
    const bool hasText = ModuleSection(rs, ".text", text);
    uint8_t* lea = target + off::resource::kInitLeaOffset;
    if ((hasText && !InSection(text, lea, 7)) || lea[0] != 0x48 || lea[1] != 0x8D || lea[2] != 0x0D) {
        lea = nullptr;
        for (size_t off = 0x20; off + 7 <= 0xC0; off++) {
            uint8_t* p = target + off;
            if (hasText && !InSection(text, p, 7)) break;
            if (p[0] == 0x48 && p[1] == 0x8D && p[2] == 0x0D) {
                lea = p;
                Log("[*] Auto-resolved InitForFileRead ResourceSystem lea: +0x%zX -> +0x%zX",
                    off::resource::kInitLeaOffset, off);
                off::resource::kInitLeaOffset = off;
                break;
            }
        }
        if (!lea) {
            Log("[-] Unexpected code at InitForFileRead (g_ResourceSystem lea not found)");
            return false;
        }
    }
    g_ResourceSystem = lea + 7 + ReadAt<int32_t>(lea, 3);

    if (!InstallHook(target, reinterpret_cast<void*>(&HookedInitForFileRead),
                     reinterpret_cast<void**>(&g_OrigInitForFileRead))) {
        Log("[-] Failed to install InitForFileRead hook");
        return false;
    }
    Log("[+] Hooked InitForFileRead at resourcesystem.dll+0x%llX",
        static_cast<unsigned long long>(target - reinterpret_cast<uint8_t*>(rs)));

    g_BlockingLoad = reinterpret_cast<BlockingLoadFn>(FindPattern(rs, kBlockingLoadSig, sizeof(kBlockingLoadSig)));
    g_SetResourceName = reinterpret_cast<SetResourceNameFn>(FindPattern(rs, kSetNameSig, sizeof(kSetNameSig)));
    Log("[%c] Menu preview refresh: BlockingLoad %s, SetResourceName %s",
        g_BlockingLoad && g_SetResourceName ? '+' : '-',
        g_BlockingLoad ? "found" : "missing",
        g_SetResourceName ? "found" : "missing");

    uint8_t* fr = FindPattern(rs, kFindOrRegisterSig, sizeof(kFindOrRegisterSig));
    if (fr && g_SetResourceName &&
        InstallHook(fr, reinterpret_cast<void*>(&HookedFindOrRegister),
                    reinterpret_cast<void**>(&g_OrigFindOrRegister))) {
        Log("[+] Hooked FindOrRegisterResourceByName at resourcesystem.dll+0x%llX (menu refresh)",
            static_cast<unsigned long long>(fr - reinterpret_cast<uint8_t*>(rs)));
    } else {
        Log("[-] FindOrRegisterResourceByName not hooked, menu preview refresh disabled");
    }
    return true;
}

bool MeshCpuHooked() {
    return g_meshCpuHooked != 0;
}

bool ModelHasCpuMesh(const void* binding) {
    if (!PlausiblePtr(binding)) return false;
    const auto* b = static_cast<const uint8_t*>(binding);
    if (ReadAt<int32_t>(b, 0x20) <= 0) return false;
    const uint8_t* cmodel = ReadAt<const uint8_t*>(b, 0x00);
    if (!PlausiblePtr(cmodel)) return false;
    const int32_t numMeshes = ReadAt<int32_t>(cmodel, off::mesh::kModelNumMeshes);
    if (numMeshes <= 0 || numMeshes > 256) return false;
    const uint8_t* const* meshes = ReadAt<const uint8_t* const*>(cmodel, off::mesh::kModelMeshesPtr);
    if (!PlausiblePtr(meshes)) return false;
    for (int32_t i = 0; i < numMeshes; ++i) {
        const uint8_t* m = meshes[i];
        if (PlausiblePtr(m) && ReadAt<int32_t>(m, off::mesh::kRenderMeshCpuCnt) > 0) return true;
    }
    return false;
}

void NoteCpuMeshUpgrade(const std::string& model) {
    UniqueLock lock(g_cpuMeshLock);
    g_cpuMeshUpgraded.insert(model);
}

bool HasCpuMeshUpgrade(const std::string& model) {
    SharedLock lock(g_cpuMeshLock);
    return g_cpuMeshUpgraded.count(model) != 0;
}

bool SetupMeshHooks(HMODULE ms) {
    if (!ms || g_meshCpuHooked) return g_meshCpuHooked != 0;
    static std::atomic<int> installing{0};
    if (installing.exchange(1, std::memory_order_acq_rel) != 0) return false;
    Section text{}, rdata{};
    if (!ModuleSection(ms, ".text", text) || !ModuleSection(ms, ".rdata", rdata)) {
        Log("[-] CPU mesh: meshsystem.dll sections not found");
        installing.store(0, std::memory_order_release);
        return false;
    }
    uint8_t* ref = FindRipRef(text, FindString(rdata, "Bad KV3 data in control block for '%s': %s\n"));
    static const uint8_t kCallPat[] = {0x48, 0x8B, 0xD7, 0xE8};
    uint8_t* fn = ref && InSection(text, ref)
        ? CallIn(ref, std::min<size_t>(0x60, static_cast<size_t>((text.start + text.size) - ref)), kCallPat, sizeof(kCallPat))
        : nullptr;
    static const uint8_t kProlog[] = {
        0x48, 0x8B, 0xC4, 0x4C, 0x89, 0x48, 0x20, 0x4C, 0x89, 0x40, 0x18, 0x48, 0x89, 0x48, 0x08, 0x55, 0x53
    };
    static const uint8_t kFlagRead[] = {0x41, 0x0F, 0xB6, 0x46, 0x17};
    bool ok = fn && fn >= text.start && fn + 0x120 <= text.start + text.size &&
              memcmp(fn, kProlog, sizeof(kProlog)) == 0 &&
              HasBytes(fn, 0x120, kFlagRead, sizeof(kFlagRead));
    if (ok && InstallHook(fn, reinterpret_cast<void*>(&HookedLoadEmbeddedMeshes),
                          reinterpret_cast<void**>(&g_OrigLoadEmbeddedMeshes))) {
        g_meshCpuHooked.store(1, std::memory_order_release);
        Log("[+] Hooked LoadEmbeddedMeshes at meshsystem.dll+0x%llX (CPU mesh)",
            static_cast<unsigned long long>(fn - reinterpret_cast<uint8_t*>(ms)));
        return true;
    }
    Log("[-] CPU mesh hook not installed (fn=%p)", reinterpret_cast<void*>(fn));
    return false;
}

}  // namespace dsl
