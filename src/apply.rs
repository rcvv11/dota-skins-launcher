use crate::catalog::Skin;
use std::path::{Component, Path, PathBuf};

/// Validates a relative path from a VPK or asset mapping, rejecting traversal (`..`),
/// rooted paths, drive letters / NTFS ADS (`:`), NUL/control characters, and Windows device names.
pub fn sanitize_rel_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(crate::trf!(
            "некорректный путь внутри архива: {raw:?}",
            "invalid archive path: {raw:?}"
        ));
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(crate::trf!(
            "небезопасный путь внутри архива: {raw}",
            "unsafe archive path: {raw}"
        ));
    }
    let mut out = PathBuf::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.ends_with([' ', '.']) || is_reserved_windows_name(seg) {
            return Err(crate::trf!(
                "небезопасный путь внутри архива: {raw}",
                "unsafe archive path: {raw}"
            ));
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() || !out.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(crate::trf!(
            "небезопасный путь внутри архива: {raw}",
            "unsafe archive path: {raw}"
        ));
    }
    Ok(out)
}

fn is_reserved_windows_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg).trim_end_matches(' ');
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

mod ownership;
pub use ownership::clear_mod;
pub(crate) use ownership::{check_mod_ownership, metadata as plain_metadata};

/// Human-readable item list kept for compatibility with older installations.
const MANIFEST: &str = "installed.txt";

/// Returns `true` when `mod_dir` actually contains an active launcher preset
/// (manifest or ownership index), distinguishing installed presets from empty folders.
pub(crate) fn has_installed_files(mod_dir: &Path) -> bool {
    mod_dir.join(ownership::INDEX).is_file() || mod_dir.join(MANIFEST).is_file()
}
const PAK_NAME: &str = "pak01_dir.vpk";

/// Everything needed to install a preset, detached from the catalog so it can
/// be handed to a background thread.
#[derive(Clone)]
pub struct Install {
    /// (destination inside the override folder, source file on disk)
    pub files: Vec<(String, PathBuf)>,
    /// Item ids, written to the manifest.
    pub ids: Vec<String>,
    pub mod_dir: PathBuf,
    pub pack_vpk: bool,
}

impl Install {
    pub fn new(skins: &[&Skin], assets: &Path, mod_dir: PathBuf, pack_vpk: bool) -> Self {
        Self {
            files: skins
                .iter()
                .flat_map(|s| s.files.iter().map(|m| (m.to.clone(), assets.join(&m.from))))
                .collect(),
            ids: skins.iter().map(|s| s.id.clone()).collect(),
            mod_dir,
            pack_vpk,
        }
    }
}

#[cfg(test)]
pub fn install(plan: &Install) -> Result<usize, String> {
    install_with_report(plan).map(|(count, _)| count)
}

mod transaction;
pub(crate) use transaction::{prepare, recover, recover_with, Prepared};

#[cfg(test)]
fn install_with_report(plan: &Install) -> Result<(usize, Option<String>), String> {
    prepare(plan)?.publish()
}

// Account for both copies of names, VPK tree bookkeeping, and preloads. Input
// indexes have a separate size limit and are dropped between archives.
const METADATA_BUDGET: usize = 256 * 1024 * 1024;

pub(crate) fn collect_sources(plan: &Install) -> Result<Vec<(String, crate::vpk::Source)>, String> {
    sources(plan, METADATA_BUDGET)
}

