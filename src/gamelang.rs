//! Resolves Dota 2's language-folder mount (`game/dota_<AudioLanguage>/`).
//!
//! Source 2 automatically mounts `game/dota_<lang>` ahead of `game/dota` when
//! `AudioLanguage` (in `game/dota/cfg/boot.vcfg`) or Steam's `-language <lang>`
//! selects a known localized audio folder (`russian`, `schinese`, `koreana`).
//! `english` does not mount any language folder.

use std::path::{Path, PathBuf};

/// Voice/language folders that Dota 2 mounts before `game/dota`.
pub const KNOWN_LANG_FOLDERS: &[&str] = &["russian", "schinese", "koreana"];

/// Default folder chosen automatically when `AudioLanguage` is English or unset.
pub const DEFAULT_LANG_FOLDER: &str = "russian";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LangSource {
    ConfigOverride,
    LaunchArg,
    SteamLocalConfig,
    BootVcfg,
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LangResolution {
    /// Selected known language folder (`russian`, `schinese`, or `koreana`).
    pub folder: String,
    pub source: LangSource,
    /// True when `boot.vcfg` should have `AudioLanguage` updated so Dota mounts `dota_<folder>`.
    pub needs_boot_update: bool,
    pub boot_audio: Option<String>,
    pub boot_ui: Option<String>,
    /// `-language <val>` found in Steam's `localconfig.vdf`, if any.
    pub steam_language_arg: Option<String>,
    /// True when an effective `-language <val>` flag (from launcher or Steam launch options)
    /// conflicts with `folder` (for example `-language english`, an unsupported language, or
    /// a different language than the configured folder).
    pub steam_blocks_mount: bool,
}

pub fn normalize_lang_folder(lang: &str) -> Option<String> {
    let lower = lang.trim().to_ascii_lowercase();
    KNOWN_LANG_FOLDERS
        .contains(&lower.as_str())
        .then_some(lower)
}

/// Display label for a language folder in the UI.
pub fn folder_label(lang: &str) -> String {
    match lang.trim().to_ascii_lowercase().as_str() {
        "russian" => format!("dota_russian ({})", crate::tr!("Русский", "Russian")),
        "schinese" => format!("dota_schinese ({})", crate::tr!("Китайский", "Chinese")),
        "koreana" => format!("dota_koreana ({})", crate::tr!("Корейский", "Korean")),
        "" => crate::tr!(
            "Авто (из boot.vcfg / Steam)",
            "Auto (from boot.vcfg / Steam)"
        )
        .to_string(),
        other => format!("dota_{other}"),
    }
}

/// Parses `AudioLanguage` and `UILanguage` from `game/dota/cfg/boot.vcfg`.
pub fn parse_boot_vcfg(text: &str) -> (Option<String>, Option<String>) {
    let mut audio = None;
    let mut ui = None;
    let mut depth = 0usize;
    let mut in_boot = false;
    let mut pending: Option<&str> = None;

    let mut lex = crate::vdf::Lexer::new(text);
    while let Some(tok) = lex.next() {
        match tok {
            crate::vdf::Tok::Open => {
                if depth == 0 {
                    in_boot = pending.is_some_and(|k| k.eq_ignore_ascii_case("boot"));
                }
                pending = None;
                depth += 1;
            }
            crate::vdf::Tok::Close => {
                pending = None;
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    in_boot = false;
                }
            }
            crate::vdf::Tok::Str(word) => {
                if depth == 1 && in_boot {
                    match pending.take() {
                        Some(key) if key.eq_ignore_ascii_case("AudioLanguage") => {
                            if audio.is_none() {
                                audio = Some(unescape_vdf(word).trim().to_ascii_lowercase());
                            }
                        }
                        Some(key) if key.eq_ignore_ascii_case("UILanguage") => {
                            if ui.is_none() {
                                ui = Some(unescape_vdf(word).trim().to_ascii_lowercase());
                            }
                        }
                        Some(_) => {}
                        None => pending = Some(word),
                    }
                } else if depth == 0 {
                    pending = Some(word);
                } else {
                    pending = None;
                }
            }
        }
    }

    (audio, ui)
}

fn unescape_vdf(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Extracts the value passed to `-language <val>` in a launch-options string.
pub fn extract_language_flag(args: &str) -> Option<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in args.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    for pair in tokens.windows(2) {
        if pair[0].eq_ignore_ascii_case("-language") {
            let val = pair[1].trim().to_ascii_lowercase();
            if !val.is_empty() && !val.starts_with('-') {
                return Some(val);
            }
        }
    }
    None
}

