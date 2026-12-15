//! Prismatic, Kinetic, and Ethereal gem parsing and `changer.dll` config generation.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::visuals::{HeroItem, Table};

/// One prismatic gem colour from `items_game.txt` (`colors > unusual_*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GemColor {
    /// Internal `color_name` stored in `Profile::gems` (e.g. `"UnusualCreatorsLight"`).
    pub name: String,
    /// Human-readable display label (e.g. `"Creator's Light"`).
    pub label: String,
    /// 6-digit uppercase hex RGB without `#` (e.g. `"DCF2FF"`).
    pub hex: String,
    pub rgb: [u8; 3],
}

/// Built-in fallback list of known Prismatic Gem items (used while `gamedata::warm_up` loads).
const KNOWN_GEM_ITEMS: &[&str] = &[
    "Fractal Horns of Inner Abysm",
    "Fractal Horns of Inner Abysm - Horns",
    "Rictus Ripper - Head",
    "Swine of the Sunken Galley",
    "Padda'pon of Ribbi'tar",
];

pub fn parse_hex(hex: &str) -> Option<[u8; 3]> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    Some([
        u8::from_str_radix(&h[0..2], 16).ok()?,
        u8::from_str_radix(&h[2..4], 16).ok()?,
        u8::from_str_radix(&h[4..6], 16).ok()?,
    ])
}

#[cfg(test)]
mod hex_tests {
    use super::parse_hex;

    #[test]
    fn parse_hex_handles_valid_and_multibyte_utf8() {
        assert_eq!(parse_hex("#DCF2FF"), Some([0xDC, 0xF2, 0xFF]));
        assert_eq!(parse_hex("00ff10"), Some([0x00, 0xFF, 0x10]));
        // 6-byte non-ASCII UTF-8 string must return None instead of panicking on slice boundaries.
        assert_eq!(parse_hex("ббб"), None);
        assert_eq!(parse_hex("12345"), None);
    }
}

/// Turns an internal `items_game.txt` prismatic colour name like `"UnusualCreatorsLight"`
/// into a clean UI label like `"Creator's Light"`.
pub fn pretty_name(color_name: &str) -> String {
    let trimmed = color_name.trim();
    let base = trimmed.strip_prefix("Unusual").unwrap_or(trimmed);
    let mut out = String::with_capacity(base.len() + 6);
    let mut prev_lower = false;
    for ch in base.chars() {
        if ch.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        out.push(ch);
        prev_lower = ch.is_ascii_lowercase();
    }
    let out = out
        .replace("Creators ", "Creator's ")
        .replace("Champions ", "Champion's ")
        .replace("Reflections ", "Reflection's ")
        .replace("Midas ", "Midas ")
        .replace(" In The ", " in the ")
        .replace(" Of ", " of ");
    if out.is_empty() {
        trimmed.to_string()
    } else {
        out
    }
}

/// All `unusual_*` prismatic gem colours in `items_game.txt` order.
pub fn palette(table: &Table) -> Vec<GemColor> {
    table
        .colors()
        .into_iter()
        .filter(|(key, ..)| key.starts_with("unusual_"))
        .filter_map(|(_, name, hex)| {
            let hex_clean = hex.trim().trim_start_matches('#').to_ascii_uppercase();
            if name.is_empty() || hex_clean.len() != 6 {
                return None;
            }
            let rgb = parse_hex(&hex_clean)?;
            let label = pretty_name(&name);
            Some(GemColor { name, label, hex: hex_clean, rgb })
        })
        .collect()
}

/// Whether `skin` accepts a prismatic gem (from `items_game.txt` `gem_items`,
/// falling back to known Arcanas/items before `gamedata` finishes loading).
pub fn supports_gem(skin: &crate::catalog::Skin, gem_items: Option<&[String]>) -> bool {
    if let Some(list) = gem_items {
        if list.iter().any(|n| n.eq_ignore_ascii_case(&skin.name)) {
            return true;
        }
    }
    KNOWN_GEM_ITEMS.iter().any(|n| n.eq_ignore_ascii_case(&skin.name))
}

/// Emits `gemcolor|`, `gemitem|`, `gempick|`, and `gem|` config lines for `changer.dll`.
pub fn lines(
    table: &Table,
    gems: &[(HeroItem, String)],
    in_use: &[HeroItem],
    owned: &HashSet<u32>,
    units: &HashMap<String, String>,
    npcs: &HashMap<String, String>,
) -> Vec<String> {
    let palette: Vec<(String, String)> = table
        .colors()
        .into_iter()
        .filter(|(key, ..)| key.starts_with("unusual_"))
        .map(|(_, name, hex)| (name, hex.trim().trim_start_matches('#').to_ascii_uppercase()))
        .filter(|(name, hex)| !name.is_empty() && hex.len() == 6)
        .collect();
    let mut out: Vec<String> = palette.iter().map(|(name, hex)| format!("gemcolor|{name}|{hex}")).collect();
    for (item, def) in table.gem_item_defs() {
        let icon = table
            .image_inventory(&crate::visuals::ItemRef { name: item.clone(), index: Some(def), style: 0 })
            .map(|i| format!("file://{{images}}/{}.png", i.trim()))
            .unwrap_or_default();
        out.push(format!("gemitem|{}|{icon}|{def}", item.replace('|', " ")));
    }
    let mut models: BTreeMap<String, String> = BTreeMap::new();
    for (h, color) in gems {
        let Some((name, hex)) = palette.iter().find(|(n, _)| n.eq_ignore_ascii_case(color.trim())) else { continue };
        let def = h.item.index.unwrap_or(0);
        out.push(format!("gempick|{}|{name}|{def}", h.item.name.replace('|', " ")));
        let worn = in_use.iter().any(|w| w.item.name == h.item.name) || h.item.index.is_some_and(|d| owned.contains(&d));
        // the body the item puts on the hero (the arcana's model); an item without one:
        // the hero's own model and the bodies the preset's items give it, while it is worn
        let mut targets = bodies(table, h);
        if targets.is_empty() {
            if !worn {
                continue;
            }
            for hero in &h.heroes {
                if let Some(model) = npcs.get(&crate::schema::norm(hero)).and_then(|npc| units.get(npc)) {
                    targets.push(model.clone());
                }
            }
            for other in in_use.iter().filter(|o| o.heroes.iter().any(|x| h.heroes.contains(x))) {
                targets.extend(bodies(table, other));
            }
        }
        for m in targets {
            let m = m.trim().to_ascii_lowercase();
            if m.ends_with(".vmdl") {
                models.entry(m).or_insert_with(|| hex.clone());
            }
        }
    }
    out.extend(models.into_iter().map(|(model, hex)| format!("gem|{model}|{hex}")));
    out
}

