#include "inventory_internal.h"
#include "hook.h"
#include "offsets.h"

#include <cstring>

namespace dsl {

void ResolveNativeInventory(const uint8_t* base, const Section& text, const Section& rdata, const Section& data) {
    auto inText = [&](const uint8_t* p, size_t len = 1) { return InSection(text, p, len); };
    GetItemSchemaFn getItemSchema = nullptr;

    HMODULE tier0 = GetModuleHandleA(OBF_LIT("tier0.dll").c_str());
    g_pMemAlloc = tier0 ? reinterpret_cast<void**>(GetProcAddress(tier0, "g_pMemAlloc")) : nullptr;

    g_econItemVtSo = FindVtableByRttiOffset(base, text, rdata, data, ".?AVCEconItem@@", 0);
    g_econItemVtEcon = FindVtableByRttiOffset(base, text, rdata, data, ".?AVCEconItem@@", 8);

    auto updateInvOff = [](const char* name, size_t& target, size_t found) {
        if (found != target) {
            Log("[*] Auto-resolved %s: 0x%zX -> 0x%zX", name, target, found);
            target = found;
        }
    };

    // Resolve kEconItemSize, kEconItemInlineAttr, and GetItemSchema from CEconItem::dtor (vt0[0]).
    if (g_econItemVtSo && IsReadableMem(g_econItemVtSo, 3 * sizeof(void*)) && inText(g_econItemVtSo[0])) {
        const uint8_t* dtor = g_econItemVtSo[0];
        uint8_t* innerDtor = nullptr;
        for (size_t i = 0; i + 5 <= 0x28 && inText(dtor + i, 5); i++) {
            if (!innerDtor && dtor[i] == 0xE8) {
                uint8_t* tgt = const_cast<uint8_t*>(dtor + i + 5 + ReadAt<int32_t>(dtor, i + 1));
                if (inText(tgt)) innerDtor = tgt;
            }
            // test bl, 1; je +rel8; mov edx, sizeof(CEconItem)
            if (i + 10 <= 0x2C && inText(dtor + i, 10) && dtor[i] == 0xF6 && dtor[i + 1] == 0xC3 && dtor[i + 2] == 0x01 &&
                dtor[i + 3] == 0x74 && dtor[i + 5] == 0xBA) {
                uint32_t sz = ReadAt<uint32_t>(dtor, i + 6);
                if (sz >= 0x40 && sz <= 0x200) updateInvOff("kEconItemSize", off::inventory::kEconItemSize, sz);
            }
        }
        if (innerDtor && inText(innerDtor, 0x80)) {
            static const uint8_t kAttrPrefix[] = {0xBE, 0xFF, 0xFF, 0x00, 0x00, 0x66, 0x39, 0x73};
            for (size_t i = 0; i + sizeof(kAttrPrefix) + 1 + 0x30 <= 0x80; i++) {
                if (memcmp(innerDtor + i, kAttrPrefix, sizeof(kAttrPrefix)) != 0) continue;
                uint8_t attrOff = innerDtor[i + sizeof(kAttrPrefix)];
                if (attrOff >= 0x20 && attrOff < off::inventory::kEconItemSize) {
                    updateInvOff("kEconItemInlineAttr", off::inventory::kEconItemInlineAttr, attrOff);
                }
                for (size_t j = i + sizeof(kAttrPrefix) + 1; j < i + sizeof(kAttrPrefix) + 0x29; j++) {
                    if (innerDtor[j] == 0xE8) {
                        uint8_t* tgt = innerDtor + j + 5 + ReadAt<int32_t>(innerDtor, j + 1);
                        if (inText(tgt)) getItemSchema = reinterpret_cast<GetItemSchemaFn>(tgt);
                        break;
                    }
                }
                break;
            }
        }
    }

    // Resolve kEconItemBitFlags/EqClass/EqSlot/Custom/Style from DeserializeFromProtoBufItem (via vt0[2]).
    if (g_econItemVtSo && IsReadableMem(g_econItemVtSo, 3 * sizeof(void*)) && inText(g_econItemVtSo[2], 0x80)) {
        const uint8_t* parseFn = g_econItemVtSo[2];
        uint8_t* deserFn = nullptr;
        int calls = 0;
        for (size_t i = 0; i + 5 <= 0x78; i++) {
            if (parseFn[i] == 0xE8) {
                uint8_t* tgt = const_cast<uint8_t*>(parseFn + i + 5 + ReadAt<int32_t>(parseFn, i + 1));
                if (inText(tgt)) {
                    calls++;
                    if (calls == 3) { deserFn = tgt; break; }
                }
            }
        }
        if (deserFn && inText(deserFn, 0x120)) {
            for (size_t i = 0; i + 8 <= 0x120; i++) {
                // and byte ptr [rdi + bitFlags], 0xFC; mov [rdi + custom], r12
                if (deserFn[i] == 0x80 && deserFn[i + 1] == 0x67 && deserFn[i + 3] == 0xFC) {
                    uint8_t bf = deserFn[i + 2];
                    if (bf >= 0x20 && static_cast<size_t>(bf) + 4 < off::inventory::kEconItemSize) {
                        updateInvOff("kEconItemBitFlags", off::inventory::kEconItemBitFlags, bf);
                        updateInvOff("kEconItemEqClass", off::inventory::kEconItemEqClass, bf + 1);
                        updateInvOff("kEconItemEqSlot", off::inventory::kEconItemEqSlot, bf + 3);
                    }
                    if (deserFn[i + 4] == 0x4C && deserFn[i + 5] == 0x89 && deserFn[i + 6] == 0x67) {
                        uint8_t cust = deserFn[i + 7];
                        if (cust >= 0x30 && cust < off::inventory::kEconItemSize) {
                            updateInvOff("kEconItemCustom", off::inventory::kEconItemCustom, cust);
                        }
                    }
                }
                // mov al, 0xFF; mov [rdi + style], al
                if (deserFn[i] == 0xB0 && deserFn[i + 1] == 0xFF && deserFn[i + 2] == 0x88 && deserFn[i + 3] == 0x47) {
                    uint8_t st = deserFn[i + 4];
                    if (st >= 0x20 && st < off::inventory::kEconItemSize) {
                        updateInvOff("kEconItemStyle", off::inventory::kEconItemStyle, st);
                    }
                }
            }
            // Resolve kCustomEqVec from equipped_state loop: mov rax,[rdi+custom]; ...; lea r9,[rax+vecOff].
            if (inText(deserFn, 0x3A0)) {
                const uint8_t custByte = static_cast<uint8_t>(off::inventory::kEconItemCustom);
                bool foundVec = false;
                for (size_t i = 0x120; i + 24 <= 0x3A0 && !foundVec; i++) {
                    if (deserFn[i] == 0x48 && deserFn[i + 1] == 0x8B && deserFn[i + 2] == 0x47 &&
                        deserFn[i + 3] == custByte) {
                        for (size_t j = i + 4; j + 4 <= i + 24; j++) {
                            if (deserFn[j] == 0x4C && deserFn[j + 1] == 0x8D && deserFn[j + 2] == 0x48) {
                                uint8_t vecOff = deserFn[j + 3];
                                if (vecOff >= 0x10 && vecOff <= 0x40) {
                                    updateInvOff("kCustomEqVec", off::inventory::kCustomEqVec, vecOff);
                                    foundVec = true;
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    const uint8_t* const* invVt = FindVtableByRtti(base, text, rdata, data, ".?AVCDOTAPlayerInventory@@");
    uint8_t* fnSoSub = nullptr;
    uint8_t* fnSoUnsub = nullptr;
    uint8_t* fnMaxItems = nullptr;
    if (invVt && IsReadableMem(invVt, 21 * sizeof(void*))) {
        g_SoUpdated = reinterpret_cast<SoUpdatedFn>(const_cast<uint8_t*>(invVt[1]));
        fnSoSub = const_cast<uint8_t*>(invVt[3]);
        fnSoUnsub = const_cast<uint8_t*>(invVt[5]);
        fnMaxItems = const_cast<uint8_t*>(invVt[8]);
        g_OnItemAdded = reinterpret_cast<OnItemAddedFn>(const_cast<uint8_t*>(invVt[15]));
        g_PostInvUpdate = reinterpret_cast<PostInvUpdateFn>(const_cast<uint8_t*>(invVt[20]));
    }

    // Resolve FindTypeCache from GetMaxItemCount (mov edx, 7; call FindTypeCache).
    if (inText(fnMaxItems, 0x40)) {
        static const uint8_t kFindTc[] = {0xBA, 0x07, 0x00, 0x00, 0x00, 0xE8};
        uint8_t* tgt = CallIn(fnMaxItems, 0x40, kFindTc, sizeof(kFindTc));
        if (inText(tgt)) g_FindTypeCache = reinterpret_cast<FindTypeCacheFn>(tgt);
    }

    // Resolve InsertByID from CPlayerInventory::SOCacheSubscribed (mov rax,[rbx+0x10]; mov [rsp+...],rax; call).
    if (inText(fnSoSub, 0x30)) {
        uint8_t* baseSub = nullptr;
        for (size_t i = 0; i + 5 <= 0x30; i++) {
            if (fnSoSub[i] == 0xE8) {
                uint8_t* tgt = fnSoSub + i + 5 + ReadAt<int32_t>(fnSoSub, i + 1);
                if (inText(tgt)) { baseSub = tgt; break; }
            }
        }
        if (baseSub && inText(baseSub, 0x160)) {
            for (size_t i = 0; i + 0x30 <= 0x160; i++) {
                if (baseSub[i] != 0x48 || baseSub[i + 1] != 0x8D || baseSub[i + 2] != 0x4F) continue;
                uint8_t mapOff = baseSub[i + 3];
                for (size_t j = i + 4; j + 17 <= i + 0x30; j++) {
                    if (baseSub[j] == 0x48 && baseSub[j + 1] == 0x8B && baseSub[j + 2] == 0x43 && baseSub[j + 3] == 0x10 &&
                        baseSub[j + 4] == 0x48 && baseSub[j + 5] == 0x89 && baseSub[j + 6] == 0x84 && baseSub[j + 7] == 0x24 &&
                        baseSub[j + 12] == 0xE8) {
                        uint8_t* tgt = baseSub + j + 12 + 5 + ReadAt<int32_t>(baseSub, j + 13);
                        if (inText(tgt)) {
                            g_InsertById = reinterpret_cast<InsertByIdFn>(tgt);
                            if (mapOff >= 0x20 && mapOff <= 0x80) {
                                updateInvOff("kInvMapById", off::inventory::kInvMapById, mapOff);
                            }
                        }
                        break;
                    }
                }
                if (g_InsertById) break;
            }
        }
    }
    if (!g_InsertById && invVt && IsReadableMem(invVt, sizeof(void*)) && inText(invVt[0], 0xA0)) {
        // Fallback: CPlayerInventory::SOCreated (lea rdx,[rsp+0x30]; call InsertByID).
        static const uint8_t kCreatedCall[] = {0x48, 0x8D, 0x54, 0x24, 0x30, 0xE8};
        uint8_t* tgt = CallIn(const_cast<uint8_t*>(invVt[0]), 0xA0, kCreatedCall, sizeof(kCreatedCall));
        if (inText(tgt)) g_InsertById = reinterpret_cast<InsertByIdFn>(tgt);
    }

    // Resolve CGCClient::BSendMessage (hard requirement before any virtual item injection).
    uint8_t* sendRef = FindRipRef(text, FindString(rdata, "Trying to send message type %u (%s) before GC connection established.", true));
    uint8_t* fnSend = FunctionStart(sendRef, 0x200);
    if (fnSend && (!inText(fnSend) || fnSend >= sendRef)) {
        fnSend = nullptr;
    }

    // Resolve BYieldingSendMsgAndWaitForReply via BYieldingWaitForMsg's timeout string so
    // locally handled virtual equip/style requests do not time out and trigger GC reconnect.
    uint8_t* fnSendAndWait = nullptr;
    if (uint8_t* waitRef = FindRipRef(text, FindString(rdata, "Timed out waiting %d secs for reply msg %u (%s) from GC.", true))) {
        DWORD64 imgBase = 0;
        PRUNTIME_FUNCTION waitRf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(waitRef), &imgBase, nullptr);
        uint8_t* fnWait = (waitRf && imgBase)
            ? (reinterpret_cast<uint8_t*>(imgBase) + waitRf->BeginAddress)
            : FunctionStart(waitRef, 0x200);
        if (inText(fnWait)) {
            uint8_t* bestFn = nullptr;
            uint32_t bestSize = 0xFFFFFFFFu;
            for (size_t i = 0; i + 5 <= text.size; i++) {
                uint8_t* p = text.start + i;
                if (p[0] != 0xE8 || p + 5 + ReadAt<int32_t>(p, 1) != fnWait) continue;
                DWORD64 callerImg = 0;
                PRUNTIME_FUNCTION rf = RtlLookupFunctionEntry(reinterpret_cast<DWORD64>(p), &callerImg, nullptr);
                if (!rf || !callerImg) continue;
                uint8_t* callerFn = reinterpret_cast<uint8_t*>(callerImg) + rf->BeginAddress;
                const uint32_t fnSize = rf->EndAddress - rf->BeginAddress;
                if (!inText(callerFn) || fnSize < 0x40 || fnSize > 0x180) continue;
                if (fnSize < bestSize) {
                    bestFn = callerFn;
                    bestSize = fnSize;
                }
            }
            fnSendAndWait = bestFn;
        }
    }

    // Resolve SerializeSOCache via unique "cache_%u_%u.soc" -> SaveSOCache -> SerializeSOCache.
    uint8_t* fnSerializeSoCache = nullptr;
    if (uint8_t* socFmt = FindString(rdata, "cache_%u_%u.soc")) {
        static const uint8_t kSaveCall[] = {0x4C, 0x8B, 0xCF, 0xE8};  // mov r9, rdi; call SaveSOCache
        for (size_t i = 0; i + 7 <= text.size && !fnSerializeSoCache; i++) {
            uint8_t* p = text.start + i;
            if ((p[0] == 0x48 || p[0] == 0x4C) && p[1] == 0x8D && (p[2] & 0xC7) == 0x05 &&
                p + 7 + ReadAt<int32_t>(p, 3) == socFmt) {
                const size_t avail = static_cast<size_t>((text.start + text.size) - p);
                uint8_t* fnSave = CallIn(p, std::min<size_t>(0xC0, avail), kSaveCall, sizeof(kSaveCall));
                if (!inText(fnSave, 0xD0)) continue;
                for (size_t j = 0; j + 0x30 <= 0xD0; j++) {
                    if (fnSave[j] == 0x4C && fnSave[j + 1] == 0x8B && fnSave[j + 2] == 0xC7) {
                        for (size_t k = j + 3; k + 5 <= j + 0x30; k++) {
                            if (fnSave[k] == 0xE8) {
                                uint8_t* tgt = fnSave + k + 5 + ReadAt<int32_t>(fnSave, k + 1);
                                if (inText(tgt)) fnSerializeSoCache = tgt;
                                break;
                            }
                        }
                        if (fnSerializeSoCache) break;
                    }
                }
            }
        }
    }

    const bool coreResolved = g_pMemAlloc && g_econItemVtSo && g_econItemVtEcon && getItemSchema &&
                              g_FindTypeCache && g_InsertById && g_SoUpdated && g_OnItemAdded &&
                              fnSoSub && fnSoUnsub && fnMaxItems && fnSend && fnSerializeSoCache &&
                              GetInventoryManager();

    // Publish GetItemSchema atomically once offset auto-resolution is complete
    // (SyncSkipModelCombine gates all memory writes on VerifySchemaOffsets).
    if (getItemSchema) {
        g_GetItemSchema.store(getItemSchema, std::memory_order_release);
    }

    // Install GC firewall FIRST; abort native inventory if hooking BSendMessage fails.
    bool sendHooked = coreResolved &&
                      InstallHook(fnSend, reinterpret_cast<void*>(&HookedBSendMessage),
                                  reinterpret_cast<void**>(&g_OrigBSendMessage));
    if (!sendHooked) {
        g_OrigBSendMessage = nullptr;
        Log("[-] Native inventory disabled (core=%d send=%p soc=%p mem=%p schema=%p tc=%p ins=%p)",
            coreResolved ? 1 : 0, (void*)fnSend, (void*)fnSerializeSoCache, (void*)g_pMemAlloc,
            (void*)getItemSchema, (void*)g_FindTypeCache, (void*)g_InsertById);
        return;
    }

    bool sendWaitHooked = fnSendAndWait &&
                          InstallHook(fnSendAndWait, reinterpret_cast<void*>(&HookedSendAndWait),
                                      reinterpret_cast<void**>(&g_OrigSendAndWait));

    bool socHooked = InstallHook(fnSerializeSoCache, reinterpret_cast<void*>(&HookedSerializeSoCache),
                                 reinterpret_cast<void**>(&g_OrigSerializeSoCache));
    bool subHooked = socHooked &&
                     InstallHook(fnSoSub, reinterpret_cast<void*>(&HookedSoCacheSubscribed),
                                 reinterpret_cast<void**>(&g_OrigSoCacheSub));
    bool unsubHooked = socHooked &&
                       InstallHook(fnSoUnsub, reinterpret_cast<void*>(&HookedSoCacheUnsubscribed),
                                   reinterpret_cast<void**>(&g_OrigSoCacheUnsub));
    bool maxHooked = socHooked &&
                     InstallHook(fnMaxItems, reinterpret_cast<void*>(&HookedGetMaxItemCount),
                                 reinterpret_cast<void**>(&g_OrigGetMaxItemCount));

    // Unlock all styles on virtual CEconItem and CEconItemView objects.
    auto looksLikeStyleCheck = [&](const uint8_t* fn) {
        if (!inText(fn, 0x20)) return false;
        for (size_t i = 0; i + 3 <= 0x1C; i++) {
            // movzx reg, dl (0F B6 xx where rm==2: 0xC2/0xCA/0xD2/0xDA/0xE2/0xEA/0xF2/0xFA)
            if (fn[i] == 0x0F && fn[i + 1] == 0xB6 && (fn[i + 2] & 0xC7u) == 0xC2u) return true;
        }
        return false;
    };
    bool econStyleOk = false;
    if (g_econItemVtEcon && IsReadableMem(g_econItemVtEcon + 0xB8 / 8, sizeof(void*))) {
        uint8_t* fn = const_cast<uint8_t*>(g_econItemVtEcon[0xB8 / 8]);
        if (looksLikeStyleCheck(fn)) {
            econStyleOk = InstallHook(fn, reinterpret_cast<void*>(&HookedEconStyleUnlocked),
                                      reinterpret_cast<void**>(&g_OrigEconStyleUnlocked));
        }
    }
    bool viewStyleOk = false;
    if (uint8_t* viewCtor = GetItemViewCtor(); inText(viewCtor, 0x20)) {
        for (size_t i = 0; i + 7 <= 0x20; i++) {
            if (viewCtor[i] == 0x48 && viewCtor[i + 1] == 0x8D && viewCtor[i + 2] == 0x05) {
                const auto* viewVt = reinterpret_cast<const uint8_t* const*>(
                    viewCtor + i + 7 + ReadAt<int32_t>(viewCtor, i + 3));
                if (IsReadableMem(viewVt + 0xB8 / 8, sizeof(void*))) {
                    uint8_t* fn = const_cast<uint8_t*>(viewVt[0xB8 / 8]);
                    if (looksLikeStyleCheck(fn)) {
                        viewStyleOk = InstallHook(fn, reinterpret_cast<void*>(&HookedViewStyleUnlocked),
                                                  reinterpret_cast<void**>(&g_OrigViewStyleUnlocked));
                    }
                }
                break;
            }
        }
    }

    bool gemStateOk = false;
    if (uint8_t* emptySockRef = FindRipRef(text, FindString(rdata, "HasEmptySockets"))) {
        for (size_t back = 5; back <= 16 && static_cast<size_t>(emptySockRef - text.start) >= back; back++) {
            uint8_t* p = emptySockRef - back;
            if (inText(p, 5) && p[0] == 0xE8) {
                uint8_t* fnGemState = p + 5 + ReadAt<int32_t>(p, 1);
                if (inText(fnGemState)) {
                    gemStateOk = InstallHook(fnGemState, reinterpret_cast<void*>(&HookedGetItemGemState),
                                             reinterpret_cast<void**>(&g_OrigGetItemGemState));
                }
                break;
            }
        }
    }

    if (subHooked && unsubHooked && maxHooked && sendWaitHooked) {
        g_nativeInvReady.store(1, std::memory_order_release);
    } else if (!sendWaitHooked) {
        Log("[-] Native inventory disabled: BYieldingSendMsgAndWaitForReply hook missing");
    }
    Log("[%c] Native inventory: firewall=%p sendWait=%d soc=%p sub=%d unsub=%d max=%d styleUnlock=%d/%d gemState=%d schema=%p",
        g_nativeInvReady ? '+' : '-', (void*)fnSend, sendWaitHooked ? 1 : 0, (void*)fnSerializeSoCache,
        subHooked ? 1 : 0, unsubHooked ? 1 : 0, maxHooked ? 1 : 0, econStyleOk ? 1 : 0, viewStyleOk ? 1 : 0,
        gemStateOk ? 1 : 0, (void*)getItemSchema);
}

}  // namespace dsl
