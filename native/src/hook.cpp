#include "hook.h"
#include "common.h"

#include <psapi.h>
#include <tlhelp32.h>
#include <algorithm>
#include <cstring>
#include <vector>

namespace dsl {

namespace {

constexpr size_t kAbsJmpLen = 14;  // FF 25 00 00 00 00 <8-byte addr>

void WriteAbsJmp(uint8_t* at, void* dest) {
    at[0] = 0xFF;
    at[1] = 0x25;
    uint32_t zero = 0;
    memcpy(at + 2, &zero, sizeof(zero));
    memcpy(at + 6, &dest, sizeof(dest));
}

// ModRM + optional SIB + displacement decoder.
bool ParseModRM(const uint8_t* code, size_t& pos, size_t maxLen, X64Insn& out) {
    if (pos >= maxLen) return false;
    uint8_t modrm = code[pos++];
    uint8_t mod = (modrm >> 6) & 3;
    uint8_t rm = modrm & 7;

    if (mod == 3) return true;

    if (rm == 4) {
        if (pos >= maxLen) return false;
        uint8_t sib = code[pos++];
        uint8_t base = sib & 7;
        if (mod == 0 && base == 5) {
            if (pos + 4 > maxLen) return false;
            pos += 4;
            return true;
        }
    }

    if (mod == 0 && rm == 5) {
        if (pos + 4 > maxLen) return false;
        out.hasRipRel = true;
        out.dispOff = static_cast<uint8_t>(pos);
        pos += 4;
    } else if (mod == 1) {
        if (pos + 1 > maxLen) return false;
        pos += 1;
    } else if (mod == 2) {
        if (pos + 4 > maxLen) return false;
        pos += 4;
    }
    return true;
}

constexpr size_t kPageSize = 4096;
constexpr size_t kSlabReserve = 65536;
constexpr size_t kMaxFreezeThreads = 1024;

struct TrampSlab {
    uint8_t* base = nullptr;
    size_t used = 0;
    size_t cap = 0;
};

SRWLOCK g_hookLock = SRWLOCK_INIT;
std::vector<TrampSlab> g_slabs;

// Allocates a fresh RW 4 KB page within +-1.8 GB of `target` (never permanently RWX).
// Caller writes the trampoline and transitions the page to PAGE_EXECUTE_READ.
uint8_t* AllocTrampolinePage(uint8_t* target, bool needNear) {
    const uintptr_t taddr = reinterpret_cast<uintptr_t>(target);
    constexpr uintptr_t kMaxDist = 0x60000000ULL;

    for (auto& slab : g_slabs) {
        if (slab.used + kPageSize > slab.cap) continue;
        uintptr_t p = reinterpret_cast<uintptr_t>(slab.base + slab.used);
        uintptr_t dist = p > taddr ? p - taddr : taddr - p;
        if (!needNear || dist < kMaxDist) {
            auto* page = static_cast<uint8_t*>(
                VirtualAlloc(slab.base + slab.used, kPageSize, MEM_COMMIT, PAGE_READWRITE));
            if (page) {
                slab.used += kPageSize;
                return page;
            }
        }
    }

    SYSTEM_INFO si{};
    GetSystemInfo(&si);
    const uintptr_t gran = si.dwAllocationGranularity ? si.dwAllocationGranularity : kSlabReserve;
    const size_t reserveSize = std::max<size_t>(gran, kSlabReserve);
    const uintptr_t minAddr = reinterpret_cast<uintptr_t>(si.lpMinimumApplicationAddress);
    const uintptr_t maxAddr = reinterpret_cast<uintptr_t>(si.lpMaximumApplicationAddress);

    uint8_t* region = nullptr;
    if (needNear) {
        const uintptr_t lo = taddr > kMaxDist ? std::max(minAddr, taddr - kMaxDist) : minAddr;
        const uintptr_t hi = (maxAddr - taddr > kMaxDist) ? taddr + kMaxDist : maxAddr;

        for (int dir = 0; dir < 2 && !region; dir++) {
            uintptr_t cur = dir == 0 ? ((taddr + gran - 1) & ~(gran - 1)) : (taddr & ~(gran - 1));
            for (int probes = 0; probes < 4096 && cur >= lo && cur < hi; probes++) {
                MEMORY_BASIC_INFORMATION mbi{};
                if (!VirtualQuery(reinterpret_cast<void*>(cur), &mbi, sizeof(mbi))) break;
                if (mbi.State == MEM_FREE && mbi.RegionSize >= reserveSize) {
                    uintptr_t cand = dir == 0
                        ? ((reinterpret_cast<uintptr_t>(mbi.BaseAddress) + gran - 1) & ~(gran - 1))
                        : ((reinterpret_cast<uintptr_t>(mbi.BaseAddress) + mbi.RegionSize - reserveSize) & ~(gran - 1));
                    if (cand >= lo && cand < hi) {
                        region = static_cast<uint8_t*>(
                            VirtualAlloc(reinterpret_cast<void*>(cand), reserveSize, MEM_RESERVE, PAGE_NOACCESS));
                        if (region) break;
                    }
                }
                if (dir == 0) {
                    uintptr_t next = reinterpret_cast<uintptr_t>(mbi.BaseAddress) + mbi.RegionSize;
                    if (next <= cur) break;
                    cur = next;
                } else {
                    uintptr_t base = reinterpret_cast<uintptr_t>(mbi.BaseAddress);
                    if (base <= lo || base < gran) break;
                    cur = base - gran;
                }
            }
        }
    }

    if (!region) {
        region = static_cast<uint8_t*>(VirtualAlloc(nullptr, reserveSize, MEM_RESERVE, PAGE_NOACCESS));
    }
    if (!region) return nullptr;

    auto* page = static_cast<uint8_t*>(VirtualAlloc(region, kPageSize, MEM_COMMIT, PAGE_READWRITE));
    if (!page) {
        VirtualFree(region, 0, MEM_RELEASE);
        return nullptr;
    }

    g_slabs.push_back({region, kPageSize, reserveSize});
    return page;
}

void FreeTrampolinePage(uint8_t* page) {
    if (!page) return;
    VirtualFree(page, kPageSize, MEM_DECOMMIT);
    for (auto& slab : g_slabs) {
        if (slab.used >= kPageSize && slab.base + slab.used - kPageSize == page) {
            slab.used -= kPageSize;
            break;
        }
    }
}

// Suspends all other threads in the current process while patching code and fixes up
// any thread whose RIP sits inside the overwritten prologue. Zero heap allocations occur
// while any thread is suspended to avoid Windows heap-lock deadlocks.
class ThreadFreezeGuard {
public:
    ThreadFreezeGuard(uint8_t* target, size_t stolen, uint8_t* tramp) {
        const DWORD pid = GetCurrentProcessId();
        const DWORD self = GetCurrentThreadId();
        snap_ = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if (snap_ == INVALID_HANDLE_VALUE) return;

        THREADENTRY32 te{};
        te.dwSize = sizeof(te);
        if (Thread32First(snap_, &te)) {
            do {
                if (te.th32OwnerProcessID != pid || te.th32ThreadID == self) continue;
                if (count_ >= kMaxFreezeThreads) break;
                HANDLE th = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_SET_CONTEXT, FALSE, te.th32ThreadID);
                if (!th) continue;
                if (SuspendThread(th) != static_cast<DWORD>(-1)) {
                    threads_[count_++] = th;
                    CONTEXT ctx{};
                    ctx.ContextFlags = CONTEXT_CONTROL;
                    if (GetThreadContext(th, &ctx)) {
                        const uintptr_t rip = ctx.Rip;
                        const uintptr_t start = reinterpret_cast<uintptr_t>(target);
                        if (rip >= start && rip < start + stolen) {
                            ctx.Rip = reinterpret_cast<uintptr_t>(tramp) + (rip - start);
                            SetThreadContext(th, &ctx);
                        }
                    }
                } else {
                    CloseHandle(th);
                }
            } while (Thread32Next(snap_, &te));
        }
    }

