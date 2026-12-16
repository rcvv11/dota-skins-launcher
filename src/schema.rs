//! Byte-level patcher for `scripts/items/items_game.txt` (stand-in models & `skip_model_combine`).

use std::collections::HashMap;

use crate::extract::Skip;

/// Where the item table sits inside the game and inside our override pak.
pub const SCHEMA_PATH: &str = "scripts/items/items_game.txt";

/// One item to put on an empty hero slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    /// Hero display name as the catalog has it ("Anti-Mage").
    pub hero: String,
    pub slot: String,
    /// `model_player` from the catalog (a `.vmdl` path).
    pub model: String,
    /// Item name, used in the "skipped" report.
    pub name: String,
}

/// The table's text with every pick written in, and the picks it could not do.
/// Not used by Apply any more: a modified item table fails Dota's check before
/// online play. Kept for the tests and the record of what was tried.
#[allow(dead_code)]
pub fn patch(text: &[u8], picks: &[Pick], npcs: &HashMap<String, String>) -> (Vec<u8>, Vec<Skip>) {
    let mut out = text.to_vec();
    let mut skipped = Vec::new();
    // Later picks must not undo earlier ones: each block is edited once, first
    // pick wins (the profile has one item per slot and hero anyway).
    let mut done: Vec<String> = Vec::new();
    for pick in picks {
        let model = pick.model.trim();
        if model.is_empty() {
            skipped.push(Skip::new(
                &pick.name,
                crate::tr!("у предмета нет модели в каталоге (model_player пустой)", "the item has no model in the catalog (model_player is empty)"),
            ));
            continue;
        }
        let Some(npc) = npcs.get(&norm(&pick.hero)) else {
            skipped.push(Skip::new(
                &pick.name,
                crate::trf!("не удалось определить героя «{}» в схеме игры", "could not determine the hero «{}» in the game schema", pick.hero),
            ));
            continue;
        };
        let Some(block) = find_default_item(&out, npc, &pick.slot) else {
            skipped.push(Skip::new(
                &pick.name,
                crate::trf!("в схеме игры нет стандартного предмета для слота «{}»", "the game schema has no default item for slot «{}»",
                    pick.slot
                ),
            ));
            continue;
        };
        let key = format!("{npc}|{}", pick.slot);
        if done.contains(&key) {
            continue;
        }
        let model_path = if model.to_lowercase().ends_with(".vmdl") {
            model.to_string()
        } else {
            format!("{model}.vmdl")
        };
        match write_model_player(&out, block, &model_path) {
            Ok(next) => {
                out = next;
                done.push(key);
            }
            Err(e) => skipped.push(Skip::new(&pick.name, e)),
        }
    }
    (out, skipped)
}

/// The stand-in model of a hero's empty slot: the item table gives the slot's
/// default item this model (an invisible one, shipped in our pak), so Dota puts
/// a wearable there from its start, and changer.dll swaps the file for a picked
/// item without a restart.
pub fn placeholder(npc: &str, slot: &str) -> String {
    format!("models/items/dota_skins_slots/{}/{}.vmdl", npc.to_ascii_lowercase(), slot.to_ascii_lowercase())
}

/// Slots that get a stand-in: worn models (not personas, abilities, costumes…).
pub fn wearable_slot(slot: &str) -> bool {
    matches!(
        slot.to_ascii_lowercase().as_str(),
        "head" | "weapon" | "shoulder" | "back" | "arms" | "belt" | "offhand_weapon" | "armor" | "legs" | "misc"
            | "tail" | "mount" | "neck" | "body_head" | "gloves"
    )
}

/// Classic and persona hero cosmetic, body, summon, shapeshift and ability slots
/// handled by Dota's native hero loadout immediately (excluding taunts, personas,
/// voice, effigies and global slots).
pub fn quick_equip_slot(slot: &str) -> bool {
    let s = slot.to_ascii_lowercase();
    if let Some(base) = s.strip_suffix("_persona_1") {
        return !base.is_empty() && !base.starts_with("hero_effigy") && !base.starts_with("ability_effects") && quick_equip_slot(base);
    }
    wearable_slot(&s)
        || matches!(
            s.as_str(),
            "hero_base"
                | "costume"
                | "weapon2"
                | "offhand_weapon2"
                | "shapeshift"
                | "summon"
                | "ability1"
                | "ability2"
                | "ability3"
                | "ability4"
                | "ability_ultimate"
                | "ability_attack"
                | "ambient_effects"
                | "head_effect"
                | "ability_effects_1"
                | "ability_effects_2"
                | "ability_effects_3"
                | "ability_effects_4"
                | "ability_effects_5"
                | "ability_effects_6"
                | "ability_effects_7"
                | "ability_effects_8"
                | "ability_effects_9"
        )
}

