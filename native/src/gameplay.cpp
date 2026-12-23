#include "state.h"
#include "hook.h"
#include "offsets.h"

#include <algorithm>
#include <cstring>

namespace dsl {

// --- Material groups & mesh group masks (styles) ---
using MakeTokenFn = uint32_t* (*)(uint32_t* out, const char* s);
using GroupChangedFn = void (*)(void* skeleton, void* unused, const uint32_t* token);
static MakeTokenFn g_MakeToken = nullptr;
static GroupChangedFn g_GroupChanged = nullptr;
static int g_groupOffset = -1;
using MaskChangedFn = void (*)(void* modelState, void* entity, const uint64_t* mask);
static MaskChangedFn g_MaskChanged = nullptr;
static int g_maskOffset = -1;

void ResolveMatGroups(const Section& text, const Section& rdata) {
    // the handler registered as "skeletonMaterialGroupChanged": lea rax,<handler> before it;
    // the handler: mov r8d,[r8]; cmp r8d,[rcx+<m_materialGroup>]
    uint8_t* reg = FindRipRef(text, FindString(rdata, "skeletonMaterialGroupChanged"));
    if (reg) {
        uint8_t* qMin = (static_cast<size_t>(reg - text.start) > 0x60) ? reg - 0x60 : text.start;
        for (uint8_t* q = reg; q >= qMin && !g_GroupChanged; q--) {
            if (InSection(text, q, 7) && q[0] == 0x48 && q[1] == 0x8D && q[2] == 0x05) {
                uint8_t* fn = q + 7 + ReadAt<int32_t>(q, 3);
                if (InSection(text, fn, 10) && fn[0] == 0x45 && fn[1] == 0x8B && fn[2] == 0x00 &&
                    fn[3] == 0x44 && fn[4] == 0x3B && fn[5] == 0x81) {
                    g_GroupChanged = (GroupChangedFn)fn;
                    g_groupOffset = ReadAt<int32_t>(fn, 6);
                }
            }
            if (q == qMin) break;
        }
    }
    if (HMODULE t0 = GetModuleHandleA(OBF_LIT("tier0.dll").c_str()))
        g_MakeToken = GetProc<MakeTokenFn>(t0, OBF_LIT("?Make@CUtlStringToken@@SA?AV1@PEBD@Z").c_str());
    bool ok = g_GroupChanged && g_MakeToken && g_groupOffset > 0 && g_groupOffset < 0x2000;
    if (!ok) g_GroupChanged = nullptr;
    Log("[%c] Style groups: handler %p, m_materialGroup +0x%X, token %p", ok ? '+' : '-', (void*)g_GroupChanged,
        g_groupOffset, (void*)g_MakeToken);
    // the mask's handler: lea rax,<handler> before its name; it begins mov [rsp+8],rbx;
    // mov [rsp+10h],rsi; push rdi; sub rsp,20h; mov rax,[r8]; mov rdi,r8;
    // mov [rcx+<raw>],rax; mov rsi,rdx; mov rax,[r8]; mov rbx,rcx; cmp [rcx+<mask>],rax
    static const uint8_t kMask[] = {0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x74, 0x24, 0x10, 0x57, 0x48,
                                    0x83, 0xEC, 0x20, 0x49, 0x8B, 0x00, 0x49, 0x8B, 0xF8, 0x48, 0x89, 0x81};
    static const uint8_t kMask2[] = {0x48, 0x8B, 0xF2, 0x49, 0x8B, 0x00, 0x48, 0x8B, 0xD9, 0x48, 0x39, 0x81};
    uint8_t* maskReg = FindRipRef(text, FindString(rdata, "skeletonMeshGroupMaskChanged"));
    if (maskReg) {
        uint8_t* qMin = (static_cast<size_t>(maskReg - text.start) > 0x60) ? maskReg - 0x60 : text.start;
        for (uint8_t* q = maskReg; q >= qMin && !g_MaskChanged; q--) {
            if (InSection(text, q, 7) && q[0] == 0x48 && q[1] == 0x8D && q[2] == 0x05) {
                uint8_t* fn = q + 7 + ReadAt<int32_t>(q, 3);
                if (InSection(text, fn, 0x40) &&
                    memcmp(fn, kMask, sizeof kMask) == 0 && memcmp(fn + 28, kMask2, sizeof kMask2) == 0) {
                    g_MaskChanged = (MaskChangedFn)fn;
                    g_maskOffset = ReadAt<int32_t>(fn, 40);
                }
            }
            if (q == qMin) break;
        }
    }
    if (g_maskOffset <= 0 || g_maskOffset >= 0x1000) g_MaskChanged = nullptr;
    Log("[%c] Style meshes: handler %p, m_MeshGroupMask +0x%X (model state +0x%X)", g_MaskChanged ? '+' : '-',
        (void*)g_MaskChanged, g_maskOffset, g_ih.modelState);
}


// Main thread, every glow tick (a few times a second at most)
void MatGroupTick(bool force) {
    if ((!g_GroupChanged && !g_MaskChanged) || !g_itemHostsReady || !g_entityList) return;
    bool hasQuickPicks = false;
    if (g_inMenu || g_preGame) {
        SharedLock lock(g_quickLock);
        hasQuickPicks = !g_quickPicks.empty();
    }
    static ULONGLONG last = 0;
    ULONGLONG now = GetTickCount64();
    if (!force && now - last < (hasQuickPicks ? 30 : 200)) return;
    last = now;
    std::unordered_map<std::string, std::string> quickGroups;
    if (g_inMenu || g_preGame) {
        SharedLock lock(g_quickLock);
        hasQuickPicks = !g_quickPicks.empty();
        if (hasQuickPicks) {
            std::unordered_map<int, int> bodyStyle;
            for (const auto& kv : g_quickPicks) {
                const QuickPick& p = kv.second;
                if (p.item.body && !p.item.restoreAccount && p.style > bodyStyle[p.item.hero])
                    bodyStyle[p.item.hero] = p.style;
            }
            std::unordered_map<std::string, std::pair<int, int>> assetMatch;
            for (const auto& kv : g_quickPicks) {
                const QuickPick& p = kv.second;
                int s = p.item.restoreAccount ? p.displayStyle : p.style;
                for (const auto& asset : p.item.assets) {
                    auto it = assetMatch.find(asset);
                    if (it == assetMatch.end()) {
                        assetMatch.emplace(asset, std::make_pair(p.item.hero, s));
                    } else {
                        it->second.first = p.item.hero;
                        if (s > it->second.second) it->second.second = s;
                    }
                }
            }
            for (const auto& am : assetMatch) {
                int s = am.second.second;
                if (s == 0) {
                    auto bs = bodyStyle.find(am.second.first);
                    if (bs != bodyStyle.end() && bs->second > s) s = bs->second;
                }
                quickGroups.emplace(am.first, s > 0 ? std::to_string(s) : std::string());
            }
        }
    }
    std::unordered_map<std::string, std::string> groups;
    std::unordered_map<std::string, MeshMask> masks;
    {
        SharedLock lock(g_glowsLock);
        if (g_GroupChanged) groups = g_matGroups;
        if (g_MaskChanged) masks = g_meshMasks;
    }
    // models given a mask: choice 0 again when they leave
    static std::map<std::string, MeshMask> appliedMasks;
    static BoundedStringSet logged(512);
    static BoundedStringSet loggedGroup(512);
    static BoundedStringSet told(512);
    // Source 2 ignores token 0 on active scene objects; restore saved token or "default" (0x75de364e).
    struct GroupedModel {
        std::string model;
        uint32_t orig = 0;
    };
    static std::unordered_map<uint32_t, GroupedModel> grouped;
    if (groups.empty() && grouped.empty() && masks.empty() && appliedMasks.empty() && !hasQuickPicks) return;
    static std::unordered_map<std::string, uint32_t> tokens;
    auto tokenFor = [&](const std::string& name) -> uint32_t {
        auto tk = tokens.find(name);
        if (tk == tokens.end()) {
            uint32_t tok = 0;
            g_MakeToken(&tok, name.c_str());
            tk = tokens.emplace(name, tok).first;
        }
        return tk->second;
    };

    struct MatWork {
        int index;
        uint32_t handle;
        const uint8_t* ent;
        const uint8_t* node;
        std::string key;
        std::string wantGroup;
        bool quickOwned;
        bool mine;
    };
    std::set<uint32_t> seen;
    std::vector<MatWork> pending;
    {
        // Acquire `g_rulesLock` once outside the entity loop; apply changes and log only after release.
        SharedLock lock(g_rulesLock);
        ForEachWorldModel([&](int index, uint32_t handle, const uint8_t* ent, const uint8_t* node, const std::string& model) {
            seen.insert(handle);
            std::string quickGroup;
            bool quickOwned = false;
            if (hasQuickPicks) {
                std::string clean = model.compare(0, kOwnPrefixLen, OwnPrefix()) == 0 ? model.substr(kOwnPrefixLen) : model;
                auto qi = quickGroups.find(clean);
                if (qi != quickGroups.end()) {
                    quickOwned = true;
                    quickGroup = qi->second;
                }
            }
            // the model the file holds: the swap table's replacement of it
            std::string key = model;
            if (!quickOwned) {
                if (const std::string* to = RuleFor(*g_rules, model)) key = *to;
            }
            std::string wantGroup;
            if (quickOwned) {
                wantGroup = quickGroup;
            } else {
                auto g = groups.find(key);
                if (g == groups.end()) {
                    std::string uncombined = UncombinedName(key);
                    if (uncombined != key) {
                        auto ug = groups.find(uncombined);
                        if (ug != groups.end()) { key = uncombined; g = ug; }
                    }
                }
                if (g != groups.end()) wantGroup = g->second;
            }
            auto gr = grouped.find(handle);
            bool modelChanged = gr != grouped.end() && gr->second.model != key;
            bool matWork = !wantGroup.empty() || gr != grouped.end();
            bool maskWork = !quickOwned && (masks.count(key) || appliedMasks.count(key));
            if (!modelChanged && !matWork && !maskWork) return;
            bool mine = true;
            if (!g_inMenu && index < 0x4000) {
                const uint8_t* parentNode = ReadAt<const uint8_t*>(node, g_ih.parent);
                const uint8_t* holderEnt = PlausiblePtr(parentNode) ? ReadAt<const uint8_t*>(parentNode, g_ih.owner) : ent;
                int holder = PlausiblePtr(parentNode) ? EntityIndexOf(holderEnt) : index;
                mine = PlausiblePtr(holderEnt) && IsLocalHeroNpc(holderEnt, holder);
            }
            pending.push_back({index, handle, ent, node, std::move(key), std::move(wantGroup), quickOwned, mine});
        });
    }

    std::vector<std::string> masksToErase;
    for (const auto& item : pending) {
        if (!EntityRefCurrent({(void*)item.ent, item.handle})) continue;
        const uint8_t* curNode = nullptr;
        if (ModelOf(item.ent, &curNode).empty() || curNode != item.node) continue;
        auto gr = grouped.find(item.handle);
        if (gr != grouped.end() && gr->second.model != item.key) {
            if (item.wantGroup.empty() && g_GroupChanged) {
                uint32_t resetTok = gr->second.orig ? gr->second.orig : tokenFor("default");
                uint32_t cur = ReadAt<uint32_t>(item.node, g_groupOffset);
                if (cur != resetTok) {
                    g_GroupChanged((void*)item.node, nullptr, &resetTok);
                    Log("[*] Style: entity %d now %s (was %s): group %08x -> %08x (default)", item.index, item.key.c_str(),
                        gr->second.model.c_str(), cur, resetTok);
                }
            }
            grouped.erase(gr);
            gr = grouped.end();
        }
        auto mk = masks.find(item.key);
        auto am = appliedMasks.find(item.key);
        bool matWork = !item.wantGroup.empty() || gr != grouped.end();
        bool maskWork = !item.quickOwned && (mk != masks.end() || am != appliedMasks.end());
        if (!matWork && !maskWork) continue;
        if (!item.mine) continue;
        if (maskWork) {
            uint8_t* state = (uint8_t*)item.node + g_ih.modelState;
            uint64_t cur = ReadAt<uint64_t>(state, g_maskOffset);
            uint64_t want = mk != masks.end() ? (cur & ~mk->second.clear) | mk->second.set
                                              : (cur & ~am->second.clear) | am->second.reset;
            if (cur != want) {
                g_MaskChanged(state, (void*)item.ent, &want);
                uint64_t after = ReadAt<uint64_t>(state, g_maskOffset);
                char tag[32];
                snprintf(tag, sizeof tag, "|%llx", (unsigned long long)want);
                if (logged.Insert(item.key + tag))
                    Log("[*] Style: %s mesh mask %llx -> %llx (now %llx)", item.key.c_str(), (unsigned long long)cur,
                        (unsigned long long)want, (unsigned long long)after);
            }
            if (mk != masks.end()) appliedMasks[item.key] = mk->second;
            else masksToErase.push_back(item.key);
        }
        if (!matWork || !g_GroupChanged) continue;
        uint32_t want = !item.wantGroup.empty()
            ? tokenFor(item.wantGroup)
            : ((gr != grouped.end() && gr->second.orig) ? gr->second.orig : tokenFor("default"));
        uint32_t cur = ReadAt<uint32_t>(item.node, g_groupOffset);
        if (!item.wantGroup.empty()) {
            if (gr == grouped.end()) {
                uint32_t orig = (cur != 0 && cur != want) ? cur : tokenFor("default");
                grouped[item.handle] = {item.key, orig};
            } else {
                gr->second.model = item.key;
            }
        } else if (gr != grouped.end()) {
            grouped.erase(gr);
        }
        if (cur == want) continue;
        g_GroupChanged((void*)item.node, nullptr, &want);
        {
            uint32_t after = ReadAt<uint32_t>(item.node, g_groupOffset);
            char tag[64];
            snprintf(tag, sizeof tag, "|%08x|%08x", cur, want);
            if (told.Insert(item.key + tag))
                Log("[*] Style: %s group %08x -> %08x (%s), now %08x", item.key.c_str(), cur, want,
                    !item.wantGroup.empty() ? item.wantGroup.c_str() : "default", after);
        }
        if (!item.wantGroup.empty() && loggedGroup.Insert(item.key))
            Log("[*] Style: %s gets material group %s", item.key.c_str(), item.wantGroup.c_str());
    }
    for (const auto& k : masksToErase) {
        if (!masks.count(k)) appliedMasks.erase(k);
    }
    for (auto it = grouped.begin(); it != grouped.end();) it = seen.count(it->first) ? std::next(it) : grouped.erase(it);
}

// --- Prismatic gems (m_colorGemColor / ApplyGem / ComputeGem) ---
using ApplyGemFn = void (*)(void* npc, int fx, const uint32_t* skip);
static ApplyGemFn g_OrigApplyGem = nullptr;
static int g_gemOffset = -1, g_hasGemOffset = -1;
struct GemFx { const void* npc; int fx; bool hasSkip; uint32_t skip; };
static std::vector<GemFx> g_gemFx;
static std::unordered_map<const void*, uint32_t> g_gemWant;  // hero -> its colour, from GemTick
static SRWLOCK g_gemLock = SRWLOCK_INIT;
static std::atomic<LONG> g_gemResetGen{0};

bool GemFor(const uint8_t* ent, uint32_t& color, std::string* keyOut) {
    const uint8_t* node = nullptr;
    std::string model = ModelOf(ent, &node);
    if (model.empty()) return false;
    std::string swapped;
    {
        SharedLock lock(g_rulesLock);
        if (const std::string* to = RuleFor(*g_rules, model)) swapped = *to;
    }
    bool found = false;
    std::string key;
    {
        SharedLock lock(g_glowsLock);
        auto g = g_gems.find(model);
        if (g == g_gems.end() && !swapped.empty()) g = g_gems.find(swapped);
        if (g != g_gems.end()) {
            color = g->second;
            key = g->first;
            found = true;
        }
    }
    if (!found) return false;
    if (!g_inMenu) {
        int index = EntityIndexOf(ent);
        if (index >= 0 && index < 0x4000) {
            int owner = (int)(ReadAt<uint32_t>(ent, g_ih.ownerEntity) & 0x7fff);
            if (!(g_heroIndex > 0 && (index == g_heroIndex || owner == g_heroIndex))) return false;
        }
    }
    if (keyOut) *keyOut = key;
    return true;
}

bool EntityNativeGem(const uint8_t* ent, uint32_t& color) {
    if (!PlausiblePtr(ent) || g_gemOffset <= 0 || g_hasGemOffset <= 0) return false;
    static std::unordered_map<const void*, bool> npcs;
    static SRWLOCK npcLock = SRWLOCK_INIT;
    if (!CachedIsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs, npcLock)) return false;
    if (!ReadAt<uint8_t>(ent, g_hasGemOffset)) return false;
    uint32_t gc = ReadAt<uint32_t>(ent, g_gemOffset);
    if ((gc & 0x00FFFFFFu) == 0) return false;
    color = gc;
    return true;
}