/// The preset's gems (item id -> colour's name) with their catalog items.
pub fn chosen(catalog: &crate::catalog::Catalog, gems: &BTreeMap<String, String>) -> Vec<(HeroItem, String)> {
    gems.iter()
        .filter_map(|(id, color)| {
            let skin = catalog.skins.iter().find(|s| &s.id == id)?;
            let item = crate::visuals::hero_items(&[skin]).into_iter().next()?;
            Some((item, color.clone()))
        })
        .collect()
}

/// The models an item puts on its hero or summon (`entity_model` modifiers).
fn bodies(table: &Table, h: &HeroItem) -> Vec<String> {
    table
        .modifiers(&h.item)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| {
            m.kind == "entity_model"
                && m.asset
                    .as_deref()
                    .is_some_and(|a| a.starts_with("npc_dota_hero_") || a.starts_with("npc_dota_"))
        })
        .filter_map(|m| m.modifier)
        .collect()
}

// ================================================================ Kinetic & Ethereal gems

/// Prefix used in `Profile::kinetic_gems` / `Profile::ethereal_gems` when a gem is attached
/// at hero level (e.g. when the user hasn't equipped a custom item on that hero yet).
pub const HERO_KEY_PREFIX: &str = "hero:";

/// Key for a gem attached to a hero's slot when no custom item is worn in that slot (`"hero:<Hero>|<slot>"`).
pub fn hero_slot_key(hero: &str, slot: &str) -> String {
    format!("{HERO_KEY_PREFIX}{hero}|{slot}")
}

/// Parses `"hero:<Hero>"` -> `Some((hero, None))` or `"hero:<Hero>|<slot>"` -> `Some((hero, Some(slot)))`.
pub fn parse_hero_key(key: &str) -> Option<(&str, Option<&str>)> {
    let rest = key.strip_prefix(HERO_KEY_PREFIX)?;
    if let Some((hero, slot)) = rest.split_once('|') {
        (!hero.is_empty()).then_some((hero, (!slot.is_empty()).then_some(slot)))
    } else {
        (!rest.is_empty()).then_some((rest, None))
    }
}

/// One sub-modifier of a Kinetic Gem (`asset_modifiers` in `items_game.txt`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KineticMod {
    /// `"activity"`, `"particle"`, `"particle_clientside"`, or `"ability_icon"`.
    pub kind: String,
    pub asset: String,
    pub modifier: String,
}

/// A Dota 2 Kinetic Gem from `items_game.txt` (`"asset_modifiers"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KineticGem {
    pub id: u32,
    pub name: String,
    pub label_en: String,
    pub label_ru: String,
    /// Hero NPC name (e.g. `"npc_dota_hero_juggernaut"`).
    pub npc: String,
    pub modifiers: Vec<KineticMod>,
}

impl KineticGem {
    pub fn label(&self) -> &str {
        if crate::i18n::is_en() {
            if !self.label_en.is_empty() { &self.label_en } else { &self.name }
        } else if !self.label_ru.is_empty() {
            &self.label_ru
        } else if !self.label_en.is_empty() {
            &self.label_en
        } else {
            &self.name
        }
    }

    pub fn has_activity(&self) -> bool {
        self.modifiers.iter().any(|m| m.kind == "activity")
    }

    pub fn has_particle(&self) -> bool {
        self.modifiers
            .iter()
            .any(|m| m.kind == "particle" || m.kind == "particle_clientside")
    }

    pub fn has_ability_icon(&self) -> bool {
        self.modifiers.iter().any(|m| m.kind == "ability_icon")
    }
}

/// An Ethereal / Unusual Effect Gem from `items_game.txt` (`"attribute_controlled_attached_particles"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EtherealGem {
    pub id: u32,
    pub label_en: String,
    pub label_ru: String,
    /// Particle `.vpcf` path (without `_c`).
    pub system: String,
    /// `"absorigin_follow"`, `"renderorigin_follow"`, `"customorigin"`, `"rootbone_follow"`, or `""`.
    pub attach_type: String,
    /// Default RGB colour (from `items_game.txt` or a sensible vivid fallback for classic colourable gems).
    pub default_color: Option<[u8; 3]>,
    /// True for modern seasonal unusual effects (Frostbloom, Candy Caster, Snowdrift, Gold Drop, Featherfall, Ravenblight…).
    pub seasonal: bool,
    /// True for classic courier/bugged Ethereal Gems whose particles tint via CP15/CP16.
    pub colorable: bool,
}

impl EtherealGem {
    pub fn label(&self) -> &str {
        if crate::i18n::is_en() {
            &self.label_en
        } else if !self.label_ru.is_empty() {
            &self.label_ru
        } else {
            &self.label_en
        }
    }
}

