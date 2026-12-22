#pragma once

#include <windows.h>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <list>
#include <set>
#include <string>
#include <string_view>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

namespace dsl {

inline constexpr int kPanoramaJsResId = 101;
inline constexpr const char* kHiddenModel = "models/development/invisiblebox.vmdl";
inline constexpr const char* kNullParticle = "particles/error/null.vpcf";

extern HMODULE g_module;
extern std::string g_appDir;
extern HANDLE g_shutdownEvent;

// --- Immediately-flushed line logging ---
void LogInit(const std::string& appDir);
void LogShutdown();
void LogFlush();
void Log(const char* fmt, ...);

// Bounded FIFO dedup set for one-shot diagnostic logs so long sessions never grow unboundedly.
template <typename T, typename Set = std::set<T>>
class BoundedSet {
public:
    explicit BoundedSet(size_t maxEntries = 512) : maxEntries_(maxEntries ? maxEntries : 1) {}
    bool Insert(T key) {
        if (!set_.insert(key).second) return false;
        order_.push_back(std::move(key));
        while (order_.size() > maxEntries_) {
            set_.erase(order_.front());
            order_.pop_front();
        }
        return true;
    }
    size_t Size() const { return set_.size(); }
private:
    size_t maxEntries_;
    Set set_;
    std::deque<T> order_;
};

using BoundedStringSet = BoundedSet<std::string, std::unordered_set<std::string>>;

// Per-tag LRU cache mapping dynamic Panorama scripts to stable V8 filenames
// while keeping only a single copy of each script string in memory.
class DynamicScriptCache {
public:
    explicit DynamicScriptCache(size_t defaultMax = 64, size_t tableMax = 8)
        : defaultMax_(defaultMax ? defaultMax : 1),
          tableMax_(tableMax ? tableMax : 1) {}

    DynamicScriptCache(const DynamicScriptCache&) = delete;
    DynamicScriptCache& operator=(const DynamicScriptCache&) = delete;

    std::string Resolve(const char* tag, const std::string& script) {
        const std::string tagStr = (tag && *tag) ? tag : "dyn";
        const size_t cap = (tagStr == "table") ? tableMax_ : defaultMax_;
        auto& bucket = buckets_.try_emplace(tagStr, cap).first->second;
        auto it = bucket.byScript.find(std::string_view(script));
        if (it != bucket.byScript.end()) {
            if (it->second != bucket.lru.begin()) {
                bucket.lru.splice(bucket.lru.begin(), bucket.lru, it->second);
            }
            return it->second->name;
        }
        while (bucket.lru.size() >= bucket.maxEntries && !bucket.lru.empty()) {
            bucket.byScript.erase(std::string_view(bucket.lru.back().script));
            bucket.lru.pop_back();
        }
        std::string name = "dota_skins_" + tagStr + "_" + std::to_string(++nextId_) + ".js";
        bucket.lru.emplace_front();
        bucket.lru.front().script = script;
        bucket.lru.front().name = name;
        bucket.byScript.emplace(std::string_view(bucket.lru.front().script), bucket.lru.begin());
        return name;
    }

    size_t TagSize(const char* tag) const {
        auto it = buckets_.find((tag && *tag) ? tag : "dyn");
        return it == buckets_.end() ? 0 : it->second.lru.size();
    }

private:
    struct Entry {
        std::string script;
        std::string name;
    };
    struct TagBucket {
        explicit TagBucket(size_t cap) : maxEntries(cap) {}
        TagBucket(const TagBucket&) = delete;
        TagBucket& operator=(const TagBucket&) = delete;
        size_t maxEntries;
        // Declared before byScript so byScript (holding string_views into lru) is destroyed first.
        std::list<Entry> lru;
        std::unordered_map<std::string_view, std::list<Entry>::iterator> byScript;
    };