    ~ThreadFreezeGuard() {
        for (size_t i = 0; i < count_; i++) {
            ResumeThread(threads_[i]);
            CloseHandle(threads_[i]);
        }
        if (snap_ != INVALID_HANDLE_VALUE) {
            CloseHandle(snap_);
        }
    }

    bool ok() const { return snap_ != INVALID_HANDLE_VALUE; }

    ThreadFreezeGuard(const ThreadFreezeGuard&) = delete;
    ThreadFreezeGuard& operator=(const ThreadFreezeGuard&) = delete;

private:
    HANDLE snap_ = INVALID_HANDLE_VALUE;
    HANDLE threads_[kMaxFreezeThreads]{};
    size_t count_ = 0;
};

}  // namespace

bool DecodeX64Insn(const uint8_t* code, X64Insn& out) {
    out = {};
    constexpr size_t kMaxInsn = 15;
    size_t pos = 0;

    bool op66 = false;
    bool rexW = false;

    // Legacy prefixes
    while (pos < kMaxInsn) {
        uint8_t b = code[pos];
        if (b == 0x66) { op66 = true; pos++; }
        else if (b == 0x67 || b == 0xF0 || b == 0xF2 || b == 0xF3 ||
                 b == 0x2E || b == 0x36 || b == 0x3E || b == 0x26 || b == 0x64 || b == 0x65) {
            pos++;
        } else {
            break;
        }
    }
    if (pos >= kMaxInsn) return false;

    // VEX prefixes (AVX/FMA instructions in modern MSVC builds)
    if (code[pos] == 0xC5 || code[pos] == 0xC4) {
        uint8_t map = 1;
        if (code[pos] == 0xC5) {
            if (pos + 3 > kMaxInsn) return false;
            pos += 2;
        } else {
            if (pos + 4 > kMaxInsn) return false;
            map = code[pos + 1] & 0x1F;
            pos += 3;
        }
        uint8_t op = code[pos++];
        // VZEROUPPER / VZEROALL (VEX.0F 77) take no ModRM byte.
        if (map == 1 && op == 0x77) {
            out.len = static_cast<uint8_t>(pos);
            return pos <= kMaxInsn;
        }
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        if (map == 3 || (map == 1 && (op == 0x70 || op == 0x71 || op == 0x72 || op == 0x73 || op == 0xC2 || op == 0xC4 || op == 0xC5 || op == 0xC6))) {
            if (pos + 1 > kMaxInsn) return false;
            pos += 1;
        }
        out.len = static_cast<uint8_t>(pos);
        return pos <= kMaxInsn;
    }

    // REX prefix
    if ((code[pos] & 0xF0) == 0x40) {
        rexW = (code[pos] & 0x08) != 0;
        pos++;
        if (pos >= kMaxInsn) return false;
    }

    uint8_t op = code[pos++];

    // Two-byte / three-byte opcodes (0x0F ...)
    if (op == 0x0F) {
        if (pos >= kMaxInsn) return false;
        uint8_t op2 = code[pos++];

        // 3-byte opcode maps: 0F 38 xx (no imm), 0F 3A xx (imm8)
        if (op2 == 0x38 || op2 == 0x3A) {
            if (pos >= kMaxInsn) return false;
            pos++;  // op3
            if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
            if (op2 == 0x3A) pos += 1;
            if (pos > kMaxInsn) return false;
            out.len = static_cast<uint8_t>(pos);
            return true;
        }

        // Jcc rel32 (0F 80..8F)
        if ((op2 & 0xF0) == 0x80) {
            if (pos + 4 > kMaxInsn) return false;
            out.hasRel32 = true;
            out.dispOff = static_cast<uint8_t>(pos);
            pos += 4;
            out.len = static_cast<uint8_t>(pos);
            return true;
        }

        // No-ModRM 2-byte opcodes (SYSCALL, CLTS, SYSRET, INVD, WBINVD, UD2, WRMSR, RDTSC,
        // RDMSR, RDPMC, SYSENTER, SYSEXIT, GETSEC, EMMS, PUSH/POP FS/GS, CPUID, RSM, BSWAP).
        if (op2 == 0x05 || op2 == 0x06 || op2 == 0x07 || op2 == 0x08 || op2 == 0x09 || op2 == 0x0B ||
            op2 == 0x30 || op2 == 0x31 || op2 == 0x32 || op2 == 0x33 || op2 == 0x34 || op2 == 0x35 ||
            op2 == 0x37 || op2 == 0x77 || op2 == 0xA0 || op2 == 0xA1 || op2 == 0xA2 || op2 == 0xA8 ||
            op2 == 0xA9 || op2 == 0xAA || (op2 >= 0xC8 && op2 <= 0xCF)) {
            out.len = static_cast<uint8_t>(pos);
            return true;
        }

        // Most remaining 0F xx opcodes take ModRM
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;

        // Imm8 after ModRM (PSHUF*, CMP**, SHLD/SHRD imm8, BTx imm8, etc.)
        if (op2 == 0x70 || op2 == 0x71 || op2 == 0x72 || op2 == 0x73 ||
            op2 == 0xA4 || op2 == 0xAC || op2 == 0xBA || op2 == 0xC2 ||
            op2 == 0xC4 || op2 == 0xC5 || op2 == 0xC6) {
            pos += 1;
        }
        if (pos > kMaxInsn) return false;
        out.len = static_cast<uint8_t>(pos);
        return true;
    }

    // One-byte opcode decode (REX.W overrides legacy 0x66 for imm16/32 operands).
    const size_t immSize = (!rexW && op66) ? 2 : 4;
    // 00..3F: ALU r/m, r / r, r/m / AL,imm8 / rAX,imm32
    if (op < 0x40) {
        uint8_t low = op & 7;
        if (low < 4) {
            if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        } else if (low == 4) {
            pos += 1;
        } else if (low == 5) {
            pos += immSize;
        } else {
            return false;
        }
    } else if (op >= 0x50 && op <= 0x5F) {
        // PUSH / POP r64
    } else if (op == 0x63) {
        // MOVSXD
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
    } else if (op == 0x68) {
        pos += immSize;
    } else if (op == 0x69) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        pos += immSize;
    } else if (op == 0x6A) {
        pos += 1;
    } else if (op == 0x6B) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        pos += 1;
    } else if ((op >= 0x70 && op <= 0x7F) || op == 0xEB || (op >= 0xE0 && op <= 0xE3)) {
        out.hasShortBranch = true;
        pos += 1;
    } else if (op == 0x80 || op == 0x82 || op == 0x83) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        pos += 1;
    } else if (op == 0x81) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        pos += immSize;
    } else if ((op >= 0x84 && op <= 0x8E) || op == 0x8F) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
    } else if (op >= 0x90 && op <= 0x9F) {
        // NOP / XCHG / CBW / CDQ / PUSHF / POPF
    } else if (op == 0xA8) {
        pos += 1;
    } else if (op == 0xA9) {
        pos += immSize;
    } else if (op >= 0xA4 && op <= 0xAF) {
        // String ops (MOVS/STOS/LODS/SCAS/CMPS)
    } else if (op >= 0xB0 && op <= 0xB7) {
        pos += 1;
    } else if (op >= 0xB8 && op <= 0xBF) {
        pos += rexW ? 8 : (op66 ? 2 : 4);
    } else if (op == 0xC0 || op == 0xC1 || op == 0xC6) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        pos += 1;
    } else if (op == 0xC2 || op == 0xCA) {
        out.isTerminator = true;
        pos += 2;
    } else if (op == 0xC3 || op == 0xCB || op == 0xCC || op == 0xCF) {
        // RET / INT3 / IRET
        out.isTerminator = true;
    } else if (op == 0xC9) {
        // LEAVE
    } else if (op == 0xC7) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        pos += immSize;
    } else if (op == 0xC8) {
        pos += 3;
    } else if (op == 0xCD) {
        pos += 1;
    } else if (op >= 0xD0 && op <= 0xD3) {
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
    } else if (op == 0xE8 || op == 0xE9) {
        if (pos + 4 > kMaxInsn) return false;
        out.hasRel32 = true;
        out.dispOff = static_cast<uint8_t>(pos);
        if (op == 0xE9) out.isTerminator = true;
        pos += 4;
    } else if (op == 0xF6 || op == 0xF7) {
        if (pos >= kMaxInsn) return false;
        uint8_t reg = (code[pos] >> 3) & 7;
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        if (reg == 0 || reg == 1) {
            pos += (op == 0xF6) ? 1 : immSize;
        }
    } else if (op == 0xFE || op == 0xFF) {
        if (pos >= kMaxInsn) return false;
        uint8_t reg = (code[pos] >> 3) & 7;
        if (!ParseModRM(code, pos, kMaxInsn, out)) return false;
        if (op == 0xFF && (reg == 4 || reg == 5)) {
            out.isTerminator = true;
        }
    } else if (op == 0xF5 || op == 0xF8 || op == 0xF9 || op == 0xFA || op == 0xFB || op == 0xFC || op == 0xFD) {
        // Flag ops
    } else {
        return false;
    }

    if (pos > kMaxInsn) return false;
    out.len = static_cast<uint8_t>(pos);
    return true;
}

