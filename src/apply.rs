use crate::catalog::Skin;
use std::path::{Component, Path, PathBuf};

/// Validates a relative path from a VPK or asset mapping, rejecting traversal (`..`),
/// rooted paths, drive letters / NTFS ADS (`:`), NUL/control characters, and Windows device names.
pub fn sanitize_rel_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(crate::trf!("некорректный путь внутри архива: {raw:?}", "invalid archive path: {raw:?}"));
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(crate::trf!("небезопасный путь внутри архива: {raw}", "unsafe archive path: {raw}"));
    }
    let mut out = PathBuf::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.ends_with([' ', '.']) || is_reserved_windows_name(seg) {
            return Err(crate::trf!("небезопасный путь внутри архива: {raw}", "unsafe archive path: {raw}"));
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() || !out.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(crate::trf!("небезопасный путь внутри архива: {raw}", "unsafe archive path: {raw}"));
    }
    Ok(out)
}

fn is_reserved_windows_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg).trim_end_matches(' ');
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

/// Marker written by the launcher; only folders containing it may be wiped.
const MANIFEST: &str = "installed.txt";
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

/// Replaces the previous installation with this preset. Returns files written.
pub fn install(plan: &Install) -> Result<usize, String> {
    for (_, src) in &plan.files {
        if !src.is_file() {
            return Err(crate::trf!("нет исходного файла: {}", "no source file: {}", src.display()));
        }
    }

    // Collect everything first: plain files, and whole mod VPKs (empty `to`).
    // Later entries win when two items provide the same path.
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for (to, src) in &plan.files {
        let is_vpk = src
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("vpk"));
        if to.is_empty() && is_vpk {
            entries.extend(crate::vpk::read_all(src)?);
        } else {
            let bytes = std::fs::read(src).map_err(|e| format!("{}: {e}", src.display()))?;
            entries.push((to.clone(), bytes));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut unique: Vec<(String, Vec<u8>)> = Vec::new();
    for (path, bytes) in entries.into_iter().rev() {
        let safe = sanitize_rel_path(&path)?;
        let canonical = safe.to_string_lossy().replace('\\', "/");
        let key = canonical.to_ascii_lowercase();
        if seen.insert(key) {
            unique.push((canonical, bytes));
        }
    }
    unique.reverse();

    check_mod_ownership(&plan.mod_dir)?;

    let Some(dir_name) = plan.mod_dir.file_name().and_then(|n| n.to_str()) else {
        return Err(crate::trf!(
            "некорректный путь папки оверрайдов: {}",
            "invalid overrides folder path: {}",
            plan.mod_dir.display()
        ));
    };
    let parent = plan.mod_dir.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)
            .map_err(|e| crate::trf!("не удалось создать {}: {e}", "could not create {}: {e}", parent.display()))?;
    }

    static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let stage_dir = parent.join(format!(".{dir_name}.stage.{pid}.{seq}"));
    let _ = std::fs::remove_dir_all(&stage_dir);

    let staged = (|| -> Result<(), String> {
        std::fs::create_dir_all(&stage_dir)
            .map_err(|e| crate::trf!("не удалось создать папку оверрайдов: {e}", "could not create the overrides folder: {e}"))?;
        let manifest_path = stage_dir.join(MANIFEST);
        if plan.pack_vpk {
            if !unique.is_empty() {
                crate::vpk::write_vpk(&stage_dir.join(PAK_NAME), &unique)?;
            }
        } else {
            for (to, bytes) in &unique {
                let safe_rel = sanitize_rel_path(to)?;
                let dst = stage_dir.join(&safe_rel);
                if !dst.starts_with(&stage_dir) {
                    return Err(crate::trf!("путь выходит за пределы папки оверрайдов: {to}", "path escapes overrides folder: {to}"));
                }
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)
                        .map_err(|e| crate::trf!("не удалось создать {}: {e}", "could not create {}: {e}", p.display()))?;
                }
                std::fs::write(&dst, bytes)
                    .map_err(|e| crate::trf!("не удалось записать {}: {e}", "could not write {}: {e}", dst.display()))?;
            }
        }
        crate::config::atomic_write(&manifest_path, plan.ids.join("\n").as_bytes())
            .map_err(|e| crate::trf!("не удалось записать манифест: {e}", "could not write the manifest: {e}"))?;
        Ok(())
    })();

    if let Err(err) = staged {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(err);
    }

    if plan.mod_dir.exists() {
        let backup_dir = parent.join(format!(".{dir_name}.bak.{pid}.{seq}"));
        let _ = std::fs::remove_dir_all(&backup_dir);
        if let Err(e) = std::fs::rename(&plan.mod_dir, &backup_dir) {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(crate::trf!(
                "не удалось заменить {}: {e}",
                "could not replace {}: {e}",
                plan.mod_dir.display()
            ));
        }
        if let Err(e) = std::fs::rename(&stage_dir, &plan.mod_dir) {
            let _ = std::fs::rename(&backup_dir, &plan.mod_dir);
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(crate::trf!(
                "не удалось активировать {}: {e}",
                "could not activate {}: {e}",
                plan.mod_dir.display()
            ));
        }
        let _ = std::fs::remove_dir_all(&backup_dir);
    } else if let Err(e) = std::fs::rename(&stage_dir, &plan.mod_dir) {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(crate::trf!(
            "не удалось создать папку оверрайдов: {e}",
            "could not create the overrides folder: {e}"
        ));
    }

    Ok(unique.len())
}