fn sources(plan: &Install, budget: usize) -> Result<Vec<(String, crate::vpk::Source)>, String> {
    use crate::vpk::{self, Source};
    let mut by_path = std::collections::HashMap::new();
    let mut remaining = budget;
    let mut order = 0usize;
    let mut add = |name: String, data: Source| -> Result<(), String> {
        let key = name.to_ascii_lowercase();
        if !plan.pack_vpk && (key == MANIFEST || key == ownership::INDEX) {
            return Err(crate::trf!(
                "Служебное имя файла {name}",
                "Reserved filename {name}"
            ));
        }
        let cost = data.metadata_cost() + name.len() * 4 + 256;
        if let Some((_, _, _, previous_cost)) = by_path.remove(&key) {
            remaining += previous_cost;
        }
        remaining = remaining.checked_sub(cost).ok_or(crate::tr!(
            "Слишком много данных в индексе пресета",
            "Preset index exceeds the memory budget"
        ))?;
        by_path.insert(key, (order, name, data, cost));
        order += 1;
        Ok(())
    };
    for (to, src) in &plan.files {
        if to.is_empty()
            && src
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vpk"))
        {
            vpk::visit_attachment(src, &mut add)?;
        } else {
            let name = sanitize_rel_path(to)?.to_string_lossy().replace('\\', "/");
            add(name, Source::file(src)?)?;
        }
    }
    // Last mapping wins, including duplicates within a single archive.
    let mut chosen: Vec<_> = by_path.into_values().collect();
    chosen.sort_unstable_by_key(|entry| entry.0);
    Ok(chosen
        .into_iter()
        .map(|(_, name, source, _)| (name, source))
        .collect())
}