    size_t defaultMax_;
    size_t tableMax_;
    uint64_t nextId_ = 0;
    std::unordered_map<std::string, TagBucket> buckets_;
};

// --- RAII SRWLOCK guards ---
class SharedLock {
public:
    explicit SharedLock(SRWLOCK& lock) : lock_(lock) { AcquireSRWLockShared(&lock_); }
    ~SharedLock() { ReleaseSRWLockShared(&lock_); }
    SharedLock(const SharedLock&) = delete;
    SharedLock& operator=(const SharedLock&) = delete;
private:
    SRWLOCK& lock_;
};

class UniqueLock {
public:
    explicit UniqueLock(SRWLOCK& lock) : lock_(lock) { AcquireSRWLockExclusive(&lock_); }
    ~UniqueLock() { ReleaseSRWLockExclusive(&lock_); }
    UniqueLock(const UniqueLock&) = delete;
    UniqueLock& operator=(const UniqueLock&) = delete;
private:
    SRWLOCK& lock_;
};

class ScopedBoolGuard {
public:
    explicit ScopedBoolGuard(bool& flag, bool value = true) : flag_(flag), prev_(flag) { flag_ = value; }
    ~ScopedBoolGuard() { flag_ = prev_; }
    ScopedBoolGuard(const ScopedBoolGuard&) = delete;
    ScopedBoolGuard& operator=(const ScopedBoolGuard&) = delete;
private:
    bool& flag_;
    bool prev_;
};

class ScopedDepth {
public:
    explicit ScopedDepth(int& depth) : depth_(depth) { ++depth_; }
    ~ScopedDepth() { --depth_; }
    ScopedDepth(const ScopedDepth&) = delete;
    ScopedDepth& operator=(const ScopedDepth&) = delete;
private:
    int& depth_;
};

class CondSharedLock {
public:
    CondSharedLock(SRWLOCK& lock, bool acquire) : lock_(acquire ? &lock : nullptr) {
        if (lock_) AcquireSRWLockShared(lock_);
    }
    ~CondSharedLock() {
        if (lock_) ReleaseSRWLockShared(lock_);
    }
    CondSharedLock(const CondSharedLock&) = delete;
    CondSharedLock& operator=(const CondSharedLock&) = delete;
private:
    SRWLOCK* lock_;
};

class CondUniqueLock {
public:
    CondUniqueLock(SRWLOCK& lock, bool acquire) : lock_(acquire ? &lock : nullptr) {
        if (lock_) AcquireSRWLockExclusive(lock_);
    }
    ~CondUniqueLock() {
        if (lock_) ReleaseSRWLockExclusive(lock_);
    }
    CondUniqueLock(const CondUniqueLock&) = delete;
    CondUniqueLock& operator=(const CondUniqueLock&) = delete;
private:
    SRWLOCK* lock_;
};

// Bundles an SRWLOCK with the state it protects so callers cannot touch the data without holding the lock.
template <typename T>
class Locked {
public:
    class ReadGuard {
    public:
        ReadGuard(SRWLOCK& lock, const T& value) : lock_(lock), value_(value) { AcquireSRWLockShared(&lock_); }
        ~ReadGuard() { ReleaseSRWLockShared(&lock_); }
        ReadGuard(const ReadGuard&) = delete;
        ReadGuard& operator=(const ReadGuard&) = delete;
        const T& operator*() const { return value_; }
        const T* operator->() const { return &value_; }
    private:
        SRWLOCK& lock_;
        const T& value_;
    };

    class WriteGuard {
    public:
        WriteGuard(SRWLOCK& lock, T& value) : lock_(lock), value_(value) { AcquireSRWLockExclusive(&lock_); }
        ~WriteGuard() { ReleaseSRWLockExclusive(&lock_); }
        WriteGuard(const WriteGuard&) = delete;
        WriteGuard& operator=(const WriteGuard&) = delete;
        T& operator*() { return value_; }
        T* operator->() { return &value_; }
    private:
        SRWLOCK& lock_;
        T& value_;
    };

    template <typename... Args>
    explicit Locked(Args&&... args) : value_(std::forward<Args>(args)...) {}

    Locked(const Locked&) = delete;
    Locked& operator=(const Locked&) = delete;