/// Extracts app 570's `LaunchOptions` from a Steam `localconfig.vdf` file.
/// Returns `Some(Some(opts))` if app 570 has `LaunchOptions`, `Some(None)` if app 570
/// exists in this account's config without `LaunchOptions`, or `None` if app 570 is absent.
fn parse_localconfig_app570(text: &str) -> Option<Option<String>> {
    let mut stack: Vec<&str> = Vec::new();
    let mut pending: Option<&str> = None;
    let mut saw_app_570 = false;
    let mut found: Option<String> = None;

    let mut lex = crate::vdf::Lexer::new(text);
    while let Some(tok) = lex.next() {
        match tok {
            crate::vdf::Tok::Open => {
                let key = pending.take().unwrap_or("");
                if key == "570" && stack.last().is_some_and(|s| s.eq_ignore_ascii_case("apps")) {
                    saw_app_570 = true;
                }
                stack.push(key);
            }
            crate::vdf::Tok::Close => {
                pending = None;
                let popped = stack.pop();
                if popped == Some("570") && saw_app_570 {
                    return Some(found);
                }
            }
            crate::vdf::Tok::Str(word) => match pending.take() {
                Some(key) => {
                    if saw_app_570
                        && key.eq_ignore_ascii_case("LaunchOptions")
                        && stack.last() == Some(&"570")
                    {
                        found = Some(unescape_vdf(word));
                    }
                }
                None => pending = Some(word),
            },
        }
    }
    saw_app_570.then_some(found)
}

/// Derives Steam root (`.../Steam`) from a `dota2.exe` path inside `steamapps/common/dota 2 beta`.
fn steam_root_from_dota(dota_exe: &str) -> Option<PathBuf> {
    let root = crate::mount::game_root(dota_exe)?;
    let common = root.parent()?;
    if !common
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("common"))
    {
        return None;
    }
    let steamapps = common.parent()?;
    steamapps.parent().map(Path::to_path_buf)
}

/// Reads `LastOwner` (SteamID64 -> AccountID32) from `appmanifest_570.acf` if present.
fn last_owner_account_id(dota_exe: &str) -> Option<String> {
    let steamapps = Path::new(dota_exe).ancestors().find(|p| {
        p.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
    })?;
    let text = std::fs::read_to_string(steamapps.join("appmanifest_570.acf")).ok()?;
    let mut depth = 0usize;
    let mut pending: Option<&str> = None;
    let mut lex = crate::vdf::Lexer::new(&text);
    while let Some(tok) = lex.next() {
        match tok {
            crate::vdf::Tok::Open => {
                pending = None;
                depth += 1;
            }
            crate::vdf::Tok::Close => {
                pending = None;
                depth = depth.saturating_sub(1);
            }
            crate::vdf::Tok::Str(word) => {
                if depth == 1 {
                    match pending.take() {
                        Some(key) if key.eq_ignore_ascii_case("LastOwner") => {
                            let steam64: u64 = word.trim().parse().ok()?;
                            let acc32 = steam64.checked_sub(76_561_197_960_265_728)?;
                            return (acc32 > 0).then(|| acc32.to_string());
                        }
                        Some(_) => {}
                        None => pending = Some(word),
                    }
                } else {
                    pending = None;
                }
            }
        }
    }
    None
}

/// Returns candidate Steam `userdata/` directories, prioritizing the main Steam installation
/// (where `userdata/` lives even when Dota 2 is installed in a secondary Steam library).
fn steam_userdata_dirs(dota_exe: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(steam_dir) =
        crate::dota::steam_exe().and_then(|p| p.parent().map(Path::to_path_buf))
    {
        let u = steam_dir.join("userdata");
        if u.is_dir() {
            dirs.push(u);
        }
    }
    if let Some(root) = steam_root_from_dota(dota_exe) {
        let u = root.join("userdata");
        if u.is_dir() && !dirs.iter().any(|d| d == &u) {
            dirs.push(u);
        }
    }
    dirs
}

