//! Manages our owned `pakNN_dir.vpk` inside `game/dota_<lang>/` plus `.off` toggling.
//!
//! No `gameinfo.gi` or `dota.signatures` edits are required: Source 2 mounts
//! `pak02_dir.vpk`..`pak99_dir.vpk` inside the active `game/dota_<AudioLanguage>/`
//! directory automatically. Lower numbers win over higher numbers. Valve owns `pak01`,
//! and slots `65..=67` are left untouched for Minify.

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::gamelang::{self, KNOWN_LANG_FOLDERS};
use crate::vpk::{self, Payload};

/// Marker entry embedded inside every VPK written by this launcher so we can
/// reliably distinguish our own `pakNN_dir.vpk` from Valve or third-party paks.
pub const MANIFEST_ENTRY: &str = "dsl_meta/manifest.txt";

/// Slots reserved for Minify (never allocated by us).
const MINIFY_SLOTS: [u8; 3] = [65, 66, 67];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LangPakState {
    pub lang: String,
    pub slot: u8,
    pub path: PathBuf,
    pub enabled: bool,
}

/// Either a streaming disk/VPK slice or in-memory patched resource bytes.
pub enum PakData {
    Source(vpk::Source),
    Bytes(Vec<u8>),
}

impl Payload for PakData {
    fn size(&self) -> Result<usize, String> {
        match self {
            PakData::Source(s) => s.size(),
            PakData::Bytes(b) => Ok(b.len()),
        }
    }

    fn copy_to(&self, out: &mut dyn Write) -> io::Result<()> {
        match self {
            PakData::Source(s) => s.copy_to(out),
            PakData::Bytes(b) => out.write_all(b),
        }
    }
}

fn pak_name(slot: u8, enabled: bool) -> String {
    if enabled {
        format!("pak{slot:02}_dir.vpk")
    } else {
        format!("pak{slot:02}_dir.vpk.off")
    }
}

fn parse_pak_slot(file_name: &str) -> Option<(u8, bool)> {
    let lower = file_name.to_ascii_lowercase();
    let (rest, enabled) = if let Some(r) = lower.strip_suffix("_dir.vpk") {
        (r, true)
    } else {
        (lower.strip_suffix("_dir.vpk.off")?, false)
    };
    let digits = rest.strip_prefix("pak")?;
    if digits.len() != 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let slot: u8 = digits.parse().ok()?;
    (2..=99).contains(&slot).then_some((slot, enabled))
}

pub fn is_owned_pak(path: &Path) -> bool {
    path.is_file() && vpk::has_entry(path, MANIFEST_ENTRY)
}

/// Lists all launcher-owned `pakNN_dir.vpk` / `pakNN_dir.vpk.off` files across
/// every known `game/dota_<lang>/` folder.
pub fn find_owned_paks(dota_exe: &str) -> Vec<LangPakState> {
    let Some(root) = crate::mount::game_root(dota_exe) else {
        return Vec::new();
    };
    let game = root.join("game");
    let mut found = Vec::new();
    for &lang in KNOWN_LANG_FOLDERS {
        let dir = game.join(format!("dota_{lang}"));
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some((slot, enabled)) = parse_pak_slot(name) else {
                continue;
            };
            if is_owned_pak(&path) {
                found.push(LangPakState {
                    lang: lang.to_string(),
                    slot,
                    path,
                    enabled,
                });
            }
        }
    }
    found.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| a.slot.cmp(&b.slot))
            .then_with(|| a.lang.cmp(&b.lang))
    });
    found
}

/// Returns the primary launcher-owned language pak, if any.
pub fn active_state(dota_exe: &str) -> Option<LangPakState> {
    find_owned_paks(dota_exe).into_iter().next()
}

