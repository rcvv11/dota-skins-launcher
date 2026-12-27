//! The items the Steam account wears in Dota: its own, bought ones.
//!
//! The game keeps a local copy of each account's inventory next to its files,
//! `game/dota/cache_<account>_1.soc`, with where each item is equipped. We prefer
//! the currently signed-in Steam user's cache (from Steam's `ActiveProcess` /
//! `loginusers.vdf`) and fall back to the newest `cache_*.soc` on disk. Those
//! items' files take the preset's (see `extract::same_slot_items` and
//! `visuals::with_siblings`); every other item keeps its own look, so the
//! wardrobe's cards and try-ons show it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Definition indexes of the items the active Steam account has equipped on a hero.
/// Empty when there is no cache to read.
pub fn equipped(game_dir: &Path) -> HashSet<u32> {
    let active = crate::dota::active_steam_account_id(Some(game_dir));
    equipped_for_account(game_dir, active)
}

fn equipped_for_account(game_dir: &Path, active_account: Option<u32>) -> HashSet<u32> {
    let path = active_account
        .and_then(|acc| newest_cache_for(game_dir, Some(acc)))
        .or_else(|| newest_cache_for(game_dir, None));
    path.and_then(|p| std::fs::read(p).ok())
        .map(|d| parse(&d))
        .unwrap_or_default()
}

/// The newest `cache_*.soc` in `game_dir`, optionally restricted to one 32-bit account ID.
fn newest_cache_for(game_dir: &Path, account: Option<u32>) -> Option<PathBuf> {
    let prefix = account.map(|acc| format!("cache_{acc}_"));
    std::fs::read_dir(game_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let prefix_ok = match &prefix {
                Some(p) => name.starts_with(p),
                None => name.starts_with("cache_"),
            };
            prefix_ok && name.ends_with(".soc")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(time, _)| *time)
        .map(|(_, path)| path)
}

/// Equipped on no hero (couriers, wards, terrains...): the class of general items.
const NO_HERO: u64 = 1000;

/// The file is a protobuf: field 2 the subscribed cache, whose field 4 holds its
/// object types (field 1 the type, 1 = CSOEconItem; field 2 the objects). An item:
/// field 4 its definition, field 18 where it is equipped (field 1 the class, a
/// hero id or 1000).
fn parse(data: &[u8]) -> HashSet<u32> {
    let mut out = HashSet::new();
    let Some(top) = fields(data) else { return out };
    for cache in bytes_of(&top, 2) {
        let Some(cache) = fields(cache) else { continue };
        for group in bytes_of(&cache, 4) {
            let Some(group) = fields(group) else { continue };
            if varint_of(&group, 1) != Some(1) {
                continue;
            }
            for item in bytes_of(&group, 2) {
                let Some(item) = fields(item) else { continue };
                let Some(def) = varint_of(&item, 4).and_then(|d| u32::try_from(d).ok()) else {
                    continue;
                };
                let on_hero = bytes_of(&item, 18)
                    .filter_map(fields)
                    .any(|eq| varint_of(&eq, 1).is_some_and(|class| class != NO_HERO));
                if on_hero {
                    out.insert(def);
                }
            }
        }
    }
    out
}

enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

/// The fields of a protobuf message, or None when it does not parse as one.
fn fields(mut b: &[u8]) -> Option<Vec<(u32, Value<'_>)>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let tag = varint(&mut b)?;
        let field = u32::try_from(tag >> 3).ok()?;
        let value = match tag & 7 {
            0 => Value::Varint(varint(&mut b)?),
            1 => {
                b = b.get(8..)?;
                Value::Fixed
            }
            2 => {
                let len = usize::try_from(varint(&mut b)?).ok()?;
                let (head, rest) = (b.get(..len)?, b.get(len..)?);
                b = rest;
                Value::Bytes(head)
            }
            5 => {
                b = b.get(4..)?;
                Value::Fixed
            }
            _ => return None,
        };
        out.push((field, value));
    }
    Some(out)
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = b.split_first()?;
        *b = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

fn bytes_of<'a>(msg: &'a [(u32, Value<'a>)], field: u32) -> impl Iterator<Item = &'a [u8]> + 'a {
    msg.iter().filter_map(move |(f, v)| match v {
        Value::Bytes(b) if *f == field => Some(*b),
        _ => None,
    })
}

fn varint_of(msg: &[(u32, Value<'_>)], field: u32) -> Option<u64> {
    msg.iter().find_map(|(f, v)| match v {
        Value::Varint(x) if *f == field => Some(*x),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn encode_bytes(field: u32, payload: &[u8], out: &mut Vec<u8>) {
        encode_varint(((field as u64) << 3) | 2, out);
        encode_varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn encode_varint_field(field: u32, val: u64, out: &mut Vec<u8>) {
        encode_varint((field as u64) << 3, out);
        encode_varint(val, out);
    }

    fn make_soc(equipped_defs: &[u32]) -> Vec<u8> {
        let mut group = Vec::new();
        encode_varint_field(1, 1, &mut group);
        for &def in equipped_defs {
            let mut eq = Vec::new();
            encode_varint_field(1, 14, &mut eq); // hero class != NO_HERO (1000)
            let mut item = Vec::new();
            encode_varint_field(4, u64::from(def), &mut item);
            encode_bytes(18, &eq, &mut item);
            encode_bytes(2, &item, &mut group);
        }
        let mut cache = Vec::new();
        encode_bytes(4, &group, &mut cache);
        let mut top = Vec::new();
        encode_bytes(2, &cache, &mut top);
        top
    }

    #[test]
    fn prefers_active_steam_account_cache_over_newer_other_account() {
        let dir = std::env::temp_dir().join(format!(
            "dsl_owned_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("cache_39734273_1.soc"), make_soc(&[4458, 7910])).unwrap();
        // Ensure a distinct newer mtime on the other account's cache file.
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(dir.join("cache_39734274_1.soc"), make_soc(&[4015, 4187])).unwrap();

        // Active account 39734273 is picked even though 39734274 is newer on disk.
        let active = equipped_for_account(&dir, Some(39_734_273));
        assert_eq!(active, HashSet::from([4458, 7910]));

        // Prefix boundary: 3973427 must NOT match cache_39734273_1.soc; falls back to newest.
        let missing = equipped_for_account(&dir, Some(3_973_427));
        assert_eq!(missing, HashSet::from([4015, 4187]));

        // Without an active account hint, falls back to newest cache.
        let fallback = equipped_for_account(&dir, None);
        assert_eq!(fallback, HashSet::from([4015, 4187]));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
