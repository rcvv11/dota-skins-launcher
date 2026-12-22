#pragma once

#include "types.h"

namespace dsl {

// --- item_hosts.cpp / particles.cpp / live_models.cpp / attack_fx.cpp ---
DWORD WINAPI ResolveItemHosts(LPVOID);
void RefreshItemHosts(bool force = false);
void MaybeSendItemHosts(int kind);
void ClearQuickParticles(bool onlyPresetGlows = false);
void ClearMatchEffects();
void ReleaseLiveBindings();
void ReleaseMatchParticleBindings();
void MatchParticlePreloadTick();
void PreloadPersonaModels();
bool IsLiveResident(const std::string& model);
bool IsLocalHeroNpc(const uint8_t* ent, int index);
std::string UncombinedName(const std::string& m);
void LiveModelTick();
void StyleTick();
void MatchGlowTick();
void AttackFxTick();
void ResetParticlesLoopState(int kind);
void OnParticlesMenuChanged(bool inMenu);
void RunWorldTick(int kind);
void ResolveParticles(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void ResolveProjectiles(const Section& text, const Section& rdata);

// --- taunts.cpp ---
void ResolveTaunts();
void ResolveStances(const Section& text, const Section& rdata, const Section& data);
void SetTextInputState(int kind, bool blocked);
void StartTaunt();
void MaybeTaunt();
void ResetTauntsOnMenuChange();

// --- ability_icons.cpp ---
void ResolveAbilityIcons(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void ResolveUiState(const uint8_t* base, const Section& text, const Section& rdata, const Section& data);
void MaybeRefreshAbilityIcons(int kind);
void SetLocalNpc(const char* v);
void SetLocalHero(const char* v);
void ResetAbilityIconsOnMenuChange();

// --- map_visuals.cpp ---
void ResolveTerrainAndHud(const Section& text);
void ResolveShaders(const Section& text);
void ResolveWeather(HMODULE cl, const Section& text, const Section& rdata);
void HudSkinTick();
void ShaderTick();
void WeatherTick();
void ResetMapVisualsOnMenuChange();

// --- gameplay.cpp ---
void ResolveMatGroups(const Section& text, const Section& rdata);
void ResolveGems(const Section& text, const Section& rdata, const Section& data);
void MatGroupTick(bool force = false);
void GemTick();
bool GemFor(const uint8_t* ent, uint32_t& color, std::string* keyOut = nullptr);
bool EntityNativeGem(const uint8_t* ent, uint32_t& color);
void TrackGemEffect(void* npc, int32_t fx);
void OnGameplayMenuChanged(bool inMenu);

}  // namespace dsl