/// The table with a stand-in `model_player` in each default item of `slots`
/// (`(npc, slot)`) that has no model, and the slots that got one. One pass:
/// all edits are collected, then the text is rebuilt once.
pub fn with_placeholders(text: &[u8], slots: &std::collections::HashSet<(String, String)>) -> (Vec<u8>, Vec<(String, String)>) {
    let mut edits: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut placed = Vec::new();
    if let (Some(items_open), Some(items_close)) =
        (items_section(text), items_section(text).and_then(|o| block_end(text, o)))
    {
        let mut pos = items_open + 1;
        while pos < items_close {
            let Some(open) = crate::vdf::next_open_brace(text, pos, items_close) else { break };
            let Some(close) = block_end(text, open).filter(|&c| c < items_close) else { break };
            pos = close + 1;
            let block = &text[open..=close];
            if !has_scalar(block, b"prefab", b"default_item") {
                continue;
            }
            let Some(hero) = hero_of(block) else { continue };
            let slot = slot_of(block).unwrap_or_else(|| "weapon".into());
            let key = (hero.to_ascii_lowercase(), slot.to_ascii_lowercase());
            // the first default item of a hero and slot is the one Dota uses
            if !slots.contains(&key) || !seen.insert(key.clone()) {
                continue;
            }
            let model = placeholder(&key.0, &key.1);
            if let Some(at) = find_from(block, b"\"model_player\"", 0) {
                let after = at + b"\"model_player\"".len();
                let Some(v) = quoted_value(&block[after..]) else { continue };
                if !v.iter().all(|c| c.is_ascii_whitespace()) {
                    continue; // has a model: the file is swapped as usual
                }
                let start = open + after + (v.as_ptr() as usize - block[after..].as_ptr() as usize);
                edits.push((start, start + v.len(), model.into_bytes()));
            } else {
                let eol: &[u8] = if find_from(block, b"\r\n", 0).is_some() { b"\r\n" } else { b"\n" };
                let mut line = eol.to_vec();
                line.extend_from_slice(b"\t\t\t\"model_player\"\t\t\"");
                line.extend_from_slice(model.as_bytes());
                line.push(b'"');
                edits.push((close, close, line));
            }
            placed.push(key);
        }
    }
    edits.sort_by_key(|e| e.0);
    let mut out = Vec::with_capacity(text.len() + edits.iter().map(|e| e.2.len()).sum::<usize>());
    let mut last = 0;
    for (start, end, bytes) in edits {
        out.extend_from_slice(&text[last..start]);
        out.extend_from_slice(&bytes);
        last = end;
    }
    out.extend_from_slice(&text[last..]);
    (out, placed)
}

/// Hero display name (normalised: letters and digits only) -> `npc_dota_hero_*`
/// as the table spells it. The generator's cached heroes.json is the exact
/// source; the table itself is the fallback, matching on the name with
/// separators dropped ("Anti-Mage" == "antimage").
pub fn hero_npcs(text: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (npc, names) in table_heroes(text) {
        for n in names {
            out.entry(n).or_insert_with(|| npc.clone());
        }
    }
    if let Ok(raw) = std::fs::read_to_string(
        crate::config::app_dir().join("cache").join("heroes.json"),
    ) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(map) = v.as_object() {
                for h in map.values() {
                    let (Some(local), Some(name)) = (
                        h.get("localized_name").and_then(|s| s.as_str()),
                        h.get("name").and_then(|s| s.as_str()),
                    ) else {
                        continue;
                    };
                    out.insert(norm(local), name.to_string());
                }
            }
        }
    }
    out
}

