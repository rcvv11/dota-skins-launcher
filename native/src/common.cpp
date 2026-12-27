#include "common.h"

#include <algorithm>
#include <atomic>
#include <cctype>
#include <cstring>
#include <new>

namespace dsl {

HMODULE g_module = nullptr;
std::string g_appDir;
PurgeFn g_Purge = nullptr;

namespace {
DWORD g_flsSlot = FLS_OUT_OF_INDEXES;
DWORD g_tlsSlot = TLS_OUT_OF_INDEXES;
INIT_ONCE g_tlsOnce = INIT_ONCE_STATIC_INIT;

VOID NTAPI DestroyThreadState(PVOID p) {
    delete static_cast<ThreadLocalState*>(p);
}

BOOL CALLBACK InitTlsSlot(PINIT_ONCE, PVOID, PVOID*) {
    g_flsSlot = FlsAlloc(DestroyThreadState);
    if (g_flsSlot != FLS_OUT_OF_INDEXES) return TRUE;
    g_tlsSlot = TlsAlloc();
    return g_tlsSlot != TLS_OUT_OF_INDEXES;
}

ThreadLocalState& FallbackTls() {
    static ThreadLocalState s_fallback;
    return s_fallback;
}

uint8_t* g_manualImage = nullptr;
uint32_t g_manualRsrcRva = 0;
uint32_t g_manualRsrcSize = 0;
}  // namespace

ThreadLocalState& Tls() {
    InitOnceExecuteOnce(&g_tlsOnce, InitTlsSlot, nullptr, nullptr);
    if (g_flsSlot != FLS_OUT_OF_INDEXES) {
        auto* state = static_cast<ThreadLocalState*>(FlsGetValue(g_flsSlot));
        if (!state) {
            state = new ThreadLocalState();
            if (!FlsSetValue(g_flsSlot, state)) {
                delete state;
                return FallbackTls();
            }
        }
        return *state;
    }
    if (g_tlsSlot != TLS_OUT_OF_INDEXES) {
        auto* state = static_cast<ThreadLocalState*>(TlsGetValue(g_tlsSlot));
        if (!state) {
            state = new ThreadLocalState();
            if (!TlsSetValue(g_tlsSlot, state)) {
                delete state;
                return FallbackTls();
            }
        }
        return *state;
    }
    return FallbackTls();
}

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

std::string MakeDynamicScriptName(std::string_view tag, uint64_t id) {
    std::string name = OBF_LIT(UI_SCRIPT_PFX "_");
    name.append(tag.data(), tag.size());
    name.push_back('_');
    name += std::to_string(id);
    name += OBF_LIT(".js");
    return name;
}

const std::string& OwnPrefix() {
    static const std::string prefix = OBF_LIT(UI_RES_PFX);
    return prefix;
}

const std::string& HiddenModel() {
    static const std::string model = OBF_LIT("models/development/invisiblebox.vmdl");
    return model;
}

const std::string& NullParticle() {
    static const std::string particle = OBF_LIT("particles/error/null.vpcf");
    return particle;
}

bool IsProtectedResource(const std::string& payload) {
    static constexpr uint8_t kMagic[4] = {RES_MAGIC_0, RES_MAGIC_1, RES_MAGIC_2, RES_MAGIC_3};
    return payload.size() >= 8 && memcmp(payload.data(), kMagic, 4) == 0;
}

uint32_t ProtectedResourceSize(const std::string& payload) {
    if (!IsProtectedResource(payload)) return 0;
    uint32_t size = 0;
    memcpy(&size, payload.data() + 4, sizeof(size));
    return size;
}

bool DecodeProtectedResource(std::string& payload) {
    if (!IsProtectedResource(payload)) return false;
    uint32_t size = 0;
    memcpy(&size, payload.data() + 4, sizeof(size));
    if (static_cast<size_t>(size) != payload.size() - 8) {
        SecureZeroMemory(payload.data(), payload.size());
        payload.clear();
        return false;
    }
    uint32_t state = RES_XOR_SEED;
    char* out = payload.data();
    const uint8_t* in = reinterpret_cast<const uint8_t*>(payload.data()) + 8;
    for (size_t i = 0; i < size; i++) {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        out[i] = static_cast<char>(in[i] ^ static_cast<uint8_t>(state & 0xFFu));
    }
    SecureZeroMemory(&state, sizeof(state));
    payload.resize(size);
    return true;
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

bool EqualsAsciiI(std::string_view a, std::string_view b) {
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); i++) {
        if (std::tolower(static_cast<unsigned char>(a[i])) !=
            std::tolower(static_cast<unsigned char>(b[i]))) {
            return false;
        }
    }
    return true;
}