/// Verified hero NPC mapping for the 41 legacy (2013–2014) animation-only Kinetic Gems
/// whose `asset_modifiers` blocks in `items_game.txt` do not carry `required_hero:` or hero paths.
const LEGACY_KINETIC_HEROES: &[(u32, &str)] = &[
    (0, "npc_dota_hero_slark"),                // Pounce of the Silent Ripper
    (1, "npc_dota_hero_doom_bringer"),         // Flames of the Pyre
    (2, "npc_dota_hero_doom_bringer"),         // Pits of Omoz
    (3, "npc_dota_hero_juggernaut"),           // Fireborn Assault (odachi)
    (4, "npc_dota_hero_kunkka"),               // Bladebiter's Strike
    (5, "npc_dota_hero_lich"),                 // Deadwinter's Soul
    (6, "npc_dota_hero_death_prophet"),        // Twin Deaths' Haunting
    (7, "npc_dota_hero_tusk"),                 // Dizzying Punch!
    (8, "npc_dota_hero_skeleton_king"),        // Wraith Spin
    (9, "npc_dota_hero_abaddon"),              // Serene Honor
    (10, "npc_dota_hero_lycan"),               // Red Moon
    (11, "npc_dota_hero_furion"),              // Turbulent Teleport
    (12, "npc_dota_hero_queenofpain"),         // Allure of the Succubus
    (13, "npc_dota_hero_crystal_maiden"),      // Impatient Maiden
    (14, "npc_dota_hero_keeper_of_the_light"), // Obeisance of the Keeper
    (15, "npc_dota_hero_furion"),              // When Nature Attacks
    (16, "npc_dota_hero_lina"),                // Twister
    (17, "npc_dota_hero_skeleton_king"),       // Salvaged Sword
    (18, "npc_dota_hero_faceless_void"),       // Triumphant Timelord
    (19, "npc_dota_hero_storm_spirit"),        // Good Fortune Remnants
    (20, "npc_dota_hero_ember_spirit"),        // Prosperity Remnants
    (21, "npc_dota_hero_dragon_knight"),       // The Knight's Repose
    (22, "npc_dota_hero_terrorblade"),         // Horns of Inner Abysm
    (23, "npc_dota_hero_luna"),                // Liveliness of Lucentyr
    (24, "npc_dota_hero_doom_bringer"),        // Crown of Hells!
    (25, "npc_dota_hero_sven"),                // Free to Fear
    (26, "npc_dota_hero_tinker"),              // Booties of Travel!
    (27, "npc_dota_hero_pudge"),               // Crow's Feet
    (28, "npc_dota_hero_rattletrap"),          // Teleboltin'!
    (29, "npc_dota_hero_warlock"),             // Glorious!
    (30, "npc_dota_hero_sniper"),              // Muh Keen Gun
    (31, "npc_dota_hero_death_prophet"),       // Krobelus
    (32, "npc_dota_hero_windrunner"),          // Sylvan Cascade!
    (33, "npc_dota_hero_dragon_knight"),       // Iron Tail!
    (34, "npc_dota_hero_lina"),                // Everlasting Array
    (35, "npc_dota_hero_lion"),                // Fish!
    (36, "npc_dota_hero_crystal_maiden"),      // Yulsaria's Glacier
    (38, "npc_dota_hero_axe"),                 // Rampant Outrage
    (39, "npc_dota_hero_enchantress"),         // Flourishing Lodestar
    (40, "npc_dota_hero_skywrath_mage"),       // Empyrean
    (41, "npc_dota_hero_doom_bringer"),        // Dominator's Stance
    (111, "npc_dota_hero_pudge"),              // Trapper's Treachery
];

/// Parses key->value localization tokens from a Dota localization file (`dota_english.txt` / `dota_russian.txt`).
pub fn parse_loc_map(bytes: &[u8]) -> HashMap<String, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut out = HashMap::new();
    let mut key: Option<&[u8]> = None;
    let mut depth = 0usize;
    for tok in crate::sets::tokenize(bytes) {
        match tok {
            b"{" => {
                depth += 1;
                key = None;
            }
            b"}" => {
                depth = depth.saturating_sub(1);
                key = None;
            }
            _ => match key.take() {
                None => key = Some(tok),
                Some(k) if depth >= 2 => {
                    let k_low = String::from_utf8_lossy(k).to_ascii_lowercase();
                    out.entry(k_low).or_insert_with(|| String::from_utf8_lossy(tok).into_owned());
                }
                Some(_) => {}
            },
        }
    }
    out
}

/// Finds a top-level section `"<name>" { ... }` inside `items_game.txt` and returns its inner slice.
fn find_top_section<'a>(table: &'a [u8], section: &str) -> Option<&'a [u8]> {
    let needle = format!("\"{section}\"");
    let needle_b = needle.as_bytes();
    let mut pos = 0;
    while let Some(at) = crate::schema::find_from(table, needle_b, pos) {
        // Must be indented by a single tab (top-level under "items_game")
        let line_ok = at == 0 || table[at - 1] == b'\t' && (at < 2 || table[at - 2] == b'\n' || table[at - 2] == b'\r');
        pos = at + needle_b.len();
        if !line_ok {
            continue;
        }
        let open = crate::schema::find_from(table, b"{", pos)?;
        let close = crate::schema::block_end(table, open)?;
        return Some(&table[open + 1..close]);
    }
    None
}

/// Scans `items_game.txt` for `required_hero: 'npc_dota_hero_...' ... asset_modifier: <ID>` hints.
fn scan_required_heroes(table: &[u8]) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    let needle = b"required_hero:";
    let mod_needle = b"asset_modifier:";
    let mut pos = 0;
    while let Some(at) = crate::schema::find_from(table, needle, pos) {
        pos = at + needle.len();
        let window_end = (pos + 220).min(table.len());
        let win = &table[pos..window_end];
        let Some(q1) = win.iter().position(|&b| b == b'\'') else { continue };
        let rest = &win[q1 + 1..];
        let Some(q2) = rest.iter().position(|&b| b == b'\'') else { continue };
        let hero = String::from_utf8_lossy(&rest[..q2]).trim().to_ascii_lowercase();
        if !hero.starts_with("npc_dota_hero_") {
            continue;
        }
        if let Some(mpos) = crate::schema::find_from(win, mod_needle, q1 + 1 + q2) {
            let num_slice = &win[mpos + mod_needle.len()..];
            let s = String::from_utf8_lossy(num_slice);
            let digits: String = s.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(id) = digits.parse::<u32>() {
                out.entry(id).or_insert(hero);
            }
        }
    }
    out
}

