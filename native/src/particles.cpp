#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cfloat>
#include <cstdlib>
#include <cstring>
#include <iterator>

namespace dsl {

DWORD WINAPI ResolveItemHosts(LPVOID) {
    HMODULE cl = WaitForModule("client.dll", 120000);
    Section text{}, rdata{}, data{};
    if (!cl || !ModuleSection(cl, ".text", text) || !ModuleSection(cl, ".rdata", rdata) || !ModuleSection(cl, ".data", data)) {
        Log("[-] Item models: client.dll sections not found");
        return 1;
    }
    ItemHostOffsets o;
    SchemaField want[] = {
        {"C_BaseEntity", "m_CBodyComponent", &o.body},
        {"C_BaseEntity", "m_hOwnerEntity", &o.ownerEntity},
        {"CBodyComponent", "m_pSceneNode", &o.sceneNode},
        {"CBodyComponentSkeletonInstance", "m_skeletonInstance", &o.skeleton},
        {"CSkeletonInstance", "m_modelState", &o.modelState},
        {"CModelState", "m_ModelName", &o.modelName},
        {"CModelState", "m_hModel", &o.modelHandle},
        {"CGameSceneNode", "m_pParent", &o.parent},
        {"CGameSceneNode", "m_pOwner", &o.owner},
        {"CEntityInstance", "m_pEntity", &o.entity},
        {"CEntityIdentity", "m_designerName", &o.designerName},
        {"C_DOTA_BaseNPC", "m_hOwnerNPC", &o.ownerNpc},
    };
    ReadSchemaOffsets(rdata, data, want, sizeof(want) / sizeof(want[0]));
    if (int idSize = ReadSchemaClassSize(rdata, data, "CEntityIdentity"); idSize >= 0x40 && idSize <= 0x200) {
        if (static_cast<size_t>(idSize) != off::entity::kChunkStride) {
            Log("[*] Auto-resolved CEntityIdentity stride: 0x%zX -> 0x%X", off::entity::kChunkStride, idSize);
            off::entity::kChunkStride = static_cast<size_t>(idSize);
        }
    }
    // the entity chunk list, as the taunts find it
    void** list = g_entityList;
    uint8_t* bind = list ? nullptr : FindRipRef(text, FindString(rdata, "C_PortraitWorldUnit_API::StartGestureOverride"));
    for (uint8_t* p = bind; bind && p > bind - 0x200; p--) {
        if (p[0] == 0x4C && p[1] == 0x8B && p[2] == 0x15) { list = (void**)(p + 7 + ReadAt<int32_t>(p, 3)); break; }
    }
    bool ok = list && o.body >= 0 && o.ownerEntity >= 0 && o.sceneNode >= 0 && o.skeleton >= 0 && o.modelState >= 0 &&
              o.modelName >= 0 && o.parent >= 0 && o.owner >= 0 && o.entity >= 0;
    Log("[%c] Item models: entity list %p, body +0x%X, scene node +0x%X, skeleton +0x%X, model state +0x%X, "
        "model name +0x%X, model +0x%X, parent +0x%X, node owner +0x%X, identity +0x%X, owner entity +0x%X, "
        "designer name +0x%X, owner NPC +0x%X",
        ok ? '+' : '-', (void*)list, o.body, o.sceneNode, o.skeleton, o.modelState, o.modelName, o.modelHandle,
        o.parent, o.owner, o.entity, o.ownerEntity, o.designerName, o.ownerNpc);
    static Section keptRdata, keptData;
    keptRdata = rdata;
    keptData = data;
    g_clientRdata = &keptRdata;
    g_clientData = &keptData;
    if (ok) {
        g_ih = o;
        if (!g_entityList) g_entityList = list;
    }
    // Hook Personas + NativeInventory first so SoCacheSubscribed is intercepted before GC connects,
    // avoiding a multi-second mid-session inventory injection stall on the main UI thread.
    ResolvePersonas(text, rdata, data);
    ResolveNativeInventory((const uint8_t*)cl, text, rdata, data);
    ResolveParticles((const uint8_t*)cl, text, rdata, data);
    ResolveProjectiles(text, rdata);
    ResolveAbilityIcons((const uint8_t*)cl, text, rdata, data);
    ResolveUiState((const uint8_t*)cl, text, rdata, data);
    ResolveWeather(cl, text, rdata);
    ResolveTerrainAndHud(text);
    ResolveShaders(text);
    ResolveMatGroups(text, rdata);
    ResolveGems(text, rdata, data);
    ResolveCosmeticPicker(text, rdata);
    ResolveStances(text, rdata, data);
    ResolvePersonaEvent(text);
    // the function asserting "CSkeletonInstance::SetModel"
    g_SkeletonSetModel = (SkeletonSetModelFn)FunctionStart(FindRipRef(text, FindString(rdata, "CSkeletonInstance::SetModel")));
    Log("[%c] Live models: CSkeletonInstance::SetModel %p", g_SkeletonSetModel ? '+' : '-', (void*)g_SkeletonSetModel);
    if (!ok) return 1;
    // Publish after all Resolve* calls have populated shared offsets and hooks.
    g_itemHostsReady.store(1, std::memory_order_release);
    return 0;
}


static std::vector<ItemHost> g_hosts;
static std::atomic<LONG> g_modelVersion{0};


static std::string g_entityGemsJs = "{}";
static std::string g_entityGemsSent[2] = {"{}", "{}"};

static std::string ScanItemHosts() {
    g_hosts.clear();
    std::unordered_map<std::string, std::string> wanted;
    bool hasGems = false;
    {
        SharedLock lock(g_glowsLock);
        wanted = g_itemModels;
        hasGems = !g_gems.empty();
    }
    std::map<std::string, std::string> found;  // item model -> "[entity,handle,parent,owner],…"
    std::string entityGems;
    std::string attached;                      // models on other entities (for the log)
    int attachedCount = 0;
    if (!wanted.empty() || hasGems) {
        ForEachWorldModel([&](int index, uint32_t handle, const uint8_t* ent, const uint8_t* node, const std::string& model) {
            if (hasGems) {
                uint32_t gc = 0;
                if (GemFor(ent, gc)) {
                    entityGems += (entityGems.empty() ? "" : ",") + std::to_string(index) + ":[" +
                                  std::to_string(gc & 0xFF) + "," + std::to_string((gc >> 8) & 0xFF) + "," +
                                  std::to_string((gc >> 16) & 0xFF) + "]";
                }
            }
            const uint8_t* parentNode = *(const uint8_t* const*)(node + g_ih.parent);
            auto it = wanted.find(model);
            if (it == wanted.end()) {
                if (parentNode && attachedCount++ < 40) attached += " " + std::to_string(index) + ":" + model;
                return;
            }
            int parent = parentNode ? EntityIndexOf(*(const uint8_t* const*)(parentNode + g_ih.owner)) : -1;
            uint32_t ownerHandle = *(const uint32_t*)(ent + g_ih.ownerEntity);
            int owner = ownerHandle == 0xFFFFFFFF ? -1 : (int)(ownerHandle & 0x7fff);
            ModelRef ref{{(void*)ent, handle}, node, model, nullptr};
            if (g_ih.modelHandle >= 0) ref.binding = *(void* const*)(node + g_ih.modelState + g_ih.modelHandle);
            std::string& s = found[it->second];
            s += (s.empty() ? "" : ",") + ("[" + std::to_string(index) + "," + std::to_string(handle) + "," +
                                          std::to_string(parent) + "," + std::to_string(owner) + "," +
                                          (ModelHasCpuMesh(ref.binding) ? "1" : "0") + "]");
            g_hosts.push_back({it->second, index, handle, parent, owner, (uint8_t*)ent,
                               std::move(ref), EntityRefAt(parent >= 0 ? parent : (owner >= 0 ? owner : index))});
        });
    }
    g_entityGemsJs = "{" + entityGems + "}";
    static LONG diagVersion = -1;
    if (found.empty() && attachedCount > 0 && diagVersion != g_glowsVersion) {
        diagVersion = g_glowsVersion;
        Log("[*] Item models for glows: none of %zu wanted; attached models:%.1500s", wanted.size(), attached.c_str());
    }
    std::string js = "{", summary;
    for (auto& f : found) {
        js += (js.size() > 1 ? "," : "") + JsString(f.first) + ":[" + f.second + "]";
        size_t n = std::count(f.second.begin(), f.second.end(), '[');
        summary += " " + f.first.substr(f.first.rfind('/') + 1) + " x" + std::to_string(n);
    }
    js += "}";
    static std::string lastSummary;
    static ULONGLONG lastLog = 0;
    if (summary != lastSummary && GetTickCount64() - lastLog >= 5000) {
        lastSummary = summary;
        lastLog = GetTickCount64();
        Log("[*] Item models for glows:%s", summary.empty() ? " none" : summary.c_str());
    }
    return js;
}

static std::string g_itemHostsSent[2] = {"{}", "{}"};
static std::string g_itemHostsJs = "{}";
// a scan at most every 200 ms (both loops tick)
void RefreshItemHosts(bool force) {
    if (!g_itemHostsReady || !g_entityList) return;
    static ULONGLONG lastScan = 0;
    static LONG scannedVersion = -1;
    static LONG scannedGemVersion = -1;
    ULONGLONG now = GetTickCount64();
    if (!force && scannedVersion == g_modelVersion && scannedGemVersion == g_gemsVersion && now - lastScan < 200) return;
    lastScan = now;
    scannedVersion = g_modelVersion;
    scannedGemVersion = g_gemsVersion;
    g_itemHostsJs = ScanItemHosts();
}
static std::unordered_map<std::string, void*> g_cpuMeshBindings;
static std::unordered_map<std::string, ULONGLONG> g_cpuMeshRetry;
static constexpr size_t kBindingRefs = 0x20;
static void SafeDecrementRefCount(volatile LONG* refs);

static void ReleaseCpuMeshBindings() {
    for (auto& [model, binding] : g_cpuMeshBindings) {
        if (!binding) continue;
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(binding) + 0x20));
    }
    g_cpuMeshBindings.clear();
    g_cpuMeshRetry.clear();
}

