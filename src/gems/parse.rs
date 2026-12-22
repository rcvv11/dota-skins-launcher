use super::*;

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

/// Finds a top-level section `"<name>" { ... }` inside `items_game.txt` and returns its inner slice.
fn find_top_section<'a>(table: &'a [u8], section: &str) -> Option<&'a [u8]> {
    let needle = format!("\"{section}\"");
    let needle_b = needle.as_bytes();
    let mut pos = 0;
    while let Some(at) = crate::schema::find_from(table, needle_b, pos) {
        // Must be indented by a single tab (top-level under "items_game")
        let line_ok = at == 0
            || table[at - 1] == b'\t'
                && (at < 2 || table[at - 2] == b'\n' || table[at - 2] == b'\r');
        pos = at + needle_b.len();
        if !line_ok {
            continue;
        }
        let open = crate::vdf::next_open_brace(table, pos, table.len())?;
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
        let Some(q1) = win.iter().position(|&b| b == b'\'') else {
            continue;
        };
        let rest = &win[q1 + 1..];
        let Some(q2) = rest.iter().position(|&b| b == b'\'') else {
            continue;
        };
        let hero = String::from_utf8_lossy(&rest[..q2])
            .trim()
            .to_ascii_lowercase();
        if !hero.starts_with("npc_dota_hero_") {
            continue;
        }
        if let Some(mpos) = crate::schema::find_from(win, mod_needle, q1 + 1 + q2) {
            let num_slice = &win[mpos + mod_needle.len()..];
            let s = String::from_utf8_lossy(num_slice);
            let digits: String = s
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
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
        "sandking" => "npc_dota_hero_sand_king",
        "shadowshaman" => "npc_dota_hero_shadow_shaman",
        "stormspirit" => "npc_dota_hero_storm_spirit",
        "witchdoctor" => "npc_dota_hero_witch_doctor",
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

    crate::vdf::for_each_token(section, |tok| match tok {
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
    });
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

    crate::vdf::for_each_token(section, |tok| match tok {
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
    });
    // Modern seasonal unusual effects first, then classic Ethereal Gems alphabetically.
    out.sort_by(|a, b| {
        b.seasonal.cmp(&a.seasonal).then_with(|| {
            if a.seasonal {
                a.id.cmp(&b.id)
            } else {
                a.label_en.cmp(&b.label_en)
            }
        })
    });
    out
}

/// Sensible vivid default RGB for classic Ethereal Gems whose `items_game.txt` entry omits `default_color`
/// (otherwise Source 2 initializes CP15 to `[0, 0, 0]` black/invisible).
fn default_classic_ethereal_rgb(id: u32) -> [u8; 3] {
    match id {
        15 => [208, 61, 51],    // Ethereal Flame (classic red/orange)
        16 => [0, 151, 206],    // Resonant Energy (blue)
        17 => [130, 50, 207],   // Luminous Gaze (purple)
        18 => [208, 119, 51],   // Searing Essence (orange)
        19 => [208, 61, 51],    // Burning Animus (red)
        20 => [74, 183, 141],   // Piercing Beams (sea green)
        157 => [81, 179, 80],   // Spirit of Earth (verdant green)
        158 => [130, 50, 237],  // Orbital Decay (bright purple)
        159 => [148, 202, 208], // Bleak Hallucination (placid blue)
        _ => [208, 61, 51],
    }
}

/// Resolves the active RGB colour (`0..=255`) for an Ethereal Gem pick.
pub fn ethereal_rgb(
    eth: &EtherealGem,
    color_name: Option<&str>,
    palette: &[GemColor],
) -> Option<[u8; 3]> {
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
