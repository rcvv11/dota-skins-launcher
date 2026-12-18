use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Catalog {
    #[serde(default)]
    pub skins: Vec<Skin>,
    /// Hero display name -> base models and default wearables (3D preview).
    #[serde(default)]
    pub hero_models: std::collections::HashMap<String, HeroModel>,
    #[serde(skip)]
    by_id: std::collections::HashMap<String, usize>,
    #[serde(skip)]
    by_name_lower: std::collections::HashMap<String, Vec<usize>>,
    #[serde(skip)]
    by_index: std::collections::HashMap<u32, Vec<usize>>,
    #[serde(skip)]
    by_hero: std::collections::HashMap<String, Vec<usize>>,
    #[serde(skip)]
    general_indices: Vec<usize>,
    #[serde(skip)]
    heroes_cache: Vec<String>,
    #[serde(skip)]
    heroes_with_general_cache: Vec<String>,
    #[serde(skip)]
    slots_cache: Vec<String>,
    #[serde(skip)]
    has_general_cache: bool,
    #[serde(skip)]
    indexed: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct HeroModel {
    pub model: String,
    #[serde(default)]
    pub persona_model: Option<String>,
    /// slot -> model of the default item in that slot
    #[serde(default)]
    pub defaults: std::collections::BTreeMap<String, String>,
}

/// Sentinel hero filter for items not bound to any hero.
pub const NO_HERO: &str = "\u{0}general";

/// Slots whose item model is the whole hero body, not a piece worn on it.
pub const BODY_SLOTS: &[&str] = &["hero_base", "costume"];

/// Whether the item replaces the hero's whole body model.
pub fn is_body_slot(slot: &str) -> bool {
    BODY_SLOTS.contains(&slot)
}

/// Persona (alternate hero look) slots: `*_persona_1` and the persona item itself.
pub fn is_persona_slot(slot: &str) -> bool {
    slot.ends_with("_persona_1") || slot == "persona_selector"
}

/// The preset's items as its heroes look: a hero whose persona the preset has wears the
/// persona's items, not its classic ones (those would show on the persona in a match,
/// their effects on it in the menu too).
pub fn worn<'a>(chosen: Vec<&'a Skin>) -> Vec<&'a Skin> {
    let personas: std::collections::HashSet<&str> = chosen
        .iter()
        .filter(|s| s.slot == "persona_selector")
        .flat_map(|s| s.hero_names())
        .collect();
    if personas.is_empty() {
        return chosen;
    }
    chosen
        .into_iter()
        .filter(|s| s.is_general() || is_persona_slot(&s.slot) || !s.hero_names().iter().any(|h| personas.contains(h)))
        .collect()
}

/// The names of the preset's items `worn` left out (a hero's classic items while the
/// preset has its persona): their swaps are kept for the menu's classic look only.
pub fn menu_only(all: &[&Skin], worn: &[&Skin]) -> std::collections::HashSet<String> {
    all.iter()
        .filter(|s| !worn.iter().any(|w| w.id == s.id))
        .map(|s| s.name.clone())
        .collect()
}

