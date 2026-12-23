#include "particles_internal.h"
#include "offsets.h"

#include <algorithm>

namespace dsl {

std::atomic<LONG> g_modelVersion{0};

namespace {

std::vector<ItemHost> g_hosts;
std::string g_entityGemsJs = "{}";
std::string g_entityGemsSent[2] = {"{}", "{}"};
std::string g_itemHostsSent[2] = {"{}", "{}"};
std::string g_itemHostsJs = "{}";
std::unordered_map<std::string, void*> g_cpuMeshBindings;
std::unordered_map<std::string, ULONGLONG> g_cpuMeshRetry;

std::string ScanItemHosts() {
    g_hosts.clear();
    std::unordered_map<std::string, std::string> wanted;
    bool hasGems = false;
    {
        SharedLock lock(g_glowsLock);
        wanted = g_itemModels;
        hasGems = !g_gems.empty();
    }
    std::map<std::string, std::string> found;  // item model -> "[entity,handle,parent,owner],..."
    std::string entityGems;
    std::string attached;                      // models on other entities (for the log)
    int attachedCount = 0;
    if (!wanted.empty() || hasGems) {
        ForEachWorldModel([&](int index, uint32_t handle, const uint8_t* ent, const uint8_t* node, const std::string& model) {
            uint32_t gc = 0;
            if ((hasGems && GemFor(ent, gc)) || EntityNativeGem(ent, gc)) {
                entityGems += (entityGems.empty() ? "" : ",") + std::to_string(index) + ":[" +
                              std::to_string(gc & 0xFF) + "," + std::to_string((gc >> 8) & 0xFF) + "," +
                              std::to_string((gc >> 16) & 0xFF) + "]";
            }
            const uint8_t* parentNode = ReadAt<const uint8_t*>(node, g_ih.parent);
            auto it = wanted.find(model);
            if (it == wanted.end()) {
                if (PlausiblePtr(parentNode) && attachedCount++ < 40) attached += " " + std::to_string(index) + ":" + model;
                return;
            }
            const uint8_t* holderEnt = PlausiblePtr(parentNode) ? ReadAt<const uint8_t*>(parentNode, g_ih.owner) : nullptr;
            int parent = PlausiblePtr(holderEnt) ? EntityIndexOf(holderEnt) : -1;
            uint32_t ownerHandle = ReadAt<uint32_t>(ent, g_ih.ownerEntity);
            int owner = ownerHandle == 0xFFFFFFFF ? -1 : (int)(ownerHandle & 0x7fff);
            ModelRef ref{{(void*)ent, handle}, node, model, nullptr};
            if (g_ih.modelHandle >= 0) ref.binding = ReadAt<void*>(node, g_ih.modelState + g_ih.modelHandle);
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

void ReleaseCpuMeshBindings() {
    for (auto& [model, binding] : g_cpuMeshBindings) {
        SafeReleaseBinding(binding);
    }
    g_cpuMeshBindings.clear();
    g_cpuMeshRetry.clear();
}

void* CpuMeshBinding(const std::string& model) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return nullptr;
    std::string own = OwnPrefix() + model;
    ResourceName name;
    if (!g_SetResourceName(&name, own.c_str())) return nullptr;
    auto it = g_cpuMeshBindings.find(model);
    if (it != g_cpuMeshBindings.end() && it->second) {
        if (ResourceStatus(g_ResourceSystem, &name) == kResourceResident && ModelHasCpuMesh(it->second)) {
            return it->second;
        }
        SafeReleaseBinding(it->second);
        g_cpuMeshBindings.erase(it);
    }
    ULONGLONG now = GetTickCount64();
    auto rt = g_cpuMeshRetry.find(model);
    if (rt != g_cpuMeshRetry.end() && now - rt->second < 5000) return nullptr;
    void* binding = nullptr;
    {
        ScopedBoolGuard jitGuard(Tls().inJitLoad);
        binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    }
    if (!binding || ResourceStatus(g_ResourceSystem, &name) != kResourceResident || !ModelHasCpuMesh(binding)) {
        g_cpuMeshRetry[model] = now;
        return nullptr;
    }
    g_cpuMeshRetry.erase(model);
    if (!TryRetainBinding(binding)) {
        g_cpuMeshRetry[model] = now;
        return nullptr;
    }
    g_cpuMeshBindings[model] = binding;
    NoteCpuMeshUpgrade(model);
    return binding;
}

}  // namespace

const std::vector<ItemHost>& CurrentItemHosts() {
    return g_hosts;
}

bool ResolveItemHosts() {
    HMODULE cl = GetModuleHandleA(OBF_LIT("client.dll").c_str());
    if (!cl) return false;
    static std::atomic<int> attempt{0};
    if (attempt.exchange(1, std::memory_order_acq_rel) != 0) {
        return g_itemHostsReady.load(std::memory_order_acquire) != 0;
    }
    Section text{}, rdata{}, data{};
    if (!ModuleSection(cl, ".text", text) || !ModuleSection(cl, ".rdata", rdata) || !ModuleSection(cl, ".data", data)) {
        Log("[-] Item models: client.dll sections not found");
        attempt.store(0, std::memory_order_release);
        return false;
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
        {"C_DOTA_BaseNPC", "m_iszUnitName", &g_unitNameOffset},
        {"C_DOTA_BaseNPC", "m_nIsOriginalModel", &g_isOriginalOffset},
        {"C_DOTAWearableItem", "m_bHiddenByCombiner", &g_hiddenByCombinerOffset},
        {"C_EconEntity", "m_AttributeManager", &g_attrManagerOffset},
        {"CAttributeContainer", "m_Item", &g_attrItemOffset},
        {"C_AttributeContainer", "m_Item", &g_attrItemOffset},
        {"C_EconItemView", "m_iItemDefinitionIndex", &g_viewDefOffset},
        {"C_EconItemView", "m_nOverrideStyle", &g_viewStyleOffset},
        {"CEconItemView", "m_iItemDefinitionIndex", &g_viewDefOffset},
        {"CEconItemView", "m_nOverrideStyle", &g_viewStyleOffset},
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
    if (bind) {
        uint8_t* pMin = (static_cast<size_t>(bind - text.start) > 0x200) ? (bind - 0x200) : text.start;
        for (uint8_t* p = bind;; p--) {
            if (InSection(text, p, 7) && p[0] == 0x4C && p[1] == 0x8B && p[2] == 0x15) {
                list = (void**)(p + 7 + ReadAt<int32_t>(p, 3));
                break;
            }
            if (p == pMin) break;
        }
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
    // Hook Personas, CosmeticPicker (g_IsItemVisible), and NativeInventory first so
    // SoCacheSubscribed is intercepted before GC connects with visibility and view offsets ready.
    ResolvePersonas(text, rdata, data);
    ResolveCosmeticPicker(text, rdata);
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
    ResolveStances(text, rdata, data);
    ResolvePersonaEvent(text);
    // the function asserting "CSkeletonInstance::SetModel"
    g_SkeletonSetModel = (SkeletonSetModelFn)FunctionStart(FindRipRef(text, FindString(rdata, "CSkeletonInstance::SetModel")));
    Log("[%c] Live models: CSkeletonInstance::SetModel %p", g_SkeletonSetModel ? '+' : '-', (void*)g_SkeletonSetModel);
    if (!ok) return false;
    // Publish after all Resolve* calls have populated shared offsets and hooks.
    g_itemHostsReady.store(1, std::memory_order_release);
    return true;
}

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

bool EnsureHostCpuMesh() {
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
        void* cur = ReadAt<void*>(h.model.node, g_ih.modelState + g_ih.modelHandle);
        if (ModelHasCpuMesh(cur)) continue;
        void* binding = CpuMeshBinding(h.model.model);
        if (!binding || !EntityRefCurrent(h.model.entity)) continue;
        g_SkeletonSetModel((void*)h.model.node, binding);
        upgraded = true;
        Log("[+] CPU mesh enabled on entity %d (%s)", h.index, h.model.model.c_str());
    }
    if (upgraded) {
        InvalidateTickScan();
        g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
        RefreshItemHosts(true);
    }
    return upgraded;
}

static bool IsWearableEntity(void* ent) {
    static std::unordered_map<const void*, bool> wearables;
    static SRWLOCK wearableLock = SRWLOCK_INIT;
    return CachedIsA(ent, ".?AVC_DOTAWearableItem@@", wearables, wearableLock);
}

void UnhideWearable(void* ent) {
    if (!PlausiblePtr(ent) || !g_SetHiddenByCombiner) return;
    if (!IsWearableEntity(ent)) return;
    g_SetHiddenByCombiner(ent, false);
    using UpdateVisFn = void (*)(void* wearable);
    void** vt = ReadAt<void**>(ent, 0);
    if (PlausiblePtr(vt) && IsReadableMem(vt + (0x388 / 8), sizeof(void*)) && PlausiblePtr(vt[0x388 / 8])) {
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
                    IsWearableEntity(h.ent) &&
                    ReadAt<uint8_t>(h.ent, g_hiddenByCombinerOffset)) {
                    unhide.push_back(h.model.entity);
                }
            }
            for (const auto& ref : unhide) {
                if (EntityRefCurrent(ref)) UnhideWearable(ref.ent);
            }
            if (!unhide.empty()) InvalidateTickScan();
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
        RunDynamicScript(panel, "hosts", OBF_LIT("if (typeof " UI_ID(SetItemHosts) " === 'function') " UI_ID(SetItemHosts) "(") + js + OBF_LIT(");"));
    }
    if (sendGems) {
        g_entityGemsSent[kind] = gemsJs;
        RunDynamicScript(panel, "entity_gems", OBF_LIT("if (typeof " UI_ID(SetEntityGems) " === 'function') " UI_ID(SetEntityGems) "(") + gemsJs + OBF_LIT(");"));
    }
    InvalidateTickScan();
}

void ResetParticlesLoopState(int kind) {
    if (kind >= 0 && kind < 2) {
        g_itemHostsSent[kind] = "{}";
        g_entityGemsSent[kind] = "{}";
    }
}

void OnParticlesMenuChanged(bool) {
    ResetMatchParticlesOnMenuChange();
    ResetLiveModelsOnMenuChange();
    ReleaseCpuMeshBindings();
    g_hosts.clear();
    g_modelVersion.fetch_add(1, std::memory_order_acq_rel);
    g_itemHostsJs = "{}";
    g_entityGemsJs = "{}";
    g_itemHostsSent[kDash] = g_itemHostsSent[kHud] = "";
    g_entityGemsSent[kDash] = g_entityGemsSent[kHud] = "";
    ResetAttackFxOnMenuChange();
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