static void* CpuMeshBinding(const std::string& model) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return nullptr;
    std::string own = std::string(kOwnPrefix) + model;
    ResourceName name;
    if (!g_SetResourceName(&name, own.c_str())) return nullptr;
    auto it = g_cpuMeshBindings.find(model);
    if (it != g_cpuMeshBindings.end() && it->second &&
        ResourceStatus(g_ResourceSystem, &name) == kResourceResident && ModelHasCpuMesh(it->second)) {
        return it->second;
    }
    ULONGLONG now = GetTickCount64();
    auto rt = g_cpuMeshRetry.find(model);
    if (rt != g_cpuMeshRetry.end() && now - rt->second < 5000) return nullptr;
    void* binding = nullptr;
    {
        ScopedBoolGuard jitGuard(t_inJitLoad);
        binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    }
    if (!binding || ResourceStatus(g_ResourceSystem, &name) != kResourceResident || !ModelHasCpuMesh(binding)) {
        g_cpuMeshRetry[model] = now;
        return nullptr;
    }
    g_cpuMeshRetry.erase(model);
    if (it == g_cpuMeshBindings.end() || it->second != binding) {
        if (it != g_cpuMeshBindings.end() && it->second) {
            SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(it->second) + 0x20));
        }
        InterlockedIncrement((volatile LONG*)((uint8_t*)binding + 0x20));
    }
    g_cpuMeshBindings[model] = binding;
    NoteCpuMeshUpgrade(model);
    return binding;
}

static bool EnsureHostCpuMesh() {
    if (!MeshCpuHooked() || !g_SkeletonSetModel || g_ih.modelHandle < 0 || g_hosts.empty()) return false;
    std::set<std::string> ethModels;
    {
        SharedLock lock(g_glowsLock);
        for (const auto& d : g_glowDefs)
            if (d.place == 3 && !d.item.empty()) ethModels.insert(d.item);
    }
    if (ethModels.empty()) return false;
    std::vector<ItemHost> snapshot = g_hosts;
    bool upgraded = false;
    for (const auto& h : snapshot) {
        if (!ethModels.count(h.key) || !EntityRefCurrent(h.model.entity)) continue;
        void* cur = *(void* const*)(h.model.node + g_ih.modelState + g_ih.modelHandle);
        if (ModelHasCpuMesh(cur)) continue;
        void* binding = CpuMeshBinding(h.model.model);
        if (!binding || !EntityRefCurrent(h.model.entity)) continue;
        g_SkeletonSetModel((void*)h.model.node, binding);
        upgraded = true;
        Log("[+] CPU mesh enabled on entity %d (%s)", h.index, h.model.model.c_str());
    }
    if (upgraded) {
        if (g_tickScan) g_tickScan->modelsValid = false;
        g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
        RefreshItemHosts(true);
    }
    return upgraded;
}

static void UnhideWearable(void* ent) {
    if (!ent || !g_SetHiddenByCombiner) return;
    g_SetHiddenByCombiner(ent, false);
    using UpdateVisFn = void (*)(void* wearable);
    void** vt = *reinterpret_cast<void***>(ent);
    if (PlausiblePtr(vt) && PlausiblePtr(vt[0x388 / 8])) {
        reinterpret_cast<UpdateVisFn>(vt[0x388 / 8])(ent);
    }
}

void MaybeSendItemHosts(int kind) {
    void* panel = g_loopPanels[kind].load(std::memory_order_acquire);
    if (!g_itemHostsReady || !g_entityList || !g_uiEngine || !panel || !g_OrigRunScript) return;
    RefreshItemHosts();
    EnsureHostCpuMesh();
    if (g_hiddenByCombinerOffset > 0 && g_SetHiddenByCombiner && !g_hosts.empty()) {
        std::set<std::string> ethModels;
        {
            SharedLock lock(g_glowsLock);
            for (const auto& d : g_glowDefs)
                if (d.place == 3 && !d.item.empty()) ethModels.insert(d.item);
        }
        if (!ethModels.empty()) {
            std::vector<EntityRef> unhide;
            for (const auto& h : g_hosts) {
                if (ethModels.count(h.key) && EntityRefCurrent(h.model.entity) &&
                    *(const uint8_t*)(h.ent + g_hiddenByCombinerOffset)) {
                    unhide.push_back(h.model.entity);
                }
            }
            for (const auto& ref : unhide) {
                if (EntityRefCurrent(ref)) UnhideWearable(ref.ent);
            }
        }
    }
    // JS DSLGlowTick runs only on the dashboard in menu; skip V8 script compilation during matches.
    if (!g_inMenu || kind != kDash) return;
    const std::string& js = g_itemHostsJs;
    const std::string& gemsJs = g_entityGemsJs;
    bool sendHosts = js != g_itemHostsSent[kind];
    bool sendGems = gemsJs != g_entityGemsSent[kind];
    if (!sendHosts && !sendGems) return;
    if (sendHosts) {
        g_itemHostsSent[kind] = js;
        RunDynamicScript(panel, "hosts", "if (typeof DSLSetItemHosts === 'function') DSLSetItemHosts(" + js + ");");
    }
    if (sendGems) {
        g_entityGemsSent[kind] = gemsJs;
        RunDynamicScript(panel, "entity_gems", "if (typeof DSLSetEntityGems === 'function') DSLSetEntityGems(" + gemsJs + ");");
    }
}

// --- Match particle & glow manager hooks ---
struct ParticleDesc {                // the binding's description of a new effect (0x70 bytes)
    const char* name;                // 0x00
    int32_t attach, pad0;            // 0x08
    void* entity;                    // 0x10: the owner
    uint64_t z18, z20;               // 0x18
    int32_t z28, pad1;               // 0x28
    uint64_t z30;                    // 0x30
    uint16_t z38; uint8_t z3a, pad2; // 0x38
    float m3c, m40;                  // 0x3c: -1
    float f44, f48, f4c;             // 0x44: FLT_MAX
    int32_t z50, pad3;               // 0x50
    uint64_t z58;                    // 0x58
    int32_t m60;                     // 0x60: -1
    float f64, f68, f6c;             // 0x64: FLT_MAX
};
static_assert(sizeof(ParticleDesc) == 0x70, "ParticleDesc layout");

using GetParticleMgrFn = void* (*)();
using CreateParticleFn = void (*)(void* mgr, int32_t* out, ParticleDesc* desc);
using SetControlFn = bool (*)(void* mgr, int32_t particle, int32_t cp, const float* vec, float unused);
using SetControlEntFn = bool (*)(void* mgr, int32_t particle, int32_t cp, void* ent, int32_t attach, const char* attachment,
                                 const float* offset, bool lockOrientation, void* zero);
using DestroyParticleFn = void (*)(void* mgr, int32_t particle, bool immediate, bool flag);
static GetParticleMgrFn g_ParticleMgr = nullptr;
static CreateParticleFn g_CreateParticle = nullptr;
static SetControlFn g_SetControl = nullptr;
static SetControlEntFn g_SetControlEnt = nullptr;
static DestroyParticleFn g_DestroyParticle = nullptr;
static CreateParticleFn g_OrigCreateParticle = nullptr;
static void HookedCreateParticle(void* mgr, int32_t* out, ParticleDesc* desc);
static uint8_t* g_scriptCreate = nullptr;  // the scripts' CreateParticle (see HookedCreateParticle)
static std::atomic<LONG> g_particlesReady{0};
struct QuickParticle { void* manager; int32_t index; EntityRef owner; std::string name; };
static std::vector<QuickParticle> g_quickParticles;
void ClearQuickParticles(bool onlyPresetGlows) {
    std::set<std::string> glowFx;
    if (onlyPresetGlows) {
        SharedLock lock(g_glowsLock);
        for (const auto& d : g_glowDefs)
            if (d.npc != "*") glowFx.insert(d.fx);
    }
    std::vector<QuickParticle> toDestroy;
    {
        UniqueLock lock(g_quickLock);
        if (!onlyPresetGlows) {
            toDestroy.swap(g_quickParticles);
        } else {
            auto split = std::stable_partition(
                g_quickParticles.begin(), g_quickParticles.end(),
                [&](const QuickParticle& p) { return glowFx.count(p.name) == 0; });
            toDestroy.assign(std::make_move_iterator(split), std::make_move_iterator(g_quickParticles.end()));
            g_quickParticles.erase(split, g_quickParticles.end());
        }
    }
    if (g_DestroyParticle) {
        for (auto& p : toDestroy) {
            if (EntityRefCurrent(p.owner)) {
                g_DestroyParticle(p.manager, p.index, true, true);
            }
        }
    }
}

static thread_local bool t_inOurParticle = false;
static void* MatchParticleBindingSwap(void* binding, void* entity = nullptr);

// CGameParticleManager::vtable+0x48 (binding-based particle creation).
using CreateParticleByBindingFn = void (*)(void* mgr, int32_t idx, void* binding, ParticleDesc* desc);
static CreateParticleByBindingFn g_OrigCreateParticleByBinding = nullptr;
static bool g_particleBindingHooked = false;

static void HookedCreateParticleByBinding(void* mgr, int32_t idx, void* binding, ParticleDesc* desc) {
    void* heldRepl = nullptr;
    if (binding && !g_inMenu && !t_inOurParticle) {
        heldRepl = MatchParticleBindingSwap(binding, desc ? desc->entity : nullptr);
        if (heldRepl) binding = heldRepl;
    }
    g_OrigCreateParticleByBinding(mgr, idx, binding, desc);
    if (heldRepl) {
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(heldRepl) + kBindingRefs));
    }
}

static uint8_t* ResolveParticleBindingTarget(const uint8_t* base, const Section& text,
                                             const Section& rdata, const Section& data) {
    const uint8_t* const* vt = FindVtableByRtti(base, text, rdata, data, ".?AVCGameParticleManager@@");
    if (!vt || (const uint8_t*)(vt + 0x48 / 8 + 1) > rdata.start + rdata.size) return nullptr;
    uint8_t* fn = (uint8_t*)vt[0x48 / 8];
    if (fn < text.start || fn + 0x160 > text.start + text.size) return nullptr;
    // mov [rsp+18h],r8; mov [rsp+8],rcx; push rbx; push rdi; push r14; push r15 (16 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x4C, 0x89, 0x44, 0x24, 0x18, 0x48, 0x89, 0x4C,
                                      0x24, 0x08, 0x53, 0x57, 0x41, 0x56, 0x41, 0x57};
    // mov eax,[rbx+20h]; test eax,eax (verifies CResourceBinding refcount offset +0x20)
    static const uint8_t kRefCheck[] = {0x8B, 0x43, 0x20, 0x85, 0xC0};
    if (memcmp(fn, kProlog, sizeof(kProlog)) != 0 || !HasBytes(fn, 0x160, kRefCheck, sizeof(kRefCheck))) return nullptr;
    return fn;
}

