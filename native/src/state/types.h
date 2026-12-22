#pragma once

#include "../common.h"
#include "../gc_proto.h"
#include "../offsets.h"

#include <atomic>
#include <map>
#include <set>
#include <string>
#include <unordered_map>
#include <vector>

namespace dsl {

enum RuleMode { kRuleAlways, kRuleMatch, kRuleMenu, kRuleAccount };
enum LoopKind { kDash = 0, kHud = 1 };
enum ShaderKind { kShaderMap = 0, kShaderPortrait = 1, kShaderPost = 2, kShaderKinds = 3 };
enum class AbilityIconDecision { KeepOrig, ForceDefault, Custom };

struct Rules {
    std::unordered_map<std::string, std::string> replacements;
    std::unordered_map<std::string, std::vector<std::string>> heroes;
    std::vector<std::string> hiddenPrefixes;
    std::set<std::string> keep;
    std::unordered_map<std::string, std::string> matchReplacements;
    std::unordered_map<std::string, std::vector<std::string>> matchHeroes;
    std::set<std::string> menuOnly;
    std::unordered_map<std::string, std::string> accountReplacements;
    std::unordered_map<std::string, std::vector<std::string>> accountHeroes;
    std::unordered_map<std::string, std::unordered_map<int, std::string>> wearableModels;
    bool hasOtherExt = false;
    uint64_t epoch = 0;
};

struct QuickDef {
    int def = 0;
    int hero = 0;
    std::string npc;
    std::string slot;
    std::set<std::string> assets;
    bool restoreAccount = false;
    bool body = false;
};

struct QuickPick {
    QuickDef item;
    int slot = -1;
    int style = 0;
    void* view = nullptr;
    ULONGLONG at = 0;
    int displayDef = 0;
    int displayStyle = 0;
    bool rebuildScene = false;
    int previousDef = 0;
};

struct QuickRequest {
    ULONGLONG at = 0;
    std::string payload;
};

struct GlowCp {
    int cp = 0;
    int attach = 1;
    std::string att;
    float vec[3] = {0.f, 0.f, 0.f};
    bool world = false;
    bool parent = false;
};

struct GlowDef {
    std::string npc;
    std::string fx;
    std::string item;
    std::vector<GlowCp> cps;
    std::vector<std::string> parts;
    bool hasParts = false;
    int place = 0;
};

struct MeshMask {
    uint64_t clear = 0;
    uint64_t set = 0;
    uint64_t reset = 0;
};

struct PrismRgb {
    uint8_t r = 0;
    uint8_t g = 0;
    uint8_t b = 0;
    bool operator==(const PrismRgb& o) const { return r == o.r && g == o.g && b == o.b; }
};

struct PersonaDef {
    int hero = 0;
    int def = 0;
    std::string npc;
    int classic = 0;
    bool operator==(const PersonaDef& o) const {
        return hero == o.hero && def == o.def && npc == o.npc && classic == o.classic;
    }
};

struct PersonaPick {
    bool on = false;
    ULONGLONG at = 0;
};

struct WearItem {
    int hero = 0;
    std::string npc;
    std::string slot;
    int def = 0;
    int style = 0;
    bool ownGlows = false;
    bool operator==(const WearItem& o) const {
        return hero == o.hero && npc == o.npc && slot == o.slot &&
               def == o.def && style == o.style && ownGlows == o.ownGlows;
    }
};

struct BodySlot {
    int hero = 0;
    std::string slot;
    int classic = 0;
    std::set<int> bodies;
    bool operator==(const BodySlot& o) const {
        return hero == o.hero && slot == o.slot && classic == o.classic && bodies == o.bodies;
    }
};

struct ActMod {
    std::string npc;
    int hero = 0;
    std::string mod;
    bool persona = false;
    bool operator==(const ActMod& o) const {
        return npc == o.npc && hero == o.hero && mod == o.mod && persona == o.persona;
    }
};

struct EquipEvent {
    ULONGLONG tick = 0;
    uint32_t cls = 0;
    ULONGLONG from = 0;
    uint32_t def = 0;
    std::string labels;
};

struct Section {
    uint8_t* start = nullptr;
    size_t size = 0;
};

struct SchemaField {
    const char* cls;
    const char* field;
    int* out;
};

struct ItemHostOffsets {
    int body = -1;
    int sceneNode = -1;
    int skeleton = -1;
    int modelState = -1;
    int modelName = -1;
    int modelHandle = -1;
    int parent = -1;
    int owner = -1;
    int entity = -1;
    int ownerEntity = -1;
    int designerName = -1;
    int ownerNpc = -1;
};

struct EntityRef {
    void* ent = nullptr;
    uint32_t handle = 0xFFFFFFFFu;
};

struct ScannedEntity {
    int index = -1;
    uint32_t handle = 0;
    const uint8_t* ent = nullptr;
};

struct ScannedModel {
    int index = -1;
    uint32_t handle = 0;
    const uint8_t* ent = nullptr;
    const uint8_t* node = nullptr;
    std::string model;
};

struct WorldScan {
    std::vector<ScannedEntity> entities;
    std::vector<ScannedModel> models;
    bool entitiesValid = false;
    bool modelsValid = false;
};

struct ModelRef {
    EntityRef entity;
    const uint8_t* node = nullptr;
    std::string model;
    void* binding = nullptr;
};

struct ItemHost {
    std::string key;
    int index = -1;
    uint32_t handle = 0;
    int parent = -1;
    int owner = -1;
    uint8_t* ent = nullptr;
    ModelRef model;
    EntityRef holder;
};

}  // namespace dsl
