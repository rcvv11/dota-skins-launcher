#pragma once

#include "types.h"

namespace dsl {

// --- loadout.cpp / cosmetic_picker.cpp ---
void InvalidateEquippedSetCache();
void MaybeSendQuick(int kind, bool refresh = false);
bool ReconcileQuickNow();
bool QuickEquipped(const char* payload, ULONGLONG pickedAt = 0, int* resolvedDef = nullptr, bool notify = true);
void NotifyQuickEquippedBatch();
void ApplyQuickRequests(int kind);
void PersonaTick(int kind);
void PersonaPicked(const char* payload);
void ResetQuickLoopState(int kind);
void ResolvePersonaEvent(const Section& text);
void DispatchPersonaSelected(bool persona);
void ResolvePersonas(const Section& text, const Section& rdata, const Section& data);
void ResolveCosmeticPicker(const Section& text, const Section& rdata);
int SlotTypeOfIn(const std::string& name);
int SlotTypeOf(const std::string& slot);
int SlotIndexOf(int hero, int type);
int GetEquippedItemDef(int hero, int slot);
bool GetEquippedItemInfo(int hero, int slot, int& outDef, uint64_t& outItemId);
uint8_t* GetInventoryManager();
uint8_t* GetItemViewCtor();
bool IsItemDefVisible(void* itemDef);
void QuickUnequipSlot(int hero, int slot, int prevDef, ULONGLONG at);

// --- inventory.cpp / inventory_resolve.cpp ---
void ResolveNativeInventory(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void InventoryTick(int kind);
bool NativeInventoryActive();
int GetRealEquippedItemDef(int hero, int slot);
bool SyncSkipModelCombine();

}  // namespace dsl
