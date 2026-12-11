#include "common.h"

#include <algorithm>
#include <cctype>
#include <cstdarg>

namespace dsl {

HMODULE g_module = nullptr;
std::string g_appDir;
HANDLE g_shutdownEvent = nullptr;
PurgeFn g_Purge = nullptr;

namespace {
FILE* g_logFile = nullptr;
CRITICAL_SECTION g_logLock;
bool g_logLockInit = false;
ULONGLONG g_lastFlushTick = 0;
}  // namespace

void LogInit(const std::string& appDir) {
    if (!g_logLockInit) {
        InitializeCriticalSection(&g_logLock);
        g_logLockInit = true;
    }
    MoveFileExA((appDir + "model_swap.log").c_str(),
                (appDir + "model_swap.prev.log").c_str(),
                MOVEFILE_REPLACE_EXISTING);
    g_logFile = fopen((appDir + "model_swap.log").c_str(), "w");
    if (g_logFile) {
        setvbuf(g_logFile, nullptr, _IOFBF, 16384);
    }
    g_lastFlushTick = GetTickCount64();
}

void LogFlush() {
    if (!g_logFile || !g_logLockInit) return;
    EnterCriticalSection(&g_logLock);
    if (g_logFile) fflush(g_logFile);
    g_lastFlushTick = GetTickCount64();
    LeaveCriticalSection(&g_logLock);
}

void LogShutdown() {
    if (!g_logLockInit) return;
    EnterCriticalSection(&g_logLock);
    if (g_logFile) {
        fflush(g_logFile);
        fclose(g_logFile);
        g_logFile = nullptr;
    }
    LeaveCriticalSection(&g_logLock);
}

void Log(const char* fmt, ...) {
    if (!g_logFile || !g_logLockInit) return;
    char buf[4096];
    va_list args;
    va_start(args, fmt);
    vsnprintf(buf, sizeof(buf), fmt, args);
    va_end(args);

    const ULONGLONG now = GetTickCount64();
    const bool urgent = (buf[0] == '[' && (buf[1] == '-' || buf[1] == '!'));

    EnterCriticalSection(&g_logLock);
    if (g_logFile) {
        fprintf(g_logFile, "%llu %s\n", (unsigned long long)now, buf);
        if (urgent || now - g_lastFlushTick >= 250) {
            fflush(g_logFile);
            g_lastFlushTick = now;
        }
    }
    LeaveCriticalSection(&g_logLock);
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
    for (unsigned char c : s) {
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