using ComputeGemFn = bool (*)(void* npc, uint32_t* out);
static ComputeGemFn g_OrigComputeGem = nullptr;

static bool HookedComputeGem(void* npc, uint32_t* out) {
    bool has = g_OrigComputeGem(npc, out);
    uint32_t c = 0;
    if (g_itemHostsReady && out && GemFor((const uint8_t*)npc, c)) {
        *out = c;
        return true;
    }
    return has;
}

static void HookedApplyGem(void* npc, int fx, const uint32_t* skip) {
    uint32_t wantColor = 0;
    bool hasWant = false;
    {
        UniqueLock lock(g_gemLock);
        if (g_gemFx.size() >= 4096) g_gemFx.erase(g_gemFx.begin(), g_gemFx.begin() + 1024);
        g_gemFx.push_back({npc, fx, skip != nullptr, skip ? *skip : 0u});
        auto w = g_gemWant.find(npc);
        if (w != g_gemWant.end()) {
            wantColor = w->second;
            hasWant = true;
        }
    }
    if (g_itemHostsReady && GemFor((const uint8_t*)npc, wantColor)) {
        hasWant = true;
    }
    if (hasWant && PlausiblePtr(npc) && g_gemOffset > 0 && g_hasGemOffset > 0) {
        WriteAt<uint32_t>(npc, g_gemOffset, wantColor);
        WriteAt<uint8_t>(npc, g_hasGemOffset, 1);
    }
    g_OrigApplyGem(npc, fx, skip);
}