/// Best-effort lookup of `-language <val>` from the active Steam account's `localconfig.vdf`.
pub fn read_steam_launch_language(dota_exe: &str) -> Option<String> {
    let preferred_acc = crate::dota::active_steam_account_id(Some(Path::new(dota_exe)))
        .map(|id| id.to_string())
        .or_else(|| last_owner_account_id(dota_exe));
    let mut candidates: Vec<(bool, std::time::SystemTime, PathBuf)> = Vec::new();
    for userdata in steam_userdata_dirs(dota_exe) {
        let Ok(entries) = std::fs::read_dir(&userdata) else {
            continue;
        };
        for entry in entries.flatten() {
            let acc_name = entry.file_name();
            let is_owner = preferred_acc
                .as_deref()
                .is_some_and(|id| acc_name.to_str() == Some(id));
            let cfg = entry.path().join("config").join("localconfig.vdf");
            if let Ok(meta) = std::fs::metadata(&cfg) {
                if meta.is_file() {
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    candidates.push((is_owner, mtime, cfg));
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, path) in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            // Stop at the first (owner / most-recent) account that actually owns app 570
            // so another account's stale `-language` flag cannot bleed through.
            if let Some(opts) = parse_localconfig_app570(&text) {
                return opts.as_deref().and_then(extract_language_flag);
            }
        }
    }
    None
}

fn boot_vcfg_path(dota_exe: &str) -> Option<PathBuf> {
    crate::mount::game_root(dota_exe)
        .map(|root| root.join("game").join("dota").join("cfg").join("boot.vcfg"))
}

/// Reads `(AudioLanguage, UILanguage)` from `boot.vcfg` on disk without touching Steam `userdata/`.
pub fn read_boot_languages(dota_exe: &str) -> (Option<String>, Option<String>) {
    boot_vcfg_path(dota_exe)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|text| parse_boot_vcfg(&text))
        .unwrap_or((None, None))
}

/// Resolves which `game/dota_<lang>` folder file mode should target.
pub fn resolve(dota_exe: &str, cfg_lang_folder: &str, cfg_launch_args: &str) -> LangResolution {
    let (boot_audio, boot_ui) = read_boot_languages(dota_exe);
    let launcher_arg = extract_language_flag(cfg_launch_args);
    let steam_arg = read_steam_launch_language(dota_exe);
    resolve_from_parts(
        cfg_lang_folder,
        launcher_arg.as_deref(),
        steam_arg.as_deref(),
        boot_audio.as_deref(),
        boot_ui.as_deref(),
    )
}

pub(crate) fn resolve_from_parts(
    cfg_lang_folder: &str,
    launcher_arg: Option<&str>,
    steam_arg: Option<&str>,
    boot_audio: Option<&str>,
    boot_ui: Option<&str>,
) -> LangResolution {
    let (folder, source) = if let Some(explicit) = normalize_lang_folder(cfg_lang_folder) {
        (explicit, LangSource::ConfigOverride)
    } else if let Some(arg) = launcher_arg.and_then(normalize_lang_folder) {
        (arg, LangSource::LaunchArg)
    } else if let Some(steam) = steam_arg.and_then(normalize_lang_folder) {
        (steam, LangSource::SteamLocalConfig)
    } else if let Some(boot) = boot_audio.and_then(normalize_lang_folder) {
        (boot, LangSource::BootVcfg)
    } else {
        (DEFAULT_LANG_FOLDER.to_string(), LangSource::Fallback)
    };

    // Any effective `-language <val>` flag (launcher args take precedence over Steam's
    // `LaunchOptions` because `-applaunch 570 <args>` appends them) that disagrees with
    // `folder` prevents Dota from mounting `dota_<folder>`.
    let effective_arg = launcher_arg.or(steam_arg);
    let steam_blocks_mount = effective_arg.is_some_and(|a| !a.trim().eq_ignore_ascii_case(&folder));

    let active_runtime = launcher_arg
        .and_then(normalize_lang_folder)
        .or_else(|| steam_arg.and_then(normalize_lang_folder))
        .or_else(|| boot_audio.and_then(normalize_lang_folder));
    let needs_boot_update = active_runtime.as_deref() != Some(folder.as_str());

    LangResolution {
        folder,
        source,
        needs_boot_update,
        boot_audio: boot_audio.map(str::to_string),
        boot_ui: boot_ui.map(str::to_string),
        steam_language_arg: steam_arg.map(str::to_string),
        steam_blocks_mount,
    }
}

/// Target `<Dota 2 beta>/game/dota_<lang>` folder after validating `lang`.
pub fn target_dir(dota_exe: &str, lang: &str) -> Result<PathBuf, String> {
    let norm = normalize_lang_folder(lang).ok_or_else(|| {
        crate::trf!(
            "неподдерживаемая языковая папка «{lang}» (доступны: russian, schinese, koreana)",
            "unsupported language folder “{lang}” (supported: russian, schinese, koreana)"
        )
    })?;
    let root = crate::mount::game_root(dota_exe).ok_or_else(|| {
        crate::trf!(
            "не удалось определить папку Dota по пути {dota_exe}",
            "could not determine the Dota folder from the path {dota_exe}"
        )
    })?;
    Ok(root.join("game").join(format!("dota_{norm}")))
}