void ResolveParticles(const uint8_t* base, const Section& text, const Section& rdata, const Section& data) {
    uint8_t* create = BindingImpl(text, rdata, "CreateParticle");
    uint8_t* setCp = BindingImpl(text, rdata, "SetParticleControl");
    uint8_t* setCpEnt = BindingImpl(text, rdata, "SetParticleControlEnt");
    uint8_t* destroy = BindingImpl(text, rdata, "DestroyParticleEffect");
    uint8_t* release = BindingImpl(text, rdata, "ReleaseParticleIndex");
    // push rbx; sub rsp,20h; mov ebx,edx; call <manager>
    static const uint8_t kMgr[] = {0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0xDA, 0xE8};
    g_ParticleMgr = (GetParticleMgrFn)CallIn(release, 1, kMgr, sizeof(kMgr));
    // mov dword [rsp+80h],-1; call <create>
    static const uint8_t kCreate[] = {0xC7, 0x84, 0x24, 0x80, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xE8};
    g_CreateParticle = (CreateParticleFn)CallIn(create, 0x140, kCreate, sizeof(kCreate));
    g_scriptCreate = create;
    // movss [rsp+20h],xmm0; mov edx,esi; mov rcx,rax; call <set>
    static const uint8_t kSet[] = {0xF3, 0x0F, 0x11, 0x44, 0x24, 0x20, 0x8B, 0xD6, 0x48, 0x8B, 0xC8, 0xE8};
    g_SetControl = (SetControlFn)CallIn(setCp, 0x80, kSet, sizeof(kSet));
    // mov rcx,rax; movsd [rsp+60h],xmm0; call <set ent>
    static const uint8_t kSetEnt[] = {0x48, 0x8B, 0xC8, 0xF2, 0x0F, 0x11, 0x44, 0x24, 0x60, 0xE8};
    g_SetControlEnt = (SetControlEntFn)CallIn(setCpEnt, 0x140, kSetEnt, sizeof(kSetEnt));
    // add rsp,20h; pop rdi; jmp <destroy>
    static const uint8_t kDestroy[] = {0x48, 0x83, 0xC4, 0x20, 0x5F, 0xE9};
    g_DestroyParticle = (DestroyParticleFn)CallIn(destroy, 0x40, kDestroy, sizeof(kDestroy));
    bool ok = g_ParticleMgr && g_CreateParticle && g_SetControl && g_SetControlEnt && g_DestroyParticle;
    Log("[%c] Match glows: manager %p, create %p, control %p, control ent %p, destroy %p", ok ? '+' : '-',
        (void*)g_ParticleMgr, (void*)g_CreateParticle, (void*)g_SetControl, (void*)g_SetControlEnt, (void*)g_DestroyParticle);
    static const uint8_t kCreateProlog[] = {0x40, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x49, 0x8B, 0x00, 0x48, 0x8B, 0xFA, 0x48, 0x85, 0xC0};
    if (ok && memcmp((void*)g_CreateParticle, kCreateProlog, sizeof kCreateProlog) == 0 &&
        InstallHook((uint8_t*)g_CreateParticle, (void*)&HookedCreateParticle, (void**)&g_OrigCreateParticle)) {
        g_CreateParticle = g_OrigCreateParticle;
        Log("[+] Game effects watched (their style)");
    } else {
        Log("[-] Game effects not watched: create's prolog differs");
    }
    uint8_t* byBinding = ResolveParticleBindingTarget(base, text, rdata, data);
    if (byBinding && InstallHook(byBinding, (void*)&HookedCreateParticleByBinding, (void**)&g_OrigCreateParticleByBinding))
        g_particleBindingHooked = true;
    Log("[%c] Match particle redirect: CGameParticleManager::vtable+0x48 %p%s",
        g_particleBindingHooked ? '+' : '-', (void*)byBinding,
        g_particleBindingHooked ? " hooked" : byBinding ? " NOT hooked" : " not found");
    if (ok) g_particlesReady.store(1, std::memory_order_release);
}

// --- Projectile & emblem attack effect hooks (+0x08 fx, +0x10 extra fx, +0x20 attacker, +0x35 isAttack) ---
using CreateTrackingFn = int32_t (*)(void* manager, uint8_t* info);
static CreateTrackingFn g_OrigCreateTracking = nullptr;
static bool g_trackingHooked = false;
using AddLinearProjectileFn = void (*)(void* manager, uint8_t* info);
static AddLinearProjectileFn g_OrigAddLinearProjectile = nullptr;
static bool g_linearHooked = false;
static SRWLOCK g_attackBindingLock = SRWLOCK_INIT;
static void* g_attackBinding = nullptr;  // refcounted attack effect resource (guarded by g_attackBindingLock)
static std::string g_attackBound;                    // which effect it is (main thread)
static ULONGLONG g_attackChecked = 0;                // when it was last seen loaded (main thread)
static std::atomic<LONG> g_attacksMarked{0};

// Atomically increments a resource refcount only when > 0, preventing resurrection of a 0-ref binding.
static bool TryAddRefCount(volatile LONG* refs) {
    for (;;) {
        LONG cur = InterlockedCompareExchange(refs, 0, 0);
        if (cur <= 0) return false;
        if (InterlockedCompareExchange(refs, cur + 1, cur) == cur) return true;
    }
}

// Atomically decrements a resource refcount only when > 1, avoiding TOCTOU races.
static void SafeDecrementRefCount(volatile LONG* refs) {
    for (;;) {
        LONG cur = InterlockedCompareExchange(refs, 0, 0);
        if (cur <= 1) return;
        if (InterlockedCompareExchange(refs, cur - 1, cur) == cur) return;
    }
}

struct ScopedBindingRef {
    void* ptr = nullptr;
    explicit ScopedBindingRef(void* p = nullptr) : ptr(p) {}
    ~ScopedBindingRef() {
        if (ptr) {
            SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(ptr) + kBindingRefs));
        }
    }
    ScopedBindingRef(const ScopedBindingRef&) = delete;
    ScopedBindingRef& operator=(const ScopedBindingRef&) = delete;
};

static void SetAttackBinding(void* next) {
    if (next && PlausiblePtr(next) && IsReadableMem(static_cast<uint8_t*>(next) + kBindingRefs, sizeof(LONG))) {
        if (!TryAddRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(next) + kBindingRefs))) {
            next = nullptr;
        }
    } else {
        next = nullptr;
    }
    void* prev = nullptr;
    {
        UniqueLock lock(g_attackBindingLock);
        prev = g_attackBinding;
        g_attackBinding = next;
    }
    if (prev && PlausiblePtr(prev) && IsReadableMem(static_cast<uint8_t*>(prev) + kBindingRefs, sizeof(LONG))) {
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(prev) + kBindingRefs));
    }
}

static void* AcquireAttackBinding() {
    SharedLock lock(g_attackBindingLock);
    void* fx = g_attackBinding;
    if (!fx || !PlausiblePtr(fx) || ReadAt<void*>(fx, 0) == nullptr) return nullptr;
    if (!TryAddRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(fx) + kBindingRefs))) return nullptr;
    return fx;
}

static int32_t HookedCreateTracking(void* manager, uint8_t* info) {
    void* origFx = nullptr;
    bool swappedFx = false;
    ScopedBindingRef heldRepl;
    if (info && !g_inMenu) {
        origFx = ReadAt<void*>(info, 0x08);
        heldRepl.ptr = MatchParticleBindingSwap(origFx, nullptr);
        if (heldRepl.ptr) {
            WriteAt<void*>(info, 0x08, heldRepl.ptr);
            swappedFx = true;
        }
    }
    void* origAttackFx = nullptr;
    bool swappedAttackFx = false;
    ScopedBindingRef heldAttack;
    if (info && info[0x35] && g_heroIndex > 0) {
        uint32_t source = ReadAt<uint32_t>(info, 0x20);
        if (source != 0xFFFFFFFF && (int)(source & 0x7FFF) == g_heroIndex) {
            heldAttack.ptr = AcquireAttackBinding();
            if (heldAttack.ptr) {
                origAttackFx = ReadAt<void*>(info, 0x10);
                WriteAt<void*>(info, 0x10, heldAttack.ptr);
                swappedAttackFx = true;
                if (g_attacksMarked.fetch_add(1, std::memory_order_acq_rel) == 0) Log("[*] Emblem: its attack effect is on your attacks");
            }
        }
    }
    int32_t r = g_OrigCreateTracking(manager, info);
    if (swappedAttackFx) WriteAt<void*>(info, 0x10, origAttackFx);
    if (swappedFx) WriteAt<void*>(info, 0x08, origFx);
    return r;
}

static void HookedAddLinearProjectile(void* manager, uint8_t* info) {
    void* origFx = nullptr;
    bool swappedFx = false;
    ScopedBindingRef heldRepl;
    if (info && !g_inMenu) {
        origFx = ReadAt<void*>(info, 0x08);
        heldRepl.ptr = MatchParticleBindingSwap(origFx, nullptr);
        if (heldRepl.ptr) {
            WriteAt<void*>(info, 0x08, heldRepl.ptr);
            swappedFx = true;
        }
    }
    g_OrigAddLinearProjectile(manager, info);
    if (swappedFx) WriteAt<void*>(info, 0x08, origFx);
}


static uint8_t* ResolveLinearProjectileTarget(const Section& text, const Section& rdata) {
    uint8_t* fn = FunctionStart(FindRipRef(text, FindString(rdata,
        "CL:  C_DOTA_ProjectileManager::AddLinearProjectile list is full (%d == MAX_PROJECTILES)\n")));
    // push rbp; push rsi; push rdi; push r13; push r14; lea rbp,[rsp-200h] (16 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x40, 0x55, 0x56, 0x57, 0x41, 0x55, 0x41, 0x56,
                                      0x48, 0x8D, 0xAC, 0x24, 0x00, 0xFE, 0xFF, 0xFF};
    // mov ecx,[r14+10h] (caster handle) and mov rbx,[r14+08h] (projectile particle binding)
    static const uint8_t kCaster[] = {0x41, 0x8B, 0x4E, 0x10};
    static const uint8_t kFx[] = {0x49, 0x8B, 0x5E, 0x08};
    size_t span = fn ? (size_t)std::min<ptrdiff_t>(0x300, text.start + text.size - fn) : 0;
    if (!fn || span <= sizeof(kProlog) || memcmp(fn, kProlog, sizeof(kProlog)) != 0) return nullptr;
    if (!HasBytes(fn, span, kCaster, sizeof(kCaster)) || !HasBytes(fn, span, kFx, sizeof(kFx))) return nullptr;
    return fn;
}

