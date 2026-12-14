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
