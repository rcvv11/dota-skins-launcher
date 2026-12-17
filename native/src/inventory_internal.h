#pragma once

#include "state.h"

#include <atomic>
#include <cstdint>
#include <unordered_map>
#include <unordered_set>

namespace dsl {

using GetItemSchemaFn = void* (*)();
using BSendMessageFn = bool (*)(void* gcClient, uint32_t msgType, const uint8_t* pubData, uint32_t cubData);
using SendAndWaitFn = int32_t (*)(void* gcClient, void* msgOut, void* msgIn,
                                  uint32_t replyMsgType, int32_t bDontDisconnect, int32_t timeoutSecs);

// Shared inventory state (defined in inventory.cpp).
extern GetItemSchemaFn g_GetItemSchema;
extern BSendMessageFn g_OrigBSendMessage;
extern SendAndWaitFn g_OrigSendAndWait;
extern std::atomic<LONG> g_nativeInvReady;
extern SRWLOCK g_invLock;
extern std::unordered_map<uint32_t, uint8_t*> g_virtualItems;

// Helpers defined in inventory.cpp used by gc_firewall.cpp.
uint8_t* LocalPlayerInventory();
void* Tier0Alloc(size_t size);
void Tier0Free(void* ptr);
bool IsPersonaSlotForDef(int hero, int slot, uint32_t def);
uint32_t FindDefInTypeCache(uint8_t* inv, uint64_t itemId);
uint32_t PresetEquippedDefAt(uint32_t heroClass, uint32_t slot);
bool PresetSlotForDef(uint32_t def, uint16_t& outClass, uint16_t& outSlot);
void NotifyItemUpdated(uint8_t* inv, uint32_t def, uint8_t* item);

// Hooks defined in gc_firewall.cpp.
int32_t HookedSendAndWait(void* gcClient, void* msgOut, void* msgIn,
                          uint32_t replyMsgType, int32_t bDontDisconnect, int32_t timeoutSecs);
bool HookedBSendMessage(void* gcClient, uint32_t unMsgType, const uint8_t* pubData, uint32_t cubData);

// Schema scanners defined in schema_scan.cpp.
bool ShouldInjectDef(uint32_t def, const uint8_t* itemDef, const std::unordered_set<uint32_t>& quickNonDefault);
bool IsBaseSocketableDef(const uint8_t* itemDef);
bool AutoScanItemDefOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs);
bool VerifySchemaOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs);

}  // namespace dsl
