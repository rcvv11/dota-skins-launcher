#include "common.h"
#include "hook.h"
#include "log_thunks.h"
#include "state.h"

#include <cmath>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <string>

namespace {

int g_failed = 0;

void Expect(bool cond, const char* expr, int line) {
    if (!cond) {
        fprintf(stderr, "FAIL (line %d): %s\n", line, expr);
        g_failed++;
    }
}

#define EXPECT(cond) Expect((cond), #cond, __LINE__)

// Target function with >=14 byte prologue for live InstallHook + RX page verification.
__attribute__((noinline)) int TargetAdd(int a, int b) {
    volatile int x = a + 10;
    volatile int y = b + 20;
    return x + y;
}

using TargetAddFn = int (*)(int, int);
TargetAddFn g_origTargetAdd = nullptr;

int HookedTargetAdd(int a, int b) {
    return g_origTargetAdd(a, b) + 1000;
}

using RelocFn = int (*)();
RelocFn g_origRelocTest = nullptr;

int HookedRelocTest() {
    return g_origRelocTest() + 100;
}

int g_testIntercepted = 0;
std::string g_lastInterceptedCmd;

char g_formatted[256];
int RealMsgLogger(const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(g_formatted, sizeof(g_formatted), fmt, ap);
    va_end(ap);
    return n;
}

int RealChannelLogger(int channel, int severity, const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int prefix = snprintf(g_formatted, sizeof(g_formatted), "[%d:%d] ", channel, severity);
    int n = vsnprintf(g_formatted + prefix, sizeof(g_formatted) - static_cast<size_t>(prefix), fmt, ap);
    va_end(ap);
    return prefix + n;
}

int RealDirectLogger(int channel, int severity, const char* msg) {
    return snprintf(g_formatted, sizeof(g_formatted), "[%d:%d] %s", channel, severity, msg ? msg : "");
}

int g_directForwarded = 0;
int NoopDirectLogger(int, int, const char*) {
    g_directForwarded++;
    return 0;
}

}  // namespace

// Production IPC matching invoked by DslHookedMsg / DslHookedLog / DslHookedLogDirect from log_thunks.cpp.
extern "C" {
bool DslTryInterceptFmt(const char* fmt, const void* arg1) {
    std::string_view cmd;
    if (!dsl::MatchIpcFmt(fmt, arg1, dsl::SessionIpcPrefix(), cmd)) return false;
    g_testIntercepted++;
    g_lastInterceptedCmd.assign(cmd);
    return true;
}

bool DslTryInterceptDirect(const char* msg) {
    std::string_view cmd;
    if (!dsl::ExtractIpcCommand(msg, dsl::SessionIpcPrefix(), cmd)) return false;
    g_testIntercepted++;
    g_lastInterceptedCmd.assign(cmd);
    return true;
}
}  // extern "C"

