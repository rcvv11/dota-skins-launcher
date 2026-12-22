use super::*;

// ---------------------------------------------------------------- VDF lexer

use crate::vdf::{Lexer, Tok};

// ---------------------------------------------------------------- parsers

#[derive(Debug, Default, Clone)]
pub(super) struct Draft {
    /// Key of the block in the schema (item index or prefab name).
    pub(super) block: Option<String>,
    pub(super) name: Option<String>,
    pub(super) prefab: Option<String>,
    pub(super) item_name: Option<String>,
    pub(super) used_by_heroes: Option<String>,
    pub(super) heroes: Vec<String>,
    pub(super) item_slot: Option<String>,
    pub(super) item_rarity: Option<String>,
    pub(super) image_inventory: Option<String>,
    pub(super) model_player: Option<String>,
    pub(super) item_quality: Option<String>,
    /// visuals/asset_modifier blocks of type "model": (asset, replacement)
    pub(super) model_swaps: Vec<(String, String)>,
    /// asset_modifier block being read: (type, asset, modifier, style)
    pending_modifier: (String, String, String, Option<u32>),
}

impl Draft {
    fn modifier_field(&mut self, key: &str, value: &str) {
        match key {
            "type" => self.pending_modifier.0 = value.to_string(),
            "asset" => self.pending_modifier.1 = value.to_string(),
            "modifier" => self.pending_modifier.2 = value.to_string(),
            "style" => self.pending_modifier.3 = value.trim().parse::<u32>().ok(),
            _ => {}
        }
    }

    fn modifier_done(&mut self) {
        let (kind, asset, modifier, style) = std::mem::take(&mut self.pending_modifier);
        if style.is_some_and(|s| s != 0) || !modifier.ends_with(".vmdl") {
            return;
        }
        // "model": one model replaced by another (e.g. a refit of another slot);
        // "entity_model" on the hero itself: a new body (arcanas). The npc name is
        // resolved to the hero's base model when the catalog is written.
        let keep = (kind == "model" && asset.ends_with(".vmdl"))
            || (kind == "entity_model" && asset.starts_with("npc_dota_hero_"));
        if keep {
            self.model_swaps.push((asset, modifier));
        }
    }

    /// Heroes come either as a legacy string or as a nested `used_by_heroes` block.
    pub(super) fn hero_list(&self) -> String {
        if !self.heroes.is_empty() {
            return self.heroes.join(",");
        }
        self.used_by_heroes.clone().unwrap_or_default()
    }