void ResolveProjectiles(const Section& text, const Section& rdata) {
    uint8_t* fn = FunctionStart(FindRipRef(text, FindString(rdata,
        "CL:  C_DOTA_ProjectileManager::CreateTrackingProjectile - pSource is NULL without an override loc (handle entity %d)?\n")));
    // mov [rsp+8],rcx; push rbp; push rbx; push r12; push r13; push r14; push r15 (15 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x48, 0x89, 0x4C, 0x24, 0x08, 0x55, 0x53, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57};
    // the info's fields as this build reads them: mov r12,rdx; mov edx,[rdx+20h] (the attacker)
    static const uint8_t kSource[] = {0x4C, 0x8B, 0xE2, 0x8B, 0x52, 0x20};
    // movzx eax,byte [r12+35h]; mov [r15+35h],al (an attack, into the projectile)
    static const uint8_t kAttack[] = {0x41, 0x0F, 0xB6, 0x44, 0x24, 0x35, 0x41, 0x88, 0x47, 0x35};
    // mov rdx,[r12+10h]; lea rcx,[rbp-70h]; mov r8,r13; call (the additional effect, as the
    // projectile's own at +0x08 a moment before)
    static const uint8_t kExtra[] = {0x49, 0x8B, 0x54, 0x24, 0x10, 0x48, 0x8D, 0x4D, 0x90, 0x4D, 0x8B, 0xC5, 0xE8};
    size_t span = fn ? (size_t)std::min<ptrdiff_t>(0x1000, text.start + text.size - fn) : 0;
    bool layout = fn && span > sizeof(kProlog) && memcmp(fn, kProlog, sizeof(kProlog)) == 0 &&
                  HasBytes(fn, 0x100, kSource, sizeof(kSource)) && HasBytes(fn, span, kAttack, sizeof(kAttack)) &&
                  HasBytes(fn, span, kExtra, sizeof(kExtra));
    if (layout && InstallHook(fn, (void*)&HookedCreateTracking, (void**)&g_OrigCreateTracking))
        g_trackingHooked = true;
    Log("[%c] Emblem attacks: CreateTrackingProjectile %p%s", g_trackingHooked ? '+' : '-', (void*)fn,
        g_trackingHooked ? " hooked" : layout ? " NOT hooked" : fn ? " (another layout: not hooked)" : "");
    uint8_t* linear = ResolveLinearProjectileTarget(text, rdata);
    if (linear && InstallHook(linear, (void*)&HookedAddLinearProjectile, (void**)&g_OrigAddLinearProjectile))
        g_linearHooked = true;
    Log("[%c] Linear projectiles: AddLinearProjectile %p%s", g_linearHooked ? '+' : '-', (void*)linear,
        g_linearHooked ? " hooked" : linear ? " NOT hooked" : " not found");
}


void AttackFxTick() {
    if (!g_trackingHooked || g_inMenu) return;
    std::string fx;
    {
        SharedLock lock(g_glowsLock);
        fx = g_attackFx;
    }
    ULONGLONG now = GetTickCount64();
    if (fx == g_attackBound && (fx.empty() || now - g_attackChecked < 3000)) return;
    bool fresh = fx != g_attackBound;
    g_attackBound = fx;
    g_attackChecked = now;
    if (fx.empty()) {
        SetAttackBinding(nullptr);
        return;
    }
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return;
    ResourceName name;
    if (!g_SetResourceName(&name, fx.c_str())) {
        SetAttackBinding(nullptr);
        return;
    }
    void* cur = nullptr;
    {
        SharedLock lock(g_attackBindingLock);
        cur = g_attackBinding;
    }
    if (!fresh && cur && ResourceStatus(g_ResourceSystem, &name) == kResourceResident) return;
    void* binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    if (ResourceStatus(g_ResourceSystem, &name) != kResourceResident) binding = nullptr;
    if (fresh || binding != cur)
        Log("[%c] Emblem attack effect %s: %s", binding ? '+' : '-', fx.c_str(), binding ? "ready" : "not loaded");
    if (binding != cur) SetAttackBinding(binding);
}

// Loads a resource now (a match: into its just-in-time manifest), true when it is resident
static std::map<std::string, ULONGLONG> g_resourceRetry;  // interface thread only
static std::set<std::string> g_worldResources;
static std::atomic<LONG> g_blankWorldReady{0};
static bool LoadNow(const std::string& res) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return false;
    ResourceName name;
    if (!g_SetResourceName(&name, res.c_str())) return false;
    if (ResourceStatus(g_ResourceSystem, &name) == kResourceResident && g_worldResources.count(res)) {
        g_resourceRetry.erase(res);
        return true;
    }
    ULONGLONG now = GetTickCount64();
    auto retry = g_resourceRetry.find(res);
    if (retry != g_resourceRetry.end() && now < retry->second) return false;
    g_BlockingLoad(g_ResourceSystem, &name, 0);
    bool ok = ResourceStatus(g_ResourceSystem, &name) == kResourceResident;
    if (ok) {
        g_resourceRetry.erase(res);
        g_worldResources.insert(res);
    }
    else g_resourceRetry[res] = GetTickCount64() + 2000;
    Log("[%c] Loaded %s%s", ok ? '+' : '-', res.c_str(), ok ? "" : " (not resident; deferred)");
    return ok;
}

static bool TellStyle(uint8_t* ent, const char* when);

static bool LoadQuickParticle(const std::string& fx) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return false;
    bool registered = false;
    LONG version = 0;
    {
        SharedLock lock(g_quickLock);
        registered = g_quickParticlesReady.count(fx) > 0;
        version = g_quickVersion;
    }
    if (registered && ResourceResidentNow(fx)) return true;
    ResourceName name;
    if (!g_SetResourceName(&name, fx.c_str())) return false;
    g_BlockingLoad(g_ResourceSystem, &name, 0);
    if (!ResourceResidentNow(fx)) return false;
    {
        UniqueLock lock(g_quickLock);
        if (version == g_quickVersion) g_quickParticlesReady.insert(fx);
    }
    return true;
}

static void HookedCreateParticle(void* mgr, int32_t* out, ParticleDesc* desc) {
    uint8_t* from = (uint8_t*)__builtin_return_address(0);
    bool script = g_scriptCreate && from >= g_scriptCreate && from < g_scriptCreate + 0x200;
    if (script && desc && desc->name && desc->name[0] && desc->entity && desc->attach != 2) {
        std::string name = Normalize(desc->name);
        if (name.size() > 2 && name.compare(name.size() - 2, 2, "_c") == 0) name.resize(name.size() - 2);
        bool meshEthereal = false;
        {
            SharedLock lock(g_glowsLock);
            for (const auto& d : g_glowDefs) {
                if (d.place == 3 && d.fx == name) { meshEthereal = true; break; }
            }
        }
        if (meshEthereal) {
            ParticleDesc nativeDesc = *desc;
            nativeDesc.attach = -1;
            const uint8_t* ent = static_cast<const uint8_t*>(desc->entity);
            const uint8_t* node = nullptr;
            if (!ModelOf(ent, &node).empty() && node && g_ih.parent >= 0 && g_ih.owner >= 0) {
                const uint8_t* parentNode = *reinterpret_cast<const uint8_t* const*>(node + g_ih.parent);
                if (PlausiblePtr(parentNode)) {
                    const uint8_t* holder = *reinterpret_cast<const uint8_t* const*>(parentNode + g_ih.owner);
                    if (PlausiblePtr(holder)) nativeDesc.z20 = reinterpret_cast<uint64_t>(holder);
                }
            }
            g_OrigCreateParticle(mgr, out, &nativeDesc);
            return;
        }
    }
    if (!script && desc && desc->name && desc->name[0] && desc->entity) {
        std::string name = Normalize(desc->name);
        if (name.size() > 2 && name.compare(name.size() - 2, 2, "_c") == 0) name.resize(name.size() - 2);
        bool empty = false;
        {
            SharedLock lock(g_rulesLock);
            const std::string* replacement = RuleFor(*g_rules, name);
            empty = replacement && *replacement == "particles/error/null.vpcf";
        }
        bool glow = false;
        bool quickGlow = QuickAsset(name);
        {
            SharedLock lock(g_glowsLock);
            for (auto& d : g_glowDefs)
                if (d.fx == name && d.npc != "*") { glow = true; quickGlow |= QuickNpc(d.npc); break; }
        }
        if (quickGlow) {
            EntityRef owner = EntityRefAt(EntityIndexOf((const uint8_t*)desc->entity));
            bool tracked = owner.ent == desc->entity;
            ModelRef model = tracked ? CaptureModelRef(owner) : ModelRef{};
            if (!tracked || !LoadQuickParticle(name) || !EntityRefCurrent(owner) ||
                (model.entity.ent && !ModelRefCurrent(model))) {
                if (out) *out = -1;
                return;
            }
            {
                ScopedBoolGuard particleGuard(t_inOurParticle);
                g_OrigCreateParticle(mgr, out, desc);
            }
            if (out && *out >= 0 && EntityRefCurrent(owner)) {
                UniqueLock lock(g_quickLock);
                g_quickParticles.push_back({mgr, *out, owner, name});
            }
            return;
        }
        if (glow || empty) {
            // on your hero, one of its pieces, or the strategy screen's preview of it
            const uint8_t* ent = (const uint8_t*)desc->entity;
            const uint8_t* holder = ent;
            const uint8_t* node = nullptr;
            if (g_itemHostsReady && !ModelOf(ent, &node).empty() && node && g_ih.parent >= 0 && g_ih.owner >= 0) {
                const uint8_t* parentNode = *(const uint8_t* const*)(node + g_ih.parent);
                if (PlausiblePtr(parentNode)) {
                    const uint8_t* parentHolder = *(const uint8_t* const*)(parentNode + g_ih.owner);
                    if (PlausiblePtr(parentHolder)) holder = parentHolder;
                }
            }
            int index = EntityIndexOf(holder);
            bool mine = false;
            {
                SharedLock lock(g_rulesLock);
                mine = g_inMenu || index >= 0x4000 || IsLocalHeroNpc(holder, index);
            }
            if (mine && (empty || !g_inMenu)) {
                if (CurrentUiState() == kUiLoading || (!g_inMenu && !g_blankWorldReady) || !ResourceResidentNow(kNullParticle)) {
                    if (out) *out = -1;
                    return;
                }
                static SRWLOCK toldLock = SRWLOCK_INIT;
                static BoundedStringSet told(512);
                bool inserted = false;
                {
                    UniqueLock lock(toldLock);
                    inserted = told.Insert(name);
                }
                if (inserted) Log("[*] The game's own %s on your hero: made empty (%s)",
                    name.c_str(), empty ? "removed by the preset" : "ours shows");
                ParticleDesc blank = *desc;
                blank.name = kNullParticle;
                g_OrigCreateParticle(mgr, out, &blank);
                return;
            } else if (mine) {
                static SRWLOCK toldMenuLock = SRWLOCK_INIT;
                static BoundedStringSet told(512);
                bool inserted = false;
                {
                    UniqueLock lock(toldMenuLock);
                    inserted = told.Insert(name);
                }
                if (inserted) Log("[*] The game's own %s on your hero: not made (ours, in the preset's style)", name.c_str());
                if (out) *out = -1;
                return;
            }
        }
    }
    g_OrigCreateParticle(mgr, out, desc);
}


