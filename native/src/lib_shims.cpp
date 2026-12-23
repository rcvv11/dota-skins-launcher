#include <windows.h>
#include <malloc.h>
#include <cstdint>
#include <cstdlib>
#include <new>

// libstdc++ headers reference these throw helpers even with -fno-exceptions.
// Defining them locally keeps functexcept.o (and its transitive exception /
// random_device / winpthread dependencies) out of the DLL.
namespace std {
[[noreturn]] void __throw_bad_alloc() { __builtin_trap(); }
[[noreturn]] void __throw_bad_array_new_length() { __builtin_trap(); }
[[noreturn]] void __throw_logic_error(const char*) { __builtin_trap(); }
[[noreturn]] void __throw_length_error(const char*) { __builtin_trap(); }
[[noreturn]] void __throw_out_of_range_fmt(const char*, ...) { __builtin_trap(); }
}  // namespace std

// Local allocation operators. Avoids pulling libstdc++ new_op.o/eh_*.o and the
// exception/unwinder/winpthread chain they drag in.
static void* AllocOrTrap(std::size_t n) {
    void* p = std::malloc(n ? n : 1);
    if (!p) __builtin_trap();
    return p;
}

void* operator new(std::size_t n) { return AllocOrTrap(n); }
void* operator new[](std::size_t n) { return AllocOrTrap(n); }
void* operator new(std::size_t n, const std::nothrow_t&) noexcept { return std::malloc(n ? n : 1); }
void* operator new[](std::size_t n, const std::nothrow_t&) noexcept { return std::malloc(n ? n : 1); }
void* operator new(std::size_t n, std::align_val_t al) {
    void* p = _aligned_malloc(n ? n : 1, static_cast<std::size_t>(al));
    if (!p) __builtin_trap();
    return p;
}
void* operator new[](std::size_t n, std::align_val_t al) {
    void* p = _aligned_malloc(n ? n : 1, static_cast<std::size_t>(al));
    if (!p) __builtin_trap();
    return p;
}
void* operator new(std::size_t n, std::align_val_t al, const std::nothrow_t&) noexcept {
    return _aligned_malloc(n ? n : 1, static_cast<std::size_t>(al));
}
void* operator new[](std::size_t n, std::align_val_t al, const std::nothrow_t&) noexcept {
    return _aligned_malloc(n ? n : 1, static_cast<std::size_t>(al));
}

void operator delete(void* p) noexcept { std::free(p); }
void operator delete[](void* p) noexcept { std::free(p); }
void operator delete(void* p, std::size_t) noexcept { std::free(p); }
void operator delete[](void* p, std::size_t) noexcept { std::free(p); }
void operator delete(void* p, const std::nothrow_t&) noexcept { std::free(p); }
void operator delete[](void* p, const std::nothrow_t&) noexcept { std::free(p); }
void operator delete(void* p, std::align_val_t) noexcept { _aligned_free(p); }
void operator delete[](void* p, std::align_val_t) noexcept { _aligned_free(p); }
void operator delete(void* p, std::size_t, std::align_val_t) noexcept { _aligned_free(p); }
void operator delete[](void* p, std::size_t, std::align_val_t) noexcept { _aligned_free(p); }
void operator delete(void* p, std::align_val_t, const std::nothrow_t&) noexcept { _aligned_free(p); }
void operator delete[](void* p, std::align_val_t, const std::nothrow_t&) noexcept { _aligned_free(p); }

// Minimal pthread ABI shims for libgcc's emutls.o and libstdc++'s eh_alloc.o.
// Without these, those archive objects pull all of libwinpthread (threads,
// events, semaphores) into the DLL even though nothing spawns a thread.
static inline void Pause() { __builtin_ia32_pause(); }

extern "C" {

// Thread-safe local statics without libstdc++ guard.o (which pulls libwinpthread).
int __cxa_guard_acquire(uint64_t* guard) {
    auto* p = reinterpret_cast<unsigned char*>(guard);
    for (;;) {
        if (__atomic_load_n(p, __ATOMIC_ACQUIRE)) return 0;
        unsigned char expected = 0;
        if (__atomic_compare_exchange_n(p + 1, &expected, 1, false, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
            if (__atomic_load_n(p, __ATOMIC_ACQUIRE)) {
                __atomic_store_n(p + 1, 0, __ATOMIC_RELEASE);
                return 0;
            }
            return 1;
        }
        Pause();
    }
}

void __cxa_guard_release(uint64_t* guard) {
    auto* p = reinterpret_cast<unsigned char*>(guard);
    __atomic_store_n(p, 1, __ATOMIC_RELEASE);
    __atomic_store_n(p + 1, 0, __ATOMIC_RELEASE);
}

void __cxa_guard_abort(uint64_t* guard) {
    auto* p = reinterpret_cast<unsigned char*>(guard);
    __atomic_store_n(p + 1, 0, __ATOMIC_RELEASE);
}

int pthread_mutex_init(intptr_t* m, const void*) {
    if (!m) return 22;  // EINVAL
    __atomic_store_n(m, 0, __ATOMIC_RELAXED);
    return 0;
}

int pthread_mutex_lock(intptr_t* m) {
    if (!m) return 22;  // EINVAL
    for (;;) {
        intptr_t cur = __atomic_load_n(m, __ATOMIC_RELAXED);
        if (cur <= 0 && __atomic_compare_exchange_n(m, &cur, 1, false, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED))
            return 0;
        Pause();
    }
}

int pthread_mutex_unlock(intptr_t* m) {
    if (!m) return 22;  // EINVAL
    __atomic_store_n(m, 0, __ATOMIC_RELEASE);
    return 0;
}

int pthread_mutex_destroy(intptr_t*) { return 0; }

int pthread_once(long* once, void (*fn)(void)) {
    long state = __atomic_load_n(once, __ATOMIC_ACQUIRE);
    if (state == 2) return 0;
    long expected = 0;
    if (state == 0 && __atomic_compare_exchange_n(once, &expected, 1, false, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        fn();
        __atomic_store_n(once, 2, __ATOMIC_RELEASE);
        return 0;
    }
    while (__atomic_load_n(once, __ATOMIC_ACQUIRE) != 2) Pause();
    return 0;
}

int pthread_key_create(unsigned* key, void (*dtor)(void*)) {
    if (!key) return 22;  // EINVAL
    // On Win64 NTAPI and C calling conventions are identical, so FLS invokes
    // per-thread destructors cleanly on thread exit.
    DWORD idx = FlsAlloc(reinterpret_cast<PFLS_CALLBACK_FUNCTION>(dtor));
    if (idx == FLS_OUT_OF_INDEXES) return 11;  // EAGAIN
    *key = static_cast<unsigned>(idx);
    return 0;
}

int pthread_key_delete(unsigned key) {
    return FlsFree(key) ? 0 : 22;
}

void* pthread_getspecific(unsigned key) {
    return FlsGetValue(key);
}

int pthread_setspecific(unsigned key, const void* value) {
    return FlsSetValue(key, const_cast<void*>(value)) ? 0 : 22;
}

}  // extern "C"