void ResolveGems(const Section& text, const Section& rdata, const Section& data) {
    SchemaField want[] = {
        {"C_DOTA_BaseNPC", "m_colorGemColor", &g_gemOffset},
        {"C_DOTA_BaseNPC", "m_bHasColorGem", &g_hasGemOffset},
    };
    ReadSchemaOffsets(rdata, data, want, sizeof(want) / sizeof(want[0]));
    uint8_t* fn = nullptr;
    if (g_gemOffset > 0 && g_hasGemOffset > 0) {
        // mov [rsp+10h],rbx; mov [rsp+18h],rsi; push rdi; sub rsp,60h; mov ebx,[rcx+<colour>];
        // mov edi,edx; ...; cmp byte [rcx+<has gem>],0
        uint8_t sig[23] = {0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57, 0x48,
                           0x83, 0xEC, 0x60, 0x8B, 0x99, 0, 0, 0, 0, 0x8B, 0xFA};
        WriteAt<int32_t>(sig, 17, g_gemOffset);
        for (size_t i = 0; i + sizeof sig + 0x40 <= text.size && !fn; i++) {
            uint8_t* p = text.start + i;
            if (memcmp(p, sig, sizeof sig) != 0) continue;
            for (uint8_t* q = p + sizeof sig; q < p + sizeof sig + 0x30; q++)
                if (q[0] == 0x80 && q[1] == 0xB9 && ReadAt<int32_t>(q, 2) == g_hasGemOffset && q[6] == 0) { fn = p; break; }
        }
    }
    // the first 15 bytes (to sub rsp) have no RIP-relative instructions
    bool ok = fn && InstallHook(fn, (void*)HookedApplyGem, (void**)&g_OrigApplyGem);
    if (!ok) g_OrigApplyGem = nullptr;
    Log("[%c] Gems: effect colouring %p, m_colorGemColor +0x%X, m_bHasColorGem +0x%X", ok ? '+' : '-', (void*)fn,
        g_gemOffset, g_hasGemOffset);
    // the colour worked out from the items: lea rdx,[reg+<colour>]; mov rcx,reg; call <it>;
    // mov [reg+<has gem>],al. It begins mov [rsp+10h],rbx; mov [rsp+18h],rbp; mov [rsp+20h],rsi
    static const uint8_t kCompute[] = {0x48, 0x89, 0x5C, 0x24, 0x10, 0x48, 0x89, 0x6C, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20};
    uint8_t* compute = nullptr;
    for (size_t i = 0; ok && i + 0x20 <= text.size && !compute; i++) {
        uint8_t* q = text.start + i;
        if ((q[0] & 0xFB) != 0x48 || q[1] != 0x8D || (q[2] & 0xF8) != 0x90 || ReadAt<int32_t>(q, 3) != g_gemOffset) continue;
        for (uint8_t* c = q + 7; c < q + 7 + 6; c++) {
            if (*c != 0xE8 || c[5] != 0x88 || (c[6] & 0xF8) != 0x80 || ReadAt<int32_t>(c, 7) != g_hasGemOffset) continue;
            uint8_t* fn2 = c + 5 + ReadAt<int32_t>(c, 1);
            if (fn2 >= text.start && fn2 + 0x40 <= text.start + text.size && memcmp(fn2, kCompute, sizeof kCompute) == 0) compute = fn2;
            break;
        }
    }
    bool ok2 = compute && InstallHook(compute, (void*)HookedComputeGem, (void**)&g_OrigComputeGem);
    if (!ok2) g_OrigComputeGem = nullptr;
    Log("[%c] Gems: hero colour from its items %p", ok2 ? '+' : '-', (void*)compute);
}