uint8_t* FindPattern(HMODULE mod, const uint8_t* sig, size_t sigLen) {
    MODULEINFO mi{};
    if (!mod || !sig || sigLen == 0 || !GetModuleInformation(GetCurrentProcess(), mod, &mi, sizeof(mi))) {
        return nullptr;
    }
    auto* base = static_cast<uint8_t*>(mi.lpBaseOfDll);
    if (mi.SizeOfImage < sizeof(IMAGE_DOS_HEADER)) return nullptr;
    auto* dos = reinterpret_cast<IMAGE_DOS_HEADER*>(base);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew <= 0 ||
        static_cast<size_t>(dos->e_lfanew) + sizeof(IMAGE_NT_HEADERS64) > mi.SizeOfImage) {
        return nullptr;
    }
    auto* nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return nullptr;
    auto* sec = IMAGE_FIRST_SECTION(nt);
    const size_t secCount = nt->FileHeader.NumberOfSections;
    if (reinterpret_cast<uint8_t*>(sec + secCount) > base + mi.SizeOfImage) return nullptr;

    uint8_t* found = nullptr;
    for (size_t s = 0; s < secCount; s++, sec++) {
        if ((sec->Characteristics & IMAGE_SCN_MEM_EXECUTE) == 0) continue;
        const size_t va = sec->VirtualAddress;
        const size_t len = sec->Misc.VirtualSize ? sec->Misc.VirtualSize : sec->SizeOfRawData;
        if (va >= mi.SizeOfImage) continue;
        const size_t safeLen = std::min(len, mi.SizeOfImage - va);
        uint8_t* start = base + va;
        for (size_t i = 0; i + sigLen <= safeLen; i++) {
            if (memcmp(start + i, sig, sigLen) == 0) {
                if (found) return nullptr;  // ambiguous pattern
                found = start + i;
            }
        }
    }
    return found;
}