static int32_t CreateGlow(void* mgr, const std::string& fx, const ModelRef& host, const std::vector<GlowCp>& cps,
                          const ModelRef& parent = {}, bool meshNative = false) {
    if (!ModelRefCurrent(host) || (parent.entity.ent && !ModelRefCurrent(parent))) return -1;
    ParticleDesc d{};
    d.name = fx.c_str();
    d.attach = 2;  // PATTACH_CUSTOMORIGIN: its control points place it
    bool cp0Native = false;
    if (!cps.empty() && cps[0].cp == 0 && !cps[0].world && !cps[0].parent && cps[0].att.empty() &&
        (cps[0].attach == 1 || cps[0].attach == 9 || cps[0].attach == 10)) {
        d.attach = meshNative ? -1 : cps[0].attach;
        cp0Native = true;
    }
    d.entity = host.entity.ent;
    if (meshNative && parent.entity.ent) d.z20 = reinterpret_cast<uint64_t>(parent.entity.ent);
    d.m3c = d.m40 = -1.0f;
    d.f44 = d.f48 = d.f4c = d.f64 = d.f68 = d.f6c = FLT_MAX;
    d.m60 = -1;
    if (!LoadNow(fx)) return -1;
    if (!ModelRefCurrent(host) || (parent.entity.ent && !ModelRefCurrent(parent))) return -1;
    int32_t out = -1;
    {
        ScopedBoolGuard particleGuard(t_inOurParticle);
        g_CreateParticle(mgr, &out, &d);
    }
    if (out < 0) return -1;
    if (!ModelRefCurrent(host) || (parent.entity.ent && !ModelRefCurrent(parent))) {
        if (EntityRefCurrent(host.entity)) g_DestroyParticle(mgr, out, true, true);
        return -1;
    }
    static const float zero[3] = {0, 0, 0};
    bool hasExplicitColor = false;
    for (size_t ci = 0; ci < cps.size(); ci++) {
        auto& c = cps[ci];
        if (c.cp == 15) hasExplicitColor = true;
        if (cp0Native && ci == 0) continue;
        if (!ModelRefCurrent(host) || (parent.entity.ent && !ModelRefCurrent(parent))) {
            if (EntityRefCurrent(host.entity)) g_DestroyParticle(mgr, out, true, true);
            return -1;
        }
        if (c.world) g_SetControl(mgr, out, c.cp, c.vec, 0.0f);
        else g_SetControlEnt(mgr, out, c.cp, c.parent && parent.entity.ent ? parent.entity.ent : host.entity.ent,
                             c.attach, c.att.c_str(), zero, true, nullptr);
    }
    // Inherit hero prismatic gem colour unless glow sets explicit CP15 colour.
    void* gemNpc = parent.entity.ent ? parent.entity.ent : host.entity.ent;
    if (gemNpc && !hasExplicitColor) {
        uint32_t gemColor = 0;
        if (GemFor((const uint8_t*)gemNpc, gemColor)) {
            float rgb[3] = {(float)(gemColor & 0xFF), (float)((gemColor >> 8) & 0xFF), (float)((gemColor >> 16) & 0xFF)};
            float on[3] = {1.0f, 0.0f, 0.0f};
            g_SetControl(mgr, out, 15, rgb, 0.0f);
            g_SetControl(mgr, out, 16, on, 0.0f);
        }
        TrackGemEffect(gemNpc, out);
    }
    return out;
}

// key ("h<handle>|fx" on an item model, "e<handle>|fx" on the hero) -> effect
struct MatchEffect { int32_t index; ModelRef host, parent; };
static std::map<std::string, MatchEffect> g_matchFx;
static LONG g_matchFxVersion = -1;
static LONG g_matchFxGemVersion = -1;

static void DropMatchEffect(void* mgr, const MatchEffect& effect) {
    if (mgr && effect.index >= 0 && EntityRefCurrent(effect.host.entity))
        g_DestroyParticle(mgr, effect.index, true, true);
}

void ClearMatchEffects() {
    void* mgr = g_particlesReady && g_ParticleMgr ? g_ParticleMgr() : nullptr;
    for (auto& effect : g_matchFx) DropMatchEffect(mgr, effect.second);
    g_matchFx.clear();
}

static bool KeepMatchEffect(void* mgr, const std::string& key) {
    auto it = g_matchFx.find(key);
    if (it == g_matchFx.end()) return false;
    if (ModelRefCurrent(it->second.host) &&
        (!it->second.parent.entity.ent || ModelRefCurrent(it->second.parent))) return true;
    DropMatchEffect(mgr, it->second);
    g_matchFx.erase(it);
    return false;
}

// Applies preset style override onto local hero wearables.
static bool TellStyle(uint8_t* ent, const char* when) {
    static std::unordered_map<const void*, bool> wearables;
    static SRWLOCK lock = SRWLOCK_INIT;
    if (g_attrManagerOffset <= 0 || g_attrItemOffset < 0 || g_viewDefOffset < 0 || g_viewStyleOffset <= 0) return false;
    if (!CachedIsA(ent, ".?AVC_DOTAWearableItem@@", wearables, lock)) return false;
    uint8_t* view = ent + g_attrManagerOffset + g_attrItemOffset;
    int def = *(const uint16_t*)(view + g_viewDefOffset);
    int want = -1;
    {
        SharedLock guard(g_personaLock);
        auto s = g_itemStyles.find(def);
        if (s != g_itemStyles.end()) want = s->second;
    }
    if (want < 0 || view[g_viewStyleOffset] == (uint8_t)want) return false;
    const uint8_t* node = nullptr;
    std::string model = ModelOf(ent, &node);
    if (model.empty() || !node || QuickAsset(model)) return false;
    const uint8_t* parentNode = *(const uint8_t* const*)(node + g_ih.parent);
    const uint8_t* holder = parentNode ? *(const uint8_t* const*)(parentNode + g_ih.owner) : nullptr;
    int holderIndex = EntityIndexOf(holder);
    bool mine = false;
    {
        SharedLock guard(g_rulesLock);
        mine = holder && (holderIndex >= 0x4000 || IsLocalHeroNpc(holder, holderIndex));
    }
    if (!mine) return false;
    g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
    Log("[*] Item style (%s): entity %d item %d style %d -> %d", when, EntityIndexOf(ent), def, view[g_viewStyleOffset], want);
    if (!g_SetWearableStyle) {
        view[g_viewStyleOffset] = (uint8_t)want;
        return true;
    }
    bool changed = g_SetWearableStyle(ent, (uint8_t)want);
    // the hero's visuals made again (an NPC only)
    static std::unordered_map<const void*, bool> npcs;
    static SRWLOCK npcLock = SRWLOCK_INIT;
    const bool npc = CachedIsA(holder, ".?AVC_DOTA_BaseNPC@@", npcs, npcLock);
    if (changed && npc && g_refreshVisualsSlot > 0) {
        using RefreshFn = void (*)(void* npc);
        (*(RefreshFn**)holder)[g_refreshVisualsSlot / 8]((void*)holder);
    }
    return true;
}

void StyleTick() {
    if (g_inMenu || g_attrManagerOffset <= 0 || !g_itemHostsReady || !g_entityList) return;
    static ULONGLONG last = 0;
    static LONG lastPersonaVer = -1;
    ULONGLONG now = GetTickCount64();
    if (lastPersonaVer == g_personaVersion && now - last < (g_preGame ? 250ULL : 1000ULL)) return;
    last = now;
    lastPersonaVer = g_personaVersion;
    bool any = false;
    {
        SharedLock lock(g_personaLock);
        any = !g_itemStyles.empty();
    }
    if (!any) return;
    ForEachWorldEntity([&](int, uint32_t, const uint8_t* ent) {
        TellStyle((uint8_t*)ent, "tick");
    });
}


void MatchGlowTick() {
    if (!g_particlesReady || !g_itemHostsReady) return;
    if (g_inMenu) {
        ClearMatchEffects();
        return;
    }
    RefreshItemHosts();
    EnsureHostCpuMesh();
    const std::vector<ItemHost> hosts = g_hosts;  // resource callbacks may trigger another scan
    void* mgr = g_ParticleMgr();
    if (!mgr) return;
    g_blankWorldReady.store(LoadNow(kNullParticle) ? 1 : 0, std::memory_order_release);
    std::vector<GlowDef> defs;
    LONG version = 0;
    {
        SharedLock lock(g_glowsLock);
        defs = g_glowDefs;
        version = g_glowsVersion;
    }
    std::set<std::string> alive;
    ModelRef heroModel = CaptureModelRef(EntityRefAt(g_heroIndex));
    void* hero = heroModel.entity.ent;
    // a new glow table or prismatic gem colour: all made again
    LONG gemVer = g_gemsVersion;
    bool fresh = version != g_matchFxVersion || gemVer != g_matchFxGemVersion;
    g_matchFxVersion = version;
    g_matchFxGemVersion = gemVer;
    const std::string heroUnit = GetHeroUnit();
    if (hero && !heroUnit.empty() && !fresh) {
        for (size_t gi = 0; gi < defs.size(); gi++) {
            auto& d = defs[gi];
            if (QuickNpc(d.npc)) continue;
            // "*": an effect for whichever hero you play (the emblem)
            if (d.npc != heroUnit && d.npc != "*") continue;
            if (d.place == 1) continue;  // the item spawns it in the menu's preview only
            const ItemHost* host = nullptr;
            for (auto& h : hosts)
                if (h.key == d.item && h.holder.ent == hero && h.holder.handle == heroModel.entity.handle &&
                    ModelRefCurrent(h.model)) { host = &h; break; }
            std::vector<std::string> fxs;
            if (host || !d.hasParts) fxs.push_back(d.fx);
            else fxs = d.parts;
            std::string prefix = host ? "h" + std::to_string(host->handle) : "e" + std::to_string(heroModel.entity.handle);
            for (auto& fx : fxs) {
                std::string key = prefix + "|" + fx + (d.place == 3 ? ("|g" + std::to_string(gi)) : "");
                alive.insert(key);
                if (KeepMatchEffect(mgr, key)) continue;
                int32_t idx = CreateGlow(mgr, fx, host ? host->model : heroModel, d.cps, heroModel, d.place == 3);
                if (idx < 0) continue;  // retry against a fresh snapshot next tick
                g_matchFx[key] = {idx, host ? host->model : heroModel, heroModel};
                Log("[*] Match glow %s on %s: effect %d", fx.c_str(), host ? "the item model" : "the hero", idx);
            }
        }
    }
    if (!fresh && g_preGame) {
        std::string local;
        {
            SharedLock lock(g_rulesLock);
            local = g_localNpc;
        }
        for (auto& h : hosts) {
            int holder = h.parent >= 0 ? h.parent : (h.owner >= 0 ? h.owner : h.index);
            if (holder < 0x4000) continue;
            if (!ModelRefCurrent(h.model) || !EntityRefCurrent(h.holder)) continue;
            ModelRef parent = CaptureModelRef(h.holder);
            if (!parent.entity.ent) continue;
            for (auto& d : defs) {
                if (QuickNpc(d.npc)) continue;
                if (d.item.empty() || d.item != h.key) continue;
                if (d.place == 2) continue;  // the item spawns it in the game only
                // an ally's model on the pick screen wears its own items
                if (d.npc != local && d.npc != heroUnit) continue;
                const std::string& fx = d.fx;
                std::string key = "h" + std::to_string(h.handle) + "|" + fx;
                alive.insert(key);
                if (KeepMatchEffect(mgr, key)) continue;
                int32_t idx = CreateGlow(mgr, fx, h.model, d.cps, parent, d.place == 3);
                if (idx < 0) continue;
                g_matchFx[key] = {idx, h.model, parent};
                Log("[*] Match glow %s on the preview's item model (entity %d): effect %d", fx.c_str(), h.index, idx);
            }
        }
    }
    for (auto it = g_matchFx.begin(); it != g_matchFx.end();) {
        if (alive.count(it->first)) { ++it; continue; }
        DropMatchEffect(mgr, it->second);
        it = g_matchFx.erase(it);
    }
}