/// Chooses a slot in `lang_dir`: reuses our existing owned slot ONLY when the active
/// `pakNN_dir.vpk` in that slot is either absent or also owned by us (never overwriting
/// a third-party pak); otherwise picks the lowest free slot in `02..=29`, `30..=64`, `68..=99`.
pub fn choose_slot(lang_dir: &Path) -> Result<u8, String> {
    if let Ok(entries) = std::fs::read_dir(lang_dir) {
        let mut owned_slots = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some((slot, _)) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(parse_pak_slot)
            {
                if !MINIFY_SLOTS.contains(&slot) && is_owned_pak(&path) {
                    let active_on = lang_dir.join(pak_name(slot, true));
                    if !active_on.exists() || is_owned_pak(&active_on) {
                        owned_slots.push(slot);
                    }
                }
            }
        }
        owned_slots.sort_unstable();
        if let Some(slot) = owned_slots.first().copied() {
            return Ok(slot);
        }
    }

    for slot in (2..=29u8).chain(30..=64u8).chain(68..=99u8) {
        if MINIFY_SLOTS.contains(&slot) {
            continue;
        }
        let on = lang_dir.join(pak_name(slot, true));
        let off = lang_dir.join(pak_name(slot, false));
        if !on.exists() && !off.exists() {
            return Ok(slot);
        }
    }
    Err(crate::trf!(
        "В папке {} нет свободных слотов pak02..pak99",
        "No free pak02..pak99 slots left in {}",
        lang_dir.display()
    ))
}

/// A pre-packed VPK sitting in a temporary sibling file inside `game/dota_<lang>/`,
/// ready to be published atomically after Dota closes (cleaned up automatically on drop).
pub struct StagedLangPak {
    dota_exe: String,
    lang: String,
    lang_dir: PathBuf,
    slot: u8,
    staged_path: PathBuf,
    target_path: PathBuf,
    payload_count: usize,
    committed: bool,
}

impl Drop for StagedLangPak {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.staged_path);
        }
    }
}

/// Validates and packs `files` into a temporary file inside `<root>/game/dota_<lang>/`
/// BEFORE closing Dota or modifying `boot.vcfg`.
pub fn stage(
    dota_exe: &str,
    lang: &str,
    mut files: Vec<(String, PakData)>,
    ids: &[String],
) -> Result<StagedLangPak, String> {
    let norm_lang = lang.trim().to_ascii_lowercase();
    let lang_dir = gamelang::target_dir(dota_exe, &norm_lang)?;
    std::fs::create_dir_all(&lang_dir).map_err(|e| format!("{}: {e}", lang_dir.display()))?;
    let slot = choose_slot(&lang_dir)?;
    let target_path = lang_dir.join(pak_name(slot, true));
    if target_path.exists() && !is_owned_pak(&target_path) {
        return Err(crate::trf!(
            "Целевой файл {} принадлежит не лаунчеру",
            "Target file {} is not owned by the launcher",
            target_path.display()
        ));
    }

    // Strip any colliding manifest entry from attached custom VPKs before appending ours.
    files.retain(|(p, _)| !p.eq_ignore_ascii_case(MANIFEST_ENTRY));
    let payload_count = files.len();
    let manifest_body = format!(
        "dota-skins-launcher\nlang={norm_lang}\nslot={slot:02}\n{}\n",
        ids.join("\n")
    );
    files.push((
        MANIFEST_ENTRY.to_string(),
        PakData::Bytes(manifest_body.into_bytes()),
    ));

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let staged_path = lang_dir.join(format!(
        ".dsl_stage_{}_{}_{}.vpk",
        std::process::id(),
        slot,
        seq
    ));
    vpk::pack(&staged_path, &files)?;

    Ok(StagedLangPak {
        dota_exe: dota_exe.to_string(),
        lang: norm_lang,
        lang_dir,
        slot,
        staged_path,
        target_path,
        payload_count,
        committed: false,
    })
}