bool InstallHook(uint8_t* target, size_t minStolen, void* hook, void** original) {
    if (!target || !hook || !original) return false;
    UniqueLock lock(g_hookLock);

    const size_t wanted = std::max(minStolen, kAbsJmpLen);
    std::vector<X64Insn> insns;
    size_t stolen = 0;
    bool needNear = false;

    while (stolen < wanted) {
        X64Insn insn{};
        if (!DecodeX64Insn(target + stolen, insn) || insn.len == 0) {
            Log("[-] InstallHook: failed to decode instruction at %p+%zu (byte 0x%02X)",
                target, stolen, target[stolen]);
            return false;
        }
        if (target[stolen] == 0xCC || (insn.isTerminator && stolen + insn.len < wanted)) {
            Log("[-] InstallHook: hit function terminator/padding (0x%02X) at %p+%zu before %zu bytes",
                target[stolen], target, stolen, wanted);
            return false;
        }
        if (insn.hasRipRel || insn.hasRel32) needNear = true;
        insns.push_back(insn);
        stolen += insn.len;
        if (stolen > 32) {
            Log("[-] InstallHook: prologue too large (%zu bytes) at %p", stolen, target);
            return false;
        }
    }

    // Validate short branches and RIP/rel32 targets against the final stolen range [0, stolen).
    {
        size_t checkOff = 0;
        const uintptr_t targetAddr = reinterpret_cast<uintptr_t>(target);
        for (const auto& insn : insns) {
            if (insn.hasShortBranch) {
                int8_t rel = static_cast<int8_t>(target[checkOff + insn.len - 1]);
                intptr_t destOff = static_cast<intptr_t>(checkOff + insn.len) + rel;
                if (destOff < 0 || static_cast<size_t>(destOff) > stolen) {
                    Log("[-] InstallHook: short branch leaves prologue at %p+%zu", target, checkOff);
                    return false;
                }
            }
            if (insn.hasRel32 || insn.hasRipRel) {
                int32_t disp = 0;
                memcpy(&disp, target + checkOff + insn.dispOff, sizeof(disp));
                const uintptr_t absDest = static_cast<uintptr_t>(
                    reinterpret_cast<intptr_t>(target + checkOff + insn.len) + disp);
                if (absDest >= targetAddr && absDest < targetAddr + stolen) {
                    Log("[-] InstallHook: rel32/RIP target falls inside overwritten prologue at %p+%zu",
                        target, checkOff);
                    return false;
                }
            }
            checkOff += insn.len;
        }
    }

    uint8_t* tramp = AllocTrampolinePage(target, needNear);
    if (!tramp) return false;

    memcpy(tramp, target, stolen);

    // Relocate RIP-relative ModRM and rel32 branches inside the trampoline.
    size_t off = 0;
    for (const auto& insn : insns) {
        if (insn.hasRipRel || insn.hasRel32) {
            int32_t oldDisp = 0;
            memcpy(&oldDisp, target + off + insn.dispOff, sizeof(oldDisp));
            const intptr_t origNext = reinterpret_cast<intptr_t>(target + off + insn.len);
            const intptr_t absDest = origNext + oldDisp;
            const intptr_t trampNext = reinterpret_cast<intptr_t>(tramp + off + insn.len);
            const intptr_t newDisp = absDest - trampNext;
            if (newDisp < INT32_MIN || newDisp > INT32_MAX) {
                Log("[-] InstallHook: RIP relocation out of range at %p+%zu", target, off);
                FreeTrampolinePage(tramp);
                return false;
            }
            int32_t disp32 = static_cast<int32_t>(newDisp);
            memcpy(tramp + off + insn.dispOff, &disp32, sizeof(disp32));
        }
        off += insn.len;
    }
    WriteAbsJmp(tramp + stolen, target + stolen);

    // Lock the trampoline page as RX (never RWX) before activating the hook.
    DWORD trampProt = 0;
    if (!VirtualProtect(tramp, kPageSize, PAGE_EXECUTE_READ, &trampProt)) {
        FreeTrampolinePage(tramp);
        return false;
    }
    FlushInstructionCache(GetCurrentProcess(), tramp, stolen + kAbsJmpLen);

    DWORD oldProt = 0;
    if (!VirtualProtect(target, stolen, PAGE_EXECUTE_READWRITE, &oldProt)) {
        FreeTrampolinePage(tramp);
        return false;
    }

    uint8_t patch[32];
    memset(patch, 0x90, sizeof(patch));
    WriteAbsJmp(patch, hook);

    bool patched = false;
    {
        ThreadFreezeGuard freeze(target, stolen, tramp);
        if (freeze.ok()) {
            *original = tramp;
            memcpy(target, patch, stolen);
            FlushInstructionCache(GetCurrentProcess(), target, stolen);
            patched = true;
        }
    }

    VirtualProtect(target, stolen, oldProt, &oldProt);
    if (!patched) {
        Log("[-] InstallHook: CreateToolhelp32Snapshot failed, aborting patch at %p", target);
        FreeTrampolinePage(tramp);
        return false;
    }
    return true;
}

