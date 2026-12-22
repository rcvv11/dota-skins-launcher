#pragma once

#include "state.h"

#include <atomic>
#include <cstddef>
#include <vector>

namespace dsl {

inline constexpr size_t kBindingRefs = 0x20;

// Atomically increments a resource refcount only when > 0, preventing resurrection of a 0-ref binding.
inline bool TryAddRefCount(volatile LONG* refs) {
    for (;;) {
        LONG cur = InterlockedCompareExchange(refs, 0, 0);
        if (cur <= 0) return false;
        if (InterlockedCompareExchange(refs, cur + 1, cur) == cur) return true;
    }
}

// Atomically decrements a resource refcount only when > 1, avoiding TOCTOU races.
inline void SafeDecrementRefCount(volatile LONG* refs) {
    for (;;) {
        LONG cur = InterlockedCompareExchange(refs, 0, 0);
        if (cur <= 1) return;
        if (InterlockedCompareExchange(refs, cur - 1, cur) == cur) return;
    }
}

// Non-hot-path helpers verifying readable refcount memory before modifying CResourceBinding refs.
inline bool TryRetainBinding(void* binding) {
    if (!PlausiblePtr(binding)) return false;
    auto* refs = reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(binding) + kBindingRefs);
    if (!IsReadableMem(const_cast<const LONG*>(refs), sizeof(LONG))) return false;
    return TryAddRefCount(refs);
}

inline void SafeReleaseBinding(void* binding) {
    if (!PlausiblePtr(binding)) return;
    auto* refs = reinterpret_cast<volatile LONG*>(static_cast<uint8_t*>(binding) + kBindingRefs);
    if (!IsReadableMem(const_cast<const LONG*>(refs), sizeof(LONG))) return;
    SafeDecrementRefCount(refs);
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

// Shared across item_hosts.cpp / live_models.cpp / particles.cpp / attack_fx.cpp.
extern std::atomic<LONG> g_modelVersion;
const std::vector<ItemHost>& CurrentItemHosts();
bool EnsureHostCpuMesh();
void UnhideWearable(void* ent);
void* MatchParticleBindingSwap(void* binding, void* entity = nullptr);
void ResetMatchParticlesOnMenuChange();
void ResetAttackFxOnMenuChange();
void ResetLiveModelsOnMenuChange();

}  // namespace dsl
