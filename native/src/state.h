#pragma once

// ============================================================================
// Umbrella header for `dsl` shared state, split by subsystem under `state/`.
//
// Lock hierarchy (always acquire in this top-to-bottom order when nesting):
//   1. g_personaLock -> g_personaTableLock
//   2. g_rulesLock
//   3. g_glowsLock
//   4. g_quickLock
//   5. g_tauntLock
//   6. g_abilityIconsLock
//   7. g_internedAbilityIcons
//   8. g_loadedAsLock / g_preloadLock / g_equipsLock / g_liveResident /
//      g_matchBindingSwaps / g_gemLock / g_itemViewsLock
// Inventory subsystem (independent hierarchy):
//   g_injectLock -> g_soNotifyLock -> g_typeCacheLock -> g_invLock
// ============================================================================

#include "state/types.h"
#include "state/config.h"
#include "state/resources.h"
#include "state/world.h"
#include "state/loadout.h"
#include "state/visuals.h"
#include "state/panorama.h"
