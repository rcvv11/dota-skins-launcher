#include "common.h"
#include "econ_item_state.h"
#include "gc_proto.h"
#include "state.h"

#include <atomic>
#include <clocale>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <string>
#include <thread>
#include <vector>

namespace dsl {
// Minimal test stubs for resources.cpp symbols referenced by config.cpp::LoadConfig.
void QueuePreloads(const Rules&, const std::set<std::string>&) {}
bool IsSwappableResource(const char* name) {
    return name && HasSwappableExt(name, strlen(name));
}
}  // namespace dsl

namespace {

int g_failed = 0;

void Expect(bool cond, const char* expr, int line) {
    if (!cond) {
        fprintf(stderr, "FAIL (line %d): %s\n", line, expr);
        g_failed++;
    }
}

#define EXPECT(cond) Expect((cond), #cond, __LINE__)

void PushVarint(std::vector<uint8_t>& out, uint64_t v) {
    while (v >= 0x80u) {
        out.push_back(static_cast<uint8_t>((v & 0x7Fu) | 0x80u));
        v >>= 7;
    }
    out.push_back(static_cast<uint8_t>(v));
}

void PushFieldVarint(std::vector<uint8_t>& out, uint32_t field, uint64_t v) {
    PushVarint(out, (static_cast<uint64_t>(field) << 3) | 0u);
    PushVarint(out, v);
}

void PushFieldFixed64(std::vector<uint8_t>& out, uint32_t field, uint64_t v) {
    PushVarint(out, (static_cast<uint64_t>(field) << 3) | 1u);
    uint8_t b[8];
    memcpy(b, &v, 8);
    out.insert(out.end(), b, b + 8);
}

void PushFieldBytes(std::vector<uint8_t>& out, uint32_t field, const std::vector<uint8_t>& bytes) {
    PushVarint(out, (static_cast<uint64_t>(field) << 3) | 2u);
    PushVarint(out, bytes.size());
    out.insert(out.end(), bytes.begin(), bytes.end());
}

std::vector<uint8_t> MakeGcProtoPacket(uint32_t msgId, const std::vector<uint8_t>& hdr,
                                       const std::vector<uint8_t>& body) {
    std::vector<uint8_t> pkt(8, 0);
    uint32_t rawType = msgId | 0x80000000u;
    uint32_t hl = static_cast<uint32_t>(hdr.size());
    memcpy(pkt.data(), &rawType, 4);
    memcpy(pkt.data() + 4, &hl, 4);
    pkt.insert(pkt.end(), hdr.begin(), hdr.end());
    pkt.insert(pkt.end(), body.begin(), body.end());
    return pkt;
}

void TestVirtualItemIds() {
    const uint64_t virt = dsl::kVirtualItemIdTag | 4098ULL;
    EXPECT(dsl::IsVirtualItemId(virt));
    EXPECT(dsl::VirtualItemDef(virt) == 4098u);
    EXPECT(!dsl::IsVirtualItemId(0));
    EXPECT(!dsl::IsVirtualItemId(4098ULL));
    EXPECT(!dsl::IsVirtualItemId(0x000D520000004098ULL));
    EXPECT(dsl::IsEmptyItemId(0));
    EXPECT(dsl::IsEmptyItemId(~0ull));
    EXPECT(!dsl::IsEmptyItemId(virt));
}

void TestProtoFirewall() {
    const uint64_t virt = dsl::kVirtualItemIdTag | 12345ULL;
    const uint64_t realId = 9876543210123ULL;

    // Clean protobuf with real item ID and UTF-8 string
    std::vector<uint8_t> clean;
    PushFieldVarint(clean, 1, realId);
    std::string text = "Hello Dota 2 UTF-8 \xD0\x9F\xD1\x80\xD0\xB8\xD0\xB2\xD0\xB5\xD1\x82";
    PushFieldBytes(clean, 2, std::vector<uint8_t>(text.begin(), text.end()));
    EXPECT(!dsl::ProtoContainsVirtualId(clean.data(), clean.size()));

    // Direct varint virtual ID
    std::vector<uint8_t> directVarint;
    PushFieldVarint(directVarint, 1, virt);
    EXPECT(dsl::ProtoContainsVirtualId(directVarint.data(), directVarint.size()));

    // Direct fixed64 virtual ID
    std::vector<uint8_t> directFixed;
    PushFieldFixed64(directFixed, 3, virt);
    EXPECT(dsl::ProtoContainsVirtualId(directFixed.data(), directFixed.size()));

    // Packed varint virtual ID
    std::vector<uint8_t> packedVarint;
    PushVarint(packedVarint, realId);
    PushVarint(packedVarint, virt);
    std::vector<uint8_t> msgPackedVarint;
    PushFieldBytes(msgPackedVarint, 4, packedVarint);
    EXPECT(dsl::ProtoContainsVirtualId(msgPackedVarint.data(), msgPackedVarint.size()));

    // Packed fixed64 virtual ID
    std::vector<uint8_t> packedFixed(16, 0);
    memcpy(packedFixed.data(), &realId, 8);
    memcpy(packedFixed.data() + 8, &virt, 8);
    std::vector<uint8_t> msgPackedFixed;
    PushFieldBytes(msgPackedFixed, 5, packedFixed);
    EXPECT(dsl::ProtoContainsVirtualId(msgPackedFixed.data(), msgPackedFixed.size()));

    // Nested submessage containing virtual ID
    std::vector<uint8_t> nested;
    PushFieldBytes(nested, 2, directVarint);
    EXPECT(dsl::ProtoContainsVirtualId(nested.data(), nested.size()));

    // Truncated top-level proto fails closed
    std::vector<uint8_t> truncated = {0x08, 0xFF, 0xFF};
    EXPECT(dsl::ProtoContainsVirtualId(truncated.data(), truncated.size()));

    // Invalid wire type (6) at top level fails closed
    std::vector<uint8_t> badWire = {0x0E};
    EXPECT(dsl::ProtoContainsVirtualId(badWire.data(), badWire.size()));

    // Excessive nesting (> 16) fails closed
    std::vector<uint8_t> deep = clean;
    for (int i = 0; i < 18; i++) {
        std::vector<uint8_t> wrap;
        PushFieldBytes(wrap, 1, deep);
        deep = std::move(wrap);
    }
    EXPECT(dsl::ProtoContainsVirtualId(deep.data(), deep.size()));
}

void TestGcPacketFramingFirewall() {
    const uint64_t virt = dsl::kVirtualItemIdTag | 777ULL;
    std::vector<uint8_t> cleanHdr;
    PushFieldVarint(cleanHdr, 1, 123456);
    std::vector<uint8_t> cleanBody;
    PushFieldVarint(cleanBody, 1, 999999);
    std::vector<uint8_t> virtBody;
    PushFieldVarint(virtBody, 1, virt);

    // Valid clean proto packet passes
    auto okPkt = MakeGcProtoPacket(2569, cleanHdr, cleanBody);
    EXPECT(!dsl::GcPacketLeaksVirtualId(true, okPkt.data(), static_cast<uint32_t>(okPkt.size())));

    // Valid proto packet with virtual ID in body is blocked
    auto leakBodyPkt = MakeGcProtoPacket(2569, cleanHdr, virtBody);
    EXPECT(dsl::GcPacketLeaksVirtualId(true, leakBodyPkt.data(), static_cast<uint32_t>(leakBodyPkt.size())));

    // Valid proto packet with virtual ID in header is blocked
    auto leakHdrPkt = MakeGcProtoPacket(2569, virtBody, cleanBody);
    EXPECT(dsl::GcPacketLeaksVirtualId(true, leakHdrPkt.data(), static_cast<uint32_t>(leakHdrPkt.size())));

    // CRITICAL REGRESSION: malformed proto framing (< 8 bytes) MUST fail closed!
    uint8_t shortBuf[4] = {0x01, 0x02, 0x03, 0x04};
    EXPECT(dsl::GcPacketLeaksVirtualId(true, shortBuf, 4));

    // CRITICAL REGRESSION: overflowing header length (8 + hl > cubData) MUST fail closed!
    std::vector<uint8_t> badHlPkt = okPkt;
    uint32_t hugeHl = 0xFFFFFFF0u;
    memcpy(badHlPkt.data() + 4, &hugeHl, 4);
    EXPECT(dsl::GcPacketLeaksVirtualId(true, badHlPkt.data(), static_cast<uint32_t>(badHlPkt.size())));

    uint32_t slightlyTooBigHl = static_cast<uint32_t>(badHlPkt.size());
    memcpy(badHlPkt.data() + 4, &slightlyTooBigHl, 4);
    EXPECT(dsl::GcPacketLeaksVirtualId(true, badHlPkt.data(), static_cast<uint32_t>(badHlPkt.size())));

    // Null pointer with non-zero length fails closed; 0 bytes passes
    EXPECT(dsl::GcPacketLeaksVirtualId(true, nullptr, 16));
    EXPECT(!dsl::GcPacketLeaksVirtualId(true, nullptr, 0));

    // Non-proto raw scan catches unaligned virtual ID
    std::vector<uint8_t> raw(12, 0xAA);
    memcpy(raw.data() + 3, &virt, 8);
    EXPECT(dsl::GcPacketLeaksVirtualId(false, raw.data(), static_cast<uint32_t>(raw.size())));
    std::vector<uint8_t> cleanRaw(16, 0x11);
    EXPECT(!dsl::GcPacketLeaksVirtualId(false, cleanRaw.data(), static_cast<uint32_t>(cleanRaw.size())));
}

void TestEquipDecoders() {
    const uint64_t virt = dsl::kVirtualItemIdTag | 4098ULL;

    std::vector<uint8_t> adj;
    PushFieldVarint(adj, 1, virt);
    PushFieldVarint(adj, 2, 14);
    PushFieldVarint(adj, 3, 2);
    PushFieldVarint(adj, 4, 1);

    dsl::EquipChange single;
    EXPECT(dsl::DecodeAdjustEquip(adj.data(), adj.size(), single));
    EXPECT(single.itemId == virt);
    EXPECT(single.newClass == 14u);
    EXPECT(single.newSlot == 2u);
    EXPECT(single.styleIndex == 1u);

    std::vector<uint8_t> batch;
    PushFieldBytes(batch, 1, adj);
    std::vector<dsl::EquipChange> changes;
    EXPECT(dsl::DecodeEquipItems(batch.data(), batch.size(), changes));
    EXPECT(changes.size() == 1);
    EXPECT(changes[0].itemId == virt);

    std::vector<uint8_t> setStyle;
    PushFieldVarint(setStyle, 1, virt);
    PushFieldVarint(setStyle, 2, 3);
    uint64_t itemId = 0;
    uint32_t styleIdx = 0;
    EXPECT(dsl::DecodeSetItemStyle(setStyle.data(), setStyle.size(), itemId, styleIdx));
    EXPECT(itemId == virt);
    EXPECT(styleIdx == 3u);
}

void TestCommonHelpers() {
    // JsonWriter escapes control chars, quotes, and UTF-8 U+2028 / U+2029
    dsl::JsonWriter jw;
    jw.BeginObject();
    jw.Key("s");
    std::string withLsPs = "a\"b\nc\xE2\x80\xA8" "d\xE2\x80\xA9" "e";
    jw.String(withLsPs);
    jw.EndObject();
    EXPECT(jw.Str() == "{\"s\":\"a\\\"b\\nc\\u2028d\\u2029e\"}");

    EXPECT(dsl::Normalize("  Models\\Heroes\\Axe.VMDL \r") == "models/heroes/axe.vmdl");
    auto parts = dsl::Split("a|b||c", '|');
    EXPECT(parts.size() == 4 && parts[0] == "a" && parts[1] == "b" && parts[2].empty() && parts[3] == "c");

    // BufStr_Get safety on null / empty / heap-null / inline
    EXPECT(std::string(dsl::BufStr_Get(nullptr)).empty());
    struct FakeBufStr {
        uint32_t len;
        uint32_t alloc;
        const char* ptr;
    };
    FakeBufStr heapNull{0, 16, nullptr};
    EXPECT(std::string(dsl::BufStr_Get(&heapNull)).empty());
    const char* sample = "models/test.vmdl";
    FakeBufStr heapValid{16, 32, sample};
    EXPECT(std::string(dsl::BufStr_Get(&heapValid)) == sample);

    // ScopedBoolGuard restores nested state on scope exit.
    bool flag = false;
    {
        dsl::ScopedBoolGuard outer(flag);
        EXPECT(flag);
        {
            dsl::ScopedBoolGuard inner(flag);
            EXPECT(flag);
        }
        EXPECT(flag);
    }
    EXPECT(!flag);

    // Unaligned ReadAt / WriteAt via memcpy.
    alignas(8) uint8_t rawBuf[16] = {};
    const uint64_t val64 = 0x0123456789ABCDEFULL;
    dsl::WriteAt<uint64_t>(rawBuf, 3, val64);
    EXPECT(dsl::ReadAt<uint64_t>(rawBuf, 3) == val64);
}

void TestObfuscationAndProtectedResource() {
    EXPECT(OBF_LIT("alpha") == "alpha");
    EXPECT(OBF_LIT("bravo") == "bravo");
    EXPECT(OBF_LIT("") == "");
    EXPECT(OBF_EQ("bravo", 5, "bravo"));
    EXPECT(!OBF_EQ("bravx", 5, "bravo"));
    EXPECT(!OBF_EQ("bravo", 4, "bravo"));
    EXPECT(dsl::MakeDynamicScriptName("tag", 7) == std::string(UI_SCRIPT_PFX) + "_tag_7.js");
    EXPECT(dsl::OwnPrefix() == UI_RES_PFX);
    EXPECT(dsl::HiddenModel() == "models/development/invisiblebox.vmdl");
    EXPECT(dsl::NullParticle() == "particles/error/null.vpcf");

    const std::string plain = "protected panorama payload";
    std::string envelope;
    const uint8_t magic[4] = {RES_MAGIC_0, RES_MAGIC_1, RES_MAGIC_2, RES_MAGIC_3};
    envelope.append(reinterpret_cast<const char*>(magic), sizeof(magic));
    const uint32_t size = static_cast<uint32_t>(plain.size());
    envelope.append(reinterpret_cast<const char*>(&size), sizeof(size));
    uint32_t state = RES_XOR_SEED;
    for (unsigned char c : plain) {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        envelope.push_back(static_cast<char>(c ^ static_cast<uint8_t>(state & 0xFFu)));
    }
    EXPECT(dsl::IsProtectedResource(envelope));
    EXPECT(dsl::ProtectedResourceSize(envelope) == plain.size());
    std::string decoded = envelope;
    EXPECT(dsl::DecodeProtectedResource(decoded));
    EXPECT(decoded == plain);

    std::string badSize = envelope;
    badSize.pop_back();
    EXPECT(!dsl::DecodeProtectedResource(badSize));
    EXPECT(badSize.empty());
    std::string raw = plain;
    EXPECT(!dsl::IsProtectedResource(raw));
    EXPECT(dsl::ProtectedResourceSize(raw) == 0);
    EXPECT(!dsl::DecodeProtectedResource(raw));
}

void TestIpcTokenMatching() {
    const std::string p1 = dsl::GenerateIpcPrefix();
    const std::string p2 = dsl::GenerateIpcPrefix();
    const std::string ipcPfx = UI_IPC_PFX;
    const size_t ipcLen = ipcPfx.size() + 32 + 1;
    EXPECT(p1.size() == ipcLen);
    EXPECT(p1.compare(0, ipcPfx.size(), ipcPfx) == 0 && p1.back() == '_');
    EXPECT(p1 != p2);
    for (size_t i = ipcPfx.size(); i < ipcPfx.size() + 32; i++) {
        char c = p1[i];
        EXPECT((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'));
    }

    const std::string& tok = dsl::SessionIpcPrefix();
    EXPECT(tok.size() == ipcLen && tok == dsl::SessionIpcPrefix());

    std::string_view cmd;
    // Valid direct commands (plain, leading space, logger tag, trailing CRLF).
    const std::string validMenu = tok + "MENU 1";
    EXPECT(dsl::ExtractIpcCommand(validMenu.c_str(), tok, cmd) && cmd == "MENU 1");
    const std::string validTag = "[Panorama] " + tok + "TICK hud|0\r\n";
    EXPECT(dsl::ExtractIpcCommand(validTag.c_str(), tok, cmd) && cmd == "TICK hud|0");
    const std::string validPct = tok + "LOG 100% done";
    EXPECT(dsl::MatchIpcFmt(validPct.c_str(), nullptr, tok, cmd) && cmd == "LOG 100% done");

    // Valid single-%s format wrappers.
    EXPECT(dsl::MatchIpcFmt("%s", validMenu.c_str(), tok, cmd) && cmd == "MENU 1");
    EXPECT(dsl::MatchIpcFmt("%s\n", validTag.c_str(), tok, cmd) && cmd == "TICK hud|0");
    EXPECT(dsl::MatchIpcFmt("[Panorama] %s\n", validMenu.c_str(), tok, cmd) && cmd == "MENU 1");

    // Spoofed / unauthenticated commands MUST be rejected.
    EXPECT(!dsl::ExtractIpcCommand("DSL_MENU 1", tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("DSL_MENU 1", nullptr, tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("%s\n", "DSL_MENU 1", tok, cmd));
    const std::string wrongTok = p2 + "MENU 1";
    EXPECT(!dsl::ExtractIpcCommand(wrongTok.c_str(), tok, cmd));

    // Mid-string injection even WITH the real token MUST be rejected.
    const std::string chatSpoof = "Player: " + tok + "MENU 1";
    EXPECT(!dsl::ExtractIpcCommand(chatSpoof.c_str(), tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("%s\n", chatSpoof.c_str(), tok, cmd));
    const std::string tagChatSpoof = "[Chat] Player: " + tok + "MENU 1";
    EXPECT(!dsl::ExtractIpcCommand(tagChatSpoof.c_str(), tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("Chat from %s\n", validMenu.c_str(), tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("%s %s\n", validMenu.c_str(), tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("%d", reinterpret_cast<const void*>(42), tok, cmd));
    EXPECT(!dsl::MatchIpcFmt("%s", reinterpret_cast<const void*>(0x123), tok, cmd));
    // Unmapped address inside user-space range must be rejected without crashing.
    EXPECT(!dsl::MatchIpcFmt("%s", reinterpret_cast<const void*>(0x12345678ULL), tok, cmd));
    EXPECT(!dsl::ExtractIpcCommand(nullptr, tok, cmd));
    EXPECT(!dsl::ExtractIpcCommand(reinterpret_cast<const char*>(0x12345678ULL), tok, cmd));
    // Color-like value (e.g. 0xFFFFFFFF) in the wrong ABI slot must be rejected.
    EXPECT(!dsl::ExtractIpcCommand(reinterpret_cast<const char*>(static_cast<uintptr_t>(0xFFFFFFFFu)), tok, cmd));
    EXPECT(!dsl::MatchIpcFmt(reinterpret_cast<const char*>(0x12345678ULL), nullptr, tok, cmd));
}

void TestSrwLockGuards() {
    SRWLOCK lock = SRWLOCK_INIT;
    static thread_local int t_depth = 0;

    // Same-thread re-entry under UniqueLock + ScopedDepth must not deadlock on non-recursive SRWLOCK.
    {
        dsl::UniqueLock writer(lock);
        dsl::ScopedDepth d(t_depth);
        EXPECT(t_depth == 1);
        dsl::CondSharedLock reentrantReader(lock, t_depth == 0);
        dsl::CondUniqueLock reentrantWriter(lock, t_depth == 0);
        EXPECT(t_depth == 1);
    }
    EXPECT(t_depth == 0);

    // Cross-thread CondSharedLock genuinely blocks while writer holds UniqueLock.
    std::atomic<bool> writerHolding{false};
    std::atomic<bool> readerAcquired{false};
    std::atomic<bool> writerReleased{false};
    std::thread reader;
    {
        dsl::UniqueLock writer(lock);
        writerHolding.store(true, std::memory_order_release);
        reader = std::thread([&]() {
            dsl::CondSharedLock r(lock, t_depth == 0);
            EXPECT(writerReleased.load(std::memory_order_acquire));
            readerAcquired.store(true, std::memory_order_release);
        });
        Sleep(15);
        EXPECT(!readerAcquired.load(std::memory_order_acquire));
        writerReleased.store(true, std::memory_order_release);
    }
    reader.join();
    EXPECT(readerAcquired.load(std::memory_order_acquire));
}

void TestPeScanBounds() {
    // FindString requires leading NUL and respects exact vs prefix boundaries.
    uint8_t rdataBuf[] = {'x', 0, 'a', 'b', 'c', 0, 'a', 'b', 'c', 'd', 0};
    dsl::Section rdata{rdataBuf, sizeof(rdataBuf)};
    EXPECT(dsl::FindString(rdata, "abc", false) == rdataBuf + 2);
    EXPECT(dsl::FindString(rdata, "abcd", false) == rdataBuf + 6);
    EXPECT(dsl::FindString(rdata, "ab", true) == rdataBuf + 2);
    EXPECT(dsl::FindString(rdata, "ab", false) == nullptr);
    EXPECT(dsl::FindString(rdata, "missing", false) == nullptr);
    dsl::Section emptySec{rdataBuf, 0};
    EXPECT(dsl::FindString(emptySec, "abc", false) == nullptr);

    // FindRipRef & FindCallTo handle short buffers and valid RIP-relative targets.
    uint8_t textBuf[24] = {};
    // lea rax, [rip + 5] at offset 2 -> points to textBuf + 2 + 7 + 5 = textBuf + 14
    textBuf[2] = 0x48;
    textBuf[3] = 0x8D;
    textBuf[4] = 0x05;
    int32_t disp = 5;
    memcpy(textBuf + 5, &disp, 4);
    // call rel32 at offset 10 -> points to textBuf + 10 + 5 + 3 = textBuf + 18
    textBuf[10] = 0xE8;
    int32_t callDisp = 3;
    memcpy(textBuf + 11, &callDisp, 4);
    dsl::Section text{textBuf, sizeof(textBuf)};
    EXPECT(dsl::FindRipRef(text, textBuf + 14) == textBuf + 2);
    EXPECT(dsl::FindRipRef(text, textBuf + 15) == nullptr);
    EXPECT(dsl::FindRipRef(text, nullptr) == nullptr);
    EXPECT(dsl::FindCallTo(text, textBuf + 18) == textBuf + 10);
    EXPECT(dsl::FindCallTo(text, textBuf + 19) == nullptr);
    dsl::Section tiny{textBuf, 4};
    EXPECT(dsl::FindRipRef(tiny, textBuf + 14) == nullptr);
    EXPECT(dsl::FindCallTo(tiny, textBuf + 18) == nullptr);

    // CallAfter null/zero/bounds safety and valid displacement decode (requires n + 4 bytes inside len).
    uint8_t pat[] = {0xE8};
    EXPECT(dsl::CallAfter(nullptr, 10, pat, 1) == nullptr);
    EXPECT(dsl::CallAfter(textBuf, 0, pat, 1) == nullptr);
    EXPECT(dsl::CallAfter(textBuf, 10, pat, 0) == nullptr);
    EXPECT(dsl::CallAfter(textBuf + 10, 1, pat, 1) == nullptr);
    EXPECT(dsl::CallAfter(textBuf + 10, 4, pat, 1) == nullptr);
    EXPECT(dsl::CallAfter(textBuf + 10, 5, pat, 1) == textBuf + 18);
    // Exact offset-0 match for a multi-byte prefix requires `sizeof(prefix) + 4` bytes.
    uint8_t mgrBuf[16] = {0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0xDA, 0xE8, 0x02, 0x00, 0x00, 0x00, 0x90, 0x90, 0x90};
    static const uint8_t mgrPat[] = {0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0xDA, 0xE8};
    EXPECT(dsl::CallIn(mgrBuf, 1, mgrPat, sizeof(mgrPat)) == nullptr);
    EXPECT(dsl::CallIn(mgrBuf, sizeof(mgrPat) + 4, mgrPat, sizeof(mgrPat)) == mgrBuf + 15);
    // Pattern shifted by +1 must not match when len is strictly `sizeof(mgrPat) + 4`.
    uint8_t shiftedMgr[16] = {0x90, 0x40, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x8B, 0xDA, 0xE8, 0x01, 0x00, 0x00, 0x00, 0x90, 0x90};
    EXPECT(dsl::CallIn(shiftedMgr, sizeof(mgrPat) + 4, mgrPat, sizeof(mgrPat)) == nullptr);

    // FindMasked and FindWild respect buffer bounds and wildcard patterns.
    uint8_t hay[] = {0x10, 0x20, 0x33, 0x40, 0x50};
    dsl::Section haySec{hay, sizeof(hay)};
    dsl::Section shortHay{hay, 2};
    EXPECT(dsl::FindMasked(haySec, "20 ?? 40") == hay + 1);
    EXPECT(dsl::FindMasked(shortHay, "20 ?? 40") == nullptr);
    EXPECT(dsl::FindWild(haySec, "20 ? 40") == hay + 1);
    EXPECT(dsl::FindWild(haySec, "20 ? 40", hay + 2) == nullptr);
    EXPECT(dsl::FindWild(shortHay, "20 ? 40") == nullptr);
    EXPECT(dsl::ModuleSection(nullptr, ".text", text) == false);
}

void TestConfigVersion() {
    char dir[MAX_PATH] = {}, path[MAX_PATH] = {};
    EXPECT(GetTempPathA(MAX_PATH, dir) > 0);
    EXPECT(GetTempFileNameA(dir, "dsl", 0, path) != 0);
    dsl::ConfigVersion version;
    static int reads = 0;
    auto read = [](const std::string&) { return ++reads != 1; };
    EXPECT(!version.refresh(path, read));
    EXPECT(version.refresh(path, read));
    EXPECT(version.refresh(path, read));
    EXPECT(reads == 2);
    // Simulate a change between initial load and watcher startup.
    HANDLE file = CreateFileA(path, FILE_WRITE_ATTRIBUTES, 0, nullptr, OPEN_EXISTING, 0, nullptr);
    EXPECT(file != INVALID_HANDLE_VALUE);
    FILETIME changed = version.time;
    changed.dwLowDateTime ^= 0x10000000;
    EXPECT(SetFileTime(file, nullptr, nullptr, &changed));
    CloseHandle(file);
    EXPECT(version.refresh(path, read));
    EXPECT(reads == 3);
    DeleteFileA(path);
}

void TestLoadConfig() {
    char tmpDir[MAX_PATH] = {};
    DWORD len = GetTempPathA(MAX_PATH, tmpDir);
    EXPECT(len > 0 && len < MAX_PATH);
    std::string cfgPath = std::string(tmpDir) + "dsl_unit_test_cfg_" + std::to_string(GetCurrentProcessId()) + ".cfg";
    {
        std::ofstream f(cfgPath, std::ios::binary | std::ios::trunc);
        f << "lang|en\n"
          << "weather|4\n"
          << "river|6\n"
          << "hudskin|hud_custom_test\n"
          << "shader|map|materials/custom_map.vmat\n"
          << "models/base/a.vmdl_c|models/custom/a.vmdl_c\n"
          << "itemstyle|4098|2\n"
          << "gemcolor|UnusualTest|FF8040\n"
          << "gemcolor|UnusualUpdated|112233\n"
          << "gemitem|Test Item|econ/test|4098\n"
          << "gempick|Test Item|UnusualTest|4098\n"
          << "gempick|test item|UnusualUpdated|4098\n"
          << "ethpick|Test Item|15|UnusualTest|4098\n"
          << "ethpick|test item|22|UnusualUpdated|4098\n"
          << "glow|npc_dota_hero_alpha|particles/test_glow.vpcf|0:PATTACH_WORLDORIGIN: 1.5 , -2.25 , +0.5 \n"
          << "glow|npc_dota_hero_alpha|particles/bad_glow.vpcf|0:PATTACH_WORLDORIGIN:+-1,1.5abc,+\n"
          << "kinitem|4098|77,88\n";
    }
    const char* prevLocale = std::setlocale(LC_NUMERIC, nullptr);
    std::string savedLocale = prevLocale ? prevLocale : "C";
    bool switchedCommaLocale = false;
    for (const char* loc : {"German", "de-DE", "de_DE.UTF-8", "ru_RU.UTF-8"}) {
        if (std::setlocale(LC_NUMERIC, loc) != nullptr) {
            switchedCommaLocale = true;
            break;
        }
    }
    EXPECT(switchedCommaLocale);
    const LONG verBefore = dsl::g_rulesVersion.load();
    EXPECT(dsl::LoadConfig(cfgPath));
    std::setlocale(LC_NUMERIC, savedLocale.c_str());
    DeleteFileA(cfgPath.c_str());

    EXPECT(dsl::g_rulesVersion.load() == verBefore + 1);
    EXPECT(dsl::g_weatherWanted.load() == 4);
    EXPECT(dsl::g_riverWanted.load() == 6);
    {
        dsl::SharedLock lock(dsl::g_rulesLock);
        EXPECT(dsl::g_lang == "en");
        const std::string* mapped = dsl::RuleFor(*dsl::g_rules, "models/base/a.vmdl_c", true);
        EXPECT(mapped != nullptr && *mapped == "models/custom/a.vmdl_c");
    }
    {
        dsl::SharedLock lock(dsl::g_glowsLock);
        EXPECT(dsl::g_hudSkin == "hud_custom_test");
        EXPECT(dsl::g_shaders[dsl::kShaderMap] == "materials/custom_map.vmat");
        EXPECT(dsl::g_prismDefs.count(4098) == 1);
        EXPECT(dsl::g_prismPickByDef.count(4098) == 1);
        EXPECT(dsl::g_prismPickByDef[4098].r == 0x11 && dsl::g_prismPickByDef[4098].g == 0x22 && dsl::g_prismPickByDef[4098].b == 0x33);
        EXPECT(dsl::g_ethPickByDef[4098] == 22u);
        EXPECT(dsl::g_kinPickByDef[4098].size() == 2 && dsl::g_kinPickByDef[4098][0] == 77u && dsl::g_kinPickByDef[4098][1] == 88u);
        EXPECT(dsl::g_gemPicksJs == "{\"test item\":\"UnusualUpdated\"}");
        EXPECT(dsl::g_ethPicksJs == "{\"test item\":[22,\"UnusualUpdated\"]}");
        EXPECT(dsl::g_glowDefs.size() == 2 && dsl::g_glowDefs[0].cps.size() == 1 && dsl::g_glowDefs[1].cps.size() == 1);
        if (dsl::g_glowDefs.size() >= 2 && !dsl::g_glowDefs[0].cps.empty() && !dsl::g_glowDefs[1].cps.empty()) {
            const auto& cp = dsl::g_glowDefs[0].cps[0];
            EXPECT(cp.world);
            EXPECT(std::fabs(cp.vec[0] - 1.5f) < 1e-5f);
            EXPECT(std::fabs(cp.vec[1] - (-2.25f)) < 1e-5f);
            EXPECT(std::fabs(cp.vec[2] - 0.5f) < 1e-5f);
            const auto& bad = dsl::g_glowDefs[1].cps[0];
            EXPECT(bad.vec[0] == 0.0f && bad.vec[1] == 0.0f && bad.vec[2] == 0.0f);
        }
    }

    // LoadQuickRequests trims trailing CR from CRLF lines and accepts distinct same-tick requests while deduplicating repeats.
    std::string reqPath = std::string(tmpDir) + "dsl_unit_test_req_" + std::to_string(GetCurrentProcessId()) + ".cfg";
    const ULONGLONG reqTick = GetTickCount64();
    {
        std::ofstream f(reqPath, std::ios::binary | std::ios::trunc);
        f << reqTick << "|1234|@style=1\r\n";
    }
    EXPECT(dsl::LoadQuickRequests(reqPath));
    size_t afterFirst = 0;
    {
        dsl::SharedLock lock(dsl::g_quickLock);
        afterFirst = dsl::g_quickRequests.size();
        EXPECT(!dsl::g_quickRequests.empty());
        if (!dsl::g_quickRequests.empty()) {
            const auto& lastReq = dsl::g_quickRequests.back();
            EXPECT(lastReq.at == reqTick);
            EXPECT(lastReq.payload == "1234|@style=1");
        }
    }
    // Re-reading the same tick + another distinct payload at the exact same tick only appends the new one.
    {
        std::ofstream f(reqPath, std::ios::binary | std::ios::trunc);
        f << reqTick << "|1234|@style=1\r\n"
          << reqTick << "|5678|@style=2\r\n";
    }
    EXPECT(dsl::LoadQuickRequests(reqPath));
    DeleteFileA(reqPath.c_str());
    {
        dsl::SharedLock lock(dsl::g_quickLock);
        EXPECT(dsl::g_quickRequests.size() == afterFirst + 1);
        if (!dsl::g_quickRequests.empty()) {
            EXPECT(dsl::g_quickRequests.back().payload == "5678|@style=2");
        }
    }
    {
        dsl::SharedLock lock(dsl::g_personaLock);
        EXPECT(dsl::g_itemStyles[4098] == 2);
    }

    // NextPickTick is strictly monotonic and RecordPicksBatch stores all batch items intact.
    const ULONGLONG t1 = dsl::NextPickTick();
    const ULONGLONG t2 = dsl::NextPickTick();
    const ULONGLONG t3 = dsl::NextPickTick();
    const ULONGLONG t4 = dsl::NextPickTick();
    EXPECT(t1 < t2 && t2 < t3 && t3 < t4);
    dsl::RecordPicksBatch({
        {"26751|@style=0", t1},
        {"26752|@style=0", t2},
        {"26753|@style=0", t3},
        {"26754|@style=0", t4},
    });
    {
        dsl::SharedLock lock(dsl::g_equipsLock);
        EXPECT(dsl::g_equips.size() >= 4);
        const size_t n = dsl::g_equips.size();
        EXPECT(dsl::g_equips[n - 4].def == 26751 && dsl::g_equips[n - 4].tick == t1);
        EXPECT(dsl::g_equips[n - 3].def == 26752 && dsl::g_equips[n - 3].tick == t2);
        EXPECT(dsl::g_equips[n - 2].def == 26753 && dsl::g_equips[n - 2].tick == t3);
        EXPECT(dsl::g_equips[n - 1].def == 26754 && dsl::g_equips[n - 1].tick == t4);
    }
}

void TestEconItemEquippedState() {
    static int s_allocs = 0;
    static int s_frees = 0;
    auto testAlloc = +[](size_t n) -> void* {
        s_allocs++;
        return std::malloc(n);
    };
    auto testFree = +[](void* p) {
        if (p) s_frees++;
        std::free(p);
    };

    // 1. Inline CEconItem (m_pCustomData == nullptr).
    alignas(8) uint8_t inlineItem[0x50] = {};
    dsl::WriteAt<uint16_t>(inlineItem, dsl::off::inventory::kEconItemEqSlot, 0xFFFFu);
    uint16_t eqClass = 0, eqSlot = 0;
    EXPECT(!dsl::ReadEconItemEquipped(inlineItem, eqClass, eqSlot));
    EXPECT(!dsl::IsEconItemEquippedAt(inlineItem, 21, 9));
    EXPECT(dsl::ReadEconItemAllEquipped(inlineItem).empty());

    EXPECT(dsl::EquipEconItemSlot(inlineItem, 21, 9, testAlloc, testFree));
    EXPECT(dsl::IsEconItemEquippedAt(inlineItem, 21, 9));
    EXPECT(dsl::ReadEconItemEquipped(inlineItem, eqClass, eqSlot) && eqClass == 21 && eqSlot == 9);
    EXPECT(!dsl::UnequipEconItemSlot(inlineItem, 21, 3));
    EXPECT(dsl::IsEconItemEquippedAt(inlineItem, 21, 9));
    EXPECT(dsl::UnequipEconItemSlot(inlineItem, 21, 9));
    EXPECT(!dsl::IsEconItemEquippedAt(inlineItem, 21, 9));
    EXPECT(dsl::ReadAt<uint16_t>(inlineItem, dsl::off::inventory::kEconItemEqSlot) == 0xFFFFu);

    EXPECT(dsl::SetEconItemEquipped(inlineItem, true, 5, 2, testAlloc, testFree));
    EXPECT(dsl::IsEconItemEquippedAt(inlineItem, 5, 2));
    EXPECT(dsl::ClearEconItemEquipped(inlineItem));
    EXPECT(!dsl::IsEconItemEquippedAt(inlineItem, 5, 2));
    EXPECT(!dsl::ClearEconItemEquipped(inlineItem));

    // 2. Socketed CEconItem (m_pCustomData != nullptr): engine reads m_vecEquippedStates and ignores inline bits.
    alignas(8) uint8_t customItem[0x50] = {};
    alignas(8) uint8_t customData[0x38] = {};
    uint8_t* vec = customData + dsl::off::inventory::kCustomEqVec;
    dsl::WriteAt<uint8_t*>(customItem, dsl::off::inventory::kEconItemCustom, customData);
    dsl::WriteAt<uint32_t>(vec, dsl::off::inventory::kUtlVecFlags, 1u);

    // Pre-populate custom vector as ParseMempoolFn does for an initially equipped socketed item.
    uint8_t* initBuf = static_cast<uint8_t*>(testAlloc(4));
    dsl::WriteAt<uint16_t>(initBuf, 0, 21);
    dsl::WriteAt<uint16_t>(initBuf, 2, 9);
    dsl::WriteAt<int32_t>(vec, dsl::off::inventory::kUtlVecCount, 1);
    dsl::WriteAt<uint8_t*>(vec, dsl::off::inventory::kUtlVecData, initBuf);
    dsl::WriteAt<int32_t>(vec, dsl::off::inventory::kUtlVecCap, 1);

    EXPECT(dsl::IsEconItemEquippedAt(customItem, 21, 9));
    EXPECT(dsl::ReadEconItemEquipped(customItem, eqClass, eqSlot) && eqClass == 21 && eqSlot == 9);

    // Unequipping clears m_vecEquippedStates.count (fixing stuck equipped state on socketed items).
    EXPECT(dsl::UnequipEconItemSlot(customItem, 21, 9));
    EXPECT(!dsl::IsEconItemEquippedAt(customItem, 21, 9));
    EXPECT(dsl::ReadAt<int32_t>(vec, dsl::off::inventory::kUtlVecCount) == 0);
    EXPECT(dsl::ReadEconItemAllEquipped(customItem).empty());

    // Re-equipping reuses capacity, duplicate equip is idempotent, and adding a 2nd slot grows & frees old buffer.
    EXPECT(dsl::EquipEconItemSlot(customItem, 21, 9, testAlloc, testFree));
    EXPECT(dsl::EquipEconItemSlot(customItem, 21, 9, testAlloc, testFree));
    EXPECT(dsl::ReadAt<int32_t>(vec, dsl::off::inventory::kUtlVecCount) == 1);
    EXPECT(dsl::EquipEconItemSlot(customItem, 21, 12, testAlloc, testFree));
    EXPECT(dsl::ReadAt<int32_t>(vec, dsl::off::inventory::kUtlVecCount) == 2);
    EXPECT(dsl::IsEconItemEquippedAt(customItem, 21, 9));
    EXPECT(dsl::IsEconItemEquippedAt(customItem, 21, 12));
    EXPECT((dsl::ReadAt<uint8_t>(customItem, dsl::off::inventory::kEconItemBitFlags) & 0x01u) == 0);

    // Removing one slot keeps the other intact.
    EXPECT(dsl::UnequipEconItemSlot(customItem, 21, 9));
    EXPECT(!dsl::IsEconItemEquippedAt(customItem, 21, 9));
    EXPECT(dsl::IsEconItemEquippedAt(customItem, 21, 12));

    // SetEconItemEquipped replaces multi-slot state cleanly and supports unequipping.
    EXPECT(dsl::SetEconItemEquipped(customItem, true, 7, 1, testAlloc, testFree));
    auto allSlots = dsl::ReadEconItemAllEquipped(customItem);
    EXPECT(allSlots.size() == 1 && allSlots[0].first == 7 && allSlots[0].second == 1);
    EXPECT(dsl::SetEconItemEquipped(customItem, false, 0, 0xFFFFu, testAlloc, testFree));
    EXPECT(dsl::ReadEconItemAllEquipped(customItem).empty());

    // Free final owned buffer as ~CEconItemCustomData would.
    testFree(dsl::ReadAt<uint8_t*>(vec, dsl::off::inventory::kUtlVecData));

    // 3. Socketed item starting unequipped (data == nullptr, cap == 0) + external buffer flag safety.
    alignas(8) uint8_t emptyCustom[0x38] = {};
    uint8_t* emptyVec = emptyCustom + dsl::off::inventory::kCustomEqVec;
    dsl::WriteAt<uint8_t*>(customItem, dsl::off::inventory::kEconItemCustom, emptyCustom);
    dsl::WriteAt<uint32_t>(emptyVec, dsl::off::inventory::kUtlVecFlags, 1u);
    EXPECT(!dsl::IsEconItemEquippedAt(customItem, 14, 0));
    EXPECT(dsl::EquipEconItemSlot(customItem, 14, 0, testAlloc, testFree));
    EXPECT(dsl::IsEconItemEquippedAt(customItem, 14, 0));
    EXPECT((dsl::ReadAt<uint32_t>(emptyVec, dsl::off::inventory::kUtlVecFlags) & 0xC0000000u) == 0);
    testFree(dsl::ReadAt<uint8_t*>(emptyVec, dsl::off::inventory::kUtlVecData));

    // Growing an external (non-owned) buffer must not free the external storage and must clear external bits.
    uint8_t stackStorage[4] = {};
    dsl::WriteAt<uint16_t>(stackStorage, 0, 3);
    dsl::WriteAt<uint16_t>(stackStorage, 2, 1);
    dsl::WriteAt<int32_t>(emptyVec, dsl::off::inventory::kUtlVecCount, 1);
    dsl::WriteAt<uint8_t*>(emptyVec, dsl::off::inventory::kUtlVecData, stackStorage);
    dsl::WriteAt<int32_t>(emptyVec, dsl::off::inventory::kUtlVecCap, 1);
    dsl::WriteAt<uint32_t>(emptyVec, dsl::off::inventory::kUtlVecFlags, 0x40000001u);
    EXPECT(dsl::EquipEconItemSlot(customItem, 3, 2, testAlloc, testFree));
    EXPECT(dsl::IsEconItemEquippedAt(customItem, 3, 1) && dsl::IsEconItemEquippedAt(customItem, 3, 2));
    EXPECT((dsl::ReadAt<uint32_t>(emptyVec, dsl::off::inventory::kUtlVecFlags) & 0xC0000000u) == 0);
    testFree(dsl::ReadAt<uint8_t*>(emptyVec, dsl::off::inventory::kUtlVecData));

    EXPECT(s_allocs == s_frees);
}

void TestBoundedStringSet() {
    dsl::BoundedStringSet s(3);
    EXPECT(s.Insert("a"));
    EXPECT(!s.Insert("a"));
    EXPECT(s.Insert("b"));
    EXPECT(s.Insert("c"));
    EXPECT(s.Size() == 3);
    // Inserting a 4th distinct key evicts oldest ("a") while retaining "b", "c", "d".
    EXPECT(s.Insert("d"));
    EXPECT(s.Size() == 3);
    EXPECT(!s.Insert("b"));
    EXPECT(!s.Insert("c"));
    EXPECT(!s.Insert("d"));
    EXPECT(s.Insert("a"));
    EXPECT(s.Size() == 3);
}

void TestDynamicScriptCache() {
    dsl::DynamicScriptCache cache(/*defaultMax=*/2, /*tableMax=*/2);
    const std::string t1 = cache.Resolve("table", "DSLSetGlows(1);");
    const std::string d1 = cache.Resolve("dressed", "DSLDressed = {a:1};");
    EXPECT(t1 == cache.Resolve("table", "DSLSetGlows(1);"));
    EXPECT(d1 == cache.Resolve("dressed", "DSLDressed = {a:1};"));

    // Churning "hosts" must never evict entries from "table" or "dressed".
    for (int i = 0; i < 10; i++) {
        cache.Resolve("hosts", "DSLSetItemHosts(" + std::to_string(i) + ");");
    }
    EXPECT(cache.TagSize("hosts") == 2);
    EXPECT(t1 == cache.Resolve("table", "DSLSetGlows(1);"));
    EXPECT(d1 == cache.Resolve("dressed", "DSLDressed = {a:1};"));

    // LRU eviction within a tag keeps the recently hit entry and evicts the cold one.
    const std::string q1 = cache.Resolve("quick", "q1");
    const std::string q2 = cache.Resolve("quick", "q2");
    EXPECT(q1 == cache.Resolve("quick", "q1"));  // refresh q1 as MRU
    const std::string q3 = cache.Resolve("quick", "q3");  // evicts q2, keeps q1
    EXPECT(q1 == cache.Resolve("quick", "q1"));
    EXPECT(q3 == cache.Resolve("quick", "q3"));
    EXPECT(q2 != cache.Resolve("quick", "q2"));  // q2 had to be reallocated
}

void TestSnapshotPersonaPreset() {
    {
        dsl::UniqueLock lock(dsl::g_personaLock);
        dsl::g_personaDefs.clear();
        dsl::g_personaOn.clear();
        dsl::g_personaPicked.clear();
        dsl::g_loadoutItems.clear();
        dsl::g_wearItems.clear();
        dsl::g_personaDefs["h1"] = {10, 1001, "npc_h1", 1000};
        dsl::g_personaDefs["h2"] = {20, 2001, "npc_h2", 2000};
        dsl::g_personaOn.insert(10);
        dsl::g_loadoutItems = {
            {10, "npc_h1", "weapon", 111, 0, false},
            {10, "npc_h1", "weapon_persona_1", 112, 1, false},
            {20, "npc_h2", "weapon", 211, 0, false},
            {20, "npc_h2", "weapon_persona_1", 212, 0, false},
        };
        dsl::g_wearItems = {
            {10, "npc_h1", "head", 121, 0, false},
            {20, "npc_h2", "head", 221, 0, false},
        };
    }
    const auto snap = dsl::SnapshotPersonaPreset();
    EXPECT(snap.activePersonas.size() == 1 && snap.activePersonas[0].hero == 10);
    EXPECT(snap.classicPersonas.size() == 1 && snap.classicPersonas[0].hero == 20);
    EXPECT(snap.personaHeroes.count(10) == 1 && snap.personaHeroes.count(20) == 0);
    // Hero 10 (persona active) keeps only *_persona_1 loadout and drops classic wear; hero 20 keeps classic only.
    EXPECT(snap.activeLoadout.size() == 2);
    EXPECT(snap.activeLoadout[0].def == 112 && snap.activeLoadout[1].def == 211);
    EXPECT(snap.activeWear.size() == 1 && snap.activeWear[0].def == 221);
}

void TestFunctionStartCrossPage() {
    constexpr size_t kPage = 4096;
    auto* mem = static_cast<uint8_t*>(VirtualAlloc(nullptr, kPage * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE));
    EXPECT(mem != nullptr);
    if (!mem) return;
    memset(mem, 0x90, kPage * 2);

    // Function prologue on page 0 while call site is on page 1.
    mem[kPage - 16] = 0xCC;
    mem[kPage - 15] = 0xCC;
    mem[kPage - 14] = 0x48;
    EXPECT(dsl::FunctionStart(mem + kPage + 0x150, 0x1000) == mem + kPage - 14);

    // Function starts at exact page 1 boundary with CC CC at end of page 0.
    memset(mem, 0x90, kPage * 2);
    mem[kPage - 2] = 0xCC;
    mem[kPage - 1] = 0xCC;
    mem[kPage] = 0x48;
    EXPECT(dsl::FunctionStart(mem + kPage + 0x80, 0x80) == mem + kPage);

    // Unreadable previous page must stop safely without crashing.
    DWORD oldProt = 0;
    EXPECT(VirtualProtect(mem, kPage, PAGE_NOACCESS, &oldProt) != 0);
    EXPECT(dsl::FunctionStart(mem + kPage + 0x50, 0x1000) == nullptr);
    VirtualProtect(mem, kPage, oldProt, &oldProt);
    VirtualFree(mem, 0, MEM_RELEASE);
}

void TestLockedGuard() {
    struct PairState {
        int a;
        std::string b;
    };
    dsl::Locked<PairState> state(PairState{3, "init"});
    {
        auto r1 = state.Read();
        auto r2 = state.Read();
        EXPECT(r1->a == 3 && r1->b == "init");
        EXPECT(r2->a == 3 && (*r2).b == "init");
    }
    {
        auto w = state.Write();
        w->a = 9;
        w->b = "updated";
    }
    {
        auto r = state.Read();
        EXPECT(r->a == 9 && r->b == "updated");
    }
    dsl::Locked<dsl::BoundedStringSet> dedup(2);
    EXPECT(dedup.Write()->Insert("x"));
    EXPECT(!dedup.Write()->Insert("x"));
    EXPECT(dedup.Read()->Size() == 1);
}

void TestFilterEquipAndBytesVirtualId() {
    auto varint = [](std::vector<uint8_t>& out, uint64_t v) {
        while (v >= 0x80u) {
            out.push_back(static_cast<uint8_t>((v & 0x7Fu) | 0x80u));
            v >>= 7;
        }
        out.push_back(static_cast<uint8_t>(v));
    };
    auto encodeAdjust = [&](uint64_t id, uint32_t cls, uint32_t slot) {
        std::vector<uint8_t> sub;
        varint(sub, (1u << 3) | 0u); varint(sub, id);
        varint(sub, (2u << 3) | 0u); varint(sub, cls);
        varint(sub, (3u << 3) | 0u); varint(sub, slot);
        return sub;
    };
    auto appendFieldBytes = [&](std::vector<uint8_t>& dst, uint32_t field, const std::vector<uint8_t>& bytes) {
        varint(dst, (static_cast<uint64_t>(field) << 3) | 2u);
        varint(dst, bytes.size());
        dst.insert(dst.end(), bytes.begin(), bytes.end());
    };

    // 1. Virtual ID stored as raw unaligned 8 bytes inside a protobuf bytes field must be detected.
    std::vector<uint8_t> rawBlob = {0xAA, 0xBB, 0xCC};
    const uint64_t vid = dsl::kVirtualItemIdTag | 4098u;
    for (int i = 0; i < 8; i++) rawBlob.push_back(static_cast<uint8_t>((vid >> (i * 8)) & 0xFFu));
    std::vector<uint8_t> wrapped;
    appendFieldBytes(wrapped, 5, rawBlob);
    EXPECT(dsl::ProtoContainsVirtualId(wrapped.data(), wrapped.size()));

    // 2. FilterEquipItemsBody keeps real entries and strips virtual entries verbatim.
    std::vector<uint8_t> mixedBody;
    appendFieldBytes(mixedBody, 1, encodeAdjust(999111222ull, 8, 2));
    appendFieldBytes(mixedBody, 1, encodeAdjust(vid, 8, 3));
    appendFieldBytes(mixedBody, 1, encodeAdjust(888777666ull, 8, 4));
    std::vector<uint8_t> filtered;
    size_t kept = 0;
    auto keepNonVirtual = +[](const dsl::EquipChange& ch, void*) -> bool {
        return !dsl::IsVirtualItemId(ch.itemId);
    };
    EXPECT(dsl::FilterEquipItemsBody(mixedBody.data(), mixedBody.size(), keepNonVirtual, nullptr, filtered, kept));
    EXPECT(kept == 2);
    EXPECT(!dsl::ProtoContainsVirtualId(filtered.data(), filtered.size()));
    std::vector<dsl::EquipChange> decoded;
    EXPECT(dsl::DecodeEquipItems(filtered.data(), filtered.size(), decoded));
    EXPECT(decoded.size() == 2 && decoded[0].itemId == 999111222ull && decoded[1].itemId == 888777666ull);
}

void TestManualResourceAndTls() {
    // Build a synthetic image with zeroed PE headers and a .rsrc tree at RVA 0x100.
    constexpr uint32_t kRsrcRva = 0x100;
    constexpr uint32_t kRsrcSize = 0x100;
    std::vector<uint8_t> img(kRsrcRva + kRsrcSize, 0);
    uint8_t* rsrc = img.data() + kRsrcRva;

    auto writeDir = [&](uint32_t off, uint32_t id, uint32_t target) {
        IMAGE_RESOURCE_DIRECTORY dir{};
        dir.NumberOfIdEntries = 1;
        memcpy(rsrc + off, &dir, sizeof(dir));
        IMAGE_RESOURCE_DIRECTORY_ENTRY ent{};
        ent.Name = id;
        ent.OffsetToData = target;
        memcpy(rsrc + off + sizeof(dir), &ent, sizeof(ent));
    };

    // Level 0 (type = RT_RCDATA = 10) -> 0x20, Level 1 (id = 101) -> 0x40, Level 2 (lang = 1033) -> data @ 0x60.
    writeDir(0x00, 10u, 0x80000000u | 0x20u);
    writeDir(0x20, 101u, 0x80000000u | 0x40u);
    writeDir(0x40, 1033u, 0x60u);

    const char payload[] = "console.log('manual-ok');";
    const uint32_t payloadLen = static_cast<uint32_t>(sizeof(payload) - 1);
    memcpy(rsrc + 0x80, payload, payloadLen);

    IMAGE_RESOURCE_DATA_ENTRY dataEnt{};
    dataEnt.OffsetToData = kRsrcRva + 0x80;
    dataEnt.Size = payloadLen;
    memcpy(rsrc + 0x60, &dataEnt, sizeof(dataEnt));

    HMODULE fakeMod = reinterpret_cast<HMODULE>(img.data());
    HMODULE prevMod = dsl::g_module;
    dsl::g_module = fakeMod;
    dsl::SetManualResourceDirectory(img.data(), kRsrcRva, kRsrcSize);

    // Valid manual resource loads cleanly even with zeroed PE headers.
    EXPECT(dsl::LoadEmbeddedResource(fakeMod, 101) == payload);
    // Missing ID returns empty without falling through to FindResourceA on zeroed headers.
    EXPECT(dsl::LoadEmbeddedResource(fakeMod, 999).empty());

    // Regression: dataRva past end of .rsrc must NOT underflow and read out of bounds.
    dataEnt.OffsetToData = kRsrcRva + kRsrcSize + 0x20;
    dataEnt.Size = 8;
    memcpy(rsrc + 0x60, &dataEnt, sizeof(dataEnt));
    EXPECT(dsl::LoadEmbeddedResource(fakeMod, 101).empty());

    // dataRva before .rsrc and size overflowing .rsrc end must also be rejected.
    dataEnt.OffsetToData = kRsrcRva - 4;
    dataEnt.Size = 4;
    memcpy(rsrc + 0x60, &dataEnt, sizeof(dataEnt));
    EXPECT(dsl::LoadEmbeddedResource(fakeMod, 101).empty());

    dataEnt.OffsetToData = kRsrcRva + kRsrcSize - 4;
    dataEnt.Size = 8;
    memcpy(rsrc + 0x60, &dataEnt, sizeof(dataEnt));
    EXPECT(dsl::LoadEmbeddedResource(fakeMod, 101).empty());

    dsl::SetManualResourceDirectory(nullptr, 0, 0);
    dsl::g_module = prevMod;

    // FLS-backed Tls() persists on the same thread and isolates across threads.
    auto& mainTls = dsl::Tls();
    mainTls.inOurScript = true;
    EXPECT(dsl::Tls().inOurScript);
    bool childSawClean = false;
    std::thread([&]() {
        childSawClean = !dsl::Tls().inOurScript;
        dsl::Tls().inOurScript = true;
    }).join();
    EXPECT(childSawClean);
    EXPECT(dsl::Tls().inOurScript);
    mainTls.inOurScript = false;
}

void TestLoginUsersParser() {
    // Modern Steam format (AutoLogin + lowercase timestamp, no MostRecent).
    const char* modern = R"(
"users"
{
    "76561198000000001"
    {
        "AccountName"   "acc_a"
        "AutoLogin"     "1"
        "timestamp"     "1700000100"
    }
    "76561198000000002"
    {
        "AccountName"   "acc_b"
        "AutoLogin"     "0"
        "timestamp"     "1700000200"
    }
}
)";
    EXPECT(dsl::ParseLoginUsersActiveAccount(modern) == 39734273u);

    // Classic Steam format (MostRecent wins over AutoLogin and higher Timestamp).
    const char* classic = "\xEF\xBB\xBF" R"(
// header comment
"users"
{
    "76561198000000001"
    {
        "MostRecent"    "0"
        "AutoLogin"     "1"
        "Timestamp"     "9999999999"
    }
    "76561198000000002"
    {
        "MostRecent"    "1"
        "Timestamp"     "100"
    }
}
)";
    EXPECT(dsl::ParseLoginUsersActiveAccount(classic) == 39734274u);

    // Neither flag set -> latest timestamp wins; nested sub-blocks do not corrupt parsing.
    const char* byTs = R"(
"users"
{
    "76561198000000001"
    {
        "Extra" { "Nested" "1" }
        "Timestamp" "200"
    }
    "76561198000000002"
    {
        "Timestamp" "300"
    }
}
)";
    EXPECT(dsl::ParseLoginUsersActiveAccount(byTs) == 39734274u);

    // Empty / malformed / out-of-range steamid64.
    EXPECT(dsl::ParseLoginUsersActiveAccount("") == 0u);
    EXPECT(dsl::ParseLoginUsersActiveAccount("\"users\" { \"123\" { \"MostRecent\" \"1\" } }") == 0u);
}

}  // namespace

int main() {
    TestVirtualItemIds();
    TestProtoFirewall();
    TestGcPacketFramingFirewall();
    TestEquipDecoders();
    TestFilterEquipAndBytesVirtualId();
    TestManualResourceAndTls();
    TestCommonHelpers();
    TestObfuscationAndProtectedResource();
    TestIpcTokenMatching();
    TestSrwLockGuards();
    TestLockedGuard();
    TestPeScanBounds();
    TestFunctionStartCrossPage();
    TestConfigVersion();
    TestLoadConfig();
    TestEconItemEquippedState();
    TestBoundedStringSet();
    TestDynamicScriptCache();
    TestSnapshotPersonaPreset();
    TestLoginUsersParser();
    if (g_failed) {
        fprintf(stderr, "%d native unit test(s) failed\n", g_failed);
        return 1;
    }
    printf("All native unit tests passed!\n");
    return 0;
}