impl StagedLangPak {
    /// Atomically publishes the staged VPK to `pakNN_dir.vpk` and removes stale owned
    /// `.off` / other-folder paks. Returns `(state, payload_count, cleanup_warnings)`.
    pub fn commit(mut self) -> Result<(LangPakState, usize, Vec<String>), String> {
        if self.target_path.exists() && !is_owned_pak(&self.target_path) {
            return Err(crate::trf!(
                "Целевой файл {} принадлежит не лаунчеру",
                "Target file {} is not owned by the launcher",
                self.target_path.display()
            ));
        }
        crate::win::move_file_replace(&self.staged_path, &self.target_path)
            .map_err(|e| format!("{}: {e}", self.target_path.display()))?;
        self.committed = true;

        let mut warnings = Vec::new();
        let stale_off = self.lang_dir.join(pak_name(self.slot, false));
        if stale_off.exists() && is_owned_pak(&stale_off) {
            if let Err(e) = std::fs::remove_file(&stale_off) {
                warnings.push(format!("{}: {e}", stale_off.display()));
            }
        }
        for other in find_owned_paks(&self.dota_exe) {
            if other.path != self.target_path {
                if let Err(e) = std::fs::remove_file(&other.path) {
                    warnings.push(format!("{}: {e}", other.path.display()));
                }
            }
        }

        Ok((
            LangPakState {
                lang: self.lang.clone(),
                slot: self.slot,
                path: self.target_path.clone(),
                enabled: true,
            },
            self.payload_count,
            warnings,
        ))
    }
}

/// Packs and publishes `files` atomically into `<root>/game/dota_<lang>/pakNN_dir.vpk`.
#[cfg(test)]
pub fn publish(
    dota_exe: &str,
    lang: &str,
    files: Vec<(String, PakData)>,
    ids: &[String],
) -> Result<(LangPakState, usize), String> {
    let (state, count, _warnings) = stage(dota_exe, lang, files, ids)?.commit()?;
    Ok((state, count))
}

/// Toggles all launcher-owned language paks between `.vpk` (active) and `.vpk.off` (disabled).
/// Refuses while Dota 2 is running so open file handles cannot be disturbed.
pub fn set_enabled(dota_exe: &str, enable: bool) -> Result<LangPakState, String> {
    if crate::dota::is_running() {
        return Err(crate::tr!(
            "Закройте Dota 2 перед включением или отключением оверрайдов.",
            "Close Dota 2 before enabling or disabling overrides."
        )
        .into());
    }
    set_enabled_unchecked(dota_exe, enable)
}

pub(crate) fn set_enabled_unchecked(dota_exe: &str, enable: bool) -> Result<LangPakState, String> {
    let owned = find_owned_paks(dota_exe);
    if owned.is_empty() {
        return Err(crate::tr!(
            "Файловый пресет ещё не применён.",
            "File preset has not been applied yet."
        )
        .into());
    }
    let mut primary: Option<LangPakState> = None;
    let mut handled_slots: HashSet<(String, u8)> = HashSet::new();
    for state in owned {
        let key = (state.lang.clone(), state.slot);
        // `find_owned_paks` sorts enabled before disabled, so if we already have an
        // enabled pak in this slot, remove any stale duplicate `.off` instead of overwriting it.
        if !handled_slots.insert(key) {
            let _ = std::fs::remove_file(&state.path);
            continue;
        }
        let new_state = if state.enabled == enable {
            state
        } else {
            let parent = state.path.parent().ok_or("invalid pak path")?;
            let dst = parent.join(pak_name(state.slot, enable));
            if dst.exists() && !is_owned_pak(&dst) {
                return Err(crate::trf!(
                    "Целевой файл {} уже существует и принадлежит не лаунчеру",
                    "Target file {} already exists and is not owned by the launcher",
                    dst.display()
                ));
            }
            crate::win::move_file_replace(&state.path, &dst)
                .map_err(|e| format!("{}: {e}", dst.display()))?;
            LangPakState {
                lang: state.lang,
                slot: state.slot,
                path: dst,
                enabled: enable,
            }
        };
        if primary.is_none() {
            primary = Some(new_state);
        }
    }
    primary.ok_or_else(|| "no language pak".into())
}

