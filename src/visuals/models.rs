//! Wearable style and material selection, unit model lookup and compiled model swaps.

use super::{children, HeroItem, ItemRef, Table};
use crate::extract::compiled_path;
use crate::schema::scalar;
use std::collections::HashMap;

impl Table {
    pub fn player_model(&self, item: &ItemRef) -> Option<String> {
        let (open, close) = self.find(item)?;
        scalar(&self.text[open..=close], b"model_player").filter(|p| p.ends_with(".vmdl"))
    }

    /// Whether the item's visuals say `"skip_model_combine" "1"`.
    pub fn skips_model_combine(&self, item: &ItemRef) -> bool {
        let text: &[u8] = &self.text;
        let Some(block) = self.find(item) else {
            return false;
        };
        children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))
            .is_some_and(|(_, open, close)| {
                scalar(&text[open..=close], b"skip_model_combine").is_some_and(|v| v.trim() == "1")
            })
    }

    /// The material group the item's `visuals` pick (`"skin" "2"` right in
    /// `visuals`, not inside an `asset_modifier`).
    pub fn visual_skin(&self, item: &ItemRef) -> Option<u32> {
        let text: &[u8] = &self.text;
        let block = self.find(item)?;
        let (_, v_open, v_close) = children(text, block)
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("visuals"))?;
        // Blank out the nested blocks, then look for the key at the top level.
        let mut top = text[v_open + 1..v_close].to_vec();
        for (_, open, close) in children(text, (v_open, v_close)) {
            if let Some(slice) = top.get_mut(open - v_open - 1..=close - v_open - 1) {
                slice.fill(b' ');
            }
        }
        // Prefer a style-bound `model_skin` modifier over `styles/<n>/skin` and
        // the top-level `visuals/skin` fallback.
        for (_, o, c) in children(text, (v_open, v_close)) {
            let body = &text[o..=c];
            if scalar(body, b"type").as_deref() == Some("model_skin")
                && scalar(body, b"style").and_then(|v| v.trim().parse::<u32>().ok())
                    == Some(item.style)
            {
                if let Some(skin) = scalar(body, b"skin").and_then(|v| v.trim().parse().ok()) {
                    return Some(skin);
                }
            }
        }
        if let Some((_, s_open, s_close)) = children(text, (v_open, v_close))
            .into_iter()
            .find(|(k, ..)| k.eq_ignore_ascii_case("styles"))
        {
            if let Some((_, o, c)) = children(text, (s_open, s_close))
                .into_iter()
                .find(|(k, ..)| k.trim() == item.style.to_string())
            {
                if let Some(skin) =
                    scalar(&text[o..=c], b"skin").and_then(|v| v.trim().parse().ok())
                {
                    return Some(skin);
                }
            }
        }
        if let Some(skin) = scalar(&top, b"skin").and_then(|v| v.trim().parse().ok()) {
            return Some(skin);
        }
        // Fallback to a style-independent `model_skin` modifier when present.
        children(text, (v_open, v_close))
            .into_iter()
            .find_map(|(_, o, c)| {
                let body = &text[o..=c];
                (scalar(body, b"type").as_deref() == Some("model_skin")
                    && scalar(body, b"style").is_none())
                .then(|| scalar(body, b"skin").and_then(|v| v.trim().parse().ok()))
                .flatten()
            })
    }

    /// The models an item's styles give (`visuals` > `styles` > `N` > `model_player`).
    pub(super) fn style_models(&self, block: (usize, usize)) -> Vec<String> {
        let text: &[u8] = &self.text;
        let child = |range: (usize, usize), name: &str| {
            children(text, range)
                .into_iter()
                .find(|(k, ..)| k.eq_ignore_ascii_case(name))
                .map(|(_, o, c)| (o, c))
        };
        let Some(styles) = child(block, "visuals").and_then(|v| child(v, "styles")) else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        for (_, open, close) in children(text, styles) {
            let body = &text[open..=close];
            for key in [
                &b"model_player"[..],
                b"model_player1",
                b"model_player2",
                b"model_player3",
            ] {
                if let Some(m) = scalar(body, key)
                    .map(|m| m.trim().to_string())
                    .filter(|m| m.ends_with(".vmdl"))
                {
                    if !out.contains(&m) {
                        out.push(m);
                    }
                }
            }
        }
        out
    }

    /// The model the item's chosen style gives instead of its usual one (`visuals` >
    /// `styles` > `<style>` > `model_player`), when that style has one.
    pub fn style_model(&self, item: &ItemRef) -> Option<String> {
        if item.style == 0 {
            return None;
        }
        let text: &[u8] = &self.text;
        let child = |range: (usize, usize), name: &str| {
            children(text, range)
                .into_iter()
                .find(|(k, ..)| k.trim().eq_ignore_ascii_case(name))
                .map(|(_, o, c)| (o, c))
        };
        let styles = child(self.find(item)?, "visuals").and_then(|v| child(v, "styles"))?;
        let (open, close) = child(styles, &item.style.to_string())?;
        scalar(&text[open..=close], b"model_player")
            .map(|m| m.trim().to_string())
            .filter(|m| m.ends_with(".vmdl"))
    }
}