/// Ensures `game/dota/cfg/boot.vcfg` has `"AudioLanguage" "<lang>"` so Dota mounts
/// `game/dota_<lang>/` without requiring `-language` or editing `gameinfo.gi`.
/// Returns `Ok(true)` when the file was created or updated.
pub fn ensure_boot_audio_lang(dota_exe: &str, lang: &str) -> Result<bool, String> {
    let norm = normalize_lang_folder(lang).ok_or_else(|| {
        crate::trf!(
            "неподдерживаемая языковая папка «{lang}»",
            "unsupported language folder “{lang}”"
        )
    })?;
    let path = boot_vcfg_path(dota_exe).ok_or_else(|| {
        crate::trf!(
            "не удалось определить папку Dota по пути {dota_exe}",
            "could not determine the Dota folder from the path {dota_exe}"
        )
    })?;
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let updated = match existing {
        Some(ref text) => {
            let (cur_audio, _) = parse_boot_vcfg(text);
            if cur_audio.as_deref() == Some(norm.as_str()) {
                return Ok(false);
            }
            rewrite_boot_vcfg(text, &norm)
        }
        None => format!("\"boot\"\r\n{{\r\n\t\"AudioLanguage\"\t\t\"{norm}\"\r\n}}\r\n"),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    crate::config::atomic_write(&path, updated.as_bytes())?;
    Ok(true)
}

/// Rewrites `"AudioLanguage"` inside the `"boot" { ... }` KV1 block safely, preserving
/// `UILanguage`, formatting, single-line blocks, adjacent quotes, and trailing comments.
fn rewrite_boot_vcfg(text: &str, lang: &str) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let bytes = text.as_bytes();
    let Some((boot_open, boot_close)) = find_boot_block_bounds(bytes) else {
        return format!("\"boot\"{eol}{{{eol}\t\"AudioLanguage\"\t\t\"{lang}\"{eol}}}{eol}");
    };

    // Scan depth-1 key/value spans inside `"boot" { ... }`.
    let mut i = boot_open + 1;
    let mut depth = 1usize;
    let mut pending_key: Option<&str> = None;
    let mut audio_val_span: Option<(usize, usize)> = None;

    while i < boot_close {
        // Skip whitespace & comments
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < boot_close && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < boot_close && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(boot_close);
            continue;
        }
        if bytes[i] == b'{' {
            pending_key = None;
            depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            pending_key = None;
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        let tok_start = i;
        let (tok_str, tok_end) = if bytes[i] == b'"' {
            i += 1;
            let s = i;
            while i < boot_close {
                if bytes[i] == b'\\' && i + 1 < boot_close {
                    i += 2;
                } else if bytes[i] == b'"' {
                    break;
                } else {
                    i += 1;
                }
            }
            let inner = std::str::from_utf8(&bytes[s..i]).unwrap_or("");
            i = (i + 1).min(boot_close);
            (inner, i)
        } else {
            let s = i;
            while i < boot_close
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'{' | b'}' | b'"')
            {
                i += 1;
            }
            (std::str::from_utf8(&bytes[s..i]).unwrap_or(""), i)
        };
        if depth == 1 {
            match pending_key.take() {
                Some(key) if key.eq_ignore_ascii_case("AudioLanguage") => {
                    audio_val_span = Some((tok_start, tok_end));
                    break;
                }
                Some(_) => {}
                None => pending_key = Some(tok_str),
            }
        }
    }

    if let Some((start, end)) = audio_val_span {
        let mut out = String::with_capacity(text.len() + 16);
        out.push_str(&text[..start]);
        out.push('"');
        out.push_str(lang);
        out.push('"');
        out.push_str(&text[end..]);
        return out;
    }

    // Key absent: insert right before `"boot"`'s real closing `}`.
    let mut out = String::with_capacity(text.len() + 32);
    out.push_str(&text[..boot_close]);
    if !out.ends_with('\n') && !out.ends_with('\r') {
        out.push_str(eol);
    }
    out.push_str(&format!("\t\"AudioLanguage\"\t\t\"{lang}\"{eol}"));
    out.push_str(&text[boot_close..]);
    out
}

