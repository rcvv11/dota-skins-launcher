//! Catalog generator.
//!
//! Builds `assets/catalog.json` from Valve's public item schema
//! (`items_game.txt`), resolving localized item names from `dota_english.txt`
//! and hero display names from dotaconstants.
//!
//! Usage:
//!   gencatalog --out assets --rarities immortal,arcana --previews hero
//!   gencatalog --out assets --previews market --market-limit 150

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

const ITEMS_URL: &str =
    "https://raw.githubusercontent.com/dotabuff/d2vpkr/master/dota/scripts/items/items_game.txt";
const LANG_URL: &str = "https://raw.githubusercontent.com/SteamDatabase/GameTracking-Dota2/master/game/dota/pak01_dir/resource/localization/dota_english.txt";
const HEROES_URL: &str =
    "https://raw.githubusercontent.com/odota/dotaconstants/master/build/heroes.json";
const HERO_IMG: &str =
    "https://cdn.cloudflare.steamstatic.com/apps/dota2/images/dota_react/heroes/{}.png";
const MARKET_ICON: &str = "https://community.cloudflare.steamstatic.com/economy/image/{}/330x192";
const MARKET_SEARCH: &str =
    "https://steamcommunity.com/market/search/render/?query={}&appid=570&norender=1&count=10&start=0";

#[derive(Serialize)]
struct OutCatalog {
    // The download cache may advance even when a later request fails. Save
    // the fingerprint and its generated entries in the same atomic write.
    items_hash: u64,
    skins: Vec<OutSkin>,
    /// Hero display name -> base models and per-slot default wearables (3D preview).
    hero_models: BTreeMap<String, OutHero>,
}

#[derive(Serialize, Default)]
struct OutHero {
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_model: Option<String>,
    /// slot -> model of the hero's default item in that slot
    defaults: BTreeMap<String, String>,
}

const NPC_URL: &str = "https://raw.githubusercontent.com/dotabuff/d2vpkr/master/dota/scripts/npc/";

#[derive(Serialize)]
struct OutSkin {
    id: String,
    name: String,
    hero: String,
    heroes: Vec<String>,
    slot: String,
    rarity: String,
    preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// [original model, replacement] pairs this item applies when worn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    swaps: Vec<[String; 2]>,
    /// Item definition index from the schema (higher = newer).
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<u32>,
    files: Vec<serde_json::Value>,
}

#[derive(Clone, Copy, PartialEq)]
enum PreviewMode {
    Hero,
    Market,
    None,
}

struct Args {
    out: PathBuf,
    cache: PathBuf,
    refresh: bool,
    rarities: Vec<String>,
    limit: usize,
    previews: PreviewMode,
    market_limit: usize,
}

impl Args {
    fn parse_from(mut it: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut args = Args {
            out: PathBuf::from("assets"),
            cache: default_cache_dir(),
            refresh: false,
            // empty = every rarity
            rarities: Vec::new(),
            limit: 0,
            previews: PreviewMode::Hero,
            market_limit: 150,
        };

        while let Some(flag) = it.next() {
            match flag.as_str() {
                "--out" => args.out = PathBuf::from(it.next().ok_or("--out needs a value")?),
                "--cache" => args.cache = PathBuf::from(it.next().ok_or("--cache needs a value")?),
                "--refresh" => args.refresh = true,
                "--rarities" => {
                    let raw = it.next().ok_or("--rarities needs a value")?;
                    args.rarities = raw
                        .split(',')
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty() && s != "all")
                        .collect();
                }
                "--limit" => {
                    args.limit = it
                        .next()
                        .ok_or("--limit needs a value")?
                        .parse()
                        .map_err(|_| "--limit must be a number")?;
                }
                "--previews" => {
                    args.previews = match it.next().ok_or("--previews needs a value")?.as_str() {
                        "hero" => PreviewMode::Hero,
                        "market" => PreviewMode::Market,
                        "none" => PreviewMode::None,
                        other => return Err(format!("unknown --previews value: {other}")),
                    };
                }
                "--market-limit" => {
                    args.market_limit = it
                        .next()
                        .ok_or("--market-limit needs a value")?
                        .parse()
                        .map_err(|_| "--market-limit must be a number")?;
                }
                "-h" | "--help" => {
                    println!(
                        "gencatalog [--out DIR] [--cache DIR] [--refresh]\n\
                         \x20          [--rarities all|immortal,arcana,...] [--limit N]\n\
                         \x20          [--previews hero|market|none] [--market-limit N]"
                    );
                    std::process::exit(0);
                }
                other => return Err(format!("unknown flag: {other}")),
            }
        }
        Ok(args)
    }
}