int main() {
    using namespace dsl;
    X64Insn insn{};

    // VZEROUPPER: C5 F8 77 (no ModRM)
    const uint8_t vzeroupper[] = {0xC5, 0xF8, 0x77, 0xC3};
    EXPECT(DecodeX64Insn(vzeroupper, insn) && insn.len == 3 && !insn.hasRipRel);

    // VZEROALL: C5 FC 77 (no ModRM)
    const uint8_t vzeroall[] = {0xC5, 0xFC, 0x77, 0xC3};
    EXPECT(DecodeX64Insn(vzeroall, insn) && insn.len == 3);

    // 3-byte VEX VZEROUPPER: C4 E1 78 77 (no ModRM)
    const uint8_t vex3_vzeroupper[] = {0xC4, 0xE1, 0x78, 0x77, 0xC3};
    EXPECT(DecodeX64Insn(vex3_vzeroupper, insn) && insn.len == 4);

    // EMMS: 0F 77 (no ModRM)
    const uint8_t emms[] = {0x0F, 0x77, 0x90};
    EXPECT(DecodeX64Insn(emms, insn) && insn.len == 2);

    // REX.W overrides legacy 0x66 for imm16/32 operands (must decode imm32, not imm16).
    const uint8_t addRaxRexW66[] = {0x66, 0x48, 0x05, 0x78, 0x56, 0x34, 0x12};
    EXPECT(DecodeX64Insn(addRaxRexW66, insn) && insn.len == 7);
    const uint8_t cmpRmRexW66[] = {0x66, 0x48, 0x81, 0xF8, 0x78, 0x56, 0x34, 0x12};
    EXPECT(DecodeX64Insn(cmpRmRexW66, insn) && insn.len == 8);
    const uint8_t movRmRexW66[] = {0x66, 0x48, 0xC7, 0xC0, 0x01, 0x00, 0x00, 0x00};
    EXPECT(DecodeX64Insn(movRmRexW66, insn) && insn.len == 8);
    // Without REX.W, 0x66 selects imm16.
    const uint8_t addAx66[] = {0x66, 0x05, 0x34, 0x12};
    EXPECT(DecodeX64Insn(addAx66, insn) && insn.len == 4);

    // WRMSR (0F 30), CPUID (0F A2), BSWAP RAX (48 0F C8)
    const uint8_t wrmsr[] = {0x0F, 0x30};
    EXPECT(DecodeX64Insn(wrmsr, insn) && insn.len == 2);
    const uint8_t cpuid[] = {0x0F, 0xA2};
    EXPECT(DecodeX64Insn(cpuid, insn) && insn.len == 2);
    const uint8_t bswap[] = {0x48, 0x0F, 0xC8};
    EXPECT(DecodeX64Insn(bswap, insn) && insn.len == 3);

    // RIP-relative load: mov rax, [rip + 0x1234]
    const uint8_t ripMov[] = {0x48, 0x8B, 0x05, 0x34, 0x12, 0x00, 0x00};
    EXPECT(DecodeX64Insn(ripMov, insn) && insn.len == 7 && insn.hasRipRel && insn.dispOff == 3);

    // call rel32 (not a terminator)
    const uint8_t callRel[] = {0xE8, 0x10, 0x00, 0x00, 0x00};
    EXPECT(DecodeX64Insn(callRel, insn) && insn.len == 5 && insn.hasRel32 && !insn.isTerminator && insn.dispOff == 1);

    // E9 jmp rel32 and FF /4 jmp r/m64 MUST be marked as terminators.
    const uint8_t jmpRel[] = {0xE9, 0x40, 0x00, 0x00, 0x00};
    EXPECT(DecodeX64Insn(jmpRel, insn) && insn.len == 5 && insn.hasRel32 && insn.isTerminator && insn.dispOff == 1);
    const uint8_t jmpRipMem[] = {0xFF, 0x25, 0x10, 0x00, 0x00, 0x00};
    EXPECT(DecodeX64Insn(jmpRipMem, insn) && insn.len == 6 && insn.hasRipRel && insn.isTerminator && insn.dispOff == 2);
    const uint8_t jmpRax[] = {0xFF, 0xE0};
    EXPECT(DecodeX64Insn(jmpRax, insn) && insn.len == 2 && insn.isTerminator);
    // FF /2 (call r/m64) is NOT a terminator.
    const uint8_t callRax[] = {0xFF, 0xD0};
    EXPECT(DecodeX64Insn(callRax, insn) && insn.len == 2 && !insn.isTerminator);

    // SIB mod=0 base=5 (disp32 without RIP-rel): mov rax, [rax*4 + 0x12345678]
    const uint8_t sibDisp32[] = {0x48, 0x8B, 0x04, 0x85, 0x78, 0x56, 0x34, 0x12};
    EXPECT(DecodeX64Insn(sibDisp32, insn) && insn.len == 8 && !insn.hasRipRel);

    // RET / INT3 / E9 / FF /4 short function rejection in InstallHook
    const uint8_t retOp[] = {0xC3};
    EXPECT(DecodeX64Insn(retOp, insn) && insn.len == 1 && insn.isTerminator);
    const uint8_t int3Op[] = {0xCC};
    EXPECT(DecodeX64Insn(int3Op, insn) && insn.len == 1 && insn.isTerminator);

    uint8_t shortFn[24];
    memset(shortFn, 0x90, sizeof(shortFn));
    shortFn[0] = 0x31; shortFn[1] = 0xC0;  // xor eax, eax
    shortFn[2] = 0xC3;                      // ret
    void* dummyOrig = nullptr;
    EXPECT(!InstallHook(shortFn, reinterpret_cast<void*>(&HookedTargetAdd), &dummyOrig));
    EXPECT(dummyOrig == nullptr);

    // 5-byte E9 thunk followed by unrelated code MUST be rejected.
    uint8_t e9Thunk[24];
    memset(e9Thunk, 0x90, sizeof(e9Thunk));
    e9Thunk[0] = 0xE9; e9Thunk[1] = 0x40; e9Thunk[2] = 0; e9Thunk[3] = 0; e9Thunk[4] = 0;
    EXPECT(!InstallHook(e9Thunk, reinterpret_cast<void*>(&HookedTargetAdd), &dummyOrig));
    EXPECT(dummyOrig == nullptr);

    // 6-byte FF 25 IAT thunk followed by unrelated code MUST be rejected.
    uint8_t iatThunk[24];
    memset(iatThunk, 0x90, sizeof(iatThunk));
    iatThunk[0] = 0xFF; iatThunk[1] = 0x25; iatThunk[2] = 0x40; iatThunk[3] = 0; iatThunk[4] = 0; iatThunk[5] = 0;
    EXPECT(!InstallHook(iatThunk, reinterpret_cast<void*>(&HookedTargetAdd), &dummyOrig));
    EXPECT(dummyOrig == nullptr);

    // rel32 branch targeting inside the overwritten prologue [0, stolen) MUST be rejected.
    uint8_t innerRel32[24];
    memset(innerRel32, 0x90, sizeof(innerRel32));
    // 0F 84 +4 -> next=6, target=10 (< 14)
    innerRel32[0] = 0x0F; innerRel32[1] = 0x84;
    innerRel32[2] = 0x04; innerRel32[3] = 0; innerRel32[4] = 0; innerRel32[5] = 0;
    EXPECT(!InstallHook(innerRel32, reinterpret_cast<void*>(&HookedTargetAdd), &dummyOrig));
    EXPECT(dummyOrig == nullptr);

    // Live InstallHook + verify trampoline is RX (never RWX).
    EXPECT(TargetAdd(2, 3) == 35);
    EXPECT(InstallHook(reinterpret_cast<uint8_t*>(&TargetAdd),
                       reinterpret_cast<void*>(&HookedTargetAdd),
                       reinterpret_cast<void**>(&g_origTargetAdd)));
    EXPECT(g_origTargetAdd != nullptr);
    // TargetAdd and HookedTargetAdd live in the same module (< 2 GB apart), so
    // the prologue must be patched with a 5-byte E9 rel32 jump.
    EXPECT(reinterpret_cast<const uint8_t*>(&TargetAdd)[0] == 0xE9);
    MEMORY_BASIC_INFORMATION mbi{};
    EXPECT(VirtualQuery(reinterpret_cast<void*>(g_origTargetAdd), &mbi, sizeof(mbi)) != 0);
    EXPECT(mbi.Protect == PAGE_EXECUTE_READ);
    EXPECT(TargetAdd(2, 3) == 1035);

    // Live InstallHook RIP-relative load + E8 rel32 call relocation test.
    auto* codePage = static_cast<uint8_t*>(VirtualAlloc(nullptr, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE));
    EXPECT(codePage != nullptr);
    if (codePage) {
        memset(codePage, 0x90, 256);
        // Helper at +0x80: lea eax, [rcx + 5]; ret
        codePage[0x80] = 0x8D; codePage[0x81] = 0x41; codePage[0x82] = 0x05; codePage[0x83] = 0xC3;
        // Data at +0x90: int32_t = 37
        int32_t val = 37;
        memcpy(codePage + 0x90, &val, sizeof(val));

        // Entry at +0x00 (17-byte prologue containing RIP-rel load + E8 rel32 call):
        //   0x00: 8B 05 <disp32 to +0x90>   mov eax, dword ptr [rip + 0x8A]
        //   0x06: 89 C1                     mov ecx, eax
        //   0x08: 48 83 EC 28               sub rsp, 0x28
        //   0x0C: E8 <rel32 to +0x80>       call +0x80
        //   0x11: 48 83 C4 28               add rsp, 0x28
        //   0x15: C3                        ret
        codePage[0x00] = 0x8B; codePage[0x01] = 0x05;
        int32_t ripDisp = 0x90 - 0x06;
        memcpy(codePage + 0x02, &ripDisp, sizeof(ripDisp));
        codePage[0x06] = 0x89; codePage[0x07] = 0xC1;
        codePage[0x08] = 0x48; codePage[0x09] = 0x83; codePage[0x0A] = 0xEC; codePage[0x0B] = 0x28;
        codePage[0x0C] = 0xE8;
        int32_t callDisp = 0x80 - 0x11;
        memcpy(codePage + 0x0D, &callDisp, sizeof(callDisp));
        codePage[0x11] = 0x48; codePage[0x12] = 0x83; codePage[0x13] = 0xC4; codePage[0x14] = 0x28;
        codePage[0x15] = 0xC3;

        DWORD oldP = 0;
        EXPECT(VirtualProtect(codePage, 4096, PAGE_EXECUTE_READ, &oldP) != 0);
        auto relocFn = reinterpret_cast<RelocFn>(codePage);
        EXPECT(relocFn() == 42);
        // Force at least 14 stolen bytes so the E8 at +0x0C is inside the patch
        // even when codePage happens to sit within +-2 GB of the callback.
        EXPECT(InstallHook(codePage, 14, reinterpret_cast<void*>(&HookedRelocTest),
                           reinterpret_cast<void**>(&g_origRelocTest)));
        EXPECT(g_origRelocTest != nullptr);
        EXPECT(relocFn() == 142);
        VirtualFree(codePage, 0, MEM_RELEASE);
    }

    // Verify all 3 production thunks have valid Win64 SEH RUNTIME_FUNCTION entries.
    for (void* fn : {reinterpret_cast<void*>(&DslHookedMsg),
                     reinterpret_cast<void*>(&DslHookedLog),
                     reinterpret_cast<void*>(&DslHookedLogDirect)}) {
        DWORD64 imageBase = 0;
        PRUNTIME_FUNCTION rf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(fn), &imageBase, nullptr);
        EXPECT(rf != nullptr);
        EXPECT(imageBase != 0);
    }

    const std::string& tok = SessionIpcPrefix();

    // Live production DslHookedMsg test: tokenized IPC intercepted, spoofed/normal forwarded intact.
    g_dslOrigMsg = reinterpret_cast<void*>(&RealMsgLogger);
    using MsgFn = int (*)(const char*, ...);
    auto callMsg = reinterpret_cast<MsgFn>(&DslHookedMsg);
    const std::string msgPct = tok + "LOG 100% done";
    callMsg(msgPct.c_str());
    EXPECT(g_testIntercepted == 1 && g_lastInterceptedCmd == "LOG 100% done");
    const std::string msgPick = tok + "PICK 123";
    callMsg("%s", msgPick.c_str());
    EXPECT(g_testIntercepted == 2 && g_lastInterceptedCmd == "PICK 123");
    // Unauthenticated DSL_ and mid-string spoof MUST fall through to RealMsgLogger.
    callMsg("%s", "DSL_MENU 1");
    EXPECT(g_testIntercepted == 2 && strcmp(g_formatted, "DSL_MENU 1") == 0);
    const std::string spoofMsg = "Player: " + tok + "MENU 1";
    callMsg("%s", spoofMsg.c_str());
    EXPECT(g_testIntercepted == 2 && strcmp(g_formatted, spoofMsg.c_str()) == 0);
    int n = callMsg("%d %.1f %d %.2f %d %d %d %d %s", 1, 2.5, 3, 4.25, 5, 6, 7, 8, "ok");
    EXPECT(n > 0);
    EXPECT(strcmp(g_formatted, "1 2.5 3 4.25 5 6 7 8 ok") == 0);

    // Live production DslHookedLog test (channel, severity, fmt, ...).
    g_dslOrigLog = reinterpret_cast<void*>(&RealChannelLogger);
    using LogFn = int (*)(int, int, const char*, ...);
    auto callLog = reinterpret_cast<LogFn>(&DslHookedLog);
    const std::string logTick = tok + "TICK hud|0";
    callLog(7, 2, "%s\n", logTick.c_str());
    EXPECT(g_testIntercepted == 3 && g_lastInterceptedCmd == "TICK hud|0");
    n = callLog(7, 2, "%.2f %d %d %s", 3.75, 42, 99, "tail");
    EXPECT(n > 0);
    EXPECT(strcmp(g_formatted, "[7:2] 3.75 42 99 tail") == 0);

    // Live production DslHookedLogDirect test (channel, severity, msg) matching tier0 ABI.
    g_dslOrigLogDirect = reinterpret_cast<void*>(&RealDirectLogger);
    using LogDirectFn = int (*)(int, int, const char*);
    auto callDirect = reinterpret_cast<LogDirectFn>(&DslHookedLogDirect);
    const std::string directGtick = tok + "GTICK dash";
    callDirect(1, 0, directGtick.c_str());
    EXPECT(g_testIntercepted == 4 && g_lastInterceptedCmd == "GTICK dash");
    n = callDirect(1, 0, "normal log");
    EXPECT(n > 0);
    EXPECT(strcmp(g_formatted, "[1:0] normal log") == 0);

    // Bogus/Color-like pointer in the direct slot must be rejected without a fault.
    static_assert(sizeof(void*) == 8, "x64 test");
    EXPECT(!DslTryInterceptDirect(reinterpret_cast<const char*>(static_cast<uintptr_t>(0xFFFFFFFFu))));
    EXPECT(g_testIntercepted == 4);
    // Even a 4-arg caller (Color in R8, string in R9) must forward untouched.
    g_dslOrigLogDirect = reinterpret_cast<void*>(&NoopDirectLogger);
    using LogDirectColorFn = int (*)(int, int, uint32_t, const char*);
    auto callDirectColor = reinterpret_cast<LogDirectColorFn>(&DslHookedLogDirect);
    callDirectColor(1, 0, 0xFFFFFFFFu, "normal color log");
    EXPECT(g_directForwarded == 1);
    EXPECT(g_testIntercepted == 4);

    if (g_failed) {
        fprintf(stderr, "%d native hook/decoder/SEH-thunk test(s) failed\n", g_failed);
        return 1;
    }
    printf("All native hook/decoder/SEH-thunk tests passed!\n");
    return 0;
}