// --- Live model swaps in match / strategy phase (CSkeletonInstance::SetModel) ---
static std::map<std::string, void*> g_liveBindings;  // item model -> its binding (loaded once)
// the models loaded so in this match (any thread asks, see PersonaModelFor)
static std::set<std::string> g_liveResident;
static SRWLOCK g_liveResidentLock = SRWLOCK_INIT;

// The bindings kept for the match given back (the menu): the ones the game holds as well
void ReleaseLiveBindings() {
    for (auto& [model, binding] : g_liveBindings) {
        if (!PlausiblePtr(binding) || !IsReadableMem(static_cast<uint8_t*>(binding) + kBindingRefs, sizeof(LONG))) {
            continue;
        }
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(binding) + kBindingRefs));
    }
    g_liveBindings.clear();
}

// --- Strategy-phase resident .vpcf binding redirect table ---
struct MatchBindingSwap {
    void* target = nullptr;
    bool onlyMine = false;  // true for kNullParticle removals so another player's hero keeps its ambient
};
static SRWLOCK g_matchBindingsLock = SRWLOCK_INIT;
static std::unordered_map<void*, MatchBindingSwap> g_matchBindingSwaps;
static std::map<std::string, void*> g_matchParticleBindings;  // main thread only
static std::unordered_map<std::string, ULONGLONG> g_matchParticleRetry;
static LONG g_matchParticlesRulesVer = -1, g_matchParticlesLoadedVer = -1;
static LONG g_matchParticlesQuickVer = -1, g_matchParticlesPersonaVer = -1;
static std::string g_matchParticlesNpc;
static ULONGLONG g_matchParticlesRetryAt = 0;

void ReleaseMatchParticleBindings() {
    {
        UniqueLock lock(g_matchBindingsLock);
        g_matchBindingSwaps.clear();
    }
    for (auto& [path, binding] : g_matchParticleBindings) {
        if (!binding) continue;
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(binding) + kBindingRefs));
    }
    g_matchParticleBindings.clear();
    g_matchParticleRetry.clear();
    g_matchParticlesRulesVer = g_matchParticlesLoadedVer = -1;
    g_matchParticlesQuickVer = g_matchParticlesPersonaVer = -1;
    g_matchParticlesNpc.clear();
    g_matchParticlesRetryAt = 0;
}


static bool IsLocalHeroOrWearableForParticle(const void* entity) {
    if (!PlausiblePtr(entity) || !g_itemHostsReady) return false;
    const uint8_t* ent = (const uint8_t*)entity;
    const uint8_t* holder = ent;
    const uint8_t* node = nullptr;
    if (!ModelOf(ent, &node).empty() && PlausiblePtr(node) && g_ih.parent >= 0 && g_ih.owner >= 0) {
        const uint8_t* parentNode = ReadAt<const uint8_t*>(node, static_cast<size_t>(g_ih.parent));
        if (PlausiblePtr(parentNode)) {
            const uint8_t* own = ReadAt<const uint8_t*>(parentNode, static_cast<size_t>(g_ih.owner));
            if (PlausiblePtr(own)) holder = own;
        }
    }
    int index = EntityIndexOf(holder);
    SharedLock lock(g_rulesLock);
    return g_inMenu || index >= 0x4000 || IsLocalHeroNpc(holder, index);
}

// Returns a retained CResourceBinding* (caller releases via SafeDecrementRefCount) or nullptr.
static void* MatchParticleBindingSwap(void* binding, void* entity) {
    if (!binding || g_inMenu || t_inOurParticle) return nullptr;
    MatchBindingSwap swap{};
    void* retained = nullptr;
    {
        SharedLock lock(g_matchBindingsLock);
        auto it = g_matchBindingSwaps.find(binding);
        if (it != g_matchBindingSwaps.end()) {
            swap = it->second;
            if (swap.target && ReadAt<void*>(swap.target, 0) != nullptr &&
                TryAddRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(swap.target) + kBindingRefs))) {
                retained = swap.target;
            }
        }
    }
    if (!retained) return nullptr;
    if (swap.onlyMine && (!entity || !IsLocalHeroOrWearableForParticle(entity))) {
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(retained) + kBindingRefs));
        return nullptr;
    }
    return retained;
}

static void* MatchParticleBinding(const std::string& path, bool& loadedNew, bool& deferred) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return nullptr;
    ResourceName name;
    if (!g_SetResourceName(&name, path.c_str())) return nullptr;
    auto it = g_matchParticleBindings.find(path);
    if (it != g_matchParticleBindings.end() && it->second) {
        if (ResourceStatus(g_ResourceSystem, &name) == kResourceResident && *(void* const*)it->second &&
            *(const volatile LONG*)((const uint8_t*)it->second + kBindingRefs) > 0)
            return it->second;
        SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(it->second) + kBindingRefs));
        g_matchParticleBindings.erase(it);
    }
    ULONGLONG now = GetTickCount64();
    auto retry = g_matchParticleRetry.find(path);
    if (retry != g_matchParticleRetry.end() && now < retry->second) {
        deferred = true;
        return nullptr;
    }
    void* binding = nullptr;
    {
        ScopedBoolGuard jitGuard(t_inJitLoad);
        binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    }
    bool resident = binding && ResourceStatus(g_ResourceSystem, &name) == kResourceResident && *(void* const*)binding;
    if (!resident) {
        g_matchParticleRetry[path] = GetTickCount64() + 2000;
        deferred = true;
        Log("[-] Match particle redirect: %s not resident (deferred)", path.c_str());
        return nullptr;
    }
    g_matchParticleRetry.erase(path);
    InterlockedIncrement((volatile LONG*)((uint8_t*)binding + kBindingRefs));
    g_matchParticleBindings[path] = binding;
    loadedNew = true;
    return binding;
}

static bool EndsWithVpcf(const std::string& s) {
    return s.size() > 5 && _stricmp(s.c_str() + s.size() - 5, ".vpcf") == 0;
}

void MatchParticlePreloadTick() {
    if (g_inMenu) {
        bool hasSwaps = false;
        {
            SharedLock lock(g_matchBindingsLock);
            hasSwaps = !g_matchBindingSwaps.empty();
        }
        if (!g_matchParticleBindings.empty() || hasSwaps) ReleaseMatchParticleBindings();
        return;
    }
    if (CurrentUiState() == kUiLoading) return;
    if (!g_SetResourceName || !g_BlockingLoad || !g_OrigFindOrRegister || !g_ResourceSystem) return;
    LONG rVer = g_rulesVersion, lVer = g_loadedAsVersion, qVer = g_quickVersion, pVer = g_personaVersion;
    std::string npc;
    {
        SharedLock lock(g_rulesLock);
        npc = g_localNpc;
    }
    ULONGLONG now = GetTickCount64();
    bool retryDue = g_matchParticlesRetryAt && now >= g_matchParticlesRetryAt;
    if (!retryDue && rVer == g_matchParticlesRulesVer && lVer == g_matchParticlesLoadedVer &&
        qVer == g_matchParticlesQuickVer && pVer == g_matchParticlesPersonaVer && npc == g_matchParticlesNpc)
        return;

    struct DesiredParticle {
        std::string orig, target;
        bool targetHasRule = false;
        bool isAccountRule = false;
    };
    std::vector<DesiredParticle> desired;
    std::set<std::string> activeOrigs;
    {
        SharedLock lock(g_rulesLock);
        std::set<std::string> candidates;
        for (const auto* map : {&g_rules->replacements, &g_rules->matchReplacements, &g_rules->accountReplacements})
            for (const auto& kv : *map)
                if (EndsWithVpcf(kv.first)) candidates.insert(kv.first);
        for (const auto& orig : candidates) {
            const std::string* to = RuleFor(*g_rules, orig);
            if (!to || to->empty()) continue;
            activeOrigs.insert(orig);
            bool targetHasRule = (*to != kNullParticle) && (RuleFor(*g_rules, *to) != nullptr);
            bool accountRule = IsAccountRule(*g_rules, orig, to);
            desired.push_back({orig, *to, targetHasRule, accountRule});
        }
    }
    std::unordered_map<std::string, std::string> loadedAs;
    {
        SharedLock lock(g_loadedAsLock);
        for (const auto& kv : g_loadedAs)
            if (EndsWithVpcf(kv.first)) loadedAs.emplace(kv.first, kv.second);
    }

    std::unordered_map<void*, MatchBindingSwap> swaps;
    size_t loadedCount = 0;
    bool deferred = false;
    auto residentBindingOf = [&](const std::string& res) -> void* {
        ResourceName name;
        if (!g_SetResourceName(&name, res.c_str())) return nullptr;
        if (ResourceStatus(g_ResourceSystem, &name) != kResourceResident) return nullptr;
        return g_OrigFindOrRegister(g_ResourceSystem, &name, 0);
    };

    for (const auto& d : desired) {
        auto held = loadedAs.find(d.orig);
        if (held != loadedAs.end() && held->second == d.target) continue;  // InitForFileRead already loaded target
        void* origBinding = residentBindingOf(d.orig);
        if (!origBinding) continue;  // not resident yet; InitForFileRead will swap when loaded
        std::string loadPath = d.target;
        if (d.target != kNullParticle && d.target.compare(0, kOwnPrefixLen, kOwnPrefix) != 0) {
            auto tHeld = loadedAs.find(d.target);
            bool targetStale = (tHeld != loadedAs.end() && tHeld->second != d.target);
            if (targetStale || d.targetHasRule) loadPath = kOwnPrefix + d.target;
        }
        bool loadedNew = false;
        void* replBinding = MatchParticleBinding(loadPath, loadedNew, deferred);
        if (loadedNew) loadedCount++;
        if (replBinding && replBinding != origBinding)
            swaps[origBinding] = {replBinding, d.target == kNullParticle && d.isAccountRule};
    }

    for (const auto& kv : loadedAs) {
        if (kv.second == kv.first) continue;
        if (activeOrigs.count(kv.first) || QuickAsset(kv.first)) continue;
        void* origBinding = residentBindingOf(kv.first);
        if (!origBinding) continue;
        bool loadedNew = false;
        void* ownBinding = MatchParticleBinding(kOwnPrefix + kv.first, loadedNew, deferred);
        if (loadedNew) loadedCount++;
        if (ownBinding && ownBinding != origBinding)
            swaps[origBinding] = {ownBinding, false};
    }

    size_t swapCount = swaps.size();
    {
        UniqueLock lock(g_matchBindingsLock);
        g_matchBindingSwaps.swap(swaps);
    }

    g_matchParticlesRulesVer = rVer;
    g_matchParticlesLoadedVer = lVer;
    g_matchParticlesQuickVer = qVer;
    g_matchParticlesPersonaVer = pVer;
    g_matchParticlesNpc = npc;
    g_matchParticlesRetryAt = deferred ? GetTickCount64() + 2000 : 0;

    static size_t lastLoggedCount = (size_t)-1;
    if (loadedCount > 0 || swapCount != lastLoggedCount) {
        lastLoggedCount = swapCount;
        if (swapCount > 0 || loadedCount > 0)
            Log("[*] Match particle redirect: %zu stale binding(s) redirected (%zu newly loaded)",
                swapCount, loadedCount);
    }
}


