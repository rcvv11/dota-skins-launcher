#include "common.h"

namespace dsl {

// Kept in a separate translation unit (and noinline) so callers cannot
// constant-fold the XOR stream back into plaintext at compile time.
__attribute__((noinline)) std::string DecodeObfuscated(const uint8_t* data, size_t len, uint8_t key) {
    std::string out(len, '\0');
    for (size_t i = 0; i < len; i++) {
        out[i] = static_cast<char>(data[i] ^ ObfByte(key, i));
    }
    return out;
}

__attribute__((noinline)) bool EqualsObfuscated(const char* text, size_t textLen, const uint8_t* data, size_t len, uint8_t key) {
    if (!text || textLen != len) return false;
    uint8_t diff = 0;
    for (size_t i = 0; i < len; i++) {
        diff |= static_cast<uint8_t>(static_cast<uint8_t>(text[i]) ^ (data[i] ^ ObfByte(key, i)));
    }
    return diff == 0;
}

}  // namespace dsl