std::string_view TrimAscii(std::string_view s) {
    while (!s.empty() && std::isspace(static_cast<unsigned char>(s.front()))) s.remove_prefix(1);
    while (!s.empty() && std::isspace(static_cast<unsigned char>(s.back()))) s.remove_suffix(1);
    return s;
}

bool ParseU64Decimal(std::string_view s, uint64_t& out) {
    s = TrimAscii(s);
    if (s.empty()) return false;
    uint64_t v = 0;
    for (char ch : s) {
        if (ch < '0' || ch > '9') return false;
        const uint64_t d = static_cast<uint64_t>(ch - '0');
        if (v > (UINT64_MAX - d) / 10) return false;
        v = v * 10 + d;
    }
    out = v;
    return true;
}

enum class VdfTokKind { Eof, Open, Close, Str };

struct VdfLexer {
    std::string_view src;
    size_t pos = 0;

    explicit VdfLexer(std::string_view text) : src(text) {
        if (src.size() >= 3 &&
            static_cast<unsigned char>(src[0]) == 0xEF &&
            static_cast<unsigned char>(src[1]) == 0xBB &&
            static_cast<unsigned char>(src[2]) == 0xBF) {
            pos = 3;
        }
    }

    VdfTokKind Next(std::string& out) {
        out.clear();
        while (pos < src.size()) {
            const unsigned char c = static_cast<unsigned char>(src[pos]);
            if (std::isspace(c)) {
                pos++;
                continue;
            }
            if (c == '/' && pos + 1 < src.size() && src[pos + 1] == '/') {
                pos += 2;
                while (pos < src.size() && src[pos] != '\n') pos++;
                continue;
            }
            if (c == '/' && pos + 1 < src.size() && src[pos + 1] == '*') {
                pos += 2;
                while (pos + 1 < src.size() && !(src[pos] == '*' && src[pos + 1] == '/')) pos++;
                pos = (pos + 1 < src.size()) ? (pos + 2) : src.size();
                continue;
            }
            if (c == '{') {
                pos++;
                return VdfTokKind::Open;
            }
            if (c == '}') {
                pos++;
                return VdfTokKind::Close;
            }
            if (c == '"') {
                pos++;
                while (pos < src.size()) {
                    char ch = src[pos++];
                    if (ch == '"') break;
                    if (ch == '\\' && pos < src.size()) {
                        out.push_back(src[pos++]);
                    } else {
                        out.push_back(ch);
                    }
                }
                return VdfTokKind::Str;
            }
            const size_t start = pos;
            while (pos < src.size()) {
                const unsigned char ch = static_cast<unsigned char>(src[pos]);
                if (std::isspace(ch) || ch == '{' || ch == '}' || ch == '"') break;
                if (ch == '/' && pos + 1 < src.size() && (src[pos + 1] == '/' || src[pos + 1] == '*')) break;
                pos++;
            }
            out.assign(src.substr(start, pos - start));
            return VdfTokKind::Str;
        }
        return VdfTokKind::Eof;
    }
};

}  // namespace