// Main thread, every glow tick
void GemTick() {
    if (!g_OrigApplyGem || !g_itemHostsReady || !g_entityList) return;
    static ULONGLONG last = 0;
    ULONGLONG now = GetTickCount64();
    if (now - last < 200) return;
    last = now;
    std::unordered_map<std::string, uint32_t> gems;
    {
        SharedLock lock(g_glowsLock);
        gems = g_gems;
    }
    // heroes given a colour: their own (put back when it leaves), the one their effects show
    struct Given { uint32_t color; uint8_t has; uint32_t shown; };
    static std::unordered_map<const void*, Given> given;
    static LONG lastResetGen = 0;
    const LONG curResetGen = g_gemResetGen.load(std::memory_order_acquire);
    if (curResetGen != lastResetGen) {
        given.clear();
        lastResetGen = curResetGen;
    }
    static std::unordered_map<const void*, bool> npcs;
    static BoundedStringSet logged(512);
    if (gems.empty() && given.empty()) return;
    std::unordered_map<const void*, uint32_t> want;
    std::vector<std::pair<EntityRef, uint32_t>> recolor;  // hero, the colour for its effects
    std::set<const void*> alive;  // every entity in the list (a hero's model may be loading)
    ForEachWorldEntity([&](int, uint32_t handle, const uint8_t* ent) {
        alive.insert(ent);
        if (!IsA(ent, ".?AVC_DOTA_BaseNPC@@", npcs)) return;
        uint32_t pick = 0;
        std::string key;
        bool ours = GemFor(ent, pick, &key);
        auto g = ours ? gems.find(key) : gems.end();
        uint8_t* npc = (uint8_t*)ent;
        const uint32_t curColor = ReadAt<uint32_t>(npc, g_gemOffset);
        const uint8_t curHas = ReadAt<uint8_t>(npc, g_hasGemOffset);
        auto gv = given.find(ent);
        if (g != gems.end() && ours) {
            want[ent] = g->second;
            if (gv == given.end()) gv = given.emplace(ent, Given{curColor, curHas, curHas ? curColor : 0u}).first;
            // the game works it out again when the hero's items change: ours again
            if (curColor != g->second || !curHas) {
                WriteAt<uint32_t>(npc, g_gemOffset, g->second);
                WriteAt<uint8_t>(npc, g_hasGemOffset, 1);
            }
            if (gv->second.shown != g->second) {
                gv->second.shown = g->second;
                recolor.push_back({{(void*)npc, handle}, g->second});
                char tag[96];
                snprintf(tag, sizeof tag, "|%08x", g->second);
                if (logged.Insert(g->first + tag))
                    Log("[*] Gem: %s gets colour %02X%02X%02X", g->first.c_str(), g->second & 0xFF,
                        (g->second >> 8) & 0xFF, (g->second >> 16) & 0xFF);
            }
        } else if (gv != given.end()) {
            // Recompute the hero's real equipped gem color via the unhooked engine function
            // because HookedComputeGem may have already overwritten m_colorGemColor before GemTick ran.
            uint32_t origColor = gv->second.color;
            uint8_t origHas = gv->second.has;
            if (g_OrigComputeGem) {
                uint32_t computed = 0;
                origHas = g_OrigComputeGem(npc, &computed) ? 1 : 0;
                origColor = origHas ? computed : 0u;
            }
            WriteAt<uint32_t>(npc, g_gemOffset, origColor);
            WriteAt<uint8_t>(npc, g_hasGemOffset, origHas);
            recolor.push_back({{(void*)npc, handle}, origColor});
            given.erase(gv);
        }
    });
    for (auto it = given.begin(); it != given.end();) it = alive.count(it->first) ? std::next(it) : given.erase(it);
    std::vector<GemFx> fx;
    {
        UniqueLock lock(g_gemLock);
        g_gemWant.swap(want);
        g_gemFx.erase(std::remove_if(g_gemFx.begin(), g_gemFx.end(), [&](const GemFx& f) { return !alive.count(f.npc); }),
                      g_gemFx.end());
        if (!recolor.empty()) fx = g_gemFx;
    }
    for (auto& [ref, c] : recolor) {
        if (!EntityRefCurrent(ref)) continue;
        void* npc = ref.ent;
        int n = 0;
        for (auto& f : fx)
            if (f.npc == npc) {
                g_OrigApplyGem(npc, f.fx, f.hasSkip ? &f.skip : nullptr);
                n++;
            }
        if (n) Log("[*] Gem: %d effects of %p coloured %02X%02X%02X", n, npc, c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF);
        if (g_refreshVisualsSlot > 0 && EntityRefCurrent(ref)) {
            using RefreshFn = void (*)(void* npc);
            ReadAt<RefreshFn*>(npc, 0)[g_refreshVisualsSlot / 8](npc);
            InvalidateTickScan();
        }
    }
}



void TrackGemEffect(void* npc, int32_t fx) {
    if (!g_OrigApplyGem || !npc || fx < 0) return;
    UniqueLock lock(g_gemLock);
    if (g_gemFx.size() >= 4096) g_gemFx.erase(g_gemFx.begin(), g_gemFx.begin() + 1024);
    g_gemFx.push_back({npc, fx, false, 0u});
}

void OnGameplayMenuChanged(bool) {
    ResetAbilityIconsOnMenuChange();
    g_heroIndex = -1;
    SetHeroUnit({});
    ResetMapVisualsOnMenuChange();
    ResetTauntsOnMenuChange();
    g_gemResetGen.fetch_add(1, std::memory_order_acq_rel);
    {
        UniqueLock lock(g_gemLock);
        g_gemFx.clear();
        g_gemWant.clear();
    }
}

}  // namespace dsl