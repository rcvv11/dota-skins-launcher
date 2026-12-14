#include "hook.h"
#include "log_thunks.h"
#include "state.h"

#include <cassert>
#include <cmath>
#include <cstdarg>
#include <cstdio>
#include <cstring>

namespace dsl {
void Log(const char* fmt, ...) {
    (void)fmt;
}
}  // namespace dsl

// Target function with >=14 byte prologue for live InstallHook + RX page verification.
__attribute__((noinline)) static int TargetAdd(int a, int b) {
    volatile int x = a + 10;
    volatile int y = b + 20;
    return x + y;
}

using TargetAddFn = int (*)(int, int);
static TargetAddFn g_origTargetAdd = nullptr;

static int HookedTargetAdd(int a, int b) {
    return g_origTargetAdd(a, b) + 1000;
}

static int g_testIntercepted = 0;

// Real callbacks invoked by production DslHookedMsg / DslHookedLog / DslHookedLogDirect from log_thunks.cpp.
extern "C" {
bool DslTryInterceptFmt(const char* fmt, const void* arg1) {
    if (!fmt) return false;
    if (strstr(fmt, "DSL_")) {
        g_testIntercepted++;
        return true;
    }
    const char* pct = strchr(fmt, '%');
    if (pct && pct[1] == 's' && !strchr(pct + 2, '%') && arg1 &&
        strstr(static_cast<const char*>(arg1), "DSL_")) {
        g_testIntercepted++;
        return true;
    }
    return false;
}

bool DslTryInterceptDirect(const char* msg) {
    if (msg && strstr(msg, "DSL_")) {
        g_testIntercepted++;
        return true;
    }
    return false;
}
}  // extern "C"

static char g_formatted[256];
static int RealMsgLogger(const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(g_formatted, sizeof(g_formatted), fmt, ap);
    va_end(ap);
    return n;
}

static int RealChannelLogger(int channel, int severity, const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int prefix = snprintf(g_formatted, sizeof(g_formatted), "[%d:%d] ", channel, severity);
    int n = vsnprintf(g_formatted + prefix, sizeof(g_formatted) - static_cast<size_t>(prefix), fmt, ap);
    va_end(ap);
    return prefix + n;
}

static int RealDirectLogger(int channel, int severity, uint32_t color, const char* msg) {
    return snprintf(g_formatted, sizeof(g_formatted), "[%d:%d:%08X] %s", channel, severity, color, msg ? msg : "");
}