static void* LiveBinding(const std::string& model) {
    ResourceName name;
    if (!g_SetResourceName(&name, model.c_str())) return nullptr;
    auto it = g_liveBindings.find(model);
    if (it != g_liveBindings.end()) {
        if (!it->second) return nullptr;
        // still loaded (else loaded again below)
        if (ResourceStatus(g_ResourceSystem, &name) == kResourceResident && *(void* const*)it->second) return it->second;
        Log("[*] Live model: %s was let go, loaded again", model.c_str());
        void* stale = it->second;
        g_liveBindings.erase(it);
        if (PlausiblePtr(stale) && IsReadableMem(static_cast<uint8_t*>(stale) + kBindingRefs, sizeof(LONG))) {
            SafeDecrementRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(stale) + kBindingRefs));
        }
    }
    void* binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    bool resident = binding && ResourceStatus(g_ResourceSystem, &name) == kResourceResident && *(void* const*)binding;
    Log("[%c] Live model: %s loaded %s", resident ? '+' : '-', model.c_str(), resident ? "" : "(not resident)");
    if (!resident) binding = nullptr;
    if (binding) InterlockedIncrement((volatile LONG*)((uint8_t*)binding + kBindingRefs));
    g_liveBindings[model] = binding;
    if (resident) {
        UniqueLock lock(g_liveResidentLock);
        g_liveResident.insert(model);
    }
    return binding;
}

bool IsLiveResident(const std::string& model) {
    SharedLock lock(g_liveResidentLock);
    return g_liveResident.count(model) != 0;
}

bool PersonaModelFor(const char* name, std::string& out) {
    if (!name) return false;
    size_t len = strlen(name);
    bool compiled = len > 7 && _stricmp(name + len - 7, ".vmdl_c") == 0;
    if (!compiled && (len < 6 || _stricmp(name + len - 5, ".vmdl") != 0)) return false;
    std::string base = Normalize(name);
    if (compiled) base.resize(base.size() - 2);
    std::string to;
    {
        SharedLock lock(g_rulesLock);
        const std::string* r = RuleFor(*g_rules, base);
        if (r && IsPersonaRule(*g_rules, base, r) && r->size() > 5 && r->compare(r->size() - 5, 5, ".vmdl") == 0) to = *r;
    }
    if (to.empty() || !IsLiveResident(to) || !IsLiveResident(base)) return false;
    out = compiled ? to + "_c" : to;
    return true;
}

void PreloadPersonaModels() {
    if (g_inMenu || !g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return;
    std::vector<std::pair<std::string, std::string>> pairs;
    {
        SharedLock lock(g_rulesLock);
        for (auto& r : g_rules->matchReplacements) {
            const std::string& dst = r.first;
            if (dst.size() < 6 || dst.compare(dst.size() - 5, 5, ".vmdl") != 0) continue;
            const std::string* to = RuleFor(*g_rules, dst);
            if (to && IsPersonaRule(*g_rules, dst, to) && to->size() > 5 && to->compare(to->size() - 5, 5, ".vmdl") == 0)
                pairs.push_back({dst, *to});
        }
    }
    for (auto& pr : pairs) {
        LiveBinding(pr.first);
        LiveBinding(pr.second);
    }
    static size_t logged = (size_t)-1;
    if (pairs.size() != logged) {
        logged = pairs.size();
        Log("[*] Persona models for the match: %zu loaded with their originals", pairs.size());
    }
}

struct LiveSwap {
    const uint8_t* node;
    const uint8_t* ent;
    int index;
    uint32_t handle;
    std::string model, base, desired;
    bool wearable;
    int kind;  // 0 a model, 1 a body: a persona's put on live (or its own again)
};

static bool LiveSwapCurrent(const LiveSwap& swap) {
    if (!EntityRefCurrent({(void*)swap.ent, swap.handle})) return false;
    const uint8_t* node = nullptr;
    return ModelOf(swap.ent, &node) == swap.model && node == swap.node;
}
// Bodies changed live (a persona's body on a hero made with its own, or its own again)
static std::set<uint32_t> g_bodyLive;
static std::unordered_map<uint32_t, std::pair<std::string, std::string>> g_liveOrig;

bool IsLocalHeroNpc(const uint8_t* ent, int index) {
    thread_local std::unordered_map<const void*, bool> npcs;
    if (!ent) return false;
    if (g_heroIndex > 0 && index == g_heroIndex) return true;
    if (g_localNpc.empty() || !IsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs)) return false;
    if (g_unitNameOffset > 0) {
        const char* unit = UnitNameOf(ent);
        if (unit && *unit) return g_localNpc == unit;
    }
    int owner = (int)(*(const uint32_t*)(ent + g_ih.ownerEntity) & 0x7fff);
    return g_heroIndex > 0 && owner == g_heroIndex;
}

// The model a hero's merged one is made of: "x_c_1.vmdl" -> "x.vmdl" (others as they are)
std::string UncombinedName(const std::string& m) {
    if (m.size() < 10 || m.compare(m.size() - 5, 5, ".vmdl") != 0) return m;
    size_t dot = m.size() - 5, i = dot;
    while (i > 0 && isdigit((unsigned char)m[i - 1])) i--;
    if (i == dot || i < 3 || m.compare(i - 3, 3, "_c_") != 0) return m;
    return m.substr(0, i - 3) + ".vmdl";
}

static bool IsHeroModelRule(const Rules& rules, const std::string& from, const std::string* to) {
    if (!to || to->size() < 6 || to->compare(to->size() - 5, 5, ".vmdl") != 0) return false;
    if (IsPersonaRule(rules, from, to) || IsAccountRule(rules, from, to)) return true;
    auto heroes = rules.heroes.find(from);
    return heroes != rules.heroes.end() &&
        std::find(heroes->second.begin(), heroes->second.end(), g_localNpc) != heroes->second.end();
}

static const std::string* WearableModelFor(const Rules& rules, const uint8_t* ent) {
    if (g_attrManagerOffset <= 0 || g_attrItemOffset < 0 || g_viewDefOffset < 0 ||
        g_personaShownNpcs.count(g_localNpc)) return nullptr;
    auto hero = rules.wearableModels.find(g_localNpc);
    if (hero == rules.wearableModels.end()) return nullptr;
    thread_local std::unordered_map<const void*, bool> wearables;
    if (!IsA(ent, ".?AVC_DOTAWearableItem@@", wearables)) return nullptr;
    const uint8_t* definition = ent + g_attrManagerOffset + g_attrItemOffset + g_viewDefOffset;
    if (!PlausiblePtr(definition)) return nullptr;
    auto item = hero->second.find(*(const uint16_t*)definition);
    return item != hero->second.end() ? &item->second : nullptr;
}