uint32_t ParseLoginUsersActiveAccount(std::string_view text) {
    constexpr uint64_t kSteamId64Base = 76561197960265728ULL;
    size_t depth = 0;
    bool inUsers = false;
    bool hasPending = false;
    std::string pending;

    uint32_t curAcc = 0;
    bool curMostRecent = false;
    bool curAutoLogin = false;
    uint64_t curTimestamp = 0;

    bool hasBest = false;
    bool bestMostRecent = false;
    bool bestAutoLogin = false;
    uint64_t bestTimestamp = 0;
    uint32_t bestAcc = 0;

    VdfLexer lex(text);
    std::string word;
    while (true) {
        const VdfTokKind tok = lex.Next(word);
        if (tok == VdfTokKind::Eof) break;
        if (tok == VdfTokKind::Open) {
            std::string key = hasPending ? std::move(pending) : std::string();
            hasPending = false;
            pending.clear();
            if (depth == 0) {
                inUsers = EqualsAsciiI(key, "users");
            } else if (depth == 1 && inUsers) {
                curAcc = 0;
                uint64_t id64 = 0;
                if (ParseU64Decimal(key, id64) && id64 > kSteamId64Base) {
                    const uint64_t diff = id64 - kSteamId64Base;
                    if (diff <= UINT32_MAX) curAcc = static_cast<uint32_t>(diff);
                }
                curMostRecent = false;
                curAutoLogin = false;
                curTimestamp = 0;
            }
            depth++;
        } else if (tok == VdfTokKind::Close) {
            hasPending = false;
            pending.clear();
            if (depth > 0) depth--;
            if (depth == 1 && inUsers) {
                if (curAcc > 0) {
                    const bool better =
                        !hasBest ||
                        (curMostRecent != bestMostRecent ? curMostRecent > bestMostRecent
                         : (curAutoLogin != bestAutoLogin ? curAutoLogin > bestAutoLogin
                                                          : curTimestamp > bestTimestamp));
                    if (better) {
                        hasBest = true;
                        bestMostRecent = curMostRecent;
                        bestAutoLogin = curAutoLogin;
                        bestTimestamp = curTimestamp;
                        bestAcc = curAcc;
                    }
                }
                curAcc = 0;
            } else if (depth == 0) {
                inUsers = false;
            }
        } else {
            if (depth == 2 && inUsers && curAcc > 0) {
                if (hasPending) {
                    const std::string_view val = TrimAscii(word);
                    if (EqualsAsciiI(pending, "mostrecent")) {
                        curMostRecent = (val == "1");
                    } else if (EqualsAsciiI(pending, "autologin")) {
                        curAutoLogin = (val == "1");
                    } else if (EqualsAsciiI(pending, "timestamp")) {
                        uint64_t ts = 0;
                        curTimestamp = ParseU64Decimal(val, ts) ? ts : 0;
                    }
                    hasPending = false;
                    pending.clear();
                } else {
                    pending = std::move(word);
                    hasPending = true;
                }
            } else if (depth == 0 || (depth == 1 && inUsers)) {
                pending = std::move(word);
                hasPending = true;
            } else {
                hasPending = false;
                pending.clear();
            }
        }
    }
    return bestAcc;
}