fn stage(plan: &Install, dir: &Path) -> Result<usize, String> {
    use crate::vpk::Payload;
    let files = sources(plan, METADATA_BUDGET)?;
    if plan.pack_vpk {
        if !files.is_empty() {
            crate::vpk::pack(&dir.join(PAK_NAME), &files)?;
        }
    } else {
        for (name, source) in &files {
            let dst = dir.join(name);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            let mut out =
                std::fs::File::create_new(&dst).map_err(|e| format!("{}: {e}", dst.display()))?;
            source
                .copy_to(&mut out)
                .and_then(|_| out.sync_all())
                .map_err(|e| format!("{}: {e}", dst.display()))?;
        }
    }
    crate::config::atomic_write(&dir.join(MANIFEST), plan.ids.join("\n").as_bytes())?;
    if plan.pack_vpk {
        ownership::record(dir, (!files.is_empty()).then_some(PAK_NAME).into_iter())?;
    } else {
        ownership::record(dir, files.iter().map(|(name, _)| name.as_str()))?;
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::sanitize_rel_path;

    #[test]
    fn mixed_case_directories_reinstall_and_cleanup_after_a_readonly_backup() {
        use super::{clear_mod, install_with_report, Install};
        use std::fs;
        let root = std::env::temp_dir().join(format!(
            "dsl_mixed_case_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        fs::create_dir(&root).unwrap();
        let src = root.join("source");
        fs::write(&src, b"old").unwrap();
        let plan = Install {
            files: vec![
                ("Models/a.bin".into(), src.clone()),
                ("models/b.bin".into(), src.clone()),
            ],
            ids: vec!["item".into()],
            mod_dir: root.join("mods"),
            pack_vpk: false,
        };
        assert_eq!(install_with_report(&plan), Ok((2, None)));
        let original = plan.mod_dir.join("Models/b.bin");
        let permissions = fs::metadata(&original).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&original, readonly).unwrap();
        fs::write(&src, b"new").unwrap();
        let (count, warning) = install_with_report(&plan).unwrap();
        assert_eq!(count, 2);
        assert_eq!(fs::read(&original).unwrap(), b"new");
        let backup = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with(".mods.bak."));
        if let Some(backup) = backup {
            let path = backup.path();
            assert!(warning.unwrap().contains(&path.display().to_string()));
            fs::set_permissions(path.join("Models/b.bin"), permissions).unwrap();
            clear_mod(&path).unwrap();
        } else {
            assert!(warning.is_none());
        }
        clear_mod(&plan.mod_dir).unwrap();
        assert!(!plan.mod_dir.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sanitize_accepts_valid_paths() {
        assert_eq!(
            sanitize_rel_path("models/items/axe/axe_weapon.vmdl_c").unwrap(),
            std::path::PathBuf::from("models")
                .join("items")
                .join("axe")
                .join("axe_weapon.vmdl_c")
        );
        assert_eq!(
            sanitize_rel_path(r"particles\hero\effect.vpcf_c").unwrap(),
            std::path::PathBuf::from("particles")
                .join("hero")
                .join("effect.vpcf_c")
        );
    }

    #[test]
    fn sanitize_rejects_traversal_and_unsafe_paths() {
        for bad in [
            "",
            "../evil.dll",
            "models/../../evil.dll",
            r"models\..\..\evil.dll",
            "/etc/passwd",
            r"\Windows\System32\cmd.exe",
            "C:/Windows/win.ini",
            "models/foo:ads.vmdl_c",
            "models/\0evil.vmdl_c",
            "models/CON.vmdl_c",
            "models/nul",
            "..",
            ".. ",
            "models/foo.",
            "models/bar ",
            ".",
        ] {
            assert!(
                sanitize_rel_path(bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn install_stages_and_preserves_existing_mod_on_failure() {
        use super::{install, Install, MANIFEST};
        let root = std::env::temp_dir().join(format!(
            "dsl_apply_test_{}_{}",
            std::process::id(),
            crate::win::tick_count_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let mod_dir = root.join("dota_skins");
        std::fs::create_dir_all(&src_dir).unwrap();
        let good_src = src_dir.join("a.bin");
        std::fs::write(&good_src, b"v1").unwrap();

        let plan_v1 = Install {
            files: vec![("models/a.bin".into(), good_src.clone())],
            ids: vec!["item_1".into()],
            mod_dir: mod_dir.clone(),
            pack_vpk: false,
        };
        assert_eq!(install(&plan_v1), Ok(1));
        assert_eq!(
            std::fs::read(mod_dir.join("models").join("a.bin")).unwrap(),
            b"v1"
        );
        assert_eq!(
            std::fs::read_to_string(mod_dir.join(MANIFEST)).unwrap(),
            "item_1"
        );

        // Failing install (invalid relative path) must preserve the previous installation intact.
        let bad_plan = Install {
            files: vec![("../escape.bin".into(), good_src.clone())],
            ids: vec!["item_2".into()],
            mod_dir: mod_dir.clone(),
            pack_vpk: false,
        };
        assert!(install(&bad_plan).is_err());
        assert_eq!(
            std::fs::read(mod_dir.join("models").join("a.bin")).unwrap(),
            b"v1"
        );
        assert_eq!(
            std::fs::read_to_string(mod_dir.join(MANIFEST)).unwrap(),
            "item_1"
        );

        // Successful swap v1 -> v2 must replace mod_dir cleanly with no leftover stage/bak dirs.
        let v2_src = src_dir.join("b.bin");
        std::fs::write(&v2_src, b"v2").unwrap();
        let plan_v2 = Install {
            files: vec![("models/b.bin".into(), v2_src)],
            ids: vec!["item_2".into()],
            mod_dir: mod_dir.clone(),
            pack_vpk: false,
        };
        assert_eq!(install(&plan_v2), Ok(1));
        assert!(!mod_dir.join("models").join("a.bin").exists());
        assert_eq!(
            std::fs::read(mod_dir.join("models").join("b.bin")).unwrap(),
            b"v2"
        );
        assert_eq!(
            std::fs::read_to_string(mod_dir.join(MANIFEST)).unwrap(),
            "item_2"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name().to_string_lossy().contains(".stage.")
                    || e.file_name().to_string_lossy().contains(".bak.")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover staging/backup dirs: {leftovers:?}"
        );

        // Regular file at mod_dir must be rejected without touching it.
        let existing_file = root.join("regular_file.txt");
        std::fs::write(&existing_file, b"keep-file").unwrap();
        let file_plan = Install {
            files: vec![("models/a.bin".into(), good_src.clone())],
            ids: vec!["item_file".into()],
            mod_dir: existing_file.clone(),
            pack_vpk: false,
        };
        assert!(install(&file_plan).is_err());
        assert_eq!(std::fs::read(&existing_file).unwrap(), b"keep-file");

        // Non-launcher non-empty directory must never be touched.
        let foreign = root.join("foreign");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("keep.txt"), b"user").unwrap();
        let foreign_plan = Install {
            files: vec![("models/a.bin".into(), good_src)],
            ids: vec!["item_3".into()],
            mod_dir: foreign.clone(),
            pack_vpk: false,
        };
        assert!(install(&foreign_plan).is_err());
        assert_eq!(std::fs::read(foreign.join("keep.txt")).unwrap(), b"user");

        let _ = std::fs::remove_dir_all(&root);
    }
}
