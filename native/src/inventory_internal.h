#pragma once

#include "state.h"

#include <atomic>
#include <cstdint>
#include <unordered_map>
#include <unordered_set>

namespace dsl {

using GetItemSchemaFn    = void* (*)();
using BSendMessageFn     = bool (*)(void* gcClient, uint32_t msgType, const uint8_t* pubData, uint32_t cubData);
using SendAndWaitFn      = int32_t (*)(void* gcClient, void* msgOut, void* msgIn,
                                       uint32_t replyMsgType, int32_t bDontDisconnect, int32_t timeoutSecs);
using FindTypeCacheFn    = void* (*)(void* soCache, int32_t typeId);
using InsertByIdFn       = int32_t (*)(void* mapById, const uint64_t* key, void* const* val, void* zero);
using SoUpdatedFn        = void (*)(void* inv, const void* soid, const void* obj, int32_t event);
using SoCacheSubFn       = void (*)(void* inv, const void* soid, void* soCache);
using SoCacheUnsubFn     = void (*)(void* inv, const void* soid);
using GetMaxItemCountFn  = int32_t (*)(void* inv);
using OnItemAddedFn      = bool (*)(void* inv, void* econItem, bool notify, bool fromUpdate, bool checkNew);
using PostInvUpdateFn    = void (*)(void* inv);
using IsStyleUnlockedFn  = bool (*)(void* item, uint8_t style);
using GetItemGemStateFn  = uint8_t (*)(void* mgr, const void* econIface);
using SerializeSoCacheFn = uint64_t (*)(void* self, void* outMsg, void* soCache);

// Shared inventory state (defined in inventory.cpp).
extern std::atomic<GetItemSchemaFn> g_GetItemSchema;
extern BSendMessageFn g_OrigBSendMessage;
extern SendAndWaitFn g_OrigSendAndWait;
extern std::atomic<LONG> g_nativeInvReady;
extern SRWLOCK g_invLock;
extern std::unordered_map<uint32_t, uint8_t*> g_virtualItems;

// Engine pointers & trampolines populated by inventory_resolve.cpp.
extern void** g_pMemAlloc;
extern const uint8_t* const* g_econItemVtSo;
extern const uint8_t* const* g_econItemVtEcon;
extern FindTypeCacheFn g_FindTypeCache;
extern InsertByIdFn g_InsertById;
extern SoUpdatedFn g_SoUpdated;
extern OnItemAddedFn g_OnItemAdded;
extern PostInvUpdateFn g_PostInvUpdate;
extern SoCacheSubFn g_OrigSoCacheSub;
extern SoCacheUnsubFn g_OrigSoCacheUnsub;
extern GetMaxItemCountFn g_OrigGetMaxItemCount;
extern IsStyleUnlockedFn g_OrigEconStyleUnlocked;
extern IsStyleUnlockedFn g_OrigViewStyleUnlocked;
extern GetItemGemStateFn g_OrigGetItemGemState;
extern SerializeSoCacheFn g_OrigSerializeSoCache;

// Helpers defined in inventory.cpp used by gc_firewall.cpp.
uint8_t* LocalPlayerInventory();
void* Tier0Alloc(size_t size);
void Tier0Free(void* ptr);
bool IsPersonaSlotForDef(int hero, int slot, uint32_t def);
uint32_t FindDefInTypeCache(uint8_t* inv, uint64_t itemId);
uint32_t PresetEquippedDefAt(uint32_t heroClass, uint32_t slot);
bool PresetSlotForDef(uint32_t def, uint16_t& outClass, uint16_t& outSlot);
void NotifyItemUpdated(uint8_t* inv, uint32_t def, uint8_t* item);

// Hooks defined in inventory.cpp installed by inventory_resolve.cpp.
uint64_t HookedSerializeSoCache(void* self, void* outMsg, void* soCache);
void HookedSoCacheSubscribed(void* inv, const void* soid, void* soCache);
void HookedSoCacheUnsubscribed(void* inv, const void* soid);
int32_t HookedGetMaxItemCount(void* inv);
bool HookedEconStyleUnlocked(void* econIface, uint8_t style);
bool HookedViewStyleUnlocked(void* view, uint8_t style);
uint8_t HookedGetItemGemState(void* mgr, const void* econIface);

// Hooks defined in gc_firewall.cpp.
int32_t HookedSendAndWait(void* gcClient, void* msgOut, void* msgIn,
                          uint32_t replyMsgType, int32_t bDontDisconnect, int32_t timeoutSecs);
bool HookedBSendMessage(void* gcClient, uint32_t unMsgType, const uint8_t* pubData, uint32_t cubData);

// Schema scanners defined in schema_scan.cpp.
bool ShouldInjectDef(uint32_t def, const uint8_t* itemDef, const std::unordered_set<uint32_t>& quickNonDefault);
bool IsBaseSocketableDef(const uint8_t* itemDef);
bool AutoScanItemDefOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs);
bool SchemaOffsetsFailed();
bool VerifySchemaOffsets(const std::unordered_map<uint32_t, const uint8_t*>& schemaDefs);

}  // namespace dsl
