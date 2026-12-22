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
            Some(GemColor {
                name,
                label,
                hex: hex_clean,
                rgb,
            })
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
    KNOWN_GEM_ITEMS
        .iter()
        .any(|n| n.eq_ignore_ascii_case(&skin.name))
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
            if !self.label_en.is_empty() {
                &self.label_en
            } else {
                &self.name
            }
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
    /// True for modern seasonal unusual effects.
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

mod emit;
mod parse;

pub use emit::*;
pub use parse::*;
