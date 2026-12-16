#include "common.h"

#include <algorithm>
#include <cctype>
#include <cstdarg>
#include <cstring>
#include <random>

namespace dsl {

HMODULE g_module = nullptr;
std::string g_appDir;
HANDLE g_shutdownEvent = nullptr;
PurgeFn g_Purge = nullptr;

namespace {
SRWLOCK g_logLock = SRWLOCK_INIT;
FILE* g_logFile = nullptr;
ULONGLONG g_lastFlushTick = 0;
}  // namespace

std::wstring Utf8ToWide(std::string_view s) {
    if (s.empty()) return {};
    int needed = MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), nullptr, 0);
    if (needed <= 0) return {};
    std::wstring out(static_cast<size_t>(needed), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), static_cast<int>(s.size()), out.data(), needed);
    return out;
}

std::string WideToUtf8(std::wstring_view w) {
    if (w.empty()) return {};
    int needed = WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), nullptr, 0, nullptr, nullptr);
    if (needed <= 0) return {};
    std::string out(static_cast<size_t>(needed), '\0');
    WideCharToMultiByte(CP_UTF8, 0, w.data(), static_cast<int>(w.size()), out.data(), needed, nullptr, nullptr);
    return out;
}

FILE* OpenFileUtf8(const std::string& path, const wchar_t* mode) {
    std::wstring wp = Utf8ToWide(path);
    if (wp.empty()) return nullptr;
    return _wfopen(wp.c_str(), mode);
}

bool ReadFileUtf8(const std::string& path, std::string& out) {
    out.clear();
    FILE* f = OpenFileUtf8(path, L"rb");
    if (!f) return false;
    char buf[16384];
    size_t n = 0;
    while ((n = fread(buf, 1, sizeof(buf), f)) > 0) {
        out.append(buf, n);
    }
    fclose(f);
    return true;
}

bool MoveFileUtf8(const std::string& from, const std::string& to) {
    std::wstring wf = Utf8ToWide(from);
    std::wstring wt = Utf8ToWide(to);
    if (wf.empty() || wt.empty()) return false;
    return MoveFileExW(wf.c_str(), wt.c_str(), MOVEFILE_REPLACE_EXISTING) != 0;
}

void LogInit(const std::string& appDir) {
    UniqueLock lock(g_logLock);
    if (g_logFile) {
        fflush(g_logFile);
        fclose(g_logFile);
        g_logFile = nullptr;
    }
    CreateDirectoryW(Utf8ToWide(appDir).c_str(), nullptr);
    MoveFileUtf8(appDir + "model_swap.log", appDir + "model_swap.prev.log");
    g_logFile = OpenFileUtf8(appDir + "model_swap.log", L"w");
    if (g_logFile) {
        setvbuf(g_logFile, nullptr, _IOFBF, 16384);
    }
    g_lastFlushTick = GetTickCount64();
}

void LogFlush() {
    UniqueLock lock(g_logLock);
    if (g_logFile) fflush(g_logFile);
    g_lastFlushTick = GetTickCount64();
}

void LogShutdown() {
    UniqueLock lock(g_logLock);
    if (g_logFile) {
        fflush(g_logFile);
        fclose(g_logFile);
        g_logFile = nullptr;
    }
}

void Log(const char* fmt, ...) {
    char buf[4096];
    buf[0] = '\0';
    va_list args;
    va_start(args, fmt);
    int written = vsnprintf(buf, sizeof(buf), fmt, args);
    va_end(args);
    if (written < 0) buf[0] = '\0';

    const ULONGLONG now = GetTickCount64();
    const bool urgent = (buf[0] == '[' && (buf[1] == '-' || buf[1] == '!'));

    UniqueLock lock(g_logLock);
    if (g_logFile) {
        fprintf(g_logFile, "%llu %s\n", (unsigned long long)now, buf);
        if (urgent || now - g_lastFlushTick >= 250) {
            fflush(g_logFile);
            g_lastFlushTick = now;
        }
    }
}

