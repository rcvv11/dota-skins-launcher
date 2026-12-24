//! Immutable snapshot of the user's selection for a background job.
use super::Restart;
use crate::{apply::Install, vpk};

pub struct Plan {
    /// Last in-game click included in this snapshot; zero for manual applies.
    pub apply_tick: u64,
    pub install: Install,
    /// Overrides built from the item catalog: game VPK file -> default slot file.
    pub overrides: Vec<crate::extract::Req>,
    /// Items to write into the game's item table (slots with no file to swap).
    pub schema_picks: Vec<crate::schema::Pick>,
    /// Items that cannot be overridden (no model / no default for the slot).
    pub unsupported: Vec<crate::extract::Skip>,
    /// Map items (creeps, towers, wards…), applied from their table visuals.
    pub general: Vec<crate::visuals::ItemRef>,
    /// Hero items: their particle swaps are applied on top of the model.
    pub hero_items: Vec<crate::visuals::HeroItem>,
    /// The preset's emblem: its effect on the hero you play (the DLL; the
    /// selection ring in file mode), its attack effect on that hero's attacks (the DLL).
    pub emblem: Option<crate::visuals::ItemRef>,
    pub dota_exe: String,
    pub launch_args: String,
    /// Close a running Dota first and start it again afterwards.
    pub restart: Restart,
    /// Apply runtime swaps in memory via `changer.dll` (`inject.rs`). Empty-slot
    /// stand-in models still mount a patched `items_game.txt` via `schema_mount.rs`
    /// (`game/dota_local_pack/pak01_dir.vpk`, `gameinfo_branchspecific.gi`, `dota.signatures`).
    pub memory_swap: bool,
    /// File mode mount strategy (`LanguageFolder` = `dota_<lang>/pakNN_dir.vpk`, `GameInfo` = legacy `mod_dir`).
    pub file_mount: crate::config::FileMountMode,
    /// Explicit voice folder override (`""` = auto-detect from `boot.vcfg` / Steam `-language`).
    pub lang_folder: String,
    /// The items the account wears (owned.rs): their files take the preset's too.
    pub owned: std::collections::HashSet<u32>,
    /// The prismatic gems picked per item (gems.rs): the item and the colour's name.
    pub gems: Vec<(crate::visuals::HeroItem, String)>,
    /// Active kinetic gems for worn hero items (or hero-level fallback): `(hero display name, kinetic id)`.
    pub kinetic_gems: Vec<(String, u32)>,
    /// Active kinetic gems keyed by specific worn item def: `(def, kinetic ids)`.
    pub kinetic_item_gems: Vec<(u32, Vec<u32>)>,
    /// Active ethereal / unusual effect gems (hero- or item/slot-attached).
    pub ethereal_gems: Vec<crate::gems::ChosenEthereal>,
    /// Items whose swaps are the menu's only (a hero's classic items while the preset has
    /// its persona: Dota's switch shows the classic look at once, a match the persona).
    pub menu_only: std::collections::HashSet<String>,
    /// Explicit per-ability cosmetic effect overrides (independent of worn wearables).
    pub ability_effects: Vec<crate::ability_fx::AbilityEffectPick>,
    /// Shared catalog snapshot (avoids re-reading catalog.json from disk inside `run`).
    pub catalog: std::sync::Arc<crate::catalog::Catalog>,
}

impl Plan {
    /// Builds an install/apply plan for the given preset profile.
    pub fn build(
        config: &crate::config::Config,
        catalog_arc: &std::sync::Arc<crate::catalog::Catalog>,
        assets: &std::path::Path,
        profile: &crate::config::Profile,
        restart: Restart,
    ) -> Self {
        let catalog = catalog_arc.as_ref();
        let persona_extra = crate::catalog::persona_slot_skins(catalog, &profile.persona_items);
        let mut seen_ids: std::collections::HashSet<&str> =
            std::collections::HashSet::with_capacity(profile.skins.len());
        let mut all: Vec<&crate::catalog::Skin> =
            Vec::with_capacity(profile.skins.len() + persona_extra.len());
        for id in &profile.skins {
            if seen_ids.insert(id.as_str()) {
                if let Some(s) = catalog.get(id) {
                    all.push(s);
                }
            }
        }
        all.extend(persona_extra.iter());
        // Active hero view uses persona items when a persona is equipped;
        // classic items stay for menu swaps.
        let chosen = crate::catalog::worn(all.clone());
        let menu_only = crate::catalog::menu_only(&all, &chosen);
        let owned = vpk::game_dir_from_exe(&config.dota_path)
            .map(|d| crate::owned::equipped(&d))
            .unwrap_or_default();
        let (overrides, schema_picks, unsupported) =
            crate::extract::plan(&all, catalog, &config.override_targets, &owned);
        let mut general = crate::visuals::general_items(&chosen);
        let mut hero_items = crate::visuals::hero_items(&chosen);
        crate::visuals::with_siblings(&mut hero_items, catalog, &owned);
        crate::visuals::with_styles(&mut general, &mut hero_items, &profile.styles);
        Self {
            apply_tick: 0,
            install: Install::new(
                &chosen,
                assets,
                crate::config::resolve_mod_dir(config),
                config.pack_vpk,
            ),
            overrides,
            schema_picks,
            unsupported,
            general,
            hero_items,
            emblem: crate::emblem::from_preset(&chosen),
            dota_exe: config.dota_path.clone(),
            launch_args: config.launch_args.clone(),
            restart,
            memory_swap: config.memory_swap,
            file_mount: config.file_mount,
            lang_folder: config.lang_folder.clone(),
            owned,
            gems: crate::gems::chosen(catalog, &profile.gems),
            kinetic_gems: crate::gems::chosen_kinetics(&chosen, &profile.kinetic_gems),
            kinetic_item_gems: crate::gems::chosen_kinetic_items(&chosen, &profile.kinetic_gems),
            ethereal_gems: crate::gems::chosen_ethereals(&chosen, &profile.ethereal_gems),
            menu_only,
            ability_effects: crate::ability_fx::chosen(
                catalog,
                &profile.ability_effects,
                &profile.styles,
            ),
            catalog: std::sync::Arc::clone(catalog_arc),
        }
    }
}