/// Maps a hero folder slug from a particle path (e.g. `"hero_juggernaut"` or `"econ/items/juggernaut"`)
/// to a valid `npc_dota_hero_*` entry.
fn hero_npc_from_slug(slug: &str, valid_npcs: &HashSet<String>) -> Option<String> {
    let s = slug.trim().to_ascii_lowercase();
    let cand = format!("npc_dota_hero_{s}");
    if valid_npcs.contains(&cand) {
        return Some(cand);
    }
    let alias = match s.as_str() {
        "wraith_king" | "leoric" => "npc_dota_hero_skeleton_king",
        "windranger" => "npc_dota_hero_windrunner",
        "natures_prophet" | "prophet" => "npc_dota_hero_furion",
        "clockwerk" => "npc_dota_hero_rattletrap",
        "doom" => "npc_dota_hero_doom_bringer",
        "shadow_fiend" | "shadowfiend" => "npc_dota_hero_nevermore",
        "zeus" => "npc_dota_hero_zuus",
        "outworld_devourer" | "outworld_destroyer" => "npc_dota_hero_obsidian_destroyer",
        "underlord" => "npc_dota_hero_abyssal_underlord",
        "timbersaw" => "npc_dota_hero_shredder",
        "io" => "npc_dota_hero_wisp",
        "magnus" => "npc_dota_hero_magnataur",
        "lifestealer" => "npc_dota_hero_life_stealer",
        "necrophos" => "npc_dota_hero_necrolyte",
        "lanaya" => "npc_dota_hero_templar_assassin",
        "nerubian_assassin" => "npc_dota_hero_nyx_assassin",
        "centaur_warrunner" => "npc_dota_hero_centaur",
        "vengeful" => "npc_dota_hero_vengefulspirit",
        "queen_of_pain" => "npc_dota_hero_queenofpain",
        "anti_mage" => "npc_dota_hero_antimage",
        "treant_protector" => "npc_dota_hero_treant",
        "siren" => "npc_dota_hero_naga_siren",
        "bountyhunter" => "npc_dota_hero_bounty_hunter",
        "crystalmaiden" => "npc_dota_hero_crystal_maiden",
        "drow" => "npc_dota_hero_drow_ranger",
        "earthshaker" => "npc_dota_hero_earthshaker",
        "mirana" => "npc_dota_hero_mirana",
        "sandking" => "npc_dota_hero_sand_king",
        "shadowshaman" => "npc_dota_hero_shadow_shaman",
        "stormspirit" => "npc_dota_hero_storm_spirit",
        "witchdoctor" => "npc_dota_hero_witch_doctor",
        "puck" => "npc_dota_hero_puck",
        _ => return None,
    };
    valid_npcs.contains(alias).then(|| alias.to_string())
}

fn npc_from_path(path: &str, valid_npcs: &HashSet<String>) -> Option<String> {
    let p = path.to_ascii_lowercase();
    if let Some(rest) = p.split("particles/units/heroes/hero_").nth(1) {
        if let Some(slug) = rest.split('/').next() {
            if let Some(npc) = hero_npc_from_slug(slug, valid_npcs) {
                return Some(npc);
            }
        }
    }
    if let Some(rest) = p.split("particles/econ/items/").nth(1) {
        if let Some(slug) = rest.split('/').next() {
            if let Some(npc) = hero_npc_from_slug(slug, valid_npcs) {
                return Some(npc);
            }
        }
    }
    None
}