/// Removes all launcher-owned `pakNN_dir.vpk` / `.off` files across all language folders.
pub fn remove_all_owned(dota_exe: &str) -> Result<usize, String> {
    let mut removed = 0usize;
    for state in find_owned_paks(dota_exe) {
        std::fs::remove_file(&state.path).map_err(|e| format!("{}: {e}", state.path.display()))?;
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tests::Fixture;

    #[test]
    fn slot_selection_skips_foreign_and_minify_and_reuses_owned() {
        let f = Fixture::new();
        let dir = f.game.join("dota_russian");
        std::fs::create_dir_all(&dir).unwrap();

        // Foreign pak02 and pak03 must be skipped.
        vpk::write_vpk(
            &dir.join("pak02_dir.vpk"),
            &[("models/a.bin".into(), vec![1])],
        )
        .unwrap();
        std::fs::write(dir.join("pak03_dir.vpk.off"), b"foreign").unwrap();
        assert_eq!(choose_slot(&dir).unwrap(), 4);

        // Publish allocates pak04 and embeds our manifest.
        let (st, count) = publish(
            &f.exe,
            "russian",
            vec![("models/test.vmdl_c".into(), PakData::Bytes(b"abc".to_vec()))],
            &["item_1".into()],
        )
        .unwrap();
        assert_eq!(st.slot, 4);
        assert_eq!(count, 1);
        assert!(st.enabled);
        assert!(is_owned_pak(&st.path));

        // Second publish reuses slot 04 instead of allocating slot 05.
        assert_eq!(choose_slot(&dir).unwrap(), 4);
        let (st2, _) = publish(
            &f.exe,
            "russian",
            vec![(
                "models/test2.vmdl_c".into(),
                PakData::Bytes(b"xyz".to_vec()),
            )],
            &["item_2".into()],
        )
        .unwrap();
        assert_eq!(st2.slot, 4);

        // If we disable slot 04 (.off) and a third-party mod takes pak04_dir.vpk,
        // choose_slot must NOT reuse slot 04 and overwrite the foreign pak!
        set_enabled_unchecked(&f.exe, false).unwrap();
        vpk::write_vpk(
            &dir.join("pak04_dir.vpk"),
            &[("models/third_party.bin".into(), vec![7])],
        )
        .unwrap();
        assert_eq!(choose_slot(&dir).unwrap(), 5);
        let (st3, _) = publish(
            &f.exe,
            "russian",
            vec![("models/new.vmdl_c".into(), PakData::Bytes(b"new".to_vec()))],
            &["item_3".into()],
        )
        .unwrap();
        assert_eq!(st3.slot, 5);
        // Foreign pak04 remained untouched, and stale owned pak04.off was cleaned up.
        assert!(!is_owned_pak(&dir.join("pak04_dir.vpk")));
        assert!(!dir.join("pak04_dir.vpk.off").exists());

        // Foreign pak02 stayed untouched.
        assert!(dir.join("pak02_dir.vpk").is_file());
        assert!(!is_owned_pak(&dir.join("pak02_dir.vpk")));
    }

    #[test]
    fn off_toggle_renames_atomically_and_remove_cleans_only_owned() {
        let f = Fixture::new();
        let dir = f.game.join("dota_russian");
        std::fs::create_dir_all(&dir).unwrap();
        vpk::write_vpk(&dir.join("pak01_dir.vpk"), &[("valve.bin".into(), vec![9])]).unwrap();

        let (st, _) = publish(
            &f.exe,
            "russian",
            vec![("models/item.vmdl_c".into(), PakData::Bytes(b"mod".to_vec()))],
            &["axe".into()],
        )
        .unwrap();
        assert_eq!(st.slot, 2);
        assert!(st.enabled);

        let off = set_enabled_unchecked(&f.exe, false).unwrap();
        assert!(!off.enabled);
        assert!(off.path.to_string_lossy().ends_with("pak02_dir.vpk.off"));
        assert!(!dir.join("pak02_dir.vpk").exists());

        let on = set_enabled_unchecked(&f.exe, true).unwrap();
        assert!(on.enabled);
        assert!(on.path.to_string_lossy().ends_with("pak02_dir.vpk"));
        assert!(!dir.join("pak02_dir.vpk.off").exists());

        assert_eq!(remove_all_owned(&f.exe).unwrap(), 1);
        assert!(dir.join("pak01_dir.vpk").is_file());
        assert!(active_state(&f.exe).is_none());
    }

    #[test]
    fn minify_slots_are_never_allocated() {
        let f = Fixture::new();
        let dir = f.game.join("dota_russian");
        std::fs::create_dir_all(&dir).unwrap();
        for s in 2..=64u8 {
            std::fs::write(dir.join(format!("pak{s:02}_dir.vpk")), b"x").unwrap();
        }
        assert_eq!(choose_slot(&dir).unwrap(), 68);
    }
}
