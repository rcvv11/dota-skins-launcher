#pragma once

#include <cstddef>
#include <cstdint>

namespace dsl {

template <typename T>
inline T ReadAt(const void* base, size_t offset) {
    return *reinterpret_cast<const T*>(reinterpret_cast<const uint8_t*>(base) + offset);
}

template <typename T>
inline void WriteAt(void* base, size_t offset, T value) {
    *reinterpret_cast<T*>(reinterpret_cast<uint8_t*>(base) + offset) = value;
}

template <typename T = uint8_t>
inline T* PtrAt(void* base, size_t offset) {
    return reinterpret_cast<T*>(reinterpret_cast<uint8_t*>(base) + offset);
}

template <typename T = const uint8_t>
inline const T* PtrAt(const void* base, size_t offset) {
    return reinterpret_cast<const T*>(reinterpret_cast<const uint8_t*>(base) + offset);
}

// Centralized Source 2 / Dota 2 x64 struct & class field offsets.
// Keeping every binary layout assumption here isolates game-update maintenance
// to a single file instead of scattering raw hex offsets across hook code.
namespace off {

// CEntitySystem / CEntityIdentity / C_BaseEntity / CSkeletonInstance
namespace entity {
inline constexpr size_t kChunkStride       = 0x70;   // sizeof(CEntityIdentity) slot in chunk
inline constexpr size_t kIdentityEntity    = 0x00;   // C_BaseEntity*
inline constexpr size_t kIdentityHandle    = 0x10;   // CEntityHandle (uint32)
inline constexpr size_t kIdentityName      = 0x18;   // const char* entity name
inline constexpr size_t kIdentityDesigner  = 0x20;   // const char* designer name

inline constexpr size_t kEntityIdentity    = 0x10;   // CEntityIdentity*
inline constexpr size_t kEntitySceneNode   = 0x18;   // CGameSceneNode* / CSkeletonInstance*
inline constexpr size_t kEntityHandleField = 0x20;   // uint32 handle
inline constexpr size_t kOwnerEntityHandle = 0x450;  // CHandle<C_BaseEntity> owner

inline constexpr size_t kModelState        = 0x160;  // CModelState inside CSkeletonInstance
inline constexpr size_t kModelStrongHandle = 0x178;  // CStrongHandle<InfoForResourceTypeCModel>
inline constexpr size_t kModelNamePtr      = 0x180;  // const char* model path
inline constexpr size_t kModelMeshMask     = 0x1D0;  // uint64 mesh group mask
inline constexpr size_t kModelMaterialGrp  = 0x1E8;  // CUtlStringToken material group
}  // namespace entity

// HeroLoadout (CDOTAHeroLoadout / PopulateHeroLoadout struct)
namespace loadout {
inline constexpr size_t kHeroId            = 0x00;   // int32 hero id
inline constexpr size_t kPrimarySlot       = 0x04;   // int32
inline constexpr size_t kSlotsArray        = 0x10;   // SlotEntry[32]
inline constexpr size_t kSlotStride        = 0x10;   // { uint64 itemId; uint32 def; uint32 pad; }
inline constexpr size_t kSlotDefOffset     = 0x08;   // uint32 item def inside SlotEntry
inline constexpr size_t kStylesArray       = 0x210;  // uint8[32] style index per slot
inline constexpr size_t kViewsPtr          = 0x230;  // CEconItemView* array (32 * kViewStride)
inline constexpr size_t kMaxSlots          = 32;
}  // namespace loadout

// CEconItemView
namespace econ_view {
inline constexpr size_t kSize              = 0xD8;   // sizeof(CEconItemView) in loadout array
inline constexpr size_t kItemDef           = 0x08;   // uint16 item definition index
inline constexpr size_t kStyle             = 0x0A;   // uint8 style index
inline constexpr size_t kItemId            = 0x10;   // uint64 item id
inline constexpr size_t kInitializedFlag   = 0x38;   // bool initialized
}  // namespace econ_view

// CAsyncResourceDataRequest / CResourceSystem
namespace resource {
inline constexpr size_t kInitLeaOffset     = 0x58;   // lea rcx,[rip+disp32] to g_ResourceSystem
inline constexpr size_t kNameBufStr        = 0x18;   // CBufferString resource path
}  // namespace resource

// CParticleCollection / particle hooks
namespace particle {
inline constexpr size_t kCollectionDef     = 0x10;   // CParticleSystemDefinition*
inline constexpr size_t kDefNamePtr        = 0x08;   // const char* particle name
}  // namespace particle

// CModel / CRenderMesh (meshsystem.dll)
namespace mesh {
inline constexpr size_t kModelNamePtr      = 0x08;   // const char* PermModelData_t::m_name
inline constexpr size_t kModelFlagsHiByte  = 0x17;   // PermModelInfo_t::m_nFlags bit 24 (CPU mesh)
inline constexpr size_t kModelNumMeshes    = 0x70;   // int32 mesh count
inline constexpr size_t kModelMeshesPtr    = 0x78;   // CRenderMesh**
inline constexpr size_t kRenderMeshCpuCnt  = 0x248;  // int32 CPU particle mesh buffer count
}  // namespace mesh

// CEconItem / CDOTAPlayerInventory / CEconItemSchema / CDOTAItemDefinition
namespace inventory {
inline constexpr size_t kLocalInvOffset    = 0x120;  // CDOTAPlayerInventory inside CDOTAInventoryManager

inline constexpr size_t kEconItemSize      = 0x50;   // sizeof(CEconItem)
inline constexpr size_t kEconItemVtSo      = 0x00;   // CSharedObject vtable
inline constexpr size_t kEconItemVtEcon    = 0x08;   // IEconItemInterface vtable
inline constexpr size_t kEconItemId        = 0x10;   // uint64 m_ulID
inline constexpr size_t kEconItemOrigId    = 0x18;   // uint64 m_ulOriginalID
inline constexpr size_t kEconItemAccount   = 0x20;   // uint32 m_unAccountID
inline constexpr size_t kEconItemPos       = 0x24;   // uint32 m_unInventory
inline constexpr size_t kEconItemDef       = 0x28;   // uint32 m_unDefIndex
inline constexpr size_t kEconItemLevel     = 0x2C;   // uint8 m_unLevel
inline constexpr size_t kEconItemQuality   = 0x2D;   // uint8 m_nQuality
inline constexpr size_t kEconItemFlags     = 0x2E;   // uint8 m_unFlags
inline constexpr size_t kEconItemOrigin    = 0x2F;   // uint8 m_unOrigin
inline constexpr size_t kEconItemStyle     = 0x30;   // uint8 m_unStyle
inline constexpr size_t kEconItemBitFlags  = 0x31;   // uint8 bit 0: inline equipped active
inline constexpr size_t kEconItemEqClass   = 0x32;   // uint16 m_usInlineEquippedClass
inline constexpr size_t kEconItemEqSlot    = 0x34;   // uint16 m_usInlineEquippedSlot
inline constexpr size_t kEconItemQuantity  = 0x36;   // uint16 m_unQuantity
inline constexpr size_t kEconItemInlineAttr = 0x38;  // uint16 m_usInlineAttrDef (0xFFFF = unused)
inline constexpr size_t kEconItemInlineVal = 0x40;   // uint64 m_ulInlineAttrValue
inline constexpr size_t kEconItemCustom    = 0x48;   // void* m_pCustomData

inline constexpr size_t kInvOwnerSoid      = 0x08;   // SOID_t { uint64 id; uint16 pad; uint16 type; }
inline constexpr size_t kInvOwnerType      = 0x12;   // uint16 SOID type
inline constexpr size_t kInvMapById        = 0x40;   // CUtlHashMapLarge<uint64, CEconItem*>
inline constexpr size_t kInvGotCache       = 0x88;   // bool m_bGotCache
inline constexpr size_t kInvSoCache        = 0x90;   // CGCClientSharedObjectCache*

inline constexpr size_t kTypeCacheCount    = 0x08;   // int32 object count
inline constexpr size_t kTypeCacheData     = 0x10;   // CSharedObject**

inline constexpr size_t kSchemaItemsMax    = 0x68;   // int32 m_mapItems max index
inline constexpr size_t kSchemaItemsFlags  = 0x6C;   // uint32 m_mapItems flags
inline constexpr size_t kSchemaItemsData   = 0x70;   // entry array (stride 0x18: { uint32 def; ptr; int32 next; })
inline constexpr size_t kSchemaItemStride  = 0x18;

inline constexpr size_t kDefPrefab         = 0x20;   // const char* m_pszPrefab
inline constexpr size_t kDefModelPlayer    = 0x68;   // const char* m_pszModelPlayer
inline constexpr size_t kDefModelWorld     = 0x90;   // const char* m_pszModelWorld
inline constexpr size_t kDefModelsCount    = 0xA0;   // int32 m_vecPlayerModels count
inline constexpr size_t kDefModelsData     = 0xA8;   // const char** m_vecPlayerModels data
inline constexpr size_t kDefVisuals        = 0xD0;   // CEconItemVisuals*
inline constexpr size_t kDefItemClass      = 0xF8;   // const char* m_pszItemClass
inline constexpr size_t kDefFlags108       = 0x108;  // uint8 (bits 0..1: base/hidden)
inline constexpr size_t kDefFlags109       = 0x109;  // uint8 (bit 4: public)
inline constexpr size_t kDefLoadoutSlot    = 0x188;  // int32 loadout slot type (-1 if non-equippable)
inline constexpr size_t kDefHeroId         = 0x18C;  // int32 hero id (0 if global)
inline constexpr size_t kDefItemSlot       = 0x1B8;  // const char* m_pszItemSlot
inline constexpr size_t kDefTypeFlags      = 0x21C;  // uint8 (0x01 wearable, 0x02 taunt, 0x04 announcer, 0x40 supply_crate, 0x80 key)
inline constexpr size_t kVisualsSkipCombine = 0x3C;  // uint8 m_bSkipModelCombine
}  // namespace inventory

}  // namespace off
}  // namespace dsl
