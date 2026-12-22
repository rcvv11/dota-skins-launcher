#pragma once

#include <cstddef>
#include <cstdint>
#include <cstring>

namespace dsl {

template <typename T>
inline T ReadAt(const void* base, size_t offset) {
    T val{};
    std::memcpy(&val, reinterpret_cast<const uint8_t*>(base) + offset, sizeof(T));
    return val;
}

template <typename T>
inline void WriteAt(void* base, size_t offset, T value) {
    std::memcpy(reinterpret_cast<uint8_t*>(base) + offset, &value, sizeof(T));
}

template <typename T = uint8_t>
inline T* PtrAt(void* base, size_t offset) {
    return reinterpret_cast<T*>(reinterpret_cast<uint8_t*>(base) + offset);
}

template <typename T = const uint8_t>
inline const T* PtrAt(const void* base, size_t offset) {
    return reinterpret_cast<const T*>(reinterpret_cast<const uint8_t*>(base) + offset);
}

// Runtime-resolvable Source 2 / Dota 2 x64 struct offsets with verified defaults.
// Entity layout is refreshed from client.dll schema metadata; CEconItem,
// CDOTAPlayerInventory, and CDOTAItemDefinition offsets are refreshed from RTTI
// functions and live schema anchors at startup.
namespace off {

// CEntityIdentity (remaining entity/model offsets come from ReadSchemaOffsets)
namespace entity {
inline size_t kChunkStride                = 0x70;   // sizeof(CEntityIdentity)
inline constexpr size_t kIdentityEntity   = 0x00;   // C_BaseEntity*
inline constexpr size_t kIdentityHandle   = 0x10;   // CEntityHandle (uint32)
}  // namespace entity

// HeroLoadout (CDOTAHeroLoadout / PopulateHeroLoadout struct)
namespace loadout {
inline constexpr size_t kHeroId           = 0x00;   // int32 hero id
inline constexpr size_t kSlotsArray       = 0x10;   // SlotEntry[32]
inline constexpr size_t kSlotStride       = 0x10;   // { uint64 itemId; uint32 def; uint32 pad; }
inline constexpr size_t kSlotDefOffset    = 0x08;   // uint32 item def inside SlotEntry
inline constexpr size_t kStylesArray      = 0x210;  // uint8[32] style index per slot
inline constexpr size_t kViewsPtr         = 0x230;  // CEconItemView* array (32 * kSize)
inline constexpr size_t kMaxSlots         = 32;
}  // namespace loadout

// CEconItemView
namespace econ_view {
inline size_t kSize                       = 0xD8;   // sizeof(CEconItemView) in loadout array
}  // namespace econ_view

// CAsyncResourceDataRequest / CResourceSystem
namespace resource {
inline size_t kInitLeaOffset              = 0x58;   // default offset of lea rcx,[rip+disp32] to g_ResourceSystem
}  // namespace resource

// CModel / CRenderMesh (meshsystem.dll)
namespace mesh {
inline size_t kModelNamePtr               = 0x08;   // const char* PermModelData_t::m_name
inline size_t kModelFlagsHiByte           = 0x17;   // PermModelInfo_t::m_nFlags bit 24 (CPU mesh)
inline size_t kModelNumMeshes             = 0x70;   // int32 mesh count
inline size_t kModelMeshesPtr             = 0x78;   // CRenderMesh**
inline size_t kRenderMeshCpuCnt           = 0x248;  // int32 CPU particle mesh buffer count
}  // namespace mesh

// CEconItem / CDOTAPlayerInventory / CEconItemSchema / CDOTAItemDefinition
namespace inventory {
inline size_t kLocalInvOffset             = 0x120;  // CDOTAPlayerInventory inside CDOTAInventoryManager

inline size_t kEconItemSize               = 0x50;   // sizeof(CEconItem)
inline constexpr size_t kEconItemVtSo     = 0x00;   // CSharedObject vtable
inline constexpr size_t kEconItemVtEcon   = 0x08;   // IEconItemInterface vtable
inline size_t kEconItemId                 = 0x10;   // uint64 m_ulID
inline size_t kEconItemOrigId             = 0x18;   // uint64 m_ulOriginalID
inline size_t kEconItemAccount            = 0x20;   // uint32 m_unAccountID
inline size_t kEconItemPos                = 0x24;   // uint32 m_unInventory
inline size_t kEconItemDef                = 0x28;   // uint32 m_unDefIndex
inline size_t kEconItemLevel              = 0x2C;   // uint8 m_unLevel
inline size_t kEconItemQuality            = 0x2D;   // uint8 m_nQuality
inline size_t kEconItemFlags              = 0x2E;   // uint8 m_unFlags
inline size_t kEconItemOrigin             = 0x2F;   // uint8 m_unOrigin
inline size_t kEconItemStyle              = 0x30;   // uint8 m_unStyle
inline size_t kEconItemBitFlags           = 0x31;   // uint8 bit 0: inline equipped active
inline size_t kEconItemEqClass            = 0x32;   // uint16 m_usInlineEquippedClass
inline size_t kEconItemEqSlot             = 0x34;   // uint16 m_usInlineEquippedSlot
inline size_t kEconItemQuantity           = 0x36;   // uint16 m_unQuantity
inline size_t kEconItemInlineAttr         = 0x38;   // uint16 m_usInlineAttrDef (0xFFFF = unused)
inline size_t kEconItemInlineVal          = 0x40;   // uint64 m_ulInlineAttrValue
inline size_t kEconItemCustom             = 0x48;   // void* m_pCustomData
inline size_t kCustomEqVec                = 0x20;   // CUtlVector<EquippedInstance_t> inside CEconItemCustomData
inline constexpr size_t kUtlVecCount      = 0x00;   // int32 m_Size
inline constexpr size_t kUtlVecData       = 0x08;   // T* m_pElements
inline constexpr size_t kUtlVecCap        = 0x10;   // int32 m_nAllocationCount
inline constexpr size_t kUtlVecFlags      = 0x14;   // uint32 m_nGrowSize + external-buffer bits (0xC0000000)

inline size_t kInvOwnerSoid               = 0x08;   // SOID_t { uint64 id; uint16 pad; uint16 type; }
inline size_t kInvOwnerType               = 0x12;   // uint16 SOID type
inline size_t kInvMapById                 = 0x40;   // CUtlHashMapLarge<uint64, CEconItem*>
inline size_t kInvGotCache                = 0x88;   // bool m_bGotCache
inline size_t kInvSoCache                 = 0x90;   // CGCClientSharedObjectCache*

inline size_t kTypeCacheCount             = 0x08;   // int32 object count
inline size_t kTypeCacheData              = 0x10;   // CSharedObject**

inline size_t kSchemaItemsMax             = 0x68;   // int32 m_mapItems max index
inline size_t kSchemaItemsFlags           = 0x6C;   // uint32 m_mapItems flags
inline size_t kSchemaItemsData            = 0x70;   // entry array (stride 0x18)
inline constexpr size_t kSchemaItemStride = 0x18;

inline size_t kDefPrefab                  = 0x20;   // const char* m_pszPrefab
inline size_t kDefModelPlayer             = 0x68;   // legacy fallback (item_desc on current build)
inline size_t kDefModelWorld              = 0x90;   // const char* model path
inline size_t kDefModelsCount             = 0xA0;   // int32 m_vecPlayerModels count
inline size_t kDefModelsData              = 0xA8;   // const char** m_vecPlayerModels data
inline size_t kDefVisuals                 = 0xD0;   // CEconItemVisuals*
inline size_t kDefItemClass               = 0xF8;   // const char* m_pszItemClass
inline size_t kDefFlags108                = 0x108;  // uint8 (bits 0..1: base/hidden)
inline size_t kDefFlags109                = 0x109;  // uint8 (bit 4: public)
inline size_t kDefLoadoutSlot             = 0x188;  // int32 loadout slot type (-1 if non-equippable)
inline size_t kDefHeroId                  = 0x18C;  // int32 hero id (0 if global)
inline size_t kDefItemSlot                = 0x1B8;  // const char* m_pszItemSlot
inline size_t kDefTypeFlags               = 0x21C;  // uint8 (0x01 wearable, 0x02 taunt, 0x40 crate, 0x80 key)
inline size_t kVisualsSkipCombine         = 0x3C;   // uint8 m_bSkipModelCombine
}  // namespace inventory

// CDOTAAnimState / CAnimationLayer
namespace anim_layer {
inline constexpr size_t kStateCount       = 0x00;   // int32 layer count
inline constexpr size_t kStateArray       = 0x08;   // layer slot table pointer
inline constexpr size_t kSlotStride       = 0x18;   // per-slot table entry stride
inline constexpr size_t kSlotLayerPtr     = 0x08;   // CAnimationLayer* inside slot entry
inline constexpr size_t kSnapOffset       = 0x30;   // start of snapshotted layer block
inline constexpr size_t kSnapSize         = 0x70;   // size of snapshotted layer block
inline constexpr size_t kSeq              = 0x38;   // int32 sequence index
inline constexpr size_t kPrevCycle        = 0x3C;   // float previous cycle
inline constexpr size_t kCycle            = 0x40;   // float current cycle
inline constexpr size_t kWeight           = 0x44;   // float blend weight
inline constexpr size_t kOrder            = 0x58;   // int32 layer order
inline constexpr size_t kCycleRate        = 0x70;   // float cycle rate
inline constexpr size_t kDone             = 0x78;   // uint8 finished flag
}  // namespace anim_layer

}  // namespace off
}  // namespace dsl