fn default_cache_dir() -> PathBuf {
    std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("dota-skins")
        .join("cache")
}

/// Builds `catalog.json` inside `out` directly from Valve's public item schema.
/// Returns a short summary string on success.
pub fn build_catalog(out: &Path, refresh: bool) -> Result<String, String> {
    let args = Args {
        out: out.to_path_buf(),
        cache: default_cache_dir(),
        refresh,
        rarities: Vec::new(),
        limit: 0,
        previews: PreviewMode::Hero,
        market_limit: 150,
    };
    run(&args)
}

/// CLI entrypoint (`dota-skins-launcher --gencatalog [flags...]`).
pub fn run_cli(it: impl Iterator<Item = String>) -> Result<(), String> {
    let args = Args::parse_from(it)?;
    let summary = run(&args)?;
    println!("{summary}");
    Ok(())
}

fn run(args: &Args) -> Result<String, String> {
    std::fs::create_dir_all(&args.out).map_err(|e| format!("cannot create output dir: {e}"))?;
    std::fs::create_dir_all(&args.cache).map_err(|e| format!("cannot create cache dir: {e}"))?;

    println!("=== schema ===");
    let items_text = fetch_text(ITEMS_URL, &args.cache.join("items_game.txt"), args.refresh)?;
    let drafts = parse_items(&items_text);
    if drafts.is_empty() {
        return Err("items_game.txt: no item definitions".into());
    }
    println!("parsed item blocks: {}", drafts.len());
    let with_name = drafts.iter().filter(|d| d.name.is_some()).count();
    let with_heroes = drafts.iter().filter(|d| !d.hero_list().is_empty()).count();
    let with_slot = drafts.iter().filter(|d| d.item_slot.is_some()).count();
    let with_rarity = drafts.iter().filter(|d| d.item_rarity.is_some()).count();
    println!(
        "  fields: name={with_name} used_by_heroes={with_heroes} item_slot={with_slot} item_rarity={with_rarity}"
    );
    if let Some(sample) = drafts.iter().find(|d| d.item_rarity.is_some()) {
        println!("  sample: {:?}", sample);
    }

    println!("=== localization ===");
    let lang_text = fetch_text(LANG_URL, &args.cache.join("dota_english.txt"), args.refresh)?;
    let tokens = parse_tokens(&lang_text);
    if tokens.is_empty() {
        return Err("dota_english.txt: no localization tokens".into());
    }
    println!("localization tokens: {}", tokens.len());

    println!("=== heroes ===");
    let heroes_text = fetch_text(HEROES_URL, &args.cache.join("heroes.json"), args.refresh)?;
    let (hero_names, hero_slugs) = parse_heroes(&heroes_text)?;
    if hero_names.is_empty() {
        return Err("heroes.json: no hero definitions".into());
    }
    println!("heroes: {}", hero_names.len());

    println!("=== hero models ===");
    let hero_models = collect_hero_models(args, &hero_names, &drafts)?;
    println!(
        "hero models: {} (with persona: {})",
        hero_models.len(),
        hero_models
            .values()
            .filter(|h| h.persona_model.is_some())
            .count()
    );

    // --- filter ---
    let mut skins: Vec<OutSkin> = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();

    for draft in &drafts {
        if !is_cosmetic(draft, &args.rarities) {
            continue;
        }
        let internal = draft.name.as_deref().unwrap_or("");
        let raw_name = draft.item_name.as_deref().unwrap_or("");
        let display = localize(&tokens, raw_name).unwrap_or_else(|| prettify(internal));
        if display.is_empty() {
            continue;
        }

        let id = if internal.is_empty() {
            format!("item_{}", skins.len())
        } else {
            internal.to_string()
        };
        if seen.insert(id.clone(), ()).is_some() {
            continue;
        }

        let hero_list = draft.hero_list();
        let heroes = hero_display_list(&hero_names, &hero_list);
        // Map/HUD/courier items have no hero: leave the label empty.
        let hero = if heroes.is_empty() {
            String::new()
        } else {
            hero_display(&hero_names, &hero_list)
        };
        // Items without an explicit rarity are "common" in the schema.
        let rarity = draft
            .item_rarity
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or("common")
            .to_lowercase();
        skins.push(OutSkin {
            id,
            name: display,
            hero,
            heroes,
            slot: draft.item_slot.clone().unwrap_or_default(),
            rarity,
            preview: None,
            icon: draft
                .image_inventory
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            model: draft
                .model_player
                .as_deref()
                .map(str::trim)
                .filter(|s| s.ends_with(".vmdl"))
                .map(str::to_string),
            swaps: draft
                .model_swaps
                .iter()
                .filter_map(|(a, m)| {
                    let from = if a.starts_with("npc_dota_hero_") {
                        let name = hero_names.get(a)?;
                        hero_models.get(name)?.model.clone()
                    } else {
                        a.clone()
                    };
                    Some([from, m.clone()])
                })
                .collect(),
            index: draft.block.as_deref().and_then(|b| b.parse().ok()),
            files: Vec::new(),
        });
    }

    // Hero items first (by hero), then general items grouped by slot.
    skins.sort_by(|a, b| {
        (a.hero.is_empty(), &a.hero, &a.slot, &a.name).cmp(&(
            b.hero.is_empty(),
            &b.hero,
            &b.slot,
            &b.name,
        ))
    });

    if args.limit > 0 && skins.len() > args.limit {
        skins.truncate(args.limit);
    }
    println!("cosmetics after filter: {}", skins.len());
    if skins.is_empty() {
        return Err("No matching cosmetics. Existing catalog left unchanged.".into());
    }

    // --- previews ---
    if args.previews != PreviewMode::None {
        attach_previews(args, &mut skins, &hero_slugs, &drafts, &tokens)?;
    }

    let catalog = OutCatalog {
        items_hash: crate::catalog::items_hash(items_text.as_bytes()),
        skins,
        hero_models,
    };
    let json = serde_json::to_string_pretty(&catalog).map_err(|e| e.to_string())?;
    let target = args.out.join("catalog.json");
    // Automatic first-start generation can run after a broken local catalog.
    // Preserve the original before publishing a successful replacement.
    match std::fs::read(&target) {
        Ok(raw) => {
            if !serde_json::from_slice::<crate::catalog::Catalog>(&raw)
                .is_ok_and(|c| !c.skins.is_empty())
            {
                let backup = target.with_extension("json.corrupt.bak");
                crate::config::atomic_write(&backup, &raw)
                    .map_err(|e| format!("{}: {e}", backup.display()))?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", target.display())),
    }
    crate::config::atomic_write(&target, json.as_bytes())
        .map_err(|e| format!("cannot write catalog: {e}"))?;

    let summary = format!(
        "wrote {} entries -> {}",
        catalog.skins.len(),
        target.display()
    );
    println!("{summary}");
    Ok(summary)
}

// ---------------------------------------------------------------- filtering

/// Equippable slots that are not tied to a hero (map, HUD, courier, ...).
/// Chests, tools, stickers, league passes etc. use slot "none" and stay out.
const WORLD_SLOTS: &[&str] = &[
    "terrain",
    "weather",
    "river_vial",
    "emblem",
    "courier",
    "ward",
    "hud_skin",
    "announcer",
    "mega_kills",
    "music",
    "cursor_pack",
    "loading_screen",
    "versus_screen",
    "heroic_statue",
    "pet_effigy",
    "teleport_effect",
    "streak_effect",
    "map_effect",
    "multikill_banner",
    "radiant_creeps",
    "dire_creeps",
    "radiant_siege_creeps",
    "dire_siege_creeps",
    "radiant_towers",
    "dire_towers",
    "roshan",
    "tormentor",
];

fn is_cosmetic(d: &Draft, rarities: &[String]) -> bool {
    let hero_bound = d.hero_list().starts_with("npc_dota_hero");
    // "none" is the bundle prefab's slot: sets, not wearable items.
    let slot = d.item_slot.as_deref().unwrap_or("").trim();
    if slot.is_empty() || slot == "none" {
        return false;
    }
    if !hero_bound && !WORLD_SLOTS.contains(&slot) {
        return false;
    }
    // "Default Terrain", "Default Weather": the stock look, nothing to choose.
    if !hero_bound && d.name.as_deref().is_some_and(|n| n.starts_with("Default ")) {
        return false;
    }
    if d.prefab
        .as_deref()
        .is_some_and(|p| p.split_whitespace().any(|x| x == "bundle"))
    {
        return false;
    }
    if d.prefab.as_deref() == Some("default_item") {
        return false;
    }
    if !rarities.is_empty() {
        let rarity = d.item_rarity.as_deref().unwrap_or("").to_lowercase();
        if !rarities.iter().any(|r| r == &rarity) {
            return false;
        }
    }
    true
}

mod fetch;
mod parse;

use fetch::*;
use parse::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn incomplete_refresh_leaves_catalog_and_its_schema_fingerprint_together() {
        let root = std::env::temp_dir().join(format!(
            "dsl-catalog-{}-{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        fs::create_dir(&root).unwrap();
        let args = Args {
            out: root.clone(),
            cache: root.clone(),
            refresh: false,
            rarities: Vec::new(),
            limit: 0,
            previews: PreviewMode::None,
            market_limit: 0,
        };
        // Supply all source files through the offline cache (> 1 KiB).
        let cache = |file: &str, data: &str| {
            fs::write(root.join(file), format!("{data}\n{}", " ".repeat(1100))).unwrap();
        };
        let schema = "\"items_game\"\n{\n\t\"items\"\n\t{\n\t\t\"123\"\n\t\t{\n\t\t\t\"name\" \"Test Hat\"\n\t\t\t\"item_slot\" \"head\"\n\t\t\t\"used_by_heroes\" \"npc_dota_hero_test\"\n\t\t}\n\t}\n}";
        cache("items_game.txt", schema);
        cache(
            "dota_english.txt",
            r#""lang" { "Tokens" { "Name" "Hat" } }"#,
        );
        cache(
            "heroes.json",
            r#"{"1":{"name":"npc_dota_hero_test","localized_name":"Test"}}"#,
        );
        cache("npc_heroes.txt", r#"#base "heroes/npc_dota_hero_test.txt""#);
        let script = "heroes_npc_dota_hero_test.txt";
        cache(
            script,
            r#""DOTAHeroes" { "npc_dota_hero_test" { "Model" "test.vmdl" } }"#,
        );

        let target = root.join("catalog.json");
        fs::write(&target, b"{bad").unwrap();
        run(&args).unwrap();
        assert_eq!(
            fs::read(root.join("catalog.json.corrupt.bak")).unwrap(),
            b"{bad"
        );
        let published = fs::read(&target).unwrap();
        let loaded = crate::catalog::Catalog::load(&root).unwrap();
        assert_eq!(
            loaded.items_hash,
            Some(crate::catalog::items_hash(schema.as_bytes()))
        );
        assert!(loaded.get("Test Hat").is_some());

        let updated = schema.replace("Test Hat", "New Hat");
        assert_ne!(
            loaded.items_hash,
            Some(crate::catalog::items_hash(updated.as_bytes()))
        );
        cache("items_game.txt", &updated);
        cache(
            script,
            r#""DOTAHeroes" { "npc_dota_hero_test" { "Model" "test.vmdl" "#,
        );
        assert!(run(&args).unwrap_err().contains("npc_dota_hero_test"));
        assert_eq!(fs::read(&target).unwrap(), published);
        cache("dota_english.txt", r#""lang" { "Tokens" { "Name" "Hat" }"#);
        assert!(run(&args).unwrap_err().contains("dota_english"));
        assert_eq!(fs::read(&target).unwrap(), published);
        cache("items_game.txt", schema.strip_suffix('}').unwrap());
        assert!(run(&args).unwrap_err().contains("items_game"));
        assert_eq!(fs::read(&target).unwrap(), published);
        fs::remove_dir_all(&root).unwrap();
    }
}