namespace {

bool IsPlausibleUserPtr(const void* p) {
    const uintptr_t a = reinterpret_cast<uintptr_t>(p);
    return a >= 0x10000ULL && a < 0x00007FFFFFFFFFFFULL;
}

bool IsReadableUserPtr(const void* p) {
    if (!IsPlausibleUserPtr(p)) return false;
    MEMORY_BASIC_INFORMATION mbi{};
    if (!VirtualQuery(p, &mbi, sizeof(mbi))) return false;
    if (mbi.State != MEM_COMMIT) return false;
    if (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) return false;
    const DWORD access = mbi.Protect & 0xFF;
    return access == PAGE_READONLY || access == PAGE_READWRITE ||
           access == PAGE_WRITECOPY || access == PAGE_EXECUTE_READ ||
           access == PAGE_EXECUTE_READWRITE || access == PAGE_EXECUTE_WRITECOPY;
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
    // Per-session 128-bit token from in-process entropy only: no crypto DLL load,
    // no named object, no external API call that would show up in module loads.
    uint8_t bytes[16] = {};
    static std::atomic<uint64_t> counter{0};
    LARGE_INTEGER qpc{};
    QueryPerformanceCounter(&qpc);
    const uint64_t tsc1 = __builtin_ia32_rdtsc();
    const uint64_t seq = counter.fetch_add(1, std::memory_order_relaxed);
    uint64_t s1 = static_cast<uint64_t>(qpc.QuadPart) ^
                  (static_cast<uint64_t>(GetCurrentProcessId()) << 32) ^
                  static_cast<uint64_t>(GetCurrentThreadId()) ^
                  reinterpret_cast<uintptr_t>(&bytes) ^
                  (seq * 0x9E3779B97F4A7C15ULL);
    auto splitmix = [](uint64_t& x) -> uint64_t {
        uint64_t z = (x += 0x9E3779B97F4A7C15ULL);
        z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
        z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
        return z ^ (z >> 31);
    };
    uint64_t a = splitmix(s1);
    const uint64_t tsc2 = __builtin_ia32_rdtsc();
    uint64_t s2 = tsc1 ^ (tsc2 << 13) ^ (tsc2 >> 7) ^
                  static_cast<uint64_t>(GetTickCount64()) ^
                  reinterpret_cast<uintptr_t>(&GenerateIpcPrefix) ^
                  ((seq + 1) * 0xBF58476D1CE4E5B9ULL);
    uint64_t b = splitmix(s2) ^ splitmix(s1);
    memcpy(bytes, &a, 8);
    memcpy(bytes + 8, &b, 8);
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out;
    out.reserve(4 + sizeof(bytes) * 2 + 1);
    out += OBF_LIT(UI_IPC_PFX);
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
    if (!IsReadableUserPtr(msg) || prefix.empty()) return false;
    const char* p = SkipLogPrefix(msg);
    if (strncmp(p, prefix.data(), prefix.size()) != 0) return false;
    std::string_view cmd(p + prefix.size());
    while (!cmd.empty() && (cmd.back() == '\r' || cmd.back() == '\n')) cmd.remove_suffix(1);
    outCmd = cmd;
    return true;
}

bool MatchIpcFmt(const char* fmt, const void* arg1, std::string_view prefix, std::string_view& outCmd) {
    if (!IsReadableUserPtr(fmt) || prefix.empty()) return false;
    if (ExtractIpcCommand(fmt, prefix, outCmd)) return true;
    const char* p = SkipLogPrefix(fmt);
    if (p[0] != '%' || p[1] != 's') return false;
    p += 2;
    while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n') p++;
    if (*p != '\0') return false;
    if (!IsReadableUserPtr(arg1)) return false;
    return ExtractIpcCommand(static_cast<const char*>(arg1), prefix, outCmd);
}

void SetManualResourceDirectory(uint8_t* imageBase, uint32_t rva, uint32_t size) {
    g_manualImage = imageBase;
    g_manualRsrcRva = rva;
    g_manualRsrcSize = size;
}

namespace {

bool RsrcInBounds(size_t off, size_t len) {
    return off <= g_manualRsrcSize && len <= g_manualRsrcSize - off;
}

// Finds an immediate child of a resource directory by integer ID.
bool RsrcChild(const uint8_t* base, uint32_t dirOff, uint32_t id, uint32_t& outOff) {
    if (!RsrcInBounds(dirOff, sizeof(IMAGE_RESOURCE_DIRECTORY))) return false;
    const auto* dir = reinterpret_cast<const IMAGE_RESOURCE_DIRECTORY*>(base + dirOff);
    const uint32_t count = static_cast<uint32_t>(dir->NumberOfNamedEntries) + dir->NumberOfIdEntries;
    const size_t entriesOff = static_cast<size_t>(dirOff) + sizeof(IMAGE_RESOURCE_DIRECTORY);
    if (entriesOff > g_manualRsrcSize || count > (g_manualRsrcSize - entriesOff) / sizeof(IMAGE_RESOURCE_DIRECTORY_ENTRY)) {
        return false;
    }
    const auto* entries = reinterpret_cast<const IMAGE_RESOURCE_DIRECTORY_ENTRY*>(base + entriesOff);
    for (uint32_t i = 0; i < count; i++) {
        const bool isName = (entries[i].Name & 0x80000000u) != 0;
        if (!isName && entries[i].Name == id) {
            outOff = entries[i].OffsetToData;
            return true;
        }
    }
    return false;
}

// Returns the directory/data offset of the first child (language-independent).
bool RsrcFirst(const uint8_t* base, uint32_t dirOff, uint32_t& outOff) {
    if (!RsrcInBounds(dirOff, sizeof(IMAGE_RESOURCE_DIRECTORY))) return false;
    const auto* dir = reinterpret_cast<const IMAGE_RESOURCE_DIRECTORY*>(base + dirOff);
    const uint32_t count = static_cast<uint32_t>(dir->NumberOfNamedEntries) + dir->NumberOfIdEntries;
    const size_t entriesOff = static_cast<size_t>(dirOff) + sizeof(IMAGE_RESOURCE_DIRECTORY);
    if (count == 0 || entriesOff > g_manualRsrcSize || sizeof(IMAGE_RESOURCE_DIRECTORY_ENTRY) > g_manualRsrcSize - entriesOff) {
        return false;
    }
    const auto* entries = reinterpret_cast<const IMAGE_RESOURCE_DIRECTORY_ENTRY*>(base + entriesOff);
    outOff = entries[0].OffsetToData;
    return true;
}

std::string LoadManualResource(int resId) {
    if (!g_manualImage || g_manualRsrcSize == 0 || resId < 0) return {};
    const uint8_t* rbase = g_manualImage + g_manualRsrcRva;
    uint32_t off = 0;
    // Type (RT_RCDATA) -> resource ID -> language (first entry) -> data entry.
    if (!RsrcChild(rbase, 0, static_cast<uint32_t>(10), off) || (off & 0x80000000u) == 0) return {};
    off &= 0x7FFFFFFFu;
    if (!RsrcChild(rbase, off, static_cast<uint32_t>(resId), off) || (off & 0x80000000u) == 0) return {};
    off &= 0x7FFFFFFFu;
    if (!RsrcFirst(rbase, off, off) || (off & 0x80000000u) != 0) return {};
    off &= 0x7FFFFFFFu;
    if (!RsrcInBounds(off, sizeof(IMAGE_RESOURCE_DATA_ENTRY))) return {};
    const auto* data = reinterpret_cast<const IMAGE_RESOURCE_DATA_ENTRY*>(rbase + off);
    const uint32_t dataRva = data->OffsetToData;
    const uint32_t size = data->Size;
    // Resource payloads live inside .rsrc; validate without unsigned underflow.
    if (dataRva < g_manualRsrcRva) return {};
    const uint32_t rel = dataRva - g_manualRsrcRva;
    if (rel > g_manualRsrcSize || size > g_manualRsrcSize - rel) return {};
    const char* ptr = reinterpret_cast<const char*>(g_manualImage + dataRva);
    return std::string(ptr, size);
}

}  // namespace

std::string LoadEmbeddedResource(HMODULE mod, int resId) {
    if (!mod) return {};
    if (mod == g_module && g_manualImage) {
        // Manually mapped images have their PE headers wiped; never fall through to FindResourceA.
        return LoadManualResource(resId);
    }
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