fn check_mod_ownership(mod_dir: &Path) -> Result<(), String> {
    let Ok(meta) = std::fs::symlink_metadata(mod_dir) else {
        return Ok(());
    };
    if !meta.is_dir() {
        return Err(crate::trf!(
            "{} — это файл, а не папка оверрайдов. Укажите отдельную папку в настройках.",
            "{} is a file, not an overrides folder. Set a separate folder in the settings.",
            mod_dir.display()
        ));
    }
    let ours = mod_dir.join(MANIFEST).is_file();
    let empty = std::fs::read_dir(mod_dir)
        .map(|mut d| d.next().is_none())
        .unwrap_or(false);
    if !ours && !empty {
        return Err(crate::trf!("{} создана не лаунчером (нет {MANIFEST}), удалять её не буду. Укажите отдельную папку в настройках.", "{} was not created by the launcher (no {MANIFEST}), I will not delete it. Set a separate folder in the settings.",
            mod_dir.display()
        ));
    }
    Ok(())
}

/// Removes the override folder, but only if the launcher created it
/// (manifest present) or it is empty — never an arbitrary user folder.
pub fn clear_mod(mod_dir: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(mod_dir).is_err() {
        return Ok(());
    }
    check_mod_ownership(mod_dir)?;
    std::fs::remove_dir_all(mod_dir)
        .map_err(|e| crate::trf!("не удалось удалить {}: {e}", "could not delete {}: {e}", mod_dir.display()))
}

#[cfg(test)]
mod tests {
    use super::sanitize_rel_path;

    #[test]
    fn sanitize_accepts_valid_paths() {
        assert_eq!(
            sanitize_rel_path("models/items/axe/axe_weapon.vmdl_c").unwrap(),
            std::path::PathBuf::from("models").join("items").join("axe").join("axe_weapon.vmdl_c")
        );
        assert_eq!(
            sanitize_rel_path(r"particles\hero\effect.vpcf_c").unwrap(),
            std::path::PathBuf::from("particles").join("hero").join("effect.vpcf_c")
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
            assert!(sanitize_rel_path(bad).is_err(), "expected error for {bad:?}");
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
        assert_eq!(std::fs::read(mod_dir.join("models").join("a.bin")).unwrap(), b"v1");
        assert_eq!(std::fs::read_to_string(mod_dir.join(MANIFEST)).unwrap(), "item_1");

        // Failing install (invalid relative path) must preserve the previous installation intact.
        let bad_plan = Install {
            files: vec![("../escape.bin".into(), good_src.clone())],
            ids: vec!["item_2".into()],
            mod_dir: mod_dir.clone(),
            pack_vpk: false,
        };
        assert!(install(&bad_plan).is_err());
        assert_eq!(std::fs::read(mod_dir.join("models").join("a.bin")).unwrap(), b"v1");
        assert_eq!(std::fs::read_to_string(mod_dir.join(MANIFEST)).unwrap(), "item_1");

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
        assert_eq!(std::fs::read(mod_dir.join("models").join("b.bin")).unwrap(), b"v2");
        assert_eq!(std::fs::read_to_string(mod_dir.join(MANIFEST)).unwrap(), "item_2");
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".stage.") || e.file_name().to_string_lossy().contains(".bak."))
            .collect();
        assert!(leftovers.is_empty(), "leftover staging/backup dirs: {leftovers:?}");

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