fn find_boot_block_bounds(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut i = if bytes.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let mut depth = 0usize;
    let mut pending: Option<&str> = None;
    let mut boot_open: Option<usize> = None;

    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'{' {
            if depth == 0 && pending.is_some_and(|k| k.eq_ignore_ascii_case("boot")) {
                boot_open = Some(i);
            }
            pending = None;
            depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            pending = None;
            depth = depth.saturating_sub(1);
            if depth == 0 {
                if let Some(open) = boot_open {
                    return Some((open, i));
                }
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            i += 1;
            let s = i;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else if bytes[i] == b'"' {
                    break;
                } else {
                    i += 1;
                }
            }
            if depth == 0 {
                pending = std::str::from_utf8(&bytes[s..i]).ok();
            }
            i = (i + 1).min(bytes.len());
        } else {
            let s = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'{' | b'}' | b'"')
            {
                i += 1;
            }
            if depth == 0 {
                pending = std::str::from_utf8(&bytes[s..i]).ok();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_updates_boot_vcfg_preserving_ui_language() {
        let raw = "\"boot\"\r\n{\r\n\t\"UILanguage\"\t\t\"english\"\r\n\t\"AudioLanguage\"\t\t\"english\"\r\n}\r\n";
        assert_eq!(
            parse_boot_vcfg(raw),
            (Some("english".into()), Some("english".into()))
        );
        let updated = rewrite_boot_vcfg(raw, "russian");
        assert_eq!(
            parse_boot_vcfg(&updated),
            (Some("russian".into()), Some("english".into()))
        );
        assert!(updated.contains("\"UILanguage\"\t\t\"english\""));
    }

    #[test]
    fn rewrite_boot_vcfg_handles_single_line_adjacent_quotes_and_trailing_comment_braces() {
        let single = r#""boot" { "UILanguage""english" "AudioLanguage""english" } // comment }"#;
        let updated = rewrite_boot_vcfg(single, "russian");
        assert_eq!(
            parse_boot_vcfg(&updated),
            (Some("russian".into()), Some("english".into()))
        );
        assert!(updated.contains("// comment }"));

        let missing_with_comment = "\"boot\"\n{\n\t\"UILanguage\"\t\"english\"\n}\n// trailing }\n";
        let inserted = rewrite_boot_vcfg(missing_with_comment, "koreana");
        assert_eq!(
            parse_boot_vcfg(&inserted),
            (Some("koreana".into()), Some("english".into()))
        );
    }

    #[test]
    fn inserts_audio_language_when_absent_from_boot_vcfg() {
        let raw = "\"boot\"\n{\n\t\"UILanguage\"\t\t\"english\"\n}\n";
        let updated = rewrite_boot_vcfg(raw, "schinese");
        assert_eq!(
            parse_boot_vcfg(&updated),
            (Some("schinese".into()), Some("english".into()))
        );
    }

    #[test]
    fn extracts_language_flag_from_args_and_escaped_localconfig_with_quoted_braces() {
        assert_eq!(
            extract_language_flag("-novid -language schinese -console"),
            Some("schinese".into())
        );
        assert_eq!(
            extract_language_flag("-language \"Koreana\""),
            Some("koreana".into())
        );
        assert_eq!(extract_language_flag("-novid -console"), None);

        // Quoted braces in an earlier friend name must not corrupt stack depth,
        // and escaped quotes in LaunchOptions must unescape cleanly.
        let local = r#""UserLocalConfigStore" { "friends" { "nick" "evil } { brace" } "Software" { "Valve" { "Steam" { "apps" { "570" { "LaunchOptions" "-novid -language \"english\"" } } } } } }"#;
        let opts = parse_localconfig_app570(local).flatten();
        assert_eq!(opts.as_deref(), Some("-novid -language \"english\""));
        assert_eq!(
            opts.as_deref().and_then(extract_language_flag).as_deref(),
            Some("english")
        );
    }

    #[test]
    fn resolution_priority_and_conflict_warnings() {
        let r = resolve_from_parts("", None, None, Some("english"), Some("english"));
        assert_eq!(r.folder, "russian");
        assert_eq!(r.source, LangSource::Fallback);
        assert!(r.needs_boot_update);
        assert!(!r.steam_blocks_mount);

        let r2 = resolve_from_parts("", None, None, Some("koreana"), Some("english"));
        assert_eq!(r2.folder, "koreana");
        assert_eq!(r2.source, LangSource::BootVcfg);
        assert!(!r2.needs_boot_update);

        let r3 = resolve_from_parts("schinese", None, Some("english"), Some("russian"), None);
        assert_eq!(r3.folder, "schinese");
        assert_eq!(r3.source, LangSource::ConfigOverride);
        assert!(r3.steam_blocks_mount);
        assert!(r3.needs_boot_update);

        // Conflicting explicit folder vs Steam -language russian warns as well.
        let r4 = resolve_from_parts("schinese", None, Some("russian"), None, None);
        assert!(r4.steam_blocks_mount);

        // Launcher -language english also warns.
        let r5 = resolve_from_parts("", Some("english"), None, Some("russian"), None);
        assert!(r5.steam_blocks_mount);
    }
}
