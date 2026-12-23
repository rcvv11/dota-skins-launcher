#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <cstring>
#include <vector>

namespace dsl {

namespace {

// --- Cosmetic Picker: classify public items as virtual-Owned ---
struct PickerOwnedInstance {
    uint64_t itemId;
    uint64_t unk08;
    uint64_t unk10;
    uint32_t origin;
    uint32_t pad1C;
};
static_assert(sizeof(PickerOwnedInstance) == 0x20, "PickerOwnedInstance size");

using OnItemSearchCompleteFn = void (*)(void* picker, void* result);
using GetFullSetsFn = void (*)(void* picker, void* outVec);
using UpdateOwnedClassesFn = void (*)(void* card);
using CardOnLoadoutChangedFn = void (*)(void* card);
using IsItemVisibleFn = uint8_t (*)(void* itemDef);
using MakePanoramaSymbolFn = uint16_t* (*)(uint16_t* out, const char* name);

OnItemSearchCompleteFn g_OrigOnItemSearchComplete = nullptr;
GetFullSetsFn g_OrigGetFullSets = nullptr;
UpdateOwnedClassesFn g_OrigUpdateOwnedClasses = nullptr;
CardOnLoadoutChangedFn g_OrigCardOnLoadoutChanged = nullptr;
IsItemVisibleFn g_IsItemVisible = nullptr;
MakePanoramaSymbolFn g_MakePanoramaSymbol = nullptr;
int g_pickerVecItemsOff = -1;
uint16_t g_symDslVirtual = 0;
uint16_t g_symOwned = 0;

void HookedOnItemSearchComplete(void* picker, void* result) {
    if (NativeInventoryActive()) {
        g_OrigOnItemSearchComplete(picker, result);
        return;
    }
    struct SavedOwned {
        uint8_t* item;
        int32_t count;
        void* ptr;
        int32_t cap;
        int32_t flags;
    };
    static PickerOwnedInstance s_fakeOwned = {};
    std::vector<SavedOwned> saved;
    if (result && g_pickerVecItemsOff > 0) {
        uint8_t* vec = (uint8_t*)result + g_pickerVecItemsOff;
        int32_t count = ReadAt<int32_t>(vec, 0);
        uint8_t* data = ReadAt<uint8_t*>(vec, 8);
        if (count > 0 && count < 100000 && data) {
            saved.reserve((size_t)count);
            for (int32_t i = 0; i < count; i++) {
                uint8_t* item = data + (size_t)i * 0x40;
                int32_t ownedCount = ReadAt<int32_t>(item, 0x08);
                uint8_t bAvailable = ReadAt<uint8_t>(item, 0x38);
                uint8_t bIsDefault = ReadAt<uint8_t>(item, 0x39);
                uint8_t* pItemDef = ReadAt<uint8_t*>(item, 0x30);
                if (bIsDefault != 0 || ownedCount > 0 || !pItemDef) continue;
                bool show = (bAvailable != 0);
                if (!show) {
                    uint8_t f108 = ReadAt<uint8_t>(pItemDef, off::inventory::kDefFlags108);
                    uint8_t f109 = ReadAt<uint8_t>(pItemDef, off::inventory::kDefFlags109);
                    if ((f108 & 3) == 0 && (f109 & 0x10) != 0)
                        show = g_IsItemVisible ? (g_IsItemVisible(pItemDef) != 0) : true;
                }
                if (!show) continue;
                saved.push_back({
                    item,
                    ownedCount,
                    ReadAt<void*>(item, 0x10),
                    ReadAt<int32_t>(item, 0x18),
                    ReadAt<int32_t>(item, 0x1C),
                });
                WriteAt<int32_t>(item, 0x08, 1);
                WriteAt<void*>(item, 0x10, &s_fakeOwned);
                WriteAt<int32_t>(item, 0x18, 1);
                WriteAt<int32_t>(item, 0x1C, 0x40000000);  // CUtlMemory external buffer marker
            }
        }
    }
    g_OrigOnItemSearchComplete(picker, result);
    for (const auto& s : saved) {
        WriteAt<int32_t>(s.item, 0x08, s.count);
        WriteAt<void*>(s.item, 0x10, s.ptr);
        WriteAt<int32_t>(s.item, 0x18, s.cap);
        WriteAt<int32_t>(s.item, 0x1C, s.flags);
    }
}

void HookedGetFullSets(void* picker, void* outVec) {
    g_OrigGetFullSets(picker, outVec);
    if (!outVec) return;
    int32_t count = ReadAt<int32_t>(outVec, 0);
    uint8_t* data = ReadAt<uint8_t*>(outVec, 8);
    if (count <= 0 || count >= 100000 || !data) return;
    for (int32_t i = 0; i < count; i++) {
        const size_t off = static_cast<size_t>(i) * 0x78;
        int32_t avail = ReadAt<int32_t>(data, off);
        if (avail == 3 || avail == 4) WriteAt<int32_t>(data, off, 2);  // Purchasable / Unavailable -> Owned
    }
}

void HookedUpdateOwnedClasses(void* card) {
    g_OrigUpdateOwnedClasses(card);
    if (!card || !g_MakePanoramaSymbol) return;
    uint8_t* p = (uint8_t*)card;
    void* panel = ReadAt<void*>(p, 0x08);
    if (!panel) return;
    if (!g_symDslVirtual) {
        uint16_t sym = 0;
        g_MakePanoramaSymbol(&sym, OBF_LIT(UI_ID(Virtual)).c_str());
        g_symDslVirtual = sym;
    }
    if (!g_symOwned) {
        uint16_t sym = 0;
        g_MakePanoramaSymbol(&sym, OBF_LIT("Owned").c_str());
        g_symOwned = sym;
    }
    int32_t setsCount = ReadAt<int32_t>(p, 0x1D0);
    uint8_t isDefault = ReadAt<uint8_t>(p, 0x88);
    int32_t itemIdsCount = ReadAt<int32_t>(p, 0x1E8);
    uint64_t itemId = ReadAt<uint64_t>(p, 0x78);
    bool isVirtualItem = (setsCount == 0 && isDefault == 0 && itemIdsCount > 0 && itemId == 0);
    bool isVirtualSet = (setsCount > 0 && ReadAt<uint8_t>(p, 0x202) == 0 &&
                         ReadAt<uint8_t>(p, 0x203) != 0 && ReadAt<uint8_t>(p, 0x20D) != 0);
    bool isVirtual = isVirtualItem || isVirtualSet;
    if (isVirtual && ReadAt<int32_t>(p, 0x9C) == 2)
        WriteAt<int32_t>(p, 0x9C, 1);
    using SetHasClassFn = void (*)(void* panel, uint16_t sym, uint8_t has);
    void** vt = ReadAt<void**>(panel, 0);
    if (!PlausiblePtr(vt)) return;
    if (isVirtualSet && g_symOwned)
        ((SetHasClassFn)vt[0x500 / 8])(panel, g_symOwned, 1);
    if (g_symDslVirtual)
        ((SetHasClassFn)vt[0x500 / 8])(panel, g_symDslVirtual, isVirtual ? 1 : 0);
}

// Skip Steam inventory reconciliation for virtual-owned cards (placeholder itemId == 0).
void HookedCardOnLoadoutChanged(void* card) {
    if (card) {
        uint8_t* p = (uint8_t*)card;
        int32_t setsCount = ReadAt<int32_t>(p, 0x1D0);
        uint8_t isDefault = ReadAt<uint8_t>(p, 0x88);
        int32_t itemIdsCount = ReadAt<int32_t>(p, 0x1E8);
        uint64_t* itemIds = ReadAt<uint64_t*>(p, 0x1F0);
        if (setsCount == 0 && isDefault == 0 && itemIdsCount == 1 && itemIds && itemIds[0] == 0)
            return;
    }
    g_OrigCardOnLoadoutChanged(card);
}

}  // namespace

void ResolveCosmeticPicker(const Section& text, const Section& rdata) {
    auto inText = [&](uint8_t* p, size_t len = 1) { return InSection(text, p, len); };

    // 1. OnItemSearchComplete via "AbilityCosmeticPickerGroup" -> PopulateAbilityEffects -> unique caller
    static const uint8_t kSearchProlog[15] = {
        0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x6C, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20,
    };
    uint8_t* abRef = FindRipRef(text, FindString(rdata, "AbilityCosmeticPickerGroup"));
    uint8_t* popAb = FunctionStart(abRef, 0x1000);
    uint8_t* callAb = popAb ? FindCallTo(text, popAb) : nullptr;
    uint8_t* onSearch = callAb ? FunctionStart(callAb, 0x200) : nullptr;
    if (onSearch && inText(onSearch, sizeof(kSearchProlog)) &&
        memcmp(onSearch, kSearchProlog, sizeof(kSearchProlog)) == 0) {
        if (callAb && static_cast<size_t>(callAb - text.start) >= 16) {
            for (uint8_t* p = callAb - 16; p + 7 <= callAb; p++) {
                if (p[0] == 0x48 && p[1] == 0x8D && p[2] == 0x95) {
                    g_pickerVecItemsOff = ReadAt<int32_t>(p, 3);
                    break;
                }
            }
        }
        if (abRef && inText(abRef, 0x400 + 14)) {
            static const uint8_t kVisTest[7] = {0xF6, 0x81, 0x09, 0x01, 0x00, 0x00, 0x10};
            for (uint8_t* p = abRef; p < abRef + 0x400; p++) {
                if (memcmp(p, kVisTest, sizeof(kVisTest)) == 0 && p[7] == 0x74 && p[9] == 0xE8) {
                    uint8_t* fn = p + 9 + 5 + ReadAt<int32_t>(p, 10);
                    if (inText(fn)) g_IsItemVisible = (IsItemVisibleFn)fn;
                    break;
                }
            }
        }
    } else {
        onSearch = nullptr;
    }

    // 2. GetFullSets via unique string "NoSavedSets" inside PopulateFullSets
    static const uint8_t kFullSetsProlog[15] = {
        0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56,
    };
    uint8_t* nsRef = FindRipRef(text, FindString(rdata, "NoSavedSets"));
    uint8_t* getFullSets = nullptr;
    if (nsRef && static_cast<size_t>(nsRef - text.start) >= 0x800) {
        for (uint8_t* p = nsRef - 0x800; p < nsRef - 24; p++) {
            if (p[0] == 0xC7 && p[1] == 0x44 && p[2] == 0x24 &&
                p[4] == 0x04 && p[5] == 0x00 && p[6] == 0x00 && p[7] == 0x00 &&
                p[8] == 0x48 && p[9] == 0x8B && p[10] == 0xCB &&
                p[11] == 0xC7 && p[12] == 0x44 && p[13] == 0x24 &&
                p[15] == 0x02 && p[16] == 0x00 && p[17] == 0x00 && p[18] == 0x00) {
                for (uint8_t* q = p + 19; q < p + 64 && q + 5 <= nsRef; q++) {
                    if (q[0] == 0xE8) {
                        uint8_t* tgt = q + 5 + ReadAt<int32_t>(q, 1);
                        if (inText(tgt, sizeof(kFullSetsProlog)) &&
                            memcmp(tgt, kFullSetsProlog, sizeof(kFullSetsProlog)) == 0)
                            getFullSets = tgt;
                        break;
                    }
                }
                break;
            }
        }
    }

    // 3. CDOTAEconItemAnimated::UpdateOwnedClasses + MakePanoramaSymbol via "ActivateBehavior_Equip" & "NotPublic"
    static const uint8_t kUpdOwnedProlog[18] = {
        0x40, 0x53, 0x57, 0x41, 0x56, 0x48, 0x83, 0xEC, 0x20,
        0x65, 0x48, 0x8B, 0x04, 0x25, 0x58, 0x00, 0x00, 0x00,
    };
    static const uint8_t kSetHasClass500[6] = {0xFF, 0x90, 0x00, 0x05, 0x00, 0x00};
    uint8_t* actRef = FindRipRef(text, FindString(rdata, "ActivateBehavior_Equip"));
    const uint8_t* notPub = FindString(rdata, "NotPublic");
    uint8_t* updOwned = nullptr;
    if (actRef && notPub && inText(actRef, 0x350 + 5)) {
        for (uint8_t* p = actRef; p < actRef + 0x350; p++) {
            if (p[0] != 0xE8) continue;
            uint8_t* tgt = p + 5 + ReadAt<int32_t>(p, 1);
            if (!inText(tgt, 0x550)) continue;
            if (memcmp(tgt, kUpdOwnedProlog, sizeof(kUpdOwnedProlog)) != 0) continue;
            uint8_t* npRef = FindRipRef(Section{tgt, 0x550}, notPub);
            if (!npRef || !inText(npRef, 20)) continue;
            // lea rdx,[NotPublic] (7) + lea rcx,[rip+disp32] (7) + call MakePanoramaSymbol (5)
            uint8_t* symCall = npRef + 14;
            if (npRef[7] == 0x48 && npRef[8] == 0x8D && npRef[9] == 0x0D && symCall[0] == 0xE8) {
                uint8_t* makeSym = symCall + 5 + ReadAt<int32_t>(symCall, 1);
                bool has500 = false;
                for (uint8_t* v = tgt; v < tgt + 0x450; v++) {
                    if (memcmp(v, kSetHasClass500, sizeof(kSetHasClass500)) == 0) { has500 = true; break; }
                }
                if (inText(makeSym) && has500) {
                    updOwned = tgt;
                    g_MakePanoramaSymbol = (MakePanoramaSymbolFn)makeSym;
                }
            }
            break;
        }
    }

    // 4. CDOTAEconItemAnimated::OnLoadoutChanged via "DOTALoadoutChanged" event ID registered in card ctor
    static const uint8_t kCardLoadoutProlog[20] = {
        0x48, 0x89, 0x4C, 0x24, 0x08,
        0x57,
        0x48, 0x81, 0xEC, 0xA0, 0x00, 0x00, 0x00,
        0x80, 0xB9, 0xCD, 0x00, 0x00, 0x00, 0x00,
    };
    uint8_t* cardLoadout = nullptr;
    uint8_t* lcRef = FindRipRef(text, FindString(rdata, OBF_LIT("DOTALoadoutChanged").c_str()));
    uint8_t* lcEvtVar = nullptr;
    if (lcRef && inText(lcRef, 32 + 7)) {
        for (uint8_t* p = lcRef; p < lcRef + 32; p++) {
            if (p[0] == 0x48 && p[1] == 0x8D && p[2] == 0x0D) {
                lcEvtVar = p + 7 + ReadAt<int32_t>(p, 3);
                break;
            }
        }
    }
    if (lcEvtVar && updOwned && static_cast<size_t>(updOwned - text.start) >= 0x30000) {
        for (uint8_t* p = updOwned - 0x30000; p + 7 < updOwned; p++) {
            if (p[0] == 0x0F && p[1] == 0xB7 && p[2] == 0x15 &&
                p + 7 + ReadAt<int32_t>(p, 3) == lcEvtVar) {
                uint8_t* qMin = (static_cast<size_t>(p - text.start) > 28) ? p - 28 : text.start;
                for (uint8_t* q = p - 1; q >= qMin; q--) {
                    if (inText(q, 7) && q[0] == 0x48 && q[1] == 0x8D && q[2] == 0x15) {
                        uint8_t* tgt = q + 7 + ReadAt<int32_t>(q, 3);
                        if (inText(tgt, sizeof(kCardLoadoutProlog)) &&
                            memcmp(tgt, kCardLoadoutProlog, sizeof(kCardLoadoutProlog)) == 0)
                            cardLoadout = tgt;
                        break;
                    }
                    if (q == qMin) break;
                }
                if (cardLoadout) break;
            }
        }
    }

    bool okUpd = updOwned && g_MakePanoramaSymbol &&
                 InstallHook(updOwned, (void*)&HookedUpdateOwnedClasses,
                             (void**)&g_OrigUpdateOwnedClasses);
    if (!okUpd) g_OrigUpdateOwnedClasses = nullptr;
    bool okLoadout = okUpd && cardLoadout &&
                     InstallHook(cardLoadout, (void*)&HookedCardOnLoadoutChanged,
                                 (void**)&g_OrigCardOnLoadoutChanged);
    if (!okLoadout) g_OrigCardOnLoadoutChanged = nullptr;
    bool okSearch = okLoadout && onSearch && g_pickerVecItemsOff > 0 &&
                    InstallHook(onSearch, (void*)&HookedOnItemSearchComplete,
                                (void**)&g_OrigOnItemSearchComplete);
    if (!okSearch) g_OrigOnItemSearchComplete = nullptr;
    bool okSets = okLoadout && getFullSets &&
                  InstallHook(getFullSets, (void*)&HookedGetFullSets,
                              (void**)&g_OrigGetFullSets);
    if (!okSets) g_OrigGetFullSets = nullptr;
    Log("[%c] CosmeticPicker Owned: search %p (vec +0x%X, vis %p), sets %p, card %p (sym %p), loadout %p",
        (okUpd && okLoadout && okSearch && okSets) ? '+' : '-', (void*)onSearch, g_pickerVecItemsOff,
        (void*)g_IsItemVisible, (void*)getFullSets, (void*)updOwned, (void*)g_MakePanoramaSymbol,
        (void*)cardLoadout);
}

bool IsItemDefVisible(void* itemDef) {
    return !g_IsItemVisible || (itemDef && g_IsItemVisible(itemDef) != 0);
}

}  // namespace dsl