int main() {
    using namespace dsl;
    X64Insn insn{};

    // VZEROUPPER: C5 F8 77 (no ModRM)
    const uint8_t vzeroupper[] = {0xC5, 0xF8, 0x77, 0xC3};
    assert(DecodeX64Insn(vzeroupper, insn) && insn.len == 3 && !insn.hasRipRel);

    // VZEROALL: C5 FC 77 (no ModRM)
    const uint8_t vzeroall[] = {0xC5, 0xFC, 0x77, 0xC3};
    assert(DecodeX64Insn(vzeroall, insn) && insn.len == 3);

    // 3-byte VEX VZEROUPPER: C4 E1 78 77 (no ModRM)
    const uint8_t vex3_vzeroupper[] = {0xC4, 0xE1, 0x78, 0x77, 0xC3};
    assert(DecodeX64Insn(vex3_vzeroupper, insn) && insn.len == 4);

    // EMMS: 0F 77 (no ModRM)
    const uint8_t emms[] = {0x0F, 0x77, 0x90};
    assert(DecodeX64Insn(emms, insn) && insn.len == 2);

    // REX.W overrides legacy 0x66 for imm16/32 operands (must decode imm32, not imm16).
    const uint8_t addRaxRexW66[] = {0x66, 0x48, 0x05, 0x78, 0x56, 0x34, 0x12};
    assert(DecodeX64Insn(addRaxRexW66, insn) && insn.len == 7);
    const uint8_t cmpRmRexW66[] = {0x66, 0x48, 0x81, 0xF8, 0x78, 0x56, 0x34, 0x12};
    assert(DecodeX64Insn(cmpRmRexW66, insn) && insn.len == 8);
    const uint8_t movRmRexW66[] = {0x66, 0x48, 0xC7, 0xC0, 0x01, 0x00, 0x00, 0x00};
    assert(DecodeX64Insn(movRmRexW66, insn) && insn.len == 8);
    // Without REX.W, 0x66 selects imm16.
    const uint8_t addAx66[] = {0x66, 0x05, 0x34, 0x12};
    assert(DecodeX64Insn(addAx66, insn) && insn.len == 4);

    // WRMSR (0F 30), CPUID (0F A2), BSWAP RAX (48 0F C8)
    const uint8_t wrmsr[] = {0x0F, 0x30};
    assert(DecodeX64Insn(wrmsr, insn) && insn.len == 2);
    const uint8_t cpuid[] = {0x0F, 0xA2};
    assert(DecodeX64Insn(cpuid, insn) && insn.len == 2);
    const uint8_t bswap[] = {0x48, 0x0F, 0xC8};
    assert(DecodeX64Insn(bswap, insn) && insn.len == 3);

    // RIP-relative load: mov rax, [rip + 0x1234]
    const uint8_t ripMov[] = {0x48, 0x8B, 0x05, 0x34, 0x12, 0x00, 0x00};
    assert(DecodeX64Insn(ripMov, insn) && insn.len == 7 && insn.hasRipRel && insn.dispOff == 3);

    // call rel32
    const uint8_t callRel[] = {0xE8, 0x10, 0x00, 0x00, 0x00};
    assert(DecodeX64Insn(callRel, insn) && insn.len == 5 && insn.hasRel32 && insn.dispOff == 1);

    // SIB mod=0 base=5 (disp32 without RIP-rel): mov rax, [rax*4 + 0x12345678]
    const uint8_t sibDisp32[] = {0x48, 0x8B, 0x04, 0x85, 0x78, 0x56, 0x34, 0x12};
    assert(DecodeX64Insn(sibDisp32, insn) && insn.len == 8 && !insn.hasRipRel);

    // RET / INT3 terminator flags + short function rejection in InstallHook
    const uint8_t retOp[] = {0xC3};
    assert(DecodeX64Insn(retOp, insn) && insn.len == 1 && insn.isTerminator);
    const uint8_t int3Op[] = {0xCC};
    assert(DecodeX64Insn(int3Op, insn) && insn.len == 1 && insn.isTerminator);
    uint8_t shortFn[24];
    memset(shortFn, 0xCC, sizeof(shortFn));
    shortFn[0] = 0x31; shortFn[1] = 0xC0;  // xor eax, eax
    shortFn[2] = 0xC3;                      // ret
    void* dummyOrig = nullptr;
    assert(!InstallHook(shortFn, reinterpret_cast<void*>(&HookedTargetAdd), &dummyOrig));
    assert(dummyOrig == nullptr);

    // Live InstallHook + verify trampoline is RX (never RWX).
    assert(TargetAdd(2, 3) == 35);
    assert(InstallHook(reinterpret_cast<uint8_t*>(&TargetAdd),
                       reinterpret_cast<void*>(&HookedTargetAdd),
                       reinterpret_cast<void**>(&g_origTargetAdd)));
    assert(g_origTargetAdd != nullptr);
    MEMORY_BASIC_INFORMATION mbi{};
    assert(VirtualQuery(reinterpret_cast<void*>(g_origTargetAdd), &mbi, sizeof(mbi)) != 0);
    assert(mbi.Protect == PAGE_EXECUTE_READ);
    assert(TargetAdd(2, 3) == 1035);

    // Verify all 3 production thunks have valid Win64 SEH RUNTIME_FUNCTION entries.
    for (void* fn : {reinterpret_cast<void*>(&DslHookedMsg),
                     reinterpret_cast<void*>(&DslHookedLog),
                     reinterpret_cast<void*>(&DslHookedLogDirect)}) {
        DWORD64 imageBase = 0;
        PRUNTIME_FUNCTION rf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(fn), &imageBase, nullptr);
        assert(rf != nullptr);
        assert(imageBase != 0);
    }

    // Live production DslHookedMsg test: DSL_* with % intercepted, 10 mixed int + double args forwarded intact.
    g_dslOrigMsg = reinterpret_cast<void*>(&RealMsgLogger);
    using MsgFn = int (*)(const char*, ...);
    auto callMsg = reinterpret_cast<MsgFn>(&DslHookedMsg);
    callMsg("DSL_LOG 100% done");
    assert(g_testIntercepted == 1);
    callMsg("%s", "DSL_PICK 123");
    assert(g_testIntercepted == 2);
    int n = callMsg("%d %.1f %d %.2f %d %d %d %d %s", 1, 2.5, 3, 4.25, 5, 6, 7, 8, "ok");
    assert(n > 0);
    assert(strcmp(g_formatted, "1 2.5 3 4.25 5 6 7 8 ok") == 0);

    // Live production DslHookedLog test (channel, severity, fmt, ...).
    g_dslOrigLog = reinterpret_cast<void*>(&RealChannelLogger);
    using LogFn = int (*)(int, int, const char*, ...);
    auto callLog = reinterpret_cast<LogFn>(&DslHookedLog);
    callLog(7, 2, "%s\n", "DSL_TICK hud|0");
    assert(g_testIntercepted == 3);
    n = callLog(7, 2, "%.2f %d %d %s", 3.75, 42, 99, "tail");
    assert(n > 0);
    assert(strcmp(g_formatted, "[7:2] 3.75 42 99 tail") == 0);

    // Live production DslHookedLogDirect test (channel, severity, color, msg).
    g_dslOrigLogDirect = reinterpret_cast<void*>(&RealDirectLogger);
    using LogDirectFn = int (*)(int, int, uint32_t, const char*);
    auto callDirect = reinterpret_cast<LogDirectFn>(&DslHookedLogDirect);
    callDirect(1, 0, 0xFF00FF00u, "DSL_GTICK dash");
    assert(g_testIntercepted == 4);
    n = callDirect(1, 0, 0xAABBCCDDu, "normal log");
    assert(n > 0);
    assert(strcmp(g_formatted, "[1:0:AABBCCDD] normal log") == 0);

    printf("All native hook/decoder/SEH-thunk tests passed!\n");
    return 0;
}