std::string Normalize(std::string p) {
    std::transform(p.begin(), p.end(), p.begin(),
                   [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    std::replace(p.begin(), p.end(), '\\', '/');
    while (!p.empty() && (p.back() == ' ' || p.back() == '\r' || p.back() == '\t')) p.pop_back();
    while (!p.empty() && (p.front() == ' ' || p.front() == '\t')) p.erase(p.begin());
    return p;
}

std::vector<std::string> Split(std::string_view s, char sep) {
    std::vector<std::string> out;
    size_t start = 0;
    while (true) {
        size_t pos = s.find(sep, start);
        if (pos == std::string_view::npos) {
            out.emplace_back(s.substr(start));
            break;
        }
        out.emplace_back(s.substr(start, pos - start));
        start = pos + 1;
    }
    return out;
}

std::string HeroKey(std::string_view name) {
    std::string out;
    out.reserve(name.size());
    for (unsigned char c : name) {
        if (c >= 0x80) out.push_back(static_cast<char>(c));
        else if (std::isalnum(c)) out.push_back(static_cast<char>(std::toupper(c)));
    }
    return out;
}

void JsonWriter::AppendEscaped(std::string_view s) {
    buf_.push_back('"');
    for (size_t i = 0; i < s.size(); i++) {
        unsigned char c = static_cast<unsigned char>(s[i]);
        // Escape UTF-8 U+2028 (LS) and U+2029 (PS) so JSON is valid JS source in older V8.
        if (c == 0xE2 && i + 2 < s.size() &&
            static_cast<unsigned char>(s[i + 1]) == 0x80 &&
            (static_cast<unsigned char>(s[i + 2]) == 0xA8 || static_cast<unsigned char>(s[i + 2]) == 0xA9)) {
            buf_ += (static_cast<unsigned char>(s[i + 2]) == 0xA8) ? "\\u2028" : "\\u2029";
            i += 2;
            continue;
        }
        switch (c) {
            case '\\': buf_ += "\\\\"; break;
            case '"':  buf_ += "\\\""; break;
            case '\n': buf_ += "\\n";  break;
            case '\r': buf_ += "\\r";  break;
            case '\t': buf_ += "\\t";  break;
            default:
                if (c < 0x20) {
                    char hex[8];
                    snprintf(hex, sizeof(hex), "\\u%04x", c);
                    buf_ += hex;
                } else {
                    buf_.push_back(static_cast<char>(c));
                }
                break;
        }
    }
    buf_.push_back('"');
}

std::string JsString(std::string_view s) {
    JsonWriter w;
    w.String(s);
    return w.Take();
}

namespace {

bool IsPlausibleUserPtr(const void* p) {
    const uintptr_t a = reinterpret_cast<uintptr_t>(p);
    return a >= 0x10000ULL && a < 0x00007FFFFFFFFFFFULL;
}

const char* SkipLogPrefix(const char* p) {
    while (*p == ' ' || *p == '\t') p++;
    if (*p == '[') {
        const char* q = p + 1;
        size_t len = 0;
        while (*q && *q != ']' && len < 32) {
            unsigned char c = static_cast<unsigned char>(*q);
            if (!(std::isalnum(c) || c == '_' || c == '-')) break;
            q++;
            len++;
        }
        if (len > 0 && *q == ']') {
            q++;
            while (*q == ' ' || *q == '\t') q++;
            return q;
        }
    }
    return p;
}

}  // namespace

std::string GenerateIpcPrefix() {
    uint8_t bytes[16] = {};
    bool ok = false;
    using BCryptGenRandomFn = LONG(WINAPI*)(void*, uint8_t*, ULONG, ULONG);
    HMODULE bcrypt = GetModuleHandleA("bcrypt.dll");
    bool loadedBcrypt = false;
    if (!bcrypt) {
        bcrypt = LoadLibraryExA("bcrypt.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        loadedBcrypt = (bcrypt != nullptr);
    }
    if (bcrypt) {
        auto fn = GetProc<BCryptGenRandomFn>(bcrypt, "BCryptGenRandom");
        // BCRYPT_USE_SYSTEM_PREFERRED_RNG = 0x00000002
        if (fn && fn(nullptr, bytes, static_cast<ULONG>(sizeof(bytes)), 0x00000002u) == 0) {
            ok = true;
        }
        if (loadedBcrypt) FreeLibrary(bcrypt);
    }
    if (!ok) {
        std::random_device rd;
        LARGE_INTEGER qpc{};
        QueryPerformanceCounter(&qpc);
        uint64_t s1 = static_cast<uint64_t>(qpc.QuadPart) ^
                      (static_cast<uint64_t>(GetCurrentProcessId()) << 32) ^
                      static_cast<uint64_t>(GetCurrentThreadId());
        uint64_t s2 = static_cast<uint64_t>(GetTickCount64()) ^
                      reinterpret_cast<uintptr_t>(&bytes);
        auto splitmix = [](uint64_t& x) -> uint64_t {
            uint64_t z = (x += 0x9E3779B97F4A7C15ULL);
            z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
            z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
            return z ^ (z >> 31);
        };
        uint64_t a = (static_cast<uint64_t>(rd()) << 32) ^ rd() ^ splitmix(s1);
        uint64_t b = (static_cast<uint64_t>(rd()) << 32) ^ rd() ^ splitmix(s2);
        memcpy(bytes, &a, 8);
        memcpy(bytes + 8, &b, 8);
    }
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out;
    out.reserve(4 + sizeof(bytes) * 2 + 1);
    out += "DSL_";
    for (uint8_t b : bytes) {
        out.push_back(kHex[b >> 4]);
        out.push_back(kHex[b & 0x0Fu]);
    }
    out.push_back('_');
    return out;
}

const std::string& SessionIpcPrefix() {
    static const std::string kPrefix = GenerateIpcPrefix();
    return kPrefix;
}

bool ExtractIpcCommand(const char* msg, std::string_view prefix, std::string_view& outCmd) {
    if (!IsPlausibleUserPtr(msg) || prefix.empty()) return false;
    const char* p = SkipLogPrefix(msg);
    if (strncmp(p, prefix.data(), prefix.size()) != 0) return false;
    std::string_view cmd(p + prefix.size());
    while (!cmd.empty() && (cmd.back() == '\r' || cmd.back() == '\n')) cmd.remove_suffix(1);
    outCmd = cmd;
    return true;
}

bool MatchIpcFmt(const char* fmt, const void* arg1, std::string_view prefix, std::string_view& outCmd) {
    if (!IsPlausibleUserPtr(fmt) || prefix.empty()) return false;
    if (ExtractIpcCommand(fmt, prefix, outCmd)) return true;
    const char* p = SkipLogPrefix(fmt);
    if (p[0] != '%' || p[1] != 's') return false;
    p += 2;
    while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n') p++;
    if (*p != '\0') return false;
    return ExtractIpcCommand(static_cast<const char*>(arg1), prefix, outCmd);
}

HMODULE WaitForModule(const char* name, DWORD timeoutMs) {
    const ULONGLONG deadline = GetTickCount64() + timeoutMs;
    while (true) {
        if (HMODULE mod = GetModuleHandleA(name)) return mod;
        if (GetTickCount64() >= deadline) return nullptr;
        if (g_shutdownEvent) {
            if (WaitForSingleObject(g_shutdownEvent, 100) == WAIT_OBJECT_0) return nullptr;
        } else {
            Sleep(100);
        }
    }
}

std::string LoadEmbeddedResource(HMODULE mod, int resId) {
    if (!mod) return {};
    HRSRC res = FindResourceA(mod, MAKEINTRESOURCEA(resId), RT_RCDATA);
    if (!res) return {};
    HGLOBAL mem = LoadResource(mod, res);
    if (!mem) return {};
    DWORD sz = SizeofResource(mod, res);
    const char* ptr = static_cast<const char*>(LockResource(mem));
    if (!ptr || sz == 0) return {};
    return std::string(ptr, sz);
}

}  // namespace dsl