/// A hero name reduced to letters and digits, lower-cased: the catalog says
/// "Anti-Mage" and "Shadow Fiend", the table says `antimage` and `nevermore`.
pub fn norm(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Every hero the table names, with the spellings it uses for them:
/// `npc_dota_hero_antimage` gives `npc_dota_hero_antimage` and `antimage`.
fn table_heroes(text: &[u8]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = find_from(text, b"\"used_by_heroes\"", from) {
        from = at + 1;
        let Some(open) = crate::vdf::next_open_brace(text, at, text.len()) else { break };
        let Some(close) = block_end(text, open) else { break };
        let body = &text[open + 1..close];
        let mut pos = 0;
        while let Some(q) = find_from(body, b"\"", pos) {
            let Some(end) = find_from(body, b"\"", q + 1) else { break };
            let name = String::from_utf8_lossy(&body[q + 1..end]).into_owned();
            pos = end + 1;
            if !name.starts_with("npc_dota_hero_") {
                continue;
            }
            let plain = norm(name.trim_start_matches("npc_dota_hero_"));
            let entry = (name.clone(), vec![norm(&name), plain]);
            if !out.iter().any(|(n, _): &(String, Vec<String>)| n == &name) {
                out.push(entry);
            }
        }
    }
    out
}

/// Byte range of the `default_item` block for `npc` in `slot`.
pub(crate) fn find_default_item(text: &[u8], npc: &str, slot: &str) -> Option<(usize, usize)> {
    let items_open = items_section(text)?;
    let items_close = block_end(text, items_open)?;
    let mut pos = items_open + 1;
    while pos < items_close {
        let Some(open) = crate::vdf::next_open_brace(text, pos, items_close) else { break };
        let Some(close) = block_end(text, open).filter(|&c| c < items_close) else { break };
        let block = &text[open..=close];
        pos = close + 1;
        if !has_scalar(block, b"prefab", b"default_item") {
            continue;
        }
        // No `item_slot` means the schema default, "weapon" (Anti-Mage's Glaive).
        if slot_of(block).as_deref().unwrap_or("weapon") != slot {
            continue;
        }
        if !hero_of(block).is_some_and(|h| h.eq_ignore_ascii_case(npc)) {
            continue;
        }
        return Some((open, close));
    }
    None
}

/// The hero (npc name) and slot of a default item (`"prefab" "default_item"`) by its
/// definition index, None for any other item: a press on a slot's default item in Dota's
/// wardrobe takes the preset's item of that slot out.
pub fn default_item_slot(text: &[u8], def: u32) -> Option<(String, String)> {
    let items_open = items_section(text)?;
    let items_close = block_end(text, items_open)?;
    let key = format!("\"{def}\"");
    let mut from = items_open;
    while let Some(at) = find_from(text, key.as_bytes(), from) {
        if at >= items_close {
            break;
        }
        from = at + key.len();
        // an item's own key: alone on its line at the section's depth, its block after it
        let line_start = text[..at].iter().rposition(|&c| c == b'\n').map_or(0, |p| p + 1);
        if &text[line_start..at] != b"\t\t" {
            continue;
        }
        let rest = &text[from..];
        let Some(skip) = rest.iter().position(|c| !c.is_ascii_whitespace()) else { break };
        if rest[skip] != b'{' {
            continue;
        }
        let open = from + skip;
        let close = block_end(text, open)?;
        let block = &text[open..=close];
        if !has_scalar(block, b"prefab", b"default_item") {
            return None;
        }
        return Some((hero_of(block)?, slot_of(block).unwrap_or_else(|| "weapon".into())));
    }
    None
}

/// The `{` that opens the table's `"items"` section.
pub(crate) fn items_section(text: &[u8]) -> Option<usize> {
    let at = find_from(text, b"\"items\"", 0)?;
    crate::vdf::next_open_brace(text, at, text.len())
}

/// Whether the block has `"key"` followed by exactly `value`.
pub(crate) fn has_scalar(block: &[u8], key: &[u8], value: &[u8]) -> bool {
    let mut pat = Vec::with_capacity(key.len() + 2);
    pat.push(b'"');
    pat.extend_from_slice(key);
    pat.push(b'"');
    let mut from = 0;
    while let Some(at) = find_from(block, &pat, from) {
        from = at + pat.len();
        let Some(v) = quoted_value(&block[from..]) else { continue };
        if v == value {
            return true;
        }
    }
    false
}

/// `item_slot` of a block.
pub(crate) fn slot_of(block: &[u8]) -> Option<String> {
    scalar(block, b"item_slot").or_else(|| scalar(block, b"item_region"))
}

/// The first hero a block is for.
pub(crate) fn hero_of(block: &[u8]) -> Option<String> {
    let at = find_from(block, b"\"used_by_heroes\"", 0)?;
    let open = crate::vdf::next_open_brace(block, at, block.len())?;
    let close = block_end(block, open)?;
    let body = &block[open + 1..close];
    let q = find_from(body, b"\"", 0)?;
    let end = find_from(body, b"\"", q + 1)?;
    Some(String::from_utf8_lossy(&body[q + 1..end]).into_owned())
}

/// A `"key"  "value"` scalar of a block.
pub(crate) fn scalar(block: &[u8], key: &[u8]) -> Option<String> {
    let mut pat = Vec::with_capacity(key.len() + 2);
    pat.push(b'"');
    pat.extend_from_slice(key);
    pat.push(b'"');
    let at = find_from(block, &pat, 0)?;
    let v = quoted_value(&block[at + pat.len()..])?;
    Some(String::from_utf8_lossy(v).into_owned())
}

/// The next `"..."` value in `rest`, without its quotes.
pub(crate) fn quoted_value(rest: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while i < rest.len() && (rest[i] as char).is_whitespace() {
        i += 1;
    }
    if rest.get(i) != Some(&b'"') {
        return None;
    }
    let start = i + 1;
    let end = find_from(rest, b"\"", start)?;
    Some(&rest[start..end])
}

/// Adds `"skip_model_combine" "1"` to all items matching the given `(npc, slot)` pairs.
pub fn skip_combine(text: &[u8], targets: &[(String, String)]) -> Vec<u8> {
    if targets.is_empty() {
        return text.to_vec();
    }
    // Every item of that hero and slot: the default one and any the player may
    // wear instead (a bought bow). Spans first, then inserted from the end so
    // earlier offsets stay valid.
    let wanted: std::collections::HashSet<(String, String)> =
        targets.iter().map(|(npc, s)| (npc.to_ascii_lowercase(), s.clone())).collect();
    let wanted_slots: std::collections::HashSet<&str> = targets.iter().map(|(_, s)| s.as_str()).collect();
    let mut spans = Vec::new();
    if let (Some(items_open), Some(items_close)) =
        (items_section(text), items_section(text).and_then(|o| block_end(text, o)))
    {
        let mut pos = items_open + 1;
        while pos < items_close {
            let Some(open) = crate::vdf::next_open_brace(text, pos, items_close) else { break };
            let Some(close) = block_end(text, open).filter(|&c| c < items_close) else { break };
            pos = close + 1;
            let block = &text[open..=close];
            let slot = slot_of(block).unwrap_or_else(|| "weapon".into());
            let fits = wanted_slots.contains(slot.as_str())
                && hero_of(block).is_some_and(|h| wanted.contains(&(h.to_ascii_lowercase(), slot.clone())));
            if fits {
                spans.push((open, close));
            }
        }
    }
    // all replacements/insertions at once: one rebuild of the ~50 MB text, not one per item
    let mut edits: Vec<(usize, usize, Vec<u8>)> =
        spans.into_iter().filter_map(|(open, close)| skip_flag_edit(text, open, close)).collect();
    edits.sort_by_key(|e| e.0);
    let mut out = Vec::with_capacity(text.len() + edits.iter().map(|e| e.2.len()).sum::<usize>());
    let mut last = 0;
    for (start, end, bytes) in edits {
        out.extend_from_slice(&text[last..start]);
        out.extend_from_slice(&bytes);
        last = end;
    }
    out.extend_from_slice(&text[last..]);
    out
}

/// Ensures `"skip_model_combine" "1"` in the visuals of the item block at `(open, close)`.
/// Replaces an existing `"0"` value in place or inserts a new entry if absent.
fn skip_flag_edit(out: &[u8], open: usize, close: usize) -> Option<(usize, usize, Vec<u8>)> {
        let block = &out[open..=close];
        if let Some(at) = find_from(block, b"\"skip_model_combine\"", 0) {
            let after = at + b"\"skip_model_combine\"".len();
            let v = quoted_value(&block[after..])?;
            if v.trim_ascii() == b"1" {
                return None;
            }
            let val_start = open + after + (v.as_ptr() as usize - block[after..].as_ptr() as usize);
            let val_end = val_start + v.len();
            return Some((val_start, val_end, b"1".to_vec()));
        }
        let eol: &[u8] = if find_from(block, b"\r\n", 0).is_some() { b"\r\n" } else { b"\n" };
        let line = |indent: &[u8]| {
            let mut l = Vec::new();
            l.extend_from_slice(eol);
            l.extend_from_slice(indent);
            l.extend_from_slice(b"\"skip_model_combine\"		\"1\"");
            l
        };
        let next = match find_from(block, b"\"visuals\"", 0)
            .and_then(|at| crate::vdf::next_open_brace(block, at, block.len()))
        {
            // right after the visuals' opening brace
            Some(v) => {
                (open + v + 1, open + v + 1, line(b"				"))
            }
            // no visuals yet: a new block before the item's closing brace
            None => {
                let mut b = Vec::new();
                b.extend_from_slice(eol);
                b.extend_from_slice(b"			\"visuals\"");
                b.extend_from_slice(eol);
                b.extend_from_slice(b"			{");
                b.extend_from_slice(&line(b"				"));
                b.extend_from_slice(eol);
                b.extend_from_slice(b"			}");
                (close, close, b)
            }
        };
        Some(next)
}

fn write_model_player(text: &[u8], (open, close): (usize, usize), model: &str) -> Result<Vec<u8>, String> {
    let block = &text[open..=close];
    if let Some(at) = find_from(block, b"\"model_player\"", 0) {
        let after = at + b"\"model_player\"".len();
        let Some(v) = quoted_value(&block[after..]) else {
            return Err(crate::tr!("в схеме битое поле model_player", "broken model_player field in the schema").into());
        };
        let value_start = open + after + (v.as_ptr() as usize - block[after..].as_ptr() as usize);
        let value_end = value_start + v.len();
        let mut out = Vec::with_capacity(text.len());
        out.extend_from_slice(&text[..value_start]);
        out.extend_from_slice(model.as_bytes());
        out.extend_from_slice(&text[value_end..]);
        return Ok(out);
    }
    // No field yet: put it right before the block's closing brace, keeping the
    // file's own line ending.
    let eol: &[u8] = if find_from(block, b"\r\n", 0).is_some() { b"\r\n" } else { b"\n" };
    let mut line = Vec::new();
    line.extend_from_slice(eol);
    line.extend_from_slice(b"\t\t\t\"model_player\"\t\t\"");
    line.extend_from_slice(model.as_bytes());
    line.push(b'"');
    let mut out = Vec::with_capacity(text.len() + line.len());
    out.extend_from_slice(&text[..close]);
    out.extend_from_slice(&line);
    out.extend_from_slice(&text[close..]);
    Ok(out)
}

pub(crate) fn find_from(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

pub(crate) use crate::vdf::block_end;

#[cfg(test)]
mod tests {
    use super::block_end;

    #[test]
    fn block_end_ignores_quoted_and_commented_braces() {
        let sample = br#"{
            "desc" "has } and { and \"}\" inside"
            // comment with } brace
            "nested" { "ok" "1" }
        } trailing"#;
        let close = block_end(sample, 0).unwrap();
        assert_eq!(&sample[close..], b"} trailing");
    }

    #[test]
    fn skip_combine_flips_explicit_zero_to_one_and_inserts_when_missing() {
        let sample = br#""items_game"
{
	"items"
	{
		"100"
		{
			"item_slot"		"armor"
			"used_by_heroes"
			{
				"npc_dota_hero_test"		"1"
			}
			"visuals"
			{
				"skip_model_combine"		"0"
			}
		}
		"101"
		{
			"item_slot"		"back"
			"used_by_heroes"
			{
				"npc_dota_hero_test"		"1"
			}
		}
		"102"
		{
			"item_slot"		"armor"
			"used_by_heroes"
			{
				"npc_dota_hero_test"		"1"
			}
			"visuals"
			{
				"skip_model_combine"		"1"
			}
		}
	}
}
"#;
        let targets = vec![
            ("npc_dota_hero_test".into(), "armor".into()),
            ("npc_dota_hero_test".into(), "back".into()),
        ];
        let patched = super::skip_combine(sample, &targets);
        let text = String::from_utf8(patched).unwrap();
        assert!(!text.contains("\"skip_model_combine\"\t\t\"0\""));
        assert_eq!(text.matches("\"skip_model_combine\"\t\t\"1\"").count(), 3);
    }
}