/// Unit name -> its `Model`, from `npc_units.txt` or a hero script. Also
/// records `<unit>_variant_<n>` for numbered `Model<n>` keys and maps each
/// unit's `BaseClass` to its model.
fn unit_models(script: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut bases: Vec<(String, String)> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    crate::vdf::for_each_token(script.as_bytes(), |tok| match tok {
        b"{" => stack.push(pending.take().unwrap_or_default()),
        b"}" => {
            pending = None;
            stack.pop();
        }
        raw => {
            let word = String::from_utf8_lossy(raw).into_owned();
            match pending.take() {
                Some(key) if stack.len() == 2 => {
                    let unit = &stack[1];
                    let lower = key.to_ascii_lowercase();
                    if lower == "model" {
                        out.entry(format!("{unit}_variant_0"))
                            .or_insert_with(|| word.clone());
                        out.entry(unit.clone()).or_insert(word);
                    } else if let Some(n) = lower
                        .strip_prefix("model")
                        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                    {
                        if word.ends_with(".vmdl") {
                            out.entry(format!("{unit}_variant_{n}")).or_insert(word);
                        }
                    } else if lower == "baseclass" {
                        bases.push((unit.clone(), word));
                    }
                }
                Some(_) => {}
                None => pending = Some(word),
            }
        }
    });
    for (unit, base) in bases {
        if let Some(model) = out.get(&unit).cloned() {
            out.entry(base).or_insert(model);
        }
    }
    out
}

/// The model of the unit an item names. Items and unit scripts number levels
/// differently (`..._1` vs unsuffixed, or trailing digits without `_`), so the
/// level suffix is tried both ways.
pub(super) fn unit_model<'u>(
    units: &'u HashMap<String, String>,
    asset: &str,
) -> Option<&'u String> {
    if let Some(m) = units.get(asset) {
        return Some(m);
    }
    let base = asset.trim_end_matches(|c: char| c.is_ascii_digit());
    if base.len() < asset.len() {
        if let Some(m) = units.get(base.trim_end_matches('_')) {
            return Some(m);
        }
    }
    let mut levels: Vec<(&String, &String)> = units
        .iter()
        .filter(|(k, _)| {
            k.strip_prefix(asset)
                .map(|rest| rest.trim_start_matches('_'))
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    levels.sort();
    levels.first().map(|(_, m)| *m)
}

/// Unit and hero name -> its `Model`, from `npc_units.txt` and hero scripts in the game's pak.
pub fn all_unit_models(game_dir: &std::path::Path) -> Result<HashMap<String, String>, String> {
    let scripts = crate::vpk::read_matching(game_dir, |p| {
        p == "scripts/npc/npc_units.txt"
            || p.strip_prefix("scripts/npc/heroes/")
                .is_some_and(|f| f.ends_with(".txt"))
    })?;
    let mut keys: Vec<&String> = scripts.keys().collect();
    keys.sort();
    let mut out = HashMap::new();
    for k in keys {
        for (unit, model) in unit_models(&String::from_utf8_lossy(&scripts[k])) {
            out.entry(unit).or_insert(model);
        }
    }
    Ok(out)
}

/// Compiled `asset -> modifier` of the hero items' `model` swaps.
pub fn model_swaps(table: &Table, items: &[HeroItem]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for h in items {
        for m in table.modifiers(&h.item).unwrap_or_default() {
            if m.kind != "model" {
                continue;
            }
            let (Some(asset), Some(modifier)) = (m.asset, m.modifier) else {
                continue;
            };
            if asset.ends_with(".vmdl") && modifier.ends_with(".vmdl") {
                out.entry(compiled_path(&asset))
                    .or_insert_with(|| compiled_path(&modifier));
            }
        }
    }
    out
}