bool InstallHook(uint8_t* target, void* hook, void** original) {
    return InstallHook(target, kAbsJmpLen, hook, original);
}

bool PatchImport(HMODULE mod, const char* dll, const char* name, void* hook, void** orig) {
    if (!mod || !dll || !name || !hook || !orig) return false;
    UniqueLock lock(g_hookLock);
    auto* base = reinterpret_cast<uint8_t*>(mod);
    auto* dos = reinterpret_cast<IMAGE_DOS_HEADER*>(base);
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return false;
    auto* nt = reinterpret_cast<IMAGE_NT_HEADERS64*>(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return false;
    auto& dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
    if (!dir.VirtualAddress) return false;

    for (auto* imp = reinterpret_cast<IMAGE_IMPORT_DESCRIPTOR*>(base + dir.VirtualAddress); imp->Name; imp++) {
        if (_stricmp(reinterpret_cast<const char*>(base + imp->Name), dll) != 0) continue;
        if (!imp->OriginalFirstThunk || !imp->FirstThunk) continue;
        auto* names = reinterpret_cast<IMAGE_THUNK_DATA64*>(base + imp->OriginalFirstThunk);
        auto* funcs = reinterpret_cast<IMAGE_THUNK_DATA64*>(base + imp->FirstThunk);
        for (; names->u1.AddressOfData; names++, funcs++) {
            if (IMAGE_SNAP_BY_ORDINAL64(names->u1.Ordinal)) continue;
            auto* ibn = reinterpret_cast<IMAGE_IMPORT_BY_NAME*>(base + names->u1.AddressOfData);
            if (strcmp(reinterpret_cast<const char*>(ibn->Name), name) != 0) continue;
            DWORD old = 0;
            if (!VirtualProtect(&funcs->u1.Function, 8, PAGE_READWRITE, &old)) return false;
            *orig = reinterpret_cast<void*>(funcs->u1.Function);
            InterlockedExchangePointer(reinterpret_cast<PVOID volatile*>(&funcs->u1.Function), hook);
            VirtualProtect(&funcs->u1.Function, 8, old, &old);
            return true;
        }
    }
    return false;
}

}  // namespace dsl
