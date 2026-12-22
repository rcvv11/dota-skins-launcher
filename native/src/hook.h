#pragma once

#include <windows.h>
#include <cstddef>
#include <cstdint>

namespace dsl {

struct X64Insn {
    uint8_t len = 0;
    bool hasRipRel = false;     // ModRM mod==0 rm==5 (disp32 relative to next RIP)
    bool hasRel32 = false;      // E8 call / E9 jmp / 0F 8x jcc rel32
    bool hasShortBranch = false; // EB / 7x / E0..E3 rel8 (cannot cross trampoline)
    bool isTerminator = false;  // RET / INT3 (function boundary / padding)
    uint8_t dispOff = 0;        // offset of int32 displacement within instruction
};

// Decodes one x86-64 instruction at `code`. Returns false on unsupported/invalid encodings.
bool DecodeX64Insn(const uint8_t* code, X64Insn& out);

// Scans `mod` for a unique occurrence of `sig`. Returns nullptr if missing or ambiguous.
uint8_t* FindPattern(HMODULE mod, const uint8_t* sig, size_t sigLen);

// Thread-safe x64 inline detour:
// - Decodes whole instructions (>= 14 bytes) automatically.
// - Relocates RIP-relative ModRM and rel32 CALL/JMP/Jcc instructions into a near trampoline.
// - Suspends other process threads, fixes any thread RIP caught in the prologue, patches atomically.
bool InstallHook(uint8_t* target, void* hook, void** original);

// Overload allowing a caller-supplied minimum length hint (still rounded up to whole instructions).
bool InstallHook(uint8_t* target, size_t minStolen, void* hook, void** original);

// Patches a single IAT import slot in `mod`.
bool PatchImport(HMODULE mod, const char* dll, const char* name, void* hook, void** orig);

}  // namespace dsl