    fn add_hero(&mut self, hero: &str) {
        let hero = hero.trim();
        if hero.starts_with("npc_dota_hero") && !self.heroes.iter().any(|h| h == hero) {
            self.heroes.push(hero.to_string());
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        let target = match key {
            "name" => &mut self.name,
            "prefab" => &mut self.prefab,
            "item_name" => &mut self.item_name,
            "used_by_heroes" => &mut self.used_by_heroes,
            "item_slot" => &mut self.item_slot,
            "item_rarity" => &mut self.item_rarity,
            "image_inventory" => &mut self.image_inventory,
            "model_player" => &mut self.model_player,
            "item_quality" => &mut self.item_quality,
            _ => return,
        };
        let slot = target.get_or_insert_with(String::new);
        slot.clear();
        slot.push_str(value);
    }
}

/// Parses `items_game/items` and fills missing `item_slot` / `item_rarity`
/// from the item's prefab (e.g. plain wearables default to the weapon slot).
pub(super) fn parse_items(text: &str) -> Vec<Draft> {
    let mut items = parse_section(text, "items");
    let prefabs: HashMap<String, Draft> = parse_section(text, "prefabs")
        .into_iter()
        .filter_map(|d| d.block.clone().map(|k| (k, d)))
        .collect();

    for item in &mut items {
        if item
            .name
            .as_deref()
            .is_some_and(|n| n.starts_with("River Vial: "))
        {
            item.item_slot = Some("river_vial".to_string());
        }
        let Some(prefab) = item.prefab.clone() else {
            continue;
        };
        for name in prefab.split_whitespace() {
            let Some(base) = prefabs.get(name) else {
                continue;
            };
            if item.item_slot.is_none() {
                item.item_slot = base.item_slot.clone();
            }
            if item.item_rarity.is_none() {
                item.item_rarity = base.item_rarity.clone();
            }
        }
    }
    items
}

/// items_game/items/<id>/visuals/asset_modifier*
fn is_modifier_block(stack: &[String]) -> bool {
    stack.len() == 5 && stack[3] == "visuals" && stack[4].starts_with("asset_modifier")
}

fn parse_section(text: &str, section: &str) -> Vec<Draft> {
    let mut lexer = Lexer::new(text);
    let mut stack: Vec<String> = Vec::with_capacity(8);
    let mut draft: Option<Draft> = None;
    let mut out: Vec<Draft> = Vec::new();

    let in_items =
        |stack: &[String]| stack.len() >= 2 && stack[0] == "items_game" && stack[1] == section;

    while let Some(token) = lexer.next() {
        match token {
            Tok::Str(key) => match lexer.next() {
                Some(Tok::Str(value)) => {
                    if stack.len() == 3 && in_items(&stack) {
                        if let Some(d) = draft.as_mut() {
                            d.set(key, value);
                        }
                    } else if stack.len() == 4 && in_items(&stack) && stack[3] == "used_by_heroes" {
                        if let Some(d) = draft.as_mut() {
                            d.add_hero(key);
                        }
                    } else if is_modifier_block(&stack) && in_items(&stack) {
                        if let Some(d) = draft.as_mut() {
                            d.modifier_field(key, value);
                        }
                    }
                }
                Some(Tok::Open) => {
                    stack.push(key.to_string());
                    if stack.len() == 3 && in_items(&stack) {
                        draft = Some(Draft {
                            block: Some(key.to_string()),
                            ..Draft::default()
                        });
                    }
                }
                Some(Tok::Close) | None => break,
            },
            Tok::Open => stack.push(String::from("?")),
            Tok::Close => {
                if stack.len() == 3 && in_items(&stack) {
                    if let Some(d) = draft.take() {
                        out.push(d);
                    }
                } else if is_modifier_block(&stack) && in_items(&stack) {
                    if let Some(d) = draft.as_mut() {
                        d.modifier_done();
                    }
                }
                stack.pop();
            }
        }
    }
    // A truncated schema can still have many complete item blocks.
    // Never publish that prefix as the entire catalog.
    if !stack.is_empty() {
        out.clear();
    }
    out
}

pub(super) fn parse_tokens(text: &str) -> HashMap<String, String> {
    let mut lexer = Lexer::new(text);
    let mut stack: Vec<String> = Vec::with_capacity(4);
    let mut out: HashMap<String, String> = HashMap::new();

    while let Some(token) = lexer.next() {
        match token {
            Tok::Str(key) => match lexer.next() {
                Some(Tok::Str(value)) => {
                    if stack.len() == 2 && stack[0] == "lang" && stack[1] == "Tokens" {
                        out.insert(
                            key.trim_start_matches('#').to_lowercase(),
                            value.to_string(),
                        );
                    }
                }
                Some(Tok::Open) => stack.push(key.to_string()),
                Some(Tok::Close) | None => break,
            },
            Tok::Open => stack.push(String::from("?")),
            Tok::Close => {
                stack.pop();
            }
        }
    }
    if !stack.is_empty() {
        out.clear();
    }
    out
}

type HeroMaps = (HashMap<String, String>, HashMap<String, String>);

pub(super) fn parse_heroes(text: &str) -> Result<HeroMaps, String> {
    let json: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("heroes.json: {e}"))?;
    let mut names = HashMap::new();
    let mut slugs = HashMap::new();

    if let Some(map) = json.as_object() {
        for value in map.values() {
            let npc = value.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let localized = value
                .get("localized_name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if npc.is_empty() {
                continue;
            }
            if !localized.is_empty() {
                names.insert(npc.to_string(), localized.to_string());
            }
            if let Some(img) = value.get("img").and_then(|v| v.as_str()) {
                let file = img
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .split('?')
                    .next()
                    .unwrap_or("");
                let slug = file.trim_end_matches(".png");
                if !slug.is_empty() {
                    slugs.insert(npc.to_string(), slug.to_string());
                }
            }
        }
    }
    Ok((names, slugs))
}

pub(super) fn localize(tokens: &HashMap<String, String>, raw: &str) -> Option<String> {
    let key = raw.trim().trim_start_matches('#').to_lowercase();
    if key.is_empty() {
        return None;
    }
    tokens.get(&key).cloned().filter(|s| !s.trim().is_empty())
}

pub(super) fn prettify(internal: &str) -> String {
    internal.replace('_', " ")
}

pub(super) fn hero_display(names: &HashMap<String, String>, used: &str) -> String {
    let mut list = hero_display_list(names, used);
    match list.len() {
        0 => "—".to_string(),
        1 => list.remove(0),
        n => format!("{} +{}", list[0], n - 1),
    }
}

pub(super) fn hero_display_list(names: &HashMap<String, String>, used: &str) -> Vec<String> {
    let mut list: Vec<String> = used
        .split(',')
        .map(|s| s.trim())
        .filter(|s| s.starts_with("npc_dota_hero"))
        .map(|npc| {
            names
                .get(npc)
                .cloned()
                .unwrap_or_else(|| npc.trim_start_matches("npc_dota_hero_").replace('_', " "))
        })
        .collect();
    list.sort();
    list.dedup();
    list
}
