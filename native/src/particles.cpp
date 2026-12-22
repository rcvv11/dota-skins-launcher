#include "particles_internal.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cfloat>
#include <cstring>
#include <iterator>

namespace dsl {

namespace {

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
GetParticleMgrFn g_ParticleMgr = nullptr;
CreateParticleFn g_CreateParticle = nullptr;
SetControlFn g_SetControl = nullptr;
SetControlEntFn g_SetControlEnt = nullptr;
DestroyParticleFn g_DestroyParticle = nullptr;
CreateParticleFn g_OrigCreateParticle = nullptr;
uint8_t* g_scriptCreate = nullptr;  // the scripts' CreateParticle (see HookedCreateParticle)
std::atomic<LONG> g_particlesReady{0};

struct QuickParticle { void* manager; int32_t index; EntityRef owner; std::string name; };
std::vector<QuickParticle> g_quickParticles;

thread_local bool t_inOurParticle = false;

// CGameParticleManager::vtable+0x48 (binding-based particle creation).
using CreateParticleByBindingFn = void (*)(void* mgr, int32_t idx, void* binding, ParticleDesc* desc);
CreateParticleByBindingFn g_OrigCreateParticleByBinding = nullptr;
bool g_particleBindingHooked = false;

// Loads a resource now (a match: into its just-in-time manifest), true when it is resident
std::map<std::string, ULONGLONG> g_resourceRetry;  // interface thread only
std::set<std::string> g_worldResources;
std::atomic<LONG> g_blankWorldReady{0};

// key ("h<handle>|fx" on an item model, "e<handle>|fx" on the hero) -> effect
struct MatchEffect { int32_t index; ModelRef host, parent; };
std::map<std::string, MatchEffect> g_matchFx;
LONG g_matchFxVersion = -1;
LONG g_matchFxGemVersion = -1;

// --- Strategy-phase resident .vpcf binding redirect table ---
struct MatchBindingSwap {
    void* target = nullptr;
    bool onlyMine = false;  // true for kNullParticle removals so another player's hero keeps its ambient
};
Locked<std::unordered_map<void*, MatchBindingSwap>> g_matchBindingSwaps;
std::map<std::string, void*> g_matchParticleBindings;  // main thread only
std::unordered_map<std::string, ULONGLONG> g_matchParticleRetry;
LONG g_matchParticlesRulesVer = -1, g_matchParticlesLoadedVer = -1;
LONG g_matchParticlesQuickVer = -1, g_matchParticlesPersonaVer = -1;
std::string g_matchParticlesNpc;
ULONGLONG g_matchParticlesRetryAt = 0;

void HookedCreateParticleByBinding(void* mgr, int32_t idx, void* binding, ParticleDesc* desc) {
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

uint8_t* ResolveParticleBindingTarget(const uint8_t* base, const Section& text,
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

bool LoadNow(const std::string& res) {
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
    } else {
        g_resourceRetry[res] = GetTickCount64() + 2000;
    }
    Log("[%c] Loaded %s%s", ok ? '+' : '-', res.c_str(), ok ? "" : " (not resident; deferred)");
    return ok;
}

bool LoadQuickParticle(const std::string& fx) {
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

void HookedCreateParticle(void* mgr, int32_t* out, ParticleDesc* desc) {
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
                const uint8_t* parentNode = ReadAt<const uint8_t*>(node, g_ih.parent);
                if (PlausiblePtr(parentNode)) {
                    const uint8_t* holder = ReadAt<const uint8_t*>(parentNode, g_ih.owner);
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
        std::string localNpc;
        if (!g_inMenu) {
            SharedLock lock(g_rulesLock);
            localNpc = g_localNpc;
        }
        {
            SharedLock lock(g_glowsLock);
            for (auto& d : g_glowDefs) {
                if (d.fx != name || d.npc == "*") continue;
                if (g_inMenu || localNpc.empty() || d.npc == localNpc) {
                    glow = true;
                    quickGlow |= QuickNpc(d.npc);
                    break;
                }
            }
        }
        if (quickGlow && g_itemHostsReady) {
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
            bool mine = g_inMenu != 0;
            if (g_itemHostsReady) {
                if (!ModelOf(ent, &node).empty() && node && g_ih.parent >= 0 && g_ih.owner >= 0) {
                    const uint8_t* parentNode = ReadAt<const uint8_t*>(node, g_ih.parent);
                    if (PlausiblePtr(parentNode)) {
                        const uint8_t* parentHolder = ReadAt<const uint8_t*>(parentNode, g_ih.owner);
                        if (PlausiblePtr(parentHolder)) holder = parentHolder;
                    }
                }
                int index = EntityIndexOf(holder);
                SharedLock lock(g_rulesLock);
                mine = g_inMenu || index >= 0x4000 || IsLocalHeroNpc(holder, index);
            }
            if (mine && (empty || !g_inMenu)) {
                if (CurrentUiState() == kUiLoading || (!g_inMenu && !g_blankWorldReady) || !ResourceResidentNow(kNullParticle)) {
                    if (out) *out = -1;
                    return;
                }
                static Locked<BoundedStringSet> told(512);
                if (told.Write()->Insert(name)) Log("[*] The game's own %s on your hero: made empty (%s)",
                    name.c_str(), empty ? "removed by the preset" : "ours shows");
                ParticleDesc blank = *desc;
                blank.name = kNullParticle;
                g_OrigCreateParticle(mgr, out, &blank);
                return;
            } else if (mine) {
                static Locked<BoundedStringSet> toldMenu(512);
                if (toldMenu.Write()->Insert(name)) Log("[*] The game's own %s on your hero: not made (ours, in the preset's style)", name.c_str());
                if (out) *out = -1;
                return;
            }
        }
    }
    g_OrigCreateParticle(mgr, out, desc);
}

int32_t CreateGlow(void* mgr, const std::string& fx, const ModelRef& host, const std::vector<GlowCp>& cps,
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

void DropMatchEffect(void* mgr, const MatchEffect& effect) {
    if (mgr && effect.index >= 0 && EntityRefCurrent(effect.host.entity))
        g_DestroyParticle(mgr, effect.index, true, true);
}

bool KeepMatchEffect(void* mgr, const std::string& key) {
    auto it = g_matchFx.find(key);
    if (it == g_matchFx.end()) return false;
    if (ModelRefCurrent(it->second.host) &&
        (!it->second.parent.entity.ent || ModelRefCurrent(it->second.parent))) return true;
    DropMatchEffect(mgr, it->second);
    g_matchFx.erase(it);
    return false;
}

// Applies preset style override onto local hero wearables.
bool TellStyle(uint8_t* ent, const char* when) {
    static std::unordered_map<const void*, bool> wearables;
    static SRWLOCK lock = SRWLOCK_INIT;
    if (g_attrManagerOffset <= 0 || g_attrItemOffset < 0 || g_viewDefOffset < 0 || g_viewStyleOffset <= 0) return false;
    if (!CachedIsA(ent, ".?AVC_DOTAWearableItem@@", wearables, lock)) return false;
    uint8_t* view = ent + g_attrManagerOffset + g_attrItemOffset;
    int def = ReadAt<uint16_t>(view, g_viewDefOffset);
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
    const uint8_t* parentNode = ReadAt<const uint8_t*>(node, g_ih.parent);
    const uint8_t* holder = PlausiblePtr(parentNode) ? ReadAt<const uint8_t*>(parentNode, g_ih.owner) : nullptr;
    if (!PlausiblePtr(holder)) return false;
    int holderIndex = EntityIndexOf(holder);
    EntityRef holderRef = holderIndex >= 0 ? EntityRefAt(holderIndex) : EntityRef{};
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
    InvalidateTickScan();
    if (!changed || !PlausiblePtr(holder)) return true;
    if (holderRef.ent == holder && !EntityRefCurrent(holderRef)) return true;
    // the hero's visuals made again (an NPC only)
    static std::unordered_map<const void*, bool> npcs;
    static SRWLOCK npcLock = SRWLOCK_INIT;
    const bool npc = CachedIsA(holder, ".?AVC_DOTA_BaseNPC@@", npcs, npcLock);
    if (npc && g_refreshVisualsSlot > 0) {
        using RefreshFn = void (*)(void* npc);
        ReadAt<RefreshFn*>(holder, 0)[g_refreshVisualsSlot / 8]((void*)holder);
        InvalidateTickScan();
    }
    return true;
}

bool IsLocalHeroOrWearableForParticle(const void* entity) {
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

void* MatchParticleBinding(const std::string& path, bool& loadedNew, bool& deferred) {
    if (!g_SetResourceName || !g_BlockingLoad || !g_ResourceSystem) return nullptr;
    ResourceName name;
    if (!g_SetResourceName(&name, path.c_str())) return nullptr;
    auto it = g_matchParticleBindings.find(path);
    if (it != g_matchParticleBindings.end() && it->second) {
        if (ResourceStatus(g_ResourceSystem, &name) == kResourceResident &&
            PlausiblePtr(it->second) && IsReadableMem(it->second, kBindingRefs + sizeof(LONG)) &&
            ReadAt<void*>(it->second, 0) &&
            InterlockedCompareExchange(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(it->second) + kBindingRefs), 0, 0) > 0)
            return it->second;
        SafeReleaseBinding(it->second);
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
    bool resident = binding && ResourceStatus(g_ResourceSystem, &name) == kResourceResident &&
                    IsReadableMem(binding, sizeof(void*)) && ReadAt<void*>(binding, 0) != nullptr &&
                    TryRetainBinding(binding);
    if (!resident) {
        g_matchParticleRetry[path] = GetTickCount64() + 2000;
        deferred = true;
        Log("[-] Match particle redirect: %s not resident (deferred)", path.c_str());
        return nullptr;
    }
    g_matchParticleRetry.erase(path);
    g_matchParticleBindings[path] = binding;
    loadedNew = true;
    return binding;
}

bool EndsWithVpcf(const std::string& s) {
    return s.size() > 5 && _stricmp(s.c_str() + s.size() - 5, ".vpcf") == 0;
}

}  // namespace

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
    if (g_particlesReady.load(std::memory_order_acquire) && g_DestroyParticle) {
        for (auto& p : toDestroy) {
            if (EntityRefCurrent(p.owner)) {
                g_DestroyParticle(p.manager, p.index, true, true);
            }
        }
    }
}

void ResolveParticles(const uint8_t* base, const Section& text, const Section& rdata, const Section& data) {
    auto boundedCallIn = [&](uint8_t* fn, size_t maxLen, const uint8_t* pat, size_t n) -> uint8_t* {
        if (!fn || fn < text.start || fn >= text.start + text.size) return nullptr;
        const size_t avail = static_cast<size_t>((text.start + text.size) - fn);
        return CallIn(fn, std::min(maxLen, avail), pat, n);
    };
    uint8_t* create = BindingImpl(text, rdata, "CreateParticle");
    uint8_t* setCp = BindingImpl(text, rdata, "SetParticleControl");
    uint8_t* setCpEnt = BindingImpl(text, rdata, "SetParticleControlEnt");
    uint8_t* destroy = BindingImpl(text, rdata, "DestroyParticleEffect");
    uint8_t* release = BindingImpl(text, rdata, "ReleaseParticleIndex");
    // push rbx; sub rsp,20h; mov ebx,edx; call <manager> (exact match at offset 0)
    static const uint8_t kMgr[] = {0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0xDA, 0xE8};
    g_ParticleMgr = (GetParticleMgrFn)boundedCallIn(release, sizeof(kMgr) + 4, kMgr, sizeof(kMgr));
    // mov dword [rsp+80h],-1; call <create>
    static const uint8_t kCreate[] = {0xC7, 0x84, 0x24, 0x80, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xE8};
    g_CreateParticle = (CreateParticleFn)boundedCallIn(create, 0x140, kCreate, sizeof(kCreate));
    g_scriptCreate = create;
    // movss [rsp+20h],xmm0; mov edx,esi; mov rcx,rax; call <set>
    static const uint8_t kSet[] = {0xF3, 0x0F, 0x11, 0x44, 0x24, 0x20, 0x8B, 0xD6, 0x48, 0x8B, 0xC8, 0xE8};
    g_SetControl = (SetControlFn)boundedCallIn(setCp, 0x80, kSet, sizeof(kSet));
    // mov rcx,rax; movsd [rsp+60h],xmm0; call <set ent>
    static const uint8_t kSetEnt[] = {0x48, 0x8B, 0xC8, 0xF2, 0x0F, 0x11, 0x44, 0x24, 0x60, 0xE8};
    g_SetControlEnt = (SetControlEntFn)boundedCallIn(setCpEnt, 0x140, kSetEnt, sizeof(kSetEnt));
    // add rsp,20h; pop rdi; jmp <destroy>
    static const uint8_t kDestroy[] = {0x48, 0x83, 0xC4, 0x20, 0x5F, 0xE9};
    g_DestroyParticle = (DestroyParticleFn)boundedCallIn(destroy, 0x40, kDestroy, sizeof(kDestroy));
    bool ok = g_ParticleMgr && g_CreateParticle && g_SetControl && g_SetControlEnt && g_DestroyParticle;
    Log("[%c] Match glows: manager %p, create %p, control %p, control ent %p, destroy %p", ok ? '+' : '-',
        (void*)g_ParticleMgr, (void*)g_CreateParticle, (void*)g_SetControl, (void*)g_SetControlEnt, (void*)g_DestroyParticle);
    static const uint8_t kCreateProlog[] = {0x40, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x49, 0x8B, 0x00, 0x48, 0x8B, 0xFA, 0x48, 0x85, 0xC0};
    auto* createFn = reinterpret_cast<uint8_t*>(g_CreateParticle);
    bool createInText = createFn && createFn >= text.start && createFn + sizeof(kCreateProlog) <= text.start + text.size;
    if (ok && createInText && memcmp(createFn, kCreateProlog, sizeof kCreateProlog) == 0 &&
        InstallHook(createFn, (void*)&HookedCreateParticle, (void**)&g_OrigCreateParticle)) {
        g_CreateParticle = g_OrigCreateParticle;
        Log("[+] Game effects watched (their style)");
    } else {
        Log("[-] Game effects not watched: %s", ok ? "create's prolog differs" : "particle APIs unresolved");
    }
    uint8_t* byBinding = ResolveParticleBindingTarget(base, text, rdata, data);
    if (byBinding && InstallHook(byBinding, (void*)&HookedCreateParticleByBinding, (void**)&g_OrigCreateParticleByBinding))
        g_particleBindingHooked = true;
    Log("[%c] Match particle redirect: CGameParticleManager::vtable+0x48 %p%s",
        g_particleBindingHooked ? '+' : '-', (void*)byBinding,
        g_particleBindingHooked ? " hooked" : byBinding ? " NOT hooked" : " not found");
    if (ok) g_particlesReady.store(1, std::memory_order_release);
}

void ClearMatchEffects() {
    void* mgr = g_particlesReady && g_ParticleMgr ? g_ParticleMgr() : nullptr;
    for (auto& effect : g_matchFx) DropMatchEffect(mgr, effect.second);
    g_matchFx.clear();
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
    const std::vector<ItemHost> hosts = CurrentItemHosts();  // resource callbacks may trigger another scan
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
                InvalidateTickScan();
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
            for (size_t gi = 0; gi < defs.size(); gi++) {
                auto& d = defs[gi];
                if (QuickNpc(d.npc)) continue;
                if (d.item.empty() || d.item != h.key) continue;
                if (d.place == 2) continue;  // the item spawns it in the game only
                // an ally's model on the pick screen wears its own items
                if (d.npc != local && d.npc != heroUnit) continue;
                const std::string& fx = d.fx;
                std::string key = "h" + std::to_string(h.handle) + "|" + fx +
                                  (d.place == 3 ? ("|g" + std::to_string(gi)) : "");
                alive.insert(key);
                if (KeepMatchEffect(mgr, key)) continue;
                int32_t idx = CreateGlow(mgr, fx, h.model, d.cps, parent, d.place == 3);
                InvalidateTickScan();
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

void ReleaseMatchParticleBindings() {
    g_matchBindingSwaps.Write()->clear();
    for (auto& [path, binding] : g_matchParticleBindings) {
        if (!binding) continue;
        SafeReleaseBinding(binding);
    }
    g_matchParticleBindings.clear();
    g_matchParticleRetry.clear();
    g_matchParticlesRulesVer = g_matchParticlesLoadedVer = -1;
    g_matchParticlesQuickVer = g_matchParticlesPersonaVer = -1;
    g_matchParticlesNpc.clear();
    g_matchParticlesRetryAt = 0;
}

// Returns a retained CResourceBinding* (caller releases via SafeDecrementRefCount) or nullptr.
void* MatchParticleBindingSwap(void* binding, void* entity) {
    if (!binding || g_inMenu || t_inOurParticle) return nullptr;
    MatchBindingSwap swap{};
    void* retained = nullptr;
    {
        auto swaps = g_matchBindingSwaps.Read();
        auto it = swaps->find(binding);
        if (it != swaps->end()) {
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

void MatchParticlePreloadTick() {
    if (g_inMenu) {
        const bool hasSwaps = !g_matchBindingSwaps.Read()->empty();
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
    g_matchBindingSwaps.Write()->swap(swaps);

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

void ResetMatchParticlesOnMenuChange() {
    ClearQuickParticles();
    {
        UniqueLock lock(g_quickLock);
        g_quickParticlesReady.clear();
    }
    ClearMatchEffects();
    ReleaseMatchParticleBindings();
    g_resourceRetry.clear();
    g_worldResources.clear();
    g_blankWorldReady.store(0, std::memory_order_release);
}

}  // namespace dsl
