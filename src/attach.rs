//! Attaching the user's own files (models, materials, a whole mod .vpk) to an item.
//! Files are copied into %APPDATA%\dota-skins\custom\<item>\, so the originals can
//! be moved or deleted later; the mapping lives in custom_files.json.

use std::path::{Path, PathBuf};

use crate::catalog::FileMap;
use crate::config;

/// Top-level game folders; a path is placed in the game from the first of these.
const GAME_ROOTS: &[&str] = &[
    "models", "materials", "particles", "sounds", "soundevents", "panorama", "scripts",
    "resource", "maps", "characters",
];

pub struct Outcome {
    pub added: Vec<FileMap>,
    pub errors: Vec<String>,
}

/// Where a file goes inside the game, or None if that cannot be told.
/// `.vpk` -> "" (all of its files); a lone `.vmdl_c` -> the item's own model.
pub fn game_path(file: &Path, item_model: Option<&str>) -> Option<String> {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if ext == "vpk" {
        return Some(String::new());
    }
    let parts: Vec<String> = file
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_lowercase()))
        .collect();
    if let Some(i) = parts.iter().rposition(|p| GAME_ROOTS.contains(&p.as_str())) {
        return Some(parts[i..].join("/"));
    }
    if ext == "vmdl_c" {
        if let Some(model) = item_model {
            return Some(format!("{}_c", model.trim().trim_start_matches('/').to_lowercase()));
        }
    }
    None
}

/// Copies `paths` (files or folders) for `item_id` and returns the new mappings.
pub fn attach(item_id: &str, item_model: Option<&str>, paths: &[PathBuf]) -> Outcome {
    let mut out = Outcome {
        added: Vec::new(),
        errors: Vec::new(),
    };
    let dest_root = config::custom_dir(item_id);
    for path in paths {
        if path.is_dir() {
            for file in walk(path) {
                let target = game_path(&file, item_model);
                add_one(&file, target, &dest_root, &mut out);
            }
        } else {
            add_one(path, game_path(path, item_model), &dest_root, &mut out);
        }
    }
    out
}

fn add_one(src: &Path, target: Option<String>, dest_root: &Path, out: &mut Outcome) {
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
    let Some(target) = target else {
        out.errors.push(crate::trf!("{name}: непонятно, куда в игре его класть (нужен путь вида models/…, materials/… или .vpk)", "{name}: unclear where it goes in the game (needs a path like models/…, materials/… or .vpk)"
        ));
        return;
    };
    let is_vpk = target.is_empty();
    let target = if is_vpk {
        target
    } else {
        match crate::apply::sanitize_rel_path(&target) {
            Ok(safe) => safe.to_string_lossy().replace('\\', "/"),
            Err(e) => {
                out.errors.push(format!("{name}: {e}"));
                return;
            }
        }
    };
    let dest = if is_vpk {
        dest_root.join("vpk").join(&name)
    } else {
        dest_root.join("files").join(&target)
    };
    if let Some(parent) = dest.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            out.errors.push(format!("{name}: {e}"));
            return;
        }
    }
    if let Err(e) = std::fs::copy(src, &dest) {
        out.errors.push(format!("{name}: {e}"));
        return;
    }
    // a split VPK keeps its data in numbered archives next to *_dir.vpk
    if is_vpk {
        let lower = name.to_ascii_lowercase();
        if let Some(stem_len) = lower.strip_suffix("_dir.vpk").map(str::len) {
            let stem = &name[..stem_len];
            let mut copied_parts = Vec::new();
            for i in 0..1000u16 {
                let part = src.with_file_name(format!("{stem}_{i:03}.vpk"));
                if !part.is_file() {
                    break;
                }
                if let Some(file) = part.file_name() {
                    let part_dest = dest.with_file_name(file);
                    if let Err(e) = std::fs::copy(&part, &part_dest) {
                        let _ = std::fs::remove_file(&part_dest);
                        for p in copied_parts {
                            let _ = std::fs::remove_file(p);
                        }
                        let _ = std::fs::remove_file(&dest);
                        out.errors.push(format!("{}: {e}", file.to_string_lossy()));
                        return;
                    }
                    copied_parts.push(part_dest);
                }
            }
        }
    }
    out.added.push(FileMap {
        from: dest.to_string_lossy().into_owned(),
        to: target,
    });
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn is_inside_custom(path: &Path) -> bool {
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let base = config::app_dir().join("custom");
    if let (Ok(canon_base), Ok(canon_path)) = (std::fs::canonicalize(&base), std::fs::canonicalize(path)) {
        return canon_path.starts_with(&canon_base);
    }
    path.starts_with(&base)
}

/// Deletes the stored copy of an attached file (only inside our custom folder),
/// including numbered companion volumes for `*_dir.vpk`.
pub fn remove_copy(file: &FileMap) {
    let p = PathBuf::from(&file.from);
    if !is_inside_custom(&p) {
        return;
    }
    if let (Some(parent), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) {
        let lower = name.to_ascii_lowercase();
        if let Some(stem_lower) = lower.strip_suffix("_dir.vpk") {
            let prefix = format!("{stem_lower}_");
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let Some(fname) = entry.file_name().to_str().map(str::to_ascii_lowercase) else { continue };
                    let Some(mid) = fname.strip_prefix(&prefix).and_then(|s| s.strip_suffix(".vpk")) else { continue };
                    if mid.len() == 3 && mid.bytes().all(|b| b.is_ascii_digit()) {
                        let part = entry.path();
                        if is_inside_custom(&part) {
                            let _ = std::fs::remove_file(&part);
                        }
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&p);
}

/// Whether a mapping is one of the user's attachments (not from catalog.json).
pub fn is_custom(file: &FileMap) -> bool {
    is_inside_custom(Path::new(&file.from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_path_uses_innermost_root_and_rejects_traversal() {
        let p = Path::new("C:/Users/models/Desktop/materials/items/axe.vmat_c");
        assert_eq!(game_path(p, None).as_deref(), Some("materials/items/axe.vmat_c"));

        let evil = FileMap {
            from: config::app_dir().join("custom").join("..").join("config.json").to_string_lossy().into_owned(),
            to: "models/a.vmdl_c".into(),
        };
        assert!(!is_custom(&evil));
    }
}
