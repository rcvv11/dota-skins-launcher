use super::*;
use crate::vdf::{Lexer, Tok};

// ---------------------------------------------------------------- previews

pub(super) fn attach_previews(
    args: &Args,
    skins: &mut [OutSkin],
    hero_slugs: &HashMap<String, String>,
    drafts: &[Draft],
    tokens: &HashMap<String, String>,
) -> Result<(), String> {
    let preview_dir = args.out.join("previews");
    std::fs::create_dir_all(&preview_dir)
        .map_err(|e| format!("cannot create previews dir: {e}"))?;

    // Hero portraits are the guaranteed fallback and cache well across runs.
    let mut hero_cache: HashMap<String, String> = HashMap::new();
    let mut downloaded = 0usize;
    let mut market_errors = 0usize;
    let mut market_stopped = false;

    let by_id: HashMap<&str, &Draft> = drafts
        .iter()
        .filter_map(|d| d.name.as_deref().map(|n| (n, d)))
        .collect();

    for (index, skin) in skins.iter_mut().enumerate() {
        let hero_key = by_id
            .get(skin.id.as_str())
            .map(|d| d.hero_list())
            .unwrap_or_default();
        let slug = hero_key
            .split(',')
            .map(|s| s.trim())
            .find(|s| s.starts_with("npc_dota_hero"))
            .and_then(|h| hero_slugs.get(h))
            .cloned();

        let mut chosen: Option<String> = None;

        if args.previews == PreviewMode::Market && index < args.market_limit && !market_stopped {
            let file = format!("item_{}.png", sanitize(&skin.id));
            let path = preview_dir.join(&file);
            if path.is_file() {
                chosen = Some(format!("previews/{file}"));
            } else {
                match market_icon_hash(&skin.name) {
                    Ok(Some(hash)) => {
                        let url = MARKET_ICON.replace("{}", &hash);
                        if download_to(&url, &path).is_ok() {
                            chosen = Some(format!("previews/{file}"));
                            downloaded += 1;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        market_errors += 1;
                        if market_errors <= 3 {
                            eprintln!("  market lookup failed for '{}': {err}", skin.name);
                        }
                        if market_errors >= 8 {
                            market_stopped = true;
                            println!(
                                "  Steam is rate-limiting (429); using hero portraits from here on"
                            );
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        }

        if chosen.is_none() {
            if let Some(slug) = slug {
                let file = format!("hero_{slug}.png");
                if !hero_cache.contains_key(&slug) {
                    let path = preview_dir.join(&file);
                    let url = HERO_IMG.replace("{}", &slug);
                    if download_to(&url, &path).is_ok() {
                        hero_cache.insert(slug.clone(), format!("previews/{file}"));
                        downloaded += 1;
                    }
                }
                chosen = hero_cache.get(&slug).cloned();
            }
        }

        skin.preview = chosen;

        if args.previews == PreviewMode::Market && index < args.market_limit && index % 25 == 0 {
            println!(
                "  previews {}/{} (market icons so far: {downloaded})",
                index, args.market_limit
            );
        }
    }

    let _ = tokens;
    println!("downloaded preview files: {downloaded} (market errors: {market_errors})");
    Ok(())
}

fn market_icon_hash(name: &str) -> Result<Option<String>, String> {
    let url = MARKET_SEARCH.replace("{}", &urlencode(name));
    let text = http_text(&url)?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        let preview: String = text.chars().take(80).collect();
        format!("market json ({preview}): {e}")
    })?;
    let results = json
        .get("results")
        .and_then(|v| v.as_array())
        .ok_or("market response without results")?;

    let target = norm(name);
    let mut fallback: Option<String> = None;

    for entry in results {
        let Some(hash_name) = entry.get("hash_name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(icon) = entry
            .get("asset_description")
            .and_then(|d| d.get("icon_url"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        if icon.is_empty() {
            continue;
        }
        let candidate = norm(hash_name);
        if candidate == target {
            return Ok(Some(icon.to_string()));
        }
        if fallback.is_none() && !target.is_empty() && candidate.contains(&target) {
            fallback = Some(icon.to_string());
        }
    }
    Ok(fallback)
}

fn download_to(url: &str, path: &Path) -> Result<(), String> {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > 0 {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let mut buf = Vec::new();
    ureq::get(url)
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .timeout(Duration::from_secs(60))
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?
        .into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("read {url}: {e}"))?;
    if buf.is_empty() {
        return Err(format!("GET {url}: empty body"));
    }
    crate::config::atomic_write(path, &buf).map_err(|e| format!("write {}: {e}", path.display()))
}

fn http_text(url: &str) -> Result<String, String> {
    ureq::get(url)
        .set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .timeout(Duration::from_secs(30))
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?
        .into_string()
        .map_err(|e| format!("body {url}: {e}"))
}

fn sanitize(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn urlencode(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn norm(input: &str) -> String {
    let mut s = input.to_lowercase();
    for prefix in [
        "inscribed ",
        "genuine ",
        "frozen ",
        "exalted ",
        "elder ",
        "ascendant ",
        "corrupted ",
        "auspicious ",
        "hexed ",
        "cursed ",
        "unusual ",
        "heroic ",
        "autographed ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
            break;
        }
    }
    if let Some((head, _)) = s.split_once(" - ") {
        s = head.to_string();
    }
    s.trim().to_string()
}

// ---------------------------------------------------------------- download

/// Base model, persona model and default wearables of every hero.
/// Hero scripts live in one file per hero (scripts/npc/heroes/*.txt), cached locally.
pub(super) fn collect_hero_models(
    args: &Args,
    hero_names: &HashMap<String, String>,
    drafts: &[Draft],
) -> Result<BTreeMap<String, OutHero>, String> {
    let index = fetch_text(
        &format!("{NPC_URL}npc_heroes.txt"),
        &args.cache.join("npc_heroes.txt"),
        args.refresh,
    )?;
    let files: Vec<&str> = index
        .lines()
        .filter_map(|l| l.trim().strip_prefix("#base"))
        .filter_map(|rest| rest.trim().strip_prefix('"')?.strip_suffix('"'))
        .filter(|f| f.starts_with("heroes/npc_dota_hero_") && !f.ends_with("_base.txt"))
        .collect();
    if files.is_empty() {
        return Err("npc_heroes.txt: no hero scripts".into());
    }

    let mut out: BTreeMap<String, OutHero> = BTreeMap::new();
    let mut by_npc: HashMap<String, String> = HashMap::new();
    let mut downloaded = 0usize;
    for file in &files {
        let cache_path = args.cache.join(file.replace('/', "_"));
        let fresh = args.refresh || !cache_path.is_file();
        let text = fetch_quiet(&format!("{NPC_URL}{file}"), &cache_path, args.refresh)?;
        if fresh {
            downloaded += 1;
        }
        let (npc, model, persona) = parse_hero_models(&text)
            .ok_or_else(|| format!("{file}: missing or incomplete hero model"))?;
        let name = hero_names
            .get(&npc)
            .cloned()
            .unwrap_or_else(|| npc.trim_start_matches("npc_dota_hero_").replace('_', " "));
        by_npc.insert(npc, name.clone());
        out.insert(
            name,
            OutHero {
                model,
                persona_model: persona,
                defaults: BTreeMap::new(),
            },
        );
    }
    println!(
        "hero script files: {} (downloaded now: {downloaded})",
        files.len()
    );

    for d in drafts {
        let is_default = d
            .prefab
            .as_deref()
            .is_some_and(|p| p.split_whitespace().any(|x| x == "default_item"));
        let (Some(slot), Some(model)) = (d.item_slot.as_deref(), d.model_player.as_deref()) else {
            continue;
        };
        if !is_default || !model.ends_with(".vmdl") {
            continue;
        }
        for npc in d.hero_list().split(',').map(str::trim) {
            if let Some(hero) = by_npc.get(npc).and_then(|n| out.get_mut(n)) {
                hero.defaults
                    .entry(slot.to_string())
                    .or_insert_with(|| model.to_string());
            }
        }
    }
    Ok(out)
}

/// (npc name, base model, persona model) from one hero script file.
fn parse_hero_models(text: &str) -> Option<(String, String, Option<String>)> {
    let mut lexer = Lexer::new(text);
    let mut stack: Vec<String> = Vec::new();
    let mut npc: Option<String> = None;
    let mut model: Option<String> = None;
    let mut persona: Option<String> = None;
    while let Some(token) = lexer.next() {
        match token {
            Tok::Str(key) => match lexer.next() {
                Some(Tok::Str(value)) => {
                    if !key.eq_ignore_ascii_case("Model") || !value.ends_with(".vmdl") {
                        continue;
                    }
                    if stack.len() == 2 {
                        npc = Some(stack[1].clone());
                        model.get_or_insert_with(|| value.to_string());
                    } else if stack.len() > 2
                        && persona.is_none()
                        && stack
                            .iter()
                            .any(|k| k.to_ascii_lowercase().contains("persona"))
                    {
                        persona = Some(value.to_string());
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
        return None;
    }
    Some((npc?, model?, persona))
}

/// Like `fetch_text`, without progress output (used for many small files).
fn fetch_quiet(url: &str, cache_path: &Path, refresh: bool) -> Result<String, String> {
    if !refresh {
        if let Ok(text) = std::fs::read_to_string(cache_path) {
            if !text.is_empty() {
                return Ok(text);
            }
        }
    }
    let text = ureq::get(url)
        .timeout(Duration::from_secs(60))
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?
        .into_string()
        .map_err(|e| format!("read {url}: {e}"))?;
    if let Some(parent) = cache_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    crate::config::atomic_write(cache_path, text.as_bytes())
        .map_err(|e| format!("cache write: {e}"))?;
    Ok(text)
}

pub(super) fn fetch_text(url: &str, cache_path: &Path, refresh: bool) -> Result<String, String> {
    if !refresh {
        if let Ok(bytes) = std::fs::read(cache_path) {
            if bytes.len() > 1024 {
                println!(
                    "cache hit: {} ({:.1} MB)",
                    cache_path.display(),
                    bytes.len() as f64 / 1e6
                );
                return Ok(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
    }
    println!("downloading {url}");
    let mut buf = Vec::new();
    ureq::get(url)
        .timeout(Duration::from_secs(300))
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?
        .into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("read {url}: {e}"))?;
    if let Some(parent) = cache_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    crate::config::atomic_write(cache_path, &buf).map_err(|e| format!("cache write: {e}"))?;
    println!("cached {:.1} MB", buf.len() as f64 / 1e6);
    Ok(String::from_utf8_lossy(&buf).into_owned())
}