    ReadGuard Read() const { return ReadGuard(lock_, value_); }
    WriteGuard Write() { return WriteGuard(lock_, value_); }

private:
    mutable SRWLOCK lock_ = SRWLOCK_INIT;
    T value_;
};

// --- String & config helpers ---
inline bool ConsumePrefix(std::string_view& sv, std::string_view prefix) {
    if (sv.size() < prefix.size() || sv.compare(0, prefix.size(), prefix) != 0) return false;
    sv.remove_prefix(prefix.size());
    return true;
}

std::string Normalize(std::string p);
std::vector<std::string> Split(std::string_view s, char sep);
std::string HeroKey(std::string_view name);
std::string JsString(std::string_view s);

// --- Per-session Panorama IPC framing ---
std::string GenerateIpcPrefix();
const std::string& SessionIpcPrefix();
bool ExtractIpcCommand(const char* msg, std::string_view prefix, std::string_view& outCmd);
bool MatchIpcFmt(const char* fmt, const void* arg1, std::string_view prefix, std::string_view& outCmd);

// --- Lightweight JSON builder ---
class JsonWriter {
public:
    void BeginArray() { Comma(); buf_.push_back('['); needComma_.push_back(false); }
    void EndArray() { buf_.push_back(']'); needComma_.pop_back(); MarkElement(); }
    void BeginObject() { Comma(); buf_.push_back('{'); needComma_.push_back(false); }
    void EndObject() { buf_.push_back('}'); needComma_.pop_back(); MarkElement(); }
    void Key(std::string_view k) {
        Comma();
        AppendEscaped(k);
        buf_.push_back(':');
        if (!needComma_.empty()) needComma_.back() = false;
    }
    void String(std::string_view s) { Comma(); AppendEscaped(s); MarkElement(); }
    void Int(int64_t v) { Comma(); buf_ += std::to_string(v); MarkElement(); }
    void Uint(uint64_t v) { Comma(); buf_ += std::to_string(v); MarkElement(); }
    void Bool(bool v) { Comma(); buf_ += v ? "true" : "false"; MarkElement(); }
    void Raw(std::string_view raw) { Comma(); buf_.append(raw.data(), raw.size()); MarkElement(); }

    const std::string& Str() const { return buf_; }
    std::string Take() { return std::move(buf_); }

private:
    void Comma() {
        if (!needComma_.empty() && needComma_.back()) buf_.push_back(',');
    }
    void MarkElement() {
        if (!needComma_.empty()) needComma_.back() = true;
    }
    void AppendEscaped(std::string_view s);

    std::string buf_;
    std::vector<bool> needComma_;
};

// --- Module, Unicode path & resource helpers ---
std::wstring Utf8ToWide(std::string_view s);
std::string WideToUtf8(std::wstring_view w);
FILE* OpenFileUtf8(const std::string& path, const wchar_t* mode);
bool ReadFileUtf8(const std::string& path, std::string& out);
bool MoveFileUtf8(const std::string& from, const std::string& to);
HMODULE WaitForModule(const char* name, DWORD timeoutMs);
std::string LoadEmbeddedResource(HMODULE mod, int resId);

template <typename Fn>
inline Fn GetProc(HMODULE mod, const char* name) {
    return reinterpret_cast<Fn>(reinterpret_cast<void*>(GetProcAddress(mod, name)));
}

// --- Source 2 CBufferString (tier0) ---
// +0x00: uint32 length (bits 0..29)
// +0x04: uint32 alloc  (bits 0..29) | 0x40000000 => inline storage at +0x08
// +0x08: char* or inline char buffer
using PurgeFn = void (*)(void* self, int allocatedSize);
extern PurgeFn g_Purge;

inline const char* BufStr_Get(void* s) {
    if (!s) return "";
    const auto* bytes = reinterpret_cast<const char*>(s);
    uint32_t alloc = 0;
    std::memcpy(&alloc, bytes + 4, sizeof(alloc));
    if (alloc & 0x40000000u) return bytes + 8;
    if ((alloc & 0x3FFFFFFFu) == 0) return "";
    const char* p = nullptr;
    std::memcpy(&p, bytes + 8, sizeof(p));
    return p ? p : "";
}

struct StackBufferString {
    uint32_t length = 0;
    uint32_t alloc = 0xC00000C8u;
    char data[200 + 8] = {};
    ~StackBufferString() {
        if (g_Purge) g_Purge(this, 0);
    }
};

}  // namespace dsl