/// Parses all Kinetic Gems from `items_game.txt` `"asset_modifiers"`.
pub fn parse_kinetic_gems(
    table: &[u8],
    loc_en: &HashMap<String, String>,
    loc_ru: &HashMap<String, String>,
    valid_npcs: &HashSet<String>,
) -> Vec<KineticGem> {
    let Some(section) = find_top_section(table, "asset_modifiers") else {
        return Vec::new();
    };
    let req_heroes = scan_required_heroes(table);
    let legacy: HashMap<u32, &str> = LEGACY_KINETIC_HEROES.iter().copied().collect();

    let mut out = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut key: Option<String> = None;

    let mut cur_id: Option<u32> = None;
    let mut cur_name = String::new();
    let mut cur_loc = String::new();
    let mut cur_mods: Vec<KineticMod> = Vec::new();

    let mut mod_kind = String::new();
    let mut mod_asset = String::new();
    let mut mod_val = String::new();

    for tok in crate::sets::tokenize(section) {
        match tok {
            b"{" => {
                let k = key.take().unwrap_or_default();
                if stack.is_empty() {
                    cur_id = k.parse::<u32>().ok();
                    cur_name.clear();
                    cur_loc.clear();
                    cur_mods.clear();
                } else if stack.len() == 1 {
                    mod_kind.clear();
                    mod_asset.clear();
                    mod_val.clear();
                }
                stack.push(k);
            }
            b"}" => {
                if stack.len() == 2 {
                    if !mod_kind.is_empty() && !mod_val.is_empty() {
                        cur_mods.push(KineticMod {
                            kind: std::mem::take(&mut mod_kind),
                            asset: std::mem::take(&mut mod_asset),
                            modifier: std::mem::take(&mut mod_val),
                        });
                    }
                } else if stack.len() == 1 {
                    if let Some(id) = cur_id.take() {
                        if !cur_mods.is_empty() {
                            let npc = req_heroes
                                .get(&id)
                                .cloned()
                                .or_else(|| {
                                    cur_mods.iter().find_map(|m| {
                                        npc_from_path(&m.asset, valid_npcs)
                                            .or_else(|| npc_from_path(&m.modifier, valid_npcs))
                                    })
                                })
                                .or_else(|| legacy.get(&id).map(|s| (*s).to_string()));
                            if let Some(npc) = npc {
                                let lk = cur_loc.trim_start_matches('#').to_ascii_lowercase();
                                let label_en = loc_en
                                    .get(&lk)
                                    .cloned()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| cur_name.clone());
                                let label_ru = loc_ru
                                    .get(&lk)
                                    .cloned()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| label_en.clone());
                                out.push(KineticGem {
                                    id,
                                    name: std::mem::take(&mut cur_name),
                                    label_en,
                                    label_ru,
                                    npc,
                                    modifiers: std::mem::take(&mut cur_mods),
                                });
                            }
                        }
                    }
                }
                stack.pop();
                key = None;
            }
            _ => {
                let s = String::from_utf8_lossy(tok).into_owned();
                match key.take() {
                    None => key = Some(s),
                    Some(k) => {
                        if stack.len() == 1 {
                            if k.eq_ignore_ascii_case("name") {
                                cur_name = s;
                            } else if k.eq_ignore_ascii_case("loc_key") {
                                cur_loc = s;
                            }
                        } else if stack.len() == 2 {
                            if k.eq_ignore_ascii_case("type") {
                                mod_kind = s.to_ascii_lowercase();
                            } else if k.eq_ignore_ascii_case("asset") {
                                mod_asset = s;
                            } else if k.eq_ignore_ascii_case("modifier") {
                                mod_val = s;
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.npc.cmp(&b.npc).then_with(|| a.label_en.cmp(&b.label_en)));
    out
}

/// Parses all Ethereal / Unusual Effect Gems from `items_game.txt` `"attribute_controlled_attached_particles"`.
pub fn parse_ethereal_gems(
    table: &[u8],
    loc_en: &HashMap<String, String>,
    loc_ru: &HashMap<String, String>,
) -> Vec<EtherealGem> {
    let Some(section) = find_top_section(table, "attribute_controlled_attached_particles") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut key: Option<String> = None;

    let mut cur_id: Option<u32> = None;
    let mut cur_system = String::new();
    let mut cur_attach = String::new();
    let mut cur_rgb: [Option<u8>; 3] = [None; 3];

    for tok in crate::sets::tokenize(section) {
        match tok {
            b"{" => {
                let k = key.take().unwrap_or_default();
                if stack.is_empty() {
                    cur_id = k.parse::<u32>().ok();
                    cur_system.clear();
                    cur_attach.clear();
                    cur_rgb = [None; 3];
                }
                stack.push(k);
            }
            b"}" => {
                if stack.len() == 1 {
                    if let Some(id) = cur_id.take() {
                        let lk = format!("attrib_particle{id}");
                        let system = cur_system.trim().replace('\\', "/");
                        if system.to_ascii_lowercase().ends_with(".vpcf") {
                            if let Some(label_en) = loc_en.get(&lk).filter(|s| !s.is_empty()) {
                                let label_ru = loc_ru
                                    .get(&lk)
                                    .filter(|s| !s.is_empty())
                                    .cloned()
                                    .unwrap_or_else(|| label_en.clone());
                                let seasonal = system.to_ascii_lowercase().contains("/seasonal/");
                                let colorable = !seasonal && id != 4;
                                let default_color = match cur_rgb {
                                    [Some(r), Some(g), Some(b)] => Some([r, g, b]),
                                    _ if colorable => Some(default_classic_ethereal_rgb(id)),
                                    _ => None,
                                };
                                out.push(EtherealGem {
                                    id,
                                    label_en: label_en.clone(),
                                    label_ru,
                                    system,
                                    attach_type: cur_attach.to_ascii_lowercase(),
                                    default_color,
                                    seasonal,
                                    colorable,
                                });
                            }
                        }
                    }
                }
                stack.pop();
                key = None;
            }
            _ => {
                let s = String::from_utf8_lossy(tok).into_owned();
                match key.take() {
                    None => key = Some(s),
                    Some(k) => {
                        if stack.len() == 1 {
                            if k.eq_ignore_ascii_case("system") {
                                cur_system = s;
                            } else if k.eq_ignore_ascii_case("attach_type") {
                                cur_attach = s;
                            }
                        } else if stack.len() == 2 && stack[1].eq_ignore_ascii_case("default_color") {
                            if let Ok(v) = s.trim().parse::<u8>() {
                                if k.eq_ignore_ascii_case("r") {
                                    cur_rgb[0] = Some(v);
                                } else if k.eq_ignore_ascii_case("g") {
                                    cur_rgb[1] = Some(v);
                                } else if k.eq_ignore_ascii_case("b") {
                                    cur_rgb[2] = Some(v);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    // Modern seasonal unusual effects (Frostbloom, Candy Caster, Snowdrift, Featherfall, Ravenblight...) first,
    // then classic Ethereal Gems alphabetically.
    out.sort_by(|a, b| {
        b.seasonal
            .cmp(&a.seasonal)
            .then_with(|| if a.seasonal { a.id.cmp(&b.id) } else { a.label_en.cmp(&b.label_en) })
    });
    out
}

/// Sensible vivid default RGB for classic Ethereal Gems whose `items_game.txt` entry omits `default_color`
/// (otherwise Source 2 initializes CP15 to `[0, 0, 0]` black/invisible).
fn default_classic_ethereal_rgb(id: u32) -> [u8; 3] {
    match id {
        15 => [208, 61, 51],   // Ethereal Flame (classic red/orange)
        16 => [0, 151, 206],   // Resonant Energy (blue)
        17 => [130, 50, 207],  // Luminous Gaze (purple)
        18 => [208, 119, 51],  // Searing Essence (orange)
        19 => [208, 61, 51],   // Burning Animus (red)
        20 => [74, 183, 141],  // Piercing Beams (sea green)
        157 => [81, 179, 80],  // Spirit of Earth (verdant green)
        158 => [130, 50, 237], // Orbital Decay (bright purple)
        159 => [148, 202, 208], // Bleak Hallucination (placid blue)
        _ => [208, 61, 51],
    }
}

/// Resolves the active RGB colour (`0..=255`) for an Ethereal Gem pick.
pub fn ethereal_rgb(eth: &EtherealGem, color_name: Option<&str>, palette: &[GemColor]) -> Option<[u8; 3]> {
    if !eth.colorable {
        return None;
    }
    if let Some(cname) = color_name.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(c) = palette.iter().find(|c| c.name.eq_ignore_ascii_case(cname)) {
            return Some(c.rgb);
        }
    }
    eth.default_color
}

/// Collects active `(hero display name, kinetic asset_modifier id)` pairs from worn skins + hero-level keys.
pub fn chosen_kinetics(
    worn: &[&crate::catalog::Skin],
    kinetic_gems: &BTreeMap<String, Vec<u32>>,
) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    let mut push = |hero: &str, id: u32| {
        let entry = (hero.to_string(), id);
        if !out.contains(&entry) {
            out.push(entry);
        }
    };
    for skin in worn {
        if let Some(ids) = kinetic_gems.get(&skin.id).or_else(|| kinetic_gems.get(&skin.name)) {
            for hero in skin.hero_names() {
                for &id in ids {
                    push(hero, id);
                }
            }
        }
    }
    for (key, ids) in kinetic_gems {
        if let Some((hero, _slot)) = parse_hero_key(key) {
            for &id in ids {
                push(hero, id);
            }
        }
    }
    out
}

/// Active kinetic gem IDs per worn item def (`(def, ids)`).
pub fn chosen_kinetic_items(
    worn: &[&crate::catalog::Skin],
    kinetic_gems: &BTreeMap<String, Vec<u32>>,
) -> Vec<(u32, Vec<u32>)> {
    let mut out: Vec<(u32, Vec<u32>)> = Vec::new();
    for skin in worn {
        let Some(def) = skin.index else { continue };
        let Some(ids) = kinetic_gems.get(&skin.id).or_else(|| kinetic_gems.get(&skin.name)) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        if let Some((_, existing)) = out.iter_mut().find(|(d, _)| *d == def) {
            for &id in ids {
                if !existing.contains(&id) {
                    existing.push(id);
                }
            }
        } else {
            out.push((def, ids.clone()));
        }
    }
    out
}

/// One active Ethereal / Unusual Effect Gem pick ready for job/config generation.
#[derive(Clone, Debug)]
pub struct ChosenEthereal {
    pub hero: String,
    /// Display name of the socketed item (empty if attached via `hero:<Hero>`).
    pub item_name: String,
    /// Item def index of the socketed item (if any).
    pub item_def: Option<u32>,
    /// Wearable slot of the socketed item (empty if attached via `hero:<Hero>`).
    pub item_slot: String,
    /// Model of the socketed item (if any).
    pub item_model: Option<String>,
    pub pick: crate::config::EtherealPick,
}

/// Best hero attachment point fallback for a wearable slot (used for classic point/sphere
/// Ethereal Gems and for merged wearables in matches).
pub fn slot_attachment_point(slot: &str) -> &'static str {
    match slot.trim().to_ascii_lowercase().as_str() {
        "weapon" | "weapon_persona_1" | "arms" | "arms_persona_1" | "gloves" => "attach_attack1",
        "offhand_weapon" | "offhand_weapon_persona_1" => "attach_attack2",
        "head" | "head_persona_1" | "neck" => "attach_head",
        _ => "attach_hitloc",
    }
}

/// Collects active Ethereal / Unusual Effect Gems from worn skins + hero-level keys.
pub fn chosen_ethereals(
    worn: &[&crate::catalog::Skin],
    ethereal_gems: &BTreeMap<String, crate::config::EtherealPick>,
) -> Vec<ChosenEthereal> {
    let mut out: Vec<ChosenEthereal> = Vec::new();
    for skin in worn {
        if let Some(pick) = ethereal_gems.get(&skin.id).or_else(|| ethereal_gems.get(&skin.name)) {
            let item_model = crate::schema::wearable_slot(&skin.slot)
                .then(|| skin.model.clone())
                .flatten();
            for hero in skin.hero_names() {
                let entry = ChosenEthereal {
                    hero: hero.to_string(),
                    item_name: skin.name.clone(),
                    item_def: skin.index,
                    item_slot: skin.slot.clone(),
                    item_model: item_model.clone(),
                    pick: pick.clone(),
                };
                if !out.iter().any(|e| {
                    e.hero == entry.hero
                        && e.item_slot == entry.item_slot
                        && e.item_model == entry.item_model
                        && e.pick == entry.pick
                }) {
                    out.push(entry);
                }
            }
        }
    }
    for (key, pick) in ethereal_gems {
        if let Some((hero, slot)) = parse_hero_key(key) {
            let mut pick = pick.clone();
            if let Some(s) = slot {
                if pick.target == crate::config::EtherealTarget::Hero {
                    pick.target = crate::config::EtherealTarget::Slot(s.to_string());
                }
            }
            let entry = ChosenEthereal {
                hero: hero.to_string(),
                item_name: String::new(),
                item_def: None,
                item_slot: slot.unwrap_or("").to_string(),
                item_model: None,
                pick,
            };
            if !out.iter().any(|e| {
                e.hero == entry.hero
                    && e.item_slot == entry.item_slot
                    && e.item_model == entry.item_model
                    && e.pick == entry.pick
            }) {
                out.push(entry);
            }
        }
    }
    out
}

/// `actmod|npc|hero_id|modifier|0` lines for all active Kinetic Gems.
pub fn kinetic_actmod_lines(data: &crate::gamedata::GameData, picks: &[(String, u32)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (hero, kid) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
        let npc_low = npc.to_ascii_lowercase();
        let Some(gem) = data.kinetic_gems.iter().find(|g| g.id == *kid && g.npc == npc_low) else {
            continue;
        };
        let hero_id = data.hero_ids.get(&npc_low).copied().unwrap_or_default();
        for m in gem.modifiers.iter().filter(|m| m.kind == "activity") {
            let modifier = m.modifier.trim();
            if modifier.is_empty() || modifier.contains('|') {
                continue;
            }
            let line = format!("actmod|{npc}|{hero_id}|{modifier}|0");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

/// Particle file swaps (`(npc, Req)`) for all active Kinetic Gems (e.g. Bladekeeper's Bladefury / Omnislash / Blade Dance).
pub fn kinetic_particle_reqs(
    data: &crate::gamedata::GameData,
    picks: &[(String, u32)],
) -> Vec<(String, crate::extract::Req)> {
    let mut out = Vec::new();
    for (hero, kid) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
        let npc_low = npc.to_ascii_lowercase();
        let Some(gem) = data.kinetic_gems.iter().find(|g| g.id == *kid && g.npc == npc_low) else {
            continue;
        };
        for m in gem
            .modifiers
            .iter()
            .filter(|m| m.kind == "particle" || m.kind == "particle_clientside")
        {
            let a = m.asset.trim().replace('\\', "/");
            let b = m.modifier.trim().replace('\\', "/");
            if a.to_ascii_lowercase().ends_with(".vpcf")
                && b.to_ascii_lowercase().ends_with(".vpcf")
                && !a.eq_ignore_ascii_case(&b)
            {
                let dst = crate::extract::compiled_path(&a);
                let src = crate::extract::compiled_path(&b);
                let id = format!("kinetic:{}:{}", gem.id, gem.name);
                out.push((npc.clone(), crate::extract::Req { id, src, dst }));
            }
        }
    }
    out
}

/// Ability icon overrides (`abilityicon|npc|ability|modifier|0`) for active Kinetic Gems.
pub fn kinetic_ability_icon_lines(data: &crate::gamedata::GameData, picks: &[(String, u32)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (hero, kid) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
        let npc_low = npc.to_ascii_lowercase();
        let Some(gem) = data.kinetic_gems.iter().find(|g| g.id == *kid && g.npc == npc_low) else {
            continue;
        };
        for m in gem.modifiers.iter().filter(|m| m.kind == "ability_icon") {
            let ability = m.asset.trim();
            let icon = m.modifier.trim();
            if ability.is_empty() || icon.is_empty() || ability.contains('|') || icon.contains('|') {
                continue;
            }
            let line = format!("abilityicon|{npc_low}|{ability}|{icon}|0");
            if !lines.contains(&line) {
                lines.push(line);
            }
        }
    }
    lines
}

/// Resolves the active `.vmdl` model for any hero wearable slot (explicit socketed item
/// model after style/arcana swaps, else worn custom item in `slot`, else default item in `slot`).
pub fn resolve_slot_model(
    data: &crate::gamedata::GameData,
    npc: &str,
    hero: &str,
    slot: &str,
    explicit_model: Option<&str>,
    hero_items: &[HeroItem],
    reqs: &[crate::extract::Req],
) -> Option<String> {
    let norm_vmdl = |m: &str| -> Option<String> {
        let s = m.trim().replace('\\', "/");
        let s = s.trim_end_matches("_c");
        s.to_ascii_lowercase().ends_with(".vmdl").then(|| s.to_string())
    };
    let resolve_swapped = |base: &str| -> String {
        let comp = crate::extract::compiled_path(base).to_ascii_lowercase();
        for r in reqs {
            if r.dst.to_ascii_lowercase() == comp && r.src.ends_with(".vmdl_c") {
                return r.src.trim_end_matches("_c").to_string();
            }
        }
        base.to_string()
    };
    if let Some(m) = explicit_model.and_then(norm_vmdl) {
        return Some(resolve_swapped(&m));
    }
    if slot.is_empty() {
        return None;
    }
    for h in hero_items {
        if h.slot.eq_ignore_ascii_case(slot)
            && h.heroes.iter().any(|x| crate::schema::norm(x) == crate::schema::norm(hero))
        {
            if let Some(sm) = data.index.style_model(&h.item).and_then(|s| norm_vmdl(&s)) {
                return Some(resolve_swapped(&sm));
            }
            if let Some(m) = h.model.as_deref().and_then(norm_vmdl) {
                return Some(resolve_swapped(&m));
            }
        }
    }
    data.index
        .default_def(npc, slot)
        .and_then(|def| data.index.player_model(&crate::visuals::ItemRef { index: Some(def), ..Default::default() }))
        .and_then(|m| norm_vmdl(&m))
        .map(|m| resolve_swapped(&m))
}

/// Emits `glow|...|3` config lines for active Ethereal / Unusual Effect Gems.
pub fn ethereal_glow_lines(
    data: &crate::gamedata::GameData,
    pak: &std::path::Path,
    hero_items: &[HeroItem],
    reqs: &[crate::extract::Req],
    picks: &[ChosenEthereal],
) -> Vec<String> {
    if picks.is_empty() {
        return Vec::new();
    }
    let palette = palette(&data.index);
    let particles: Vec<&str> = picks
        .iter()
        .filter_map(|e| data.ethereal_gems.iter().find(|g| g.id == e.pick.effect))
        .map(|e| e.system.as_str())
        .collect();
    let drivers_map = crate::glow::drivers_cached(pak, &particles);
    let mut out = Vec::new();
    for entry in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(&entry.hero)) else { continue };
        let Some(eth) = data.ethereal_gems.iter().find(|e| e.id == entry.pick.effect) else { continue };
        let mut drivers = drivers_map.get(&eth.system).cloned().unwrap_or_default();
        let on_item = entry.pick.target != crate::config::EtherealTarget::Hero;
        let eff_slot = entry
            .pick
            .target
            .slot_name()
            .unwrap_or(entry.item_slot.as_str());

        let default_cp0_attach = match eth.attach_type.as_str() {
            "renderorigin_follow" => "PATTACH_RENDERORIGIN_FOLLOW",
            "rootbone_follow" => "PATTACH_ROOTBONE_FOLLOW",
            _ => "PATTACH_ABSORIGIN_FOLLOW",
        };
        for d in &mut drivers {
            let att_low = d.2.trim_start_matches('^').to_ascii_lowercase();
            if att_low.contains("attach_eye") {
                d.1 = "PATTACH_POINT_FOLLOW".to_string();
                d.2 = "attach_hitloc".to_string();
            } else if d.1 == "PATTACH_CUSTOMORIGIN" {
                d.1 = default_cp0_attach.to_string();
                d.2.clear();
            }
        }
        if !drivers.iter().any(|d| d.0 == 0) {
            drivers.insert(0, (0, default_cp0_attach.to_string(), String::new()));
        }

        let host_model: Option<String> = if on_item && eth.seasonal {
            let explicit = match &entry.pick.target {
                crate::config::EtherealTarget::Item => entry.item_model.as_deref(),
                _ => None,
            };
            resolve_slot_model(data, npc, &entry.hero, eff_slot, explicit, hero_items, reqs)
        } else {
            None
        };

        if let Some([r, g, b]) = ethereal_rgb(eth, entry.pick.color.as_deref(), &palette) {
            drivers.retain(|d| d.0 != 15 && d.0 != 16);
            drivers.push((15, "PATTACH_WORLDORIGIN".to_string(), format!("{r},{g},{b}")));
            drivers.push((16, "PATTACH_WORLDORIGIN".to_string(), "1,0,0".to_string()));
        }
        let mut line = crate::glow::config_line(npc, &eth.system, &drivers, host_model.as_deref(), &[eth.system.clone()]);
        line.push_str("|3");
        if !out.contains(&line) {
            out.push(line);
        }
        if let Some(ref hm) = host_model {
            let nm = format!("nomerge|{}", hm.to_ascii_lowercase());
            if !out.contains(&nm) {
                out.push(nm);
            }
        }
    }
    out
}

/// Lines for Dota's in-game Item Details page Ethereal Gem socket (`РЕДКИЕ ГНЁЗДА` / `RARE SOCKETS`):
/// - `ethgem|<id>|<label>|<hex_or_empty>|<colorable:0/1>|<seasonal:0/1>`
/// - `ethpick|<item_name>|<effect_id>|<color_or_empty>`
pub fn ethereal_ui_lines(data: &crate::gamedata::GameData, picks: &[ChosenEthereal]) -> Vec<String> {
    let mut out = Vec::with_capacity(data.ethereal_gems.len() + picks.len());
    for g in &data.ethereal_gems {
        let hex = g
            .default_color
            .map(|[r, gr, b]| format!("{r:02X}{gr:02X}{b:02X}"))
            .unwrap_or_default();
        let label = g.label().replace('|', " ");
        out.push(format!(
            "ethgem|{}|{}|{}|{}|{}",
            g.id,
            label,
            hex,
            u8::from(g.colorable),
            u8::from(g.seasonal)
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for p in picks {
        let name = p.item_name.trim();
        if name.is_empty() {
            continue;
        }
        let low = name.to_ascii_lowercase();
        if !seen.insert(low) {
            continue;
        }
        let color = p.pick.color.as_deref().unwrap_or("").trim().replace('|', " ");
        let def = p.item_def.unwrap_or(0);
        out.push(format!("ethpick|{}|{}|{}|{}", name.replace('|', " "), p.pick.effect, color, def));
    }
    out
}

/// Lines for Dota's in-game Item Details page Common Sockets (`ОБЫЧНЫЕ ГНЁЗДА` / `COMMON SOCKETS`):
/// - `kingem|<npc>|<id>|<label>|<hero_id>`
/// - `kinpick|<npc>|<id1,id2,...>|<hero_id>`
/// - `kinitem|<def>|<id1,id2,...>`
pub fn kinetic_ui_lines(
    data: &crate::gamedata::GameData,
    picks: &[(String, u32)],
    item_picks: &[(u32, Vec<u32>)],
) -> Vec<String> {
    let mut out = Vec::with_capacity(data.kinetic_gems.len() + picks.len() + item_picks.len());
    for g in &data.kinetic_gems {
        if g.npc.is_empty() {
            continue;
        }
        let label = g.label().replace('|', " ");
        let hero_id = data.hero_ids.get(&g.npc).copied().unwrap_or(0);
        out.push(format!("kingem|{}|{}|{}|{}", g.npc, g.id, label, hero_id));
    }
    let mut by_npc: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for (hero, id) in picks {
        let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else { continue };
        let list = by_npc.entry(npc.to_ascii_lowercase()).or_default();
        if !list.contains(id) {
            list.push(*id);
        }
    }
    for (npc, ids) in by_npc {
        let joined: Vec<String> = ids.iter().map(u32::to_string).collect();
        let hero_id = data.hero_ids.get(&npc).copied().unwrap_or(0);
        out.push(format!("kinpick|{}|{}|{}", npc, joined.join(","), hero_id));
    }
    for (def, ids) in item_picks {
        if *def == 0 || ids.is_empty() {
            continue;
        }
        let joined: Vec<String> = ids.iter().map(u32::to_string).collect();
        out.push(format!("kinitem|{}|{}", def, joined.join(",")));
    }
    out
}