/// Player emblems: drawn as particles on the selection ring, not worn as a model.
pub fn is_emblem(slot: &str) -> bool {
    slot == "emblem"
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Skin {
    pub id: String,
    pub name: String,
    /// Display label, e.g. "Axe" or "Axe +2" for multi-hero items.
    #[serde(default)]
    pub hero: String,
    /// Every hero that can wear the item (display names).
    #[serde(default)]
    pub heroes: Vec<String>,
    #[serde(default)]
    pub slot: String,
    #[serde(default)]
    pub rarity: String,
    /// Path relative to the assets folder, e.g. "previews/axe_arcana.png"
    #[serde(default)]
    pub preview: Option<String>,
    /// `image_inventory` from the item schema; resolved against the game's VPK.
    #[serde(default)]
    pub icon: Option<String>,
    /// `model_player` from the schema (e.g. "models/items/pudge/x.vmdl"), for the 3D preview.
    #[serde(default)]
    pub model: Option<String>,
    /// [original, replacement] model swaps applied while the item is worn
    /// (e.g. an arcana replacing the hero body or another slot's model).
    #[serde(default)]
    pub swaps: Vec<[String; 2]>,
    /// Item definition index from the schema; higher means newer.
    #[serde(default)]
    pub index: Option<u32>,
    /// Files copied into the override folder when this skin is applied.
    #[serde(default)]
    pub files: Vec<FileMap>,
    /// Lower-cased text used by the search box (computed on load).
    #[serde(skip)]
    pub search: String,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
pub struct FileMap {
    /// Source, relative to the assets folder (or absolute for attached files).
    pub from: String,
    /// Destination, relative to the override folder. Empty with a `.vpk`
    /// source means "every file inside that VPK".
    pub to: String,
}

/// Key in `Profile::persona_items`: `"{hero}|{persona_slot}"`.
pub fn persona_item_key(hero: &str, persona_slot: &str) -> String {
    format!("{hero}|{persona_slot}")
}

/// Synthetic `Skin` clones for regular items equipped into Automaton/persona slots
/// (`Profile::persona_items`), rewritten to carry the target `*_persona_1` slot
/// and single hero so `worn()`, `extract`, `visuals`, `slot_icons`, and `preview`
/// handle them uniformly.
pub fn persona_slot_skins(
    catalog: &Catalog,
    persona_items: &std::collections::BTreeMap<String, String>,
) -> Vec<Skin> {
    let mut out = Vec::new();
    for (key, id) in persona_items {
        let Some((hero, slot)) = key.rsplit_once('|') else { continue };
        if !is_persona_slot(slot) {
            continue;
        }
        let Some(base) = catalog.get(id) else { continue };
        let mut s = base.clone();
        s.hero = hero.to_string();
        s.heroes = vec![hero.to_string()];
        s.slot = slot.to_string();
        out.push(s);
    }
    out
}

/// Whether `forcer` declares `force_default_item_into_slot_index_when_equipped`
/// targeting `other`'s slot and `other` is NOT an exception itemdef (e.g. Drow
/// Ranger's `Dread Retribution` 19090 vs non-crossbow bows; Legion Commander's
/// `Blades of Voth Domosh` 5810 vs non-dual-blade weapons).
pub fn force_default_conflict(forcer: &Skin, other: &Skin) -> bool {
    let Some(def) = forcer.index else { return false };
    if other.slot.is_empty() {
        return false;
    }
    if let Some(data) = crate::gamedata::cached() {
        if let Some((slot, exceptions)) = data.force_default_slots.get(&def) {
            return other.slot.eq_ignore_ascii_case(slot)
                && !other.index.is_some_and(|d| exceptions.contains(&d));
        }
        return false;
    }
    const FALLBACK: &[(u32, &str, &[u32])] = &[
        (19090, "weapon", &[37144, 34594]),
        (5810, "weapon", &[37140, 33387]),
    ];
    FALLBACK.iter().any(|&(fdef, slot, ex)| {
        fdef == def
            && other.slot.eq_ignore_ascii_case(slot)
            && !other.index.is_some_and(|d| ex.contains(&d))
    })
}

/// Two items conflict when they share a hero and either occupy the same slot
/// or trigger Valve's `force_default_item_into_slot_index_when_equipped` rule.
/// General items (terrain, courier, HUD...) conflict with any other item of the same slot.
pub fn items_conflict(a: &Skin, b: &Skin) -> bool {
    if a.id == b.id || a.slot.is_empty() || b.slot.is_empty() {
        return false;
    }
    let mine = a.hero_names();
    let theirs = b.hero_names();
    if mine.is_empty() {
        return theirs.is_empty() && a.slot == b.slot;
    }
    if !theirs.iter().any(|h| mine.contains(h)) {
        return false;
    }
    a.slot == b.slot || force_default_conflict(a, b) || force_default_conflict(b, a)
}

impl Skin {
    /// Heroes for filtering: the explicit list, or the single `hero` label.
    pub fn hero_names(&self) -> Vec<&str> {
        if !self.heroes.is_empty() {
            self.heroes.iter().map(String::as_str).collect()
        } else if !self.hero.is_empty() && self.hero != "—" {
            vec![self.hero.as_str()]
        } else {
            Vec::new()
        }
    }

    pub fn fits_hero(&self, hero: &str) -> bool {
        self.hero_names().iter().any(|h| *h == hero)
    }

    /// Two items conflict when they share a slot (or a `force_default` rule) and a hero.
    /// General items (terrain, courier, HUD...) conflict with any other item of the same slot.
    pub fn conflicts_with(&self, other: &Skin) -> bool {
        items_conflict(self, other)
    }

    pub fn is_general(&self) -> bool {
        self.hero_names().is_empty()
    }
}

impl Catalog {
    pub fn load(assets: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(assets.join("catalog.json"))
            .map_err(|e| format!("cannot read catalog.json: {e}"))?;
        let mut catalog: Catalog =
            serde_json::from_str(&raw).map_err(|e| format!("invalid catalog.json: {e}"))?;
        if !catalog.skins.iter().any(|s| s.slot == "river_vial") {
            const VIALS: &[(u32, &str, &str)] = &[
                (17022, "River Vial: Chrome", "econ/tools/rivervial_magic"),
                (17023, "River Vial: Dry", "econ/tools/rivervial_dry"),
                (17024, "River Vial: Slime", "econ/tools/rivervial_slime"),
                (17025, "River Vial: Oil", "econ/tools/rivervial_oilslick"),
                (17026, "River Vial: Electric", "econ/tools/rivervial_electric"),
                (17027, "River Vial: Potion", "econ/tools/rivervial_potion"),
                (17047, "River Vial: Blood", "econ/tools/rivervial_blood"),
            ];
            for &(index, name, icon) in VIALS {
                catalog.skins.push(Skin {
                    id: name.to_string(),
                    name: name.to_string(),
                    hero: String::new(),
                    heroes: Vec::new(),
                    slot: "river_vial".to_string(),
                    rarity: "mythical".to_string(),
                    icon: Some(icon.to_string()),
                    index: Some(index),
                    ..Skin::default()
                });
            }
        }
        for skin in &mut catalog.skins {
            if skin.rarity.is_empty() {
                skin.rarity = "common".into();
            }
            skin.rarity.make_ascii_lowercase();
        }
        catalog.rebuild_index();
        catalog.rebuild_localized();
        Ok(catalog)
    }

    /// Recomputes localized search text and sorted slot names after a UI language change.
    pub fn rebuild_localized(&mut self) {
        for skin in &mut self.skins {
            skin.search = format!(
                "{} {} {} {} {}",
                skin.name,
                skin.hero,
                skin.heroes.join(" "),
                slot_label(&skin.slot),
                skin.id
            )
            .to_lowercase();
        }
        self.slots_cache.sort_by(|a, b| slot_label(a).cmp(&slot_label(b)));
    }

    pub fn rebuild_index(&mut self) {
        self.by_id.clear();
        self.by_id.reserve(self.skins.len());
        self.by_name_lower.clear();
        self.by_name_lower.reserve(self.skins.len());
        self.by_index.clear();
        self.by_index.reserve(self.skins.len());
        self.by_hero.clear();
        self.general_indices.clear();
        let mut heroes: Vec<String> = Vec::new();
        let mut slots: Vec<String> = Vec::new();
        let mut has_general = false;
        for (i, s) in self.skins.iter().enumerate() {
            self.by_id.entry(s.id.clone()).or_insert(i);
            let name_key = s.name.trim().to_lowercase();
            if !name_key.is_empty() {
                self.by_name_lower.entry(name_key).or_default().push(i);
            }
            if let Some(def) = s.index {
                self.by_index.entry(def).or_default().push(i);
            }
            let names = s.hero_names();
            if names.is_empty() {
                has_general = true;
                self.general_indices.push(i);
            } else {
                for h in names {
                    self.by_hero.entry(h.to_string()).or_default().push(i);
                    heroes.push(h.to_string());
                }
            }
            if !s.slot.is_empty() {
                slots.push(s.slot.clone());
            }
        }
        heroes.sort();
        heroes.dedup();
        slots.sort_by(|a, b| slot_label(a).cmp(&slot_label(b)));
        slots.dedup();
        self.heroes_with_general_cache.clear();
        if has_general {
            self.heroes_with_general_cache.push(NO_HERO.to_string());
        }
        self.heroes_with_general_cache.extend(heroes.iter().cloned());
        self.heroes_cache = heroes;
        self.slots_cache = slots;
        self.has_general_cache = has_general;
        self.indexed = true;
    }

    pub fn get(&self, id: &str) -> Option<&Skin> {
        if self.indexed {
            self.by_id.get(id).and_then(|&idx| self.skins.get(idx))
        } else {
            self.skins.iter().find(|s| s.id == id)
        }
    }

    pub fn has_general(&self) -> bool {
        self.has_general_cache
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Skin> {
        if self.indexed {
            let idx = *self.by_id.get(id)?;
            self.skins.get_mut(idx)
        } else {
            self.skins.iter_mut().find(|s| s.id == id)
        }
    }

    /// All catalog skins whose trimmed name matches `name` case-insensitively.
    pub fn skins_by_name(&self, name: &str) -> Vec<&Skin> {
        let key = name.trim().to_lowercase();
        if key.is_empty() {
            return Vec::new();
        }
        if self.indexed {
            self.by_name_lower
                .get(&key)
                .map(|idxs| idxs.iter().filter_map(|&i| self.skins.get(i)).collect())
                .unwrap_or_default()
        } else {
            self.skins
                .iter()
                .filter(|s| s.name.trim().to_lowercase() == key)
                .collect()
        }
    }

    /// First catalog skin matching `name.trim()` ASCII case-insensitively.
    pub fn get_by_name_ci(&self, name: &str) -> Option<&Skin> {
        let trimmed = name.trim();
        if self.indexed {
            self.by_name_lower
                .get(&trimmed.to_lowercase())
                .and_then(|idxs| {
                    idxs.iter()
                        .filter_map(|&i| self.skins.get(i))
                        .find(|s| s.name.eq_ignore_ascii_case(trimmed))
                })
        } else {
            self.skins.iter().find(|s| s.name.eq_ignore_ascii_case(trimmed))
        }
    }

    /// First catalog skin whose `name` equals `name` exactly.
    pub fn get_by_name_exact(&self, name: &str) -> Option<&Skin> {
        if self.indexed {
            self.by_name_lower
                .get(&name.trim().to_lowercase())
                .and_then(|idxs| {
                    idxs.iter()
                        .filter_map(|&i| self.skins.get(i))
                        .find(|s| s.name == name)
                })
        } else {
            self.skins.iter().find(|s| s.name == name)
        }
    }

    /// All catalog skins with item definition index `def`.
    pub fn skins_by_index(&self, def: u32) -> Vec<&Skin> {
        if self.indexed {
            self.by_index
                .get(&def)
                .map(|idxs| idxs.iter().filter_map(|&i| self.skins.get(i)).collect())
                .unwrap_or_default()
        } else {
            self.skins.iter().filter(|s| s.index == Some(def)).collect()
        }
    }

    /// Indices into `self.skins` belonging to `hero` (or general items when `hero == NO_HERO`).
    pub fn hero_skin_indices(&self, hero: &str) -> Vec<usize> {
        if self.indexed {
            if hero == NO_HERO {
                self.general_indices.clone()
            } else {
                self.by_hero.get(hero).cloned().unwrap_or_default()
            }
        } else if hero == NO_HERO {
            self.skins
                .iter()
                .enumerate()
                .filter(|(_, s)| s.is_general())
                .map(|(i, _)| i)
                .collect()
        } else {
            self.skins
                .iter()
                .enumerate()
                .filter(|(_, s)| s.fits_hero(hero))
                .map(|(i, _)| i)
                .collect()
        }
    }

    /// All catalog skins belonging to `hero` (or general items when `hero == NO_HERO`).
    pub fn skins_for_hero(&self, hero: &str) -> Vec<&Skin> {
        if self.indexed {
            let slice = if hero == NO_HERO {
                self.general_indices.as_slice()
            } else {
                self.by_hero.get(hero).map(Vec::as_slice).unwrap_or(&[])
            };
            slice.iter().filter_map(|&i| self.skins.get(i)).collect()
        } else if hero == NO_HERO {
            self.skins.iter().filter(|s| s.is_general()).collect()
        } else {
            self.skins.iter().filter(|s| s.fits_hero(hero)).collect()
        }
    }

    /// Whether a 3D preview can be built: its own model, or a hero to wear it
    /// on (arcanas may have no model and work only through swaps).
    pub fn can_preview(&self, skin: &Skin) -> bool {
        skin.model.is_some()
            || (!skin.swaps.is_empty()
                && skin.hero_names().iter().any(|h| self.hero_models.contains_key(*h)))
    }

    /// Adds the user's attached files to the matching items.
    pub fn merge_custom(&mut self, custom: &crate::config::CustomFiles) {
        for (id, files) in custom {
            if let Some(skin) = self.get_mut(id) {
                for f in files {
                    if !skin.files.contains(f) {
                        skin.files.push(f.clone());
                    }
                }
            }
        }
    }

    pub fn heroes(&self) -> &[String] {
        &self.heroes_cache
    }

    /// Hero list prefixed with [`NO_HERO`] when general items exist.
    pub fn heroes_with_general(&self) -> &[String] {
        &self.heroes_with_general_cache
    }

    /// Selected + forced skins worn by a hero in the given look (matching [`Self::outfit`]).
    pub fn outfit_skins<'a>(
        &'a self,
        hero: &str,
        persona: bool,
        selected: &std::collections::BTreeSet<String>,
        forced: Option<&str>,
    ) -> Vec<&'a Skin> {
        let forced_skin = forced.and_then(|id| self.get(id));
        selected
            .iter()
            .filter_map(|id| self.get(id))
            .filter(|s| {
                s.fits_hero(hero)
                    && is_persona_slot(&s.slot) == persona
                    && forced_skin.map_or(true, |f| f.id != s.id && !f.conflicts_with(s))
            })
            .chain(forced_skin)
            .collect()
    }

    /// Like [`Self::outfit_skins`], also including cross-equipped regular items
    /// in `persona_items` when `persona` is true.
    pub fn outfit_skins_with_persona(
        &self,
        hero: &str,
        persona: bool,
        selected: &std::collections::BTreeSet<String>,
        persona_items: &std::collections::BTreeMap<String, String>,
        forced: Option<&str>,
    ) -> Vec<Skin> {
        let mut out: Vec<Skin> = self
            .outfit_skins(hero, persona, selected, forced)
            .into_iter()
            .cloned()
            .collect();
        if persona {
            let prefix = format!("{hero}|");
            for (k, id) in persona_items {
                let Some(slot) = k.strip_prefix(&prefix) else { continue };
                if !is_persona_slot(slot) {
                    continue;
                }
                let Some(base) = self.get(id) else { continue };
                out.retain(|s| s.slot != slot);
                let mut cloned = base.clone();
                cloned.hero = hero.to_string();
                cloned.heroes = vec![hero.to_string()];
                cloned.slot = slot.to_string();
                out.push(cloned);
            }
        }
        out
    }

    /// Resolves both model paths and worn skins for a hero look in one pass, avoiding
    /// recomputing [`Self::outfit_skins_with_persona`] twice.
    pub fn outfit_models_and_skins_with_persona(
        &self,
        hero: &str,
        persona: bool,
        selected: &std::collections::BTreeSet<String>,
        persona_items: &std::collections::BTreeMap<String, String>,
        forced: Option<&str>,
    ) -> Option<(Vec<String>, Vec<Skin>)> {
        let hm = self.hero_models.get(hero)?;
        let base = if persona {
            hm.persona_model.clone()?
        } else {
            hm.model.clone()
        };
        let mut slots: std::collections::BTreeMap<String, String> = hm
            .defaults
            .iter()
            .filter(|(slot, _)| is_persona_slot(slot) == persona)
            .map(|(s, m)| (s.clone(), m.clone()))
            .collect();

        let worn = self.outfit_skins_with_persona(hero, persona, selected, persona_items, forced);

        let mut base = base;
        for skin in &worn {
            if let Some(model) = &skin.model {
                if BODY_SLOTS.contains(&skin.slot.as_str()) {
                    // a full-body item replaces the hero model itself
                    base = model.clone();
                    slots.remove(&skin.slot);
                } else {
                    slots.insert(skin.slot.clone(), model.clone());
                }
            }
        }

        let mut out = vec![base];
        for m in slots.into_values() {
            if !out.contains(&m) {
                out.push(m);
            }
        }
        // Asset modifiers: e.g. an arcana swapping the body or a refit of another piece.
        for skin in &worn {
            for [from, to] in &skin.swaps {
                for m in out.iter_mut() {
                    if m.eq_ignore_ascii_case(from) {
                        *m = to.clone();
                    }
                }
            }
        }
        out.dedup();
        Some((out, worn))
    }

    pub fn outfit_with_persona(
        &self,
        hero: &str,
        persona: bool,
        selected: &std::collections::BTreeSet<String>,
        persona_items: &std::collections::BTreeMap<String, String>,
        forced: Option<&str>,
    ) -> Option<Vec<String>> {
        self.outfit_models_and_skins_with_persona(hero, persona, selected, persona_items, forced)
            .map(|(models, _)| models)
    }

    pub fn slots(&self) -> &[String] {
        &self.slots_cache
    }
}

pub fn rarity_color(rarity: &str) -> egui::Color32 {
    match rarity.to_ascii_lowercase().as_str() {
        "common" => egui::Color32::from_rgb(0xb0, 0xc3, 0xd9),
        "uncommon" => egui::Color32::from_rgb(0x5e, 0x98, 0xd9),
        "rare" => egui::Color32::from_rgb(0x4b, 0x69, 0xff),
        "mythical" => egui::Color32::from_rgb(0x88, 0x47, 0xff),
        "legendary" => egui::Color32::from_rgb(0xd3, 0x2c, 0xe6),
        "immortal" => egui::Color32::from_rgb(0xe4, 0xae, 0x39),
        "arcana" => egui::Color32::from_rgb(0xad, 0xe5, 0x5c),
        "ancient" => egui::Color32::from_rgb(0xeb, 0x4b, 0x4b),
        "seasonal" => egui::Color32::from_rgb(0xff, 0xf3, 0x4f),
        _ => egui::Color32::from_rgb(0x55, 0x5f, 0x6b),
    }
}

pub fn rarity_label(rarity: &str) -> String {
    match rarity.to_ascii_lowercase().as_str() {
        "common" => "Common".into(),
        "uncommon" => "Uncommon".into(),
        "rare" => "Rare".into(),
        "mythical" => "Mythical".into(),
        "legendary" => "Legendary".into(),
        "immortal" => "Immortal".into(),
        "arcana" => "Arcana".into(),
        "ancient" => "Ancient".into(),
        "seasonal" => "Seasonal".into(),
        other => other.to_string(),
    }
}

pub fn slot_label(slot: &str) -> String {
    if let Some(base) = slot.strip_suffix("_persona_1") {
        return crate::trf!("{} (персона)", "{} (persona)", slot_label(base));
    }
    let known = match slot {
        "set" => crate::tr!("Набор", "Set"),
        "terrain" => crate::tr!("Ландшафт", "Terrain"),
        "weather" => crate::tr!("Погода", "Weather"),
        "river_vial" => crate::tr!("Эликсир реки", "River vial"),
        "emblem" => crate::tr!("Эмблема", "Emblem"),
        "courier" => crate::tr!("Курьер", "Courier"),
        "ward" => crate::tr!("Вард", "Ward"),
        "hud_skin" => crate::tr!("Интерфейс (HUD)", "Interface (HUD)"),
        "announcer" => crate::tr!("Комментатор", "Announcer"),
        "mega_kills" => crate::tr!("Мега-убийства", "Mega-kills"),
        "music" => crate::tr!("Музыка", "Music"),
        "cursor_pack" => crate::tr!("Курсоры", "Cursors"),
        "loading_screen" => crate::tr!("Загрузочный экран", "Loading screen"),
        "versus_screen" => crate::tr!("Экран противостояния", "Versus screen"),
        "heroic_statue" => crate::tr!("Статуя", "Statue"),
        "pet_effigy" => crate::tr!("Питомец", "Pet"),
        "teleport_effect" => crate::tr!("Эффект телепорта", "Teleport effect"),
        "streak_effect" => crate::tr!("Эффект серии", "Streak effect"),
        "map_effect" => crate::tr!("Эффект карты", "Map effect"),
        "multikill_banner" => crate::tr!("Баннер мультикилла", "Multikill banner"),
        "radiant_creeps" => crate::tr!("Крипы Radiant", "Radiant creeps"),
        "dire_creeps" => crate::tr!("Крипы Dire", "Dire creeps"),
        "radiant_siege_creeps" => crate::tr!("Осадные крипы Radiant", "Radiant siege creeps"),
        "dire_siege_creeps" => crate::tr!("Осадные крипы Dire", "Dire siege creeps"),
        "radiant_towers" => crate::tr!("Башни Radiant", "Radiant towers"),
        "dire_towers" => crate::tr!("Башни Dire", "Dire towers"),
        "roshan" => crate::tr!("Рошан", "Roshan"),
        "tormentor" => "Tormentor",
        "ability1" => crate::tr!("Способность 1", "Ability 1"),
        "ability2" => crate::tr!("Способность 2", "Ability 2"),
        "ability3" => crate::tr!("Способность 3", "Ability 3"),
        "ability4" => crate::tr!("Способность 4", "Ability 4"),
        "ability_ultimate" => crate::tr!("Ультимейт", "Ultimate"),
        "body_head" => crate::tr!("Тело и голова", "Body and head"),
        "costume" => crate::tr!("Костюм", "Costume"),
        "shapeshift" => crate::tr!("Превращение", "Transformation"),
        "hero_base" => crate::tr!("Модель героя", "Hero model"),
        "weapon" => crate::tr!("Оружие", "Weapon"),
        "offhand_weapon" => crate::tr!("Второе оружие", "Off-hand weapon"),
        "weapon2" => crate::tr!("Оружие 2", "Weapon 2"),
        "head" => crate::tr!("Голова", "Head"),
        "shoulder" => crate::tr!("Плечи", "Shoulders"),
        "arms" => crate::tr!("Руки", "Arms"),
        "armor" => crate::tr!("Броня", "Armor"),
        "back" => crate::tr!("Спина", "Back"),
        "belt" => crate::tr!("Пояс", "Belt"),
        "neck" => crate::tr!("Шея", "Neck"),
        "legs" => crate::tr!("Ноги", "Legs"),
        "tail" => crate::tr!("Хвост", "Tail"),
        "gloves" => crate::tr!("Перчатки", "Gloves"),
        "misc" => crate::tr!("Разное", "Misc"),
        "mount" => crate::tr!("Скакун", "Mount"),
        "taunt" => crate::tr!("Насмешка", "Taunt"),
        "summon" => crate::tr!("Призыв", "Summon"),
        "ambient_effects" => crate::tr!("Эффекты", "Effects"),
        "persona_selector" => crate::tr!("Персона", "Persona"),
        "voice" => crate::tr!("Голос", "Voice"),
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    // armor_persona_1 -> "Armor (persona 1)" style fallback
    let mut s = slot.replace('_', " ");
    if let Some(first) = s.get(..1) {
        let upper = first.to_uppercase();
        s.replace_range(..1, &upper);
    }
    s
}

/// Stable FNV-1a hash of catalog-relevant definitions in `items_game.txt`.
/// Ignores non-catalog metadata (prices, dates, stickers/tickets/leagues).
pub fn items_hash(raw: &[u8]) -> u64 {
    const KEEP: [&[u8]; 6] = [
        b"\"name\"",
        b"\"prefab\"",
        b"\"item_slot\"",
        b"\"item_rarity\"",
        b"\"model_player\"",
        b"\"image_inventory\"",
    ];
    const SKIP_PREFABS: [&[u8]; 7] = [
        b"sticker",
        b"player_card",
        b"league",
        b"ticket",
        b"fantasy",
        b"autograph",
        b"pennant",
    ];
    let mut h: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x100000001b3);
    };

    let mut section: u8 = 0; // 1 = items, 2 = attribute_controlled_attached_particles
    let mut depth: usize = 0;
    let mut cur_id: Option<&[u8]> = None;
    let mut fields: [Option<&[u8]>; 6] = [None; 6];
    let flush_item = |h: &mut u64, cur_id: &mut Option<&[u8]>, fields: &mut [Option<&[u8]>; 6]| {
        if let Some(id) = cur_id.take() {
            let skip = fields[1].is_some_and(|prefab| {
                SKIP_PREFABS.iter().any(|pat| prefab.windows(pat.len()).any(|w| w.eq_ignore_ascii_case(pat)))
            });
            if !skip {
                feed(h, id);
                for f in fields.iter().flatten() {
                    feed(h, f);
                }
            }
        }
        *fields = [None; 6];
    };

    for raw_line in raw.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let s = line.trim_ascii();
        if s.is_empty() || s.starts_with(b"//") {
            continue;
        }
        if section == 0 {
            if line == b"\t\"items\"" {
                section = 1;
                depth = 0;
            } else if line == b"\t\"attribute_controlled_attached_particles\"" {
                section = 2;
                depth = 0;
            }
            continue;
        }
        if s == b"{" {
            depth += 1;
            continue;
        }
        if s == b"}" {
            if depth == 0 {
                section = 0;
                continue;
            }
            depth -= 1;
            if section == 1 && depth == 1 {
                flush_item(&mut h, &mut cur_id, &mut fields);
            }
            if depth == 0 {
                if section == 1 {
                    flush_item(&mut h, &mut cur_id, &mut fields);
                }
                section = 0;
            }
            continue;
        }
        if section == 1 {
            if depth == 1 && line.starts_with(b"\t\t\"") && s.ends_with(b"\"") {
                flush_item(&mut h, &mut cur_id, &mut fields);
                cur_id = Some(s);
            } else if depth == 2 && cur_id.is_some() {
                for (i, k) in KEEP.iter().enumerate() {
                    if s.starts_with(k) {
                        fields[i] = Some(s);
                        break;
                    }
                }
            }
        } else if section == 2 && depth == 1 && s.starts_with(b"\"") && s.ends_with(b"\"") {
            feed(&mut h, s);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn sample_catalog() -> Catalog {
        let mut cat = Catalog::default();
        cat.skins.push(Skin {
            id: "101".into(),
            name: "Alpha Blade".into(),
            hero: "Hero A".into(),
            heroes: vec!["Hero A".into()],
            slot: "weapon".into(),
            model: Some("models/a_blade.vmdl".into()),
            index: Some(5001),
            ..Default::default()
        });
        cat.skins.push(Skin {
            id: "102".into(),
            name: "Global Terrain".into(),
            slot: "terrain".into(),
            index: Some(5002),
            ..Default::default()
        });
        cat.hero_models.insert(
            "Hero A".into(),
            HeroModel {
                model: "models/hero_a.vmdl".into(),
                persona_model: None,
                defaults: BTreeMap::from([("weapon".into(), "models/default_weapon.vmdl".into())]),
            },
        );
        cat.rebuild_index();
        cat
    }

    #[test]
    fn indexed_lookups_and_outfit_single_pass() {
        let mut cat = sample_catalog();
        assert!(cat.get("missing").is_none());
        assert_eq!(cat.get_by_name_ci("  alpha blade ").map(|s| s.id.as_str()), Some("101"));
        assert_eq!(cat.skins_by_index(5001).len(), 1);
        assert_eq!(cat.skins_for_hero("Hero A").len(), 1);
        assert_eq!(cat.skins_for_hero(NO_HERO).len(), 1);
        assert_eq!(cat.heroes_with_general(), &[NO_HERO.to_string(), "Hero A".to_string()]);
        cat.get_mut("101").unwrap().rarity = "arcana".into();
        assert_eq!(cat.get("101").unwrap().rarity, "arcana");

        let selected = BTreeSet::from(["101".to_string()]);
        let persona_items = BTreeMap::new();
        let (models, worn) = cat
            .outfit_models_and_skins_with_persona("Hero A", false, &selected, &persona_items, Some("101"))
            .unwrap();
        assert_eq!(models, vec!["models/hero_a.vmdl", "models/a_blade.vmdl"]);
        // Forced item already in `selected` must not be duplicated in `worn`.
        assert_eq!(worn.len(), 1);
    }
}