void LiveModelTick() {
    if (g_inMenu) {
        ReleaseLiveBindings();  // the match's just-in-time manifest goes with it
        g_liveOrig.clear();
        g_bodyLive.clear();
        UniqueLock lock(g_liveResidentLock);
        g_liveResident.clear();
        return;
    }
    if (!g_itemHostsReady || !g_entityList || !g_SkeletonSetModel || !g_BlockingLoad || !g_SetResourceName || !g_ResourceSystem) return;
    std::vector<LiveSwap> todo;
    std::set<uint32_t> seen;
    std::vector<EntityRef> originals;  // bodies made with a persona's model: shown with their pieces
    std::vector<EntityRef> unhide;     // pieces merged into a body put on live since
    thread_local std::unordered_map<const void*, bool> npcs;
    std::set<std::string> baseNoMerge;
    {
        SharedLock lock(g_personaLock);
        baseNoMerge = g_noMerge;
    }
    std::string heroModelLog;
    {
        SharedLock rulesLock(g_rulesLock);
    // Bodies may already have been handed out under the replacement's name.
    const bool nativePreview = g_preGame && QuickNpc(g_localNpc);
    // Cache bodyModels and refit-expanded noMerge across ticks while rules & match state are unchanged.
    struct LiveRuleCache {
        const Rules* rules = nullptr;
        uint64_t epoch = 0;
        size_t repSz = 0, matchSz = 0, accSz = 0;
        LONG rulesVer = -1, personaVer = -1, quickVer = -1, inMenu = -1, preGame = -1;
        std::string localNpc;
        std::set<std::string> baseNoMerge;
        std::set<std::string> bodyModels;
        std::set<std::string> noMerge;
    };
    static LiveRuleCache ruleCache;
    if (ruleCache.rules != g_rules || ruleCache.epoch != g_rules->epoch ||
        ruleCache.repSz != g_rules->replacements.size() ||
        ruleCache.matchSz != g_rules->matchReplacements.size() ||
        ruleCache.accSz != g_rules->accountReplacements.size() ||
        ruleCache.rulesVer != g_rulesVersion || ruleCache.personaVer != g_personaVersion ||
        ruleCache.quickVer != g_quickVersion || ruleCache.inMenu != g_inMenu ||
        ruleCache.preGame != g_preGame || ruleCache.localNpc != g_localNpc ||
        ruleCache.baseNoMerge != baseNoMerge) {
        ruleCache.rules = g_rules;
        ruleCache.epoch = g_rules->epoch;
        ruleCache.repSz = g_rules->replacements.size();
        ruleCache.matchSz = g_rules->matchReplacements.size();
        ruleCache.accSz = g_rules->accountReplacements.size();
        ruleCache.rulesVer = g_rulesVersion;
        ruleCache.personaVer = g_personaVersion;
        ruleCache.quickVer = g_quickVersion;
        ruleCache.inMenu = g_inMenu;
        ruleCache.preGame = g_preGame;
        ruleCache.localNpc = g_localNpc;
        ruleCache.baseNoMerge = baseNoMerge;
        ruleCache.bodyModels.clear();
        ruleCache.noMerge = baseNoMerge;
        for (auto* swaps : {&g_rules->replacements, &g_rules->matchReplacements, &g_rules->accountReplacements})
            for (auto& r : *swaps) {
                const std::string* to = RuleFor(*g_rules, r.first);
                if (IsHeroModelRule(*g_rules, r.first, to)) ruleCache.bodyModels.insert(*to);
                if (to && ruleCache.noMerge.count(r.first)) ruleCache.noMerge.insert(*to);
            }
    }
    const std::set<std::string>& bodyModels = ruleCache.bodyModels;
    const std::set<std::string>& noMerge = ruleCache.noMerge;
    ForEachWorldModel([&](int index, uint32_t handle, const uint8_t* ent, const uint8_t* node, const std::string& model) {
        seen.insert(handle);
        // the model its swap is looked up by: the one the game gave it
        std::string base = model;
        auto o = g_liveOrig.find(handle);
        if (o != g_liveOrig.end()) {
            if (model == o->second.first || model == o->second.second) base = o->second.first;
            else g_liveOrig.erase(o);  // the game gave it another model since
        }
        bool npc = IsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs);
        const std::string lookup = npc ? UncombinedName(base) : base;
        const std::string* to = RuleFor(*g_rules, lookup);
        if (!npc)
            if (const std::string* worn = WearableModelFor(*g_rules, ent)) to = worn;
        bool persona = to && IsPersonaRule(*g_rules, lookup, to);
        bool body = npc && IsHeroModelRule(*g_rules, lookup, to);
        bool restore = !to && g_liveOrig.count(handle);
        const uint8_t* parentNode = *(const uint8_t* const*)(node + g_ih.parent);
        if (nativePreview) {
            if (npc && (index >= 0x4000 || IsLocalHeroNpc(ent, index))) return;
            if (parentNode) {
                const uint8_t* holder = *(const uint8_t* const*)(parentNode + g_ih.owner);
                int holderIndex = EntityIndexOf(holder);
                if (holderIndex >= 0x4000 || IsLocalHeroNpc(holder, holderIndex)) return;
            }
        }
        if (parentNode && !npc && g_hiddenByCombinerOffset > 0 && g_SetHiddenByCombiner &&
            *(const uint8_t*)(ent + g_hiddenByCombinerOffset)) {
            const uint8_t* holderEnt = *(const uint8_t* const*)(parentNode + g_ih.owner);
            const uint8_t* id = holderEnt ? *(const uint8_t* const*)(holderEnt + g_ih.entity) : nullptr;
            const int holder = EntityIndexOf(holderEnt);
            const bool mine = holder >= 0x4000 || IsLocalHeroNpc(holderEnt, holder);
            const uint8_t* holderModelNode = nullptr;
            if (mine && id && (g_bodyLive.count(*(const uint32_t*)(id + 0x10)) ||
                              bodyModels.count(ModelOf(holderEnt, &holderModelNode))))
                unhide.push_back({(void*)ent, handle});
            // a piece of your hero not merged into its model (see g_noMerge)
            else if (mine && (noMerge.count(model) || (to && noMerge.count(*to))))
                unhide.push_back({(void*)ent, handle});
        }
        if (g_heroIndex > 0 && index == g_heroIndex) {
            // Defer logging until after `g_rulesLock` is released so disk I/O never runs under the lock.
            static std::string lastNote;
            std::string note = model + "|" + (to ? *to : std::string("-")) + (persona ? "|p" : "") +
                               (parentNode ? "|parented" : "");
            if (note != lastNote) {
                lastNote = note;
                heroModelLog = std::string("[*] Your hero's model: ") + model + " (swap " +
                               (to ? *to : std::string("none")) + (persona ? ", the persona's" : "") +
                               (parentNode ? ", parented" : "") + ")";
            }
        }
        if (npc && (body || (restore && g_bodyLive.count(handle)))) {
            if (index < 0x4000 && !IsLocalHeroNpc(ent, index)) return;
            const std::string want = body ? *to : base;
            if (want.size() < 6 || want.compare(want.size() - 5, 5, ".vmdl") != 0) return;
            todo.push_back({node, ent, index, handle, model, base, want, false, 1});
            return;
        }
        if (npc && bodyModels.count(model) && (index >= 0x4000 || IsLocalHeroNpc(ent, index))) {
            originals.push_back({(void*)ent, handle});
            return;
        }
        if (!to && !restore) return;
        const std::string desired = to ? *to : base;
        if (desired.size() < 5 || desired.compare(desired.size() - 5, 5, ".vmdl") != 0) return;
        if (parentNode) {
            const uint8_t* holderEnt = *(const uint8_t* const*)(parentNode + g_ih.owner);
            int holder = EntityIndexOf(holderEnt);
            if (holder < 0x4000 && !IsLocalHeroNpc(holderEnt, holder)) return;
        } else {
            auto heroes = g_rules->heroes.find(base);
            if (heroes != g_rules->heroes.end() && !heroes->second.empty()) return;
        }
        todo.push_back({node, ent, index, handle, model, base, desired, parentNode != nullptr, 0});
    });
    }
    if (!heroModelLog.empty()) Log("%s", heroModelLog.c_str());
    for (auto it = g_liveOrig.begin(); it != g_liveOrig.end();) it = seen.count(it->first) ? std::next(it) : g_liveOrig.erase(it);
    for (auto it = g_bodyLive.begin(); it != g_bodyLive.end();) it = seen.count(*it) ? std::next(it) : g_bodyLive.erase(it);
    for (auto& w : unhide) if (EntityRefCurrent(w)) UnhideWearable(w.ent);
    if (g_isOriginalOffset > 0)
        for (auto& ref : originals)
            if (EntityRefCurrent(ref) && *(const uint8_t*)((uint8_t*)ref.ent + g_isOriginalOffset) != 1)
                *((uint8_t*)ref.ent + g_isOriginalOffset) = 1;
    for (auto& s : todo) {
        if (!LiveSwapCurrent(s)) continue;
        if (s.kind == 1) {
            void* binding = LiveBinding(s.desired);
            if (!binding || !LiveSwapCurrent(s)) continue;
            bool on = s.desired != s.base;
            if (on) g_liveOrig[s.handle] = {s.base, s.desired};
            else g_liveOrig.erase(s.handle);
            if (g_isOriginalOffset > 0) {
                uint8_t want = on ? 1 : 0;
                if (*(const uint8_t*)(s.ent + g_isOriginalOffset) != want) *(uint8_t*)(s.ent + g_isOriginalOffset) = want;
            }
            void* current = g_ih.modelHandle >= 0 ? *(void* const*)(s.node + g_ih.modelState + g_ih.modelHandle) : nullptr;
            if (on) g_bodyLive.insert(s.handle);
            else g_bodyLive.erase(s.handle);
            if (current == binding) continue;
            g_SkeletonSetModel((void*)s.node, binding);
            if (g_tickScan) g_tickScan->modelsValid = false;
            g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
            Log("[*] Live body: entity %d %s -> %s", s.index, s.model.c_str(), s.desired.c_str());
            continue;
        }
        std::string held = s.model;
        {
            SharedLock lock(g_loadedAsLock);
            auto f = g_loadedAs.find(s.model);
            if (f != g_loadedAs.end()) held = f->second;
        }
        if (g_ih.modelHandle < 0 && held == s.desired) continue;
        void* binding = LiveBinding(s.desired);
        if (!binding || !LiveSwapCurrent(s)) continue;
        // remembered while it wears a model of ours
        if (s.desired != s.base) g_liveOrig[s.handle] = {s.base, s.desired};
        else g_liveOrig.erase(s.handle);
        void* current = g_ih.modelHandle >= 0 ? *(void* const*)(s.node + g_ih.modelState + g_ih.modelHandle) : nullptr;
        if (current == binding) continue;
        g_SkeletonSetModel((void*)s.node, binding);
        if (g_tickScan) g_tickScan->modelsValid = false;
        g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
        static BoundedStringSet logged(512);
        std::string key = s.model + ">" + s.desired + (s.wearable ? "#" + std::to_string(s.index) : std::string());
        if (logged.Insert(std::move(key)))
            Log("[*] Live model: entity %d %s (read as %s) -> %s", s.index, s.model.c_str(), held.c_str(), s.desired.c_str());
    }
}



void ResetParticlesLoopState(int kind) {
    if (kind >= 0 && kind < 2) {
        g_itemHostsSent[kind] = "{}";
        g_entityGemsSent[kind] = "{}";
    }
}

void OnParticlesMenuChanged(bool) {
    ClearQuickParticles();
    {
        UniqueLock lock(g_quickLock);
        g_quickParticlesReady.clear();
    }
    ClearMatchEffects();
    ReleaseMatchParticleBindings();
    ReleaseCpuMeshBindings();
    g_resourceRetry.clear();
    g_worldResources.clear();
    g_blankWorldReady.store(0, std::memory_order_release);
    g_hosts.clear();
    g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
    g_itemHostsJs = "{}";
    g_entityGemsJs = "{}";
    g_itemHostsSent[kDash] = g_itemHostsSent[kHud] = "";
    g_entityGemsSent[kDash] = g_entityGemsSent[kHud] = "";
    SetAttackBinding(nullptr);
    g_attackBound.clear();
}

void RunWorldTick(int kind) {
    static WorldScan s_tickScan;
    if (g_itemHostsReady && g_entityList) {
        BuildWorldScan(s_tickScan);
        g_tickScan = &s_tickScan;
    }
    StyleTick();
    LiveModelTick();
    MatchParticlePreloadTick();
    if (!g_inMenu && kind == kHud) MaybeRefreshAbilityIcons(kHud);
    MatchGlowTick();
    MaybeSendItemHosts(kind);
    AttackFxTick();
    MatGroupTick();
    GemTick();
    g_tickScan = nullptr;
}

}  // namespace dsl
