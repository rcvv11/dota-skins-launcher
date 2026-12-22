#include "particles_internal.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cstring>

namespace dsl {

namespace {

// --- Projectile & emblem attack effect hooks (+0x08 fx, +0x10 extra fx, +0x20 attacker, +0x35 isAttack) ---
using CreateTrackingFn = int32_t (*)(void* manager, uint8_t* info);
CreateTrackingFn g_OrigCreateTracking = nullptr;
std::atomic<bool> g_trackingHooked{false};
using AddLinearProjectileFn = void (*)(void* manager, uint8_t* info);
AddLinearProjectileFn g_OrigAddLinearProjectile = nullptr;

Locked<void*> g_attackBinding{nullptr};  // refcounted attack effect resource
std::string g_attackBound;               // which effect it is (main thread)
ULONGLONG g_attackChecked = 0;           // when it was last seen loaded (main thread)
std::atomic<LONG> g_attacksMarked{0};

void SetAttackBinding(void* next) {
    if (!TryRetainBinding(next)) next = nullptr;
    void* prev = nullptr;
    {
        auto binding = g_attackBinding.Write();
        prev = *binding;
        *binding = next;
    }
    SafeReleaseBinding(prev);
}

void* AcquireAttackBinding() {
    auto binding = g_attackBinding.Read();
    void* fx = *binding;
    if (!fx || !PlausiblePtr(fx) || ReadAt<void*>(fx, 0) == nullptr) return nullptr;
    if (!TryAddRefCount(reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(fx) + kBindingRefs))) return nullptr;
    return fx;
}

void* EntityFromHandle(uint32_t handle) {
    if (handle == 0xFFFFFFFFu || !g_itemHostsReady) return nullptr;
    return EntityByIndex(static_cast<int>(handle & 0x7FFFu));
}

int32_t HookedCreateTracking(void* manager, uint8_t* info) {
    void* origFx = nullptr;
    bool swappedFx = false;
    ScopedBindingRef heldRepl;
    const uint32_t source = info ? ReadAt<uint32_t>(info, 0x20) : 0xFFFFFFFFu;
    if (info && !g_inMenu) {
        origFx = ReadAt<void*>(info, 0x08);
        heldRepl.ptr = MatchParticleBindingSwap(origFx, EntityFromHandle(source));
        if (heldRepl.ptr) {
            WriteAt<void*>(info, 0x08, heldRepl.ptr);
            swappedFx = true;
        }
    }
    void* origAttackFx = nullptr;
    bool swappedAttackFx = false;
    ScopedBindingRef heldAttack;
    if (info && info[0x35] && g_heroIndex > 0) {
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

void HookedAddLinearProjectile(void* manager, uint8_t* info) {
    void* origFx = nullptr;
    bool swappedFx = false;
    ScopedBindingRef heldRepl;
    if (info && !g_inMenu) {
        origFx = ReadAt<void*>(info, 0x08);
        const uint32_t caster = ReadAt<uint32_t>(info, 0x10);
        heldRepl.ptr = MatchParticleBindingSwap(origFx, EntityFromHandle(caster));
        if (heldRepl.ptr) {
            WriteAt<void*>(info, 0x08, heldRepl.ptr);
            swappedFx = true;
        }
    }
    g_OrigAddLinearProjectile(manager, info);
    if (swappedFx) WriteAt<void*>(info, 0x08, origFx);
}

uint8_t* ResolveLinearProjectileTarget(const Section& text, const Section& rdata) {
    uint8_t* fn = FunctionStart(FindRipRef(text, FindString(rdata,
        "CL:  C_DOTA_ProjectileManager::AddLinearProjectile list is full (%d == MAX_PROJECTILES)\n")));
    // push rbp; push rsi; push rdi; push r13; push r14; lea rbp,[rsp-200h] (16 bytes, no RIP-relative)
    static const uint8_t kProlog[] = {0x40, 0x55, 0x56, 0x57, 0x41, 0x55, 0x41, 0x56,
                                      0x48, 0x8D, 0xAC, 0x24, 0x00, 0xFE, 0xFF, 0xFF};
    // mov ecx,[r14+10h] (caster handle) and mov rbx,[r14+08h] (projectile particle binding)
    static const uint8_t kCaster[] = {0x41, 0x8B, 0x4E, 0x10};
    static const uint8_t kFx[] = {0x49, 0x8B, 0x5E, 0x08};
    if (!InSection(text, fn, sizeof(kProlog))) return nullptr;
    const size_t span = std::min<size_t>(0x300, static_cast<size_t>((text.start + text.size) - fn));
    if (memcmp(fn, kProlog, sizeof(kProlog)) != 0) return nullptr;
    if (!HasBytes(fn, span, kCaster, sizeof(kCaster)) || !HasBytes(fn, span, kFx, sizeof(kFx))) return nullptr;
    return fn;
}

}  // namespace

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
    const size_t span = InSection(text, fn, sizeof(kProlog))
        ? std::min<size_t>(0x1000, static_cast<size_t>((text.start + text.size) - fn))
        : 0;
    bool layout = span > sizeof(kProlog) && memcmp(fn, kProlog, sizeof(kProlog)) == 0 &&
                  HasBytes(fn, std::min<size_t>(0x100, span), kSource, sizeof(kSource)) &&
                  HasBytes(fn, span, kAttack, sizeof(kAttack)) &&
                  HasBytes(fn, span, kExtra, sizeof(kExtra));
    bool trackingOk = layout && InstallHook(fn, (void*)&HookedCreateTracking, (void**)&g_OrigCreateTracking);
    if (trackingOk) g_trackingHooked.store(true, std::memory_order_release);
    Log("[%c] Emblem attacks: CreateTrackingProjectile %p%s", trackingOk ? '+' : '-', (void*)fn,
        trackingOk ? " hooked" : layout ? " NOT hooked" : fn ? " (another layout: not hooked)" : "");
    uint8_t* linear = ResolveLinearProjectileTarget(text, rdata);
    bool linearOk = linear && InstallHook(linear, (void*)&HookedAddLinearProjectile, (void**)&g_OrigAddLinearProjectile);
    Log("[%c] Linear projectiles: AddLinearProjectile %p%s", linearOk ? '+' : '-', (void*)linear,
        linearOk ? " hooked" : linear ? " NOT hooked" : " not found");
}

void AttackFxTick() {
    if (!g_trackingHooked.load(std::memory_order_acquire) || g_inMenu) return;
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
    void* cur = *g_attackBinding.Read();
    if (!fresh && cur && ResourceStatus(g_ResourceSystem, &name) == kResourceResident) return;
    void* binding = g_BlockingLoad(g_ResourceSystem, &name, 0);
    if (ResourceStatus(g_ResourceSystem, &name) != kResourceResident) binding = nullptr;
    if (fresh || binding != cur)
        Log("[%c] Emblem attack effect %s: %s", binding ? '+' : '-', fx.c_str(), binding ? "ready" : "not loaded");
    if (binding != cur) SetAttackBinding(binding);
}

void ResetAttackFxOnMenuChange() {
    SetAttackBinding(nullptr);
    g_attackBound.clear();
}

}  // namespace dsl
