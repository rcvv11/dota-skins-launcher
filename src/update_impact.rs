//! Tracks Valve stock CRCs from `pak01_dir.vpk` for every in-game path overridden
//! by user-attached files or `.vpk` mods, flagging mods whose stock targets changed
//! in a new Dota 2 patch ("Update Impact").

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::catalog::FileMap;
use crate::config::{self, CustomFiles};
use crate::patch_watch::SteamInf;
use crate::vpk;

const STORE_FILE: &str = "update_impact.json";

/// Persisted baseline of Valve stock `pak01_dir.vpk` CRCs per custom-attached item.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct ImpactStore {
    pub last_client_version: String,
    pub items: BTreeMap<String, ItemBaseline>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct ItemBaseline {
    /// Dota `ClientVersion` (from `steam.inf`) when this baseline was recorded.
    pub recorded_version: String,
    /// Dota `VersionDate` (from `steam.inf`) when recorded.
    pub recorded_date: String,
    /// Overridden lowercased game path -> Valve stock `pak01_dir.vpk` CRC32 (`None` = absent in stock pak).
    pub valve_crcs: BTreeMap<String, Option<u32>>,
}

/// One stock game file overridden by a user mod whose Valve CRC changed in a Dota patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedStockFile {
    pub path: String,
    pub old_crc: Option<u32>,
    pub new_crc: Option<u32>,
}

/// Patch impact finding for one custom-attached item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemImpact {
    pub item_id: String,
    pub recorded_version: String,
    pub recorded_date: String,
    pub current_version: String,
    pub changed_files: Vec<ChangedStockFile>,
}

/// Full result of an update-impact scan across all user-attached files/VPKs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateImpactReport {
    pub client_version: String,
    pub affected: BTreeMap<String, ItemImpact>,
    pub checked_items: usize,
    pub checked_paths: usize,
}

impl UpdateImpactReport {
    pub fn affected_count(&self) -> usize {
        self.affected.len()
    }

    pub fn is_affected(&self, item_id: &str) -> bool {
        self.affected.contains_key(item_id)
    }
}

fn store_path() -> PathBuf {
    config::app_dir().join(STORE_FILE)
}

pub fn load_store() -> ImpactStore {
    load_store_checked(&store_path()).unwrap_or_default()
}

/// Loads `update_impact.json` with short retries on Windows sharing violations.
/// Returns `Ok(Default)` only when the file genuinely does not exist; returns `Err`
/// on read/parse failure so callers never wipe existing baselines on transient errors.
pub(crate) fn load_store_checked(path: &Path) -> Result<ImpactStore, String> {
    let mut retries = 2u8;
    let bytes = loop {
        match std::fs::read(path) {
            Ok(b) => break Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break None,
            Err(e) if retries > 0 && matches!(e.raw_os_error(), Some(32 | 33)) => {
                retries -= 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    };
    let Some(bytes) = bytes else {
        return Ok(ImpactStore::default());
    };
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
pub(crate) fn load_store_from(path: &Path) -> ImpactStore {
    load_store_checked(path).unwrap_or_default()
}

pub(crate) fn save_store_to(path: &Path, store: &ImpactStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    config::atomic_write(path, &bytes)
}

/// Collects every normalized lowercased game path overridden by `maps` (expanding attached
/// `.vpk` trees), plus a flag indicating whether any `.vpk` attachment failed to open.
pub fn overridden_paths_checked(assets: &Path, maps: &[FileMap]) -> (Vec<String>, bool) {
    let mut set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut had_read_error = false;
    for map in maps {
        if map.to.is_empty() {
            let src = resolve_attachment_path(assets, &map.from);
            if src
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vpk"))
            {
                match vpk::list_crcs(&src) {
                    Ok(entries) => {
                        for path in entries.into_keys() {
                            set.insert(path);
                        }
                    }
                    Err(_) => had_read_error = true,
                }
            }
        } else {
            let norm = normalize_game_path(&map.to);
            if !norm.is_empty() {
                set.insert(norm);
            }
        }
    }
    (set.into_iter().collect(), had_read_error)
}

fn resolve_attachment_path(assets: &Path, from: &str) -> PathBuf {
    let p = Path::new(from);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        assets.join(p)
    }
}

fn normalize_game_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

/// Scans `game_dir/pak01_dir.vpk` once for all paths overridden by `custom` and compares
/// current Valve CRCs against the persisted baseline in `update_impact.json`.
pub fn evaluate(
    game_dir: &Path,
    steam_inf: Option<&SteamInf>,
    assets: &Path,
    custom: &CustomFiles,
) -> Result<UpdateImpactReport, String> {
    evaluate_with_path(&store_path(), game_dir, steam_inf, assets, custom)
}

pub(crate) fn evaluate_with_path(
    store_file: &Path,
    game_dir: &Path,
    steam_inf: Option<&SteamInf>,
    assets: &Path,
    custom: &CustomFiles,
) -> Result<UpdateImpactReport, String> {
    let mut store = load_store_checked(store_file)?;
    let orig = store.clone();
    let cur_ver = steam_inf
        .map(|s| s.client_version.clone())
        .unwrap_or_default();
    let cur_date = steam_inf
        .map(|s| s.version_date.clone())
        .unwrap_or_default();

    // Drop baselines for items that no longer have custom attachments.
    store
        .items
        .retain(|id, _| custom.get(id).is_some_and(|list| !list.is_empty()));

    if !cur_ver.is_empty() {
        store.last_client_version = cur_ver.clone();
    }

    let (per_item, wanted) = collect_custom_paths(assets, custom);

    if per_item.is_empty() {
        if store != orig {
            let _ = save_store_to(store_file, &store);
        }
        return Ok(UpdateImpactReport {
            client_version: cur_ver,
            affected: BTreeMap::new(),
            checked_items: 0,
            checked_paths: 0,
        });
    }

    let pak = game_dir.join("pak01_dir.vpk");
    let current_crcs = vpk::lookup_pak_crcs(&pak, &wanted)?;
    let report =
        compare_and_update_store(&mut store, &per_item, &current_crcs, &cur_ver, &cur_date);

    if store != orig {
        let _ = save_store_to(store_file, &store);
    }

    Ok(report)
}

/// Refreshes the Valve CRC baseline for `item_ids` (`None` = all custom items),
/// optionally limited to `only_paths` (e.g. newly attached files, leaving untouched
/// older mods on the same item flagged). Computes the updated report in a single
/// `pak01_dir.vpk` pass.
pub fn acknowledge(
    game_dir: &Path,
    steam_inf: Option<&SteamInf>,
    assets: &Path,
    custom: &CustomFiles,
    item_ids: Option<&[String]>,
    only_paths: Option<&[String]>,
) -> Result<UpdateImpactReport, String> {
    acknowledge_with_path(
        &store_path(),
        game_dir,
        steam_inf,
        assets,
        custom,
        item_ids,
        only_paths,
    )
}

pub(crate) fn acknowledge_with_path(
    store_file: &Path,
    game_dir: &Path,
    steam_inf: Option<&SteamInf>,
    assets: &Path,
    custom: &CustomFiles,
    item_ids: Option<&[String]>,
    only_paths: Option<&[String]>,
) -> Result<UpdateImpactReport, String> {
    let mut store = load_store_checked(store_file)?;
    let cur_ver = steam_inf
        .map(|s| s.client_version.clone())
        .unwrap_or_default();
    let cur_date = steam_inf
        .map(|s| s.version_date.clone())
        .unwrap_or_default();

    store
        .items
        .retain(|id, _| custom.get(id).is_some_and(|list| !list.is_empty()));

    let (per_item, wanted) = collect_custom_paths(assets, custom);
    let pak = game_dir.join("pak01_dir.vpk");
    let current_crcs = if wanted.is_empty() {
        HashMap::new()
    } else {
        vpk::lookup_pak_crcs(&pak, &wanted)?
    };

    let target_ids: Option<HashSet<&str>> =
        item_ids.map(|ids| ids.iter().map(String::as_str).collect());
    let path_filter: Option<HashSet<String>> = only_paths.map(|list| {
        list.iter()
            .map(|p| normalize_game_path(p))
            .filter(|p| !p.is_empty())
            .collect()
    });

    for (id, paths, had_read_error) in &per_item {
        if let Some(ref targets) = target_ids {
            if !targets.contains(id.as_str()) {
                continue;
            }
        }
        if let Some(ref only) = path_filter {
            let entry = store
                .items
                .entry(id.clone())
                .or_insert_with(|| ItemBaseline {
                    recorded_version: cur_ver.clone(),
                    recorded_date: cur_date.clone(),
                    valve_crcs: BTreeMap::new(),
                });
            for p in paths {
                if only.contains(p) {
                    let crc = current_crcs.get(p).copied().flatten();
                    entry.valve_crcs.insert(p.clone(), crc);
                }
            }
        } else if !*had_read_error {
            let valve_crcs = paths
                .iter()
                .map(|p| (p.clone(), current_crcs.get(p).copied().flatten()))
                .collect();
            store.items.insert(
                id.clone(),
                ItemBaseline {
                    recorded_version: cur_ver.clone(),
                    recorded_date: cur_date.clone(),
                    valve_crcs,
                },
            );
        } else if let Some(entry) = store.items.get_mut(id) {
            // Partial read error: update readable paths without erasing unreadable VPK baselines.
            for p in paths {
                let crc = current_crcs.get(p).copied().flatten();
                entry.valve_crcs.insert(p.clone(), crc);
            }
        }
    }

    if !cur_ver.is_empty() {
        store.last_client_version = cur_ver.clone();
    }
    let report =
        compare_and_update_store(&mut store, &per_item, &current_crcs, &cur_ver, &cur_date);
    save_store_to(store_file, &store)?;
    Ok(report)
}

type ItemPaths = (String, Vec<String>, bool);

fn collect_custom_paths(assets: &Path, custom: &CustomFiles) -> (Vec<ItemPaths>, HashSet<String>) {
    let mut per_item = Vec::new();
    let mut wanted = HashSet::new();
    for (id, maps) in custom {
        if maps.is_empty() {
            continue;
        }
        let (paths, had_read_error) = overridden_paths_checked(assets, maps);
        if paths.is_empty() && !had_read_error {
            continue;
        }
        for p in &paths {
            wanted.insert(p.clone());
        }
        per_item.push((id.clone(), paths, had_read_error));
    }
    (per_item, wanted)
}

fn compare_and_update_store(
    store: &mut ImpactStore,
    per_item: &[ItemPaths],
    current_crcs: &HashMap<String, Option<u32>>,
    cur_ver: &str,
    cur_date: &str,
) -> UpdateImpactReport {
    let mut affected = BTreeMap::new();
    let mut all_paths: HashSet<&str> = HashSet::new();
    for (id, paths, had_read_error) in per_item {
        for p in paths {
            all_paths.insert(p.as_str());
        }
        match store.items.get_mut(id) {
            None => {
                // First time seeing this item's attachments: record current Valve CRCs as baseline.
                let valve_crcs = paths
                    .iter()
                    .map(|p| (p.clone(), current_crcs.get(p).copied().flatten()))
                    .collect();
                store.items.insert(
                    id.clone(),
                    ItemBaseline {
                        recorded_version: cur_ver.to_string(),
                        recorded_date: cur_date.to_string(),
                        valve_crcs,
                    },
                );
            }
            Some(baseline) => {
                // Only prune removed paths when every attachment VPK on this item opened cleanly
                // so a transient AV/sharing lock never wipes saved baselines.
                if !*had_read_error {
                    let path_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
                    baseline
                        .valve_crcs
                        .retain(|k, _| path_set.contains(k.as_str()));
                }

                let mut changed_files = Vec::new();
                for p in paths {
                    let cur = current_crcs.get(p).copied().flatten();
                    match baseline.valve_crcs.get(p) {
                        Some(&old) => {
                            if old != cur {
                                changed_files.push(ChangedStockFile {
                                    path: p.clone(),
                                    old_crc: old,
                                    new_crc: cur,
                                });
                            }
                        }
                        None => {
                            baseline.valve_crcs.insert(p.clone(), cur);
                        }
                    }
                }
                if !changed_files.is_empty() {
                    affected.insert(
                        id.clone(),
                        ItemImpact {
                            item_id: id.clone(),
                            recorded_version: baseline.recorded_version.clone(),
                            recorded_date: baseline.recorded_date.clone(),
                            current_version: cur_ver.to_string(),
                            changed_files,
                        },
                    );
                }
            }
        }
    }

    UpdateImpactReport {
        client_version: cur_ver.to_string(),
        affected,
        checked_items: per_item.len(),
        checked_paths: all_paths.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tests::Fixture;

    #[test]
    fn flags_custom_mod_when_valve_pak01_crc_changes_and_clears_on_acknowledge() {
        let f = Fixture::new();
        let dota_dir = f.game.join("dota");
        let assets = f.root.join("assets");
        let store = f.root.join("update_impact.json");
        std::fs::create_dir_all(&assets).unwrap();

        // Initial Valve pak01 with two stock files.
        vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[
                ("models/heroes/axe/axe.vmdl_c".into(), b"valve-v1".to_vec()),
                ("materials/heroes/axe/axe.vmat_c".into(), b"mat-v1".to_vec()),
            ],
        )
        .unwrap();

        // User attached a custom VPK overriding axe.vmdl_c.
        let mod_vpk = assets.join("my_axe_mod.vpk");
        vpk::write_vpk(
            &mod_vpk,
            &[(
                "models/heroes/axe/axe.vmdl_c".into(),
                b"custom-mod".to_vec(),
            )],
        )
        .unwrap();

        let mut custom = CustomFiles::new();
        custom.insert(
            "axe_custom".into(),
            vec![FileMap {
                from: mod_vpk.to_string_lossy().to_string(),
                to: String::new(),
            }],
        );

        let v1 = SteamInf {
            client_version: "7050".into(),
            version_date: "Dec 10 2026".into(),
            ..Default::default()
        };
        let rep1 = evaluate_with_path(&store, &dota_dir, Some(&v1), &assets, &custom).unwrap();
        assert_eq!(rep1.checked_items, 1);
        assert_eq!(rep1.checked_paths, 1);
        assert!(rep1.affected.is_empty());

        // Dota patch updates axe.vmdl_c in Valve's pak01_dir.vpk!
        vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[
                (
                    "models/heroes/axe/axe.vmdl_c".into(),
                    b"valve-v2-changed".to_vec(),
                ),
                ("materials/heroes/axe/axe.vmat_c".into(), b"mat-v1".to_vec()),
            ],
        )
        .unwrap();

        let v2 = SteamInf {
            client_version: "7052".into(),
            version_date: "Dec 23 2026".into(),
            ..Default::default()
        };
        let rep2 = evaluate_with_path(&store, &dota_dir, Some(&v2), &assets, &custom).unwrap();
        assert_eq!(rep2.affected_count(), 1);
        let impact = &rep2.affected["axe_custom"];
        assert_eq!(impact.recorded_version, "7050");
        assert_eq!(impact.current_version, "7052");
        assert_eq!(impact.changed_files.len(), 1);
        assert_eq!(impact.changed_files[0].path, "models/heroes/axe/axe.vmdl_c");
        assert_ne!(
            impact.changed_files[0].old_crc,
            impact.changed_files[0].new_crc
        );

        // User acknowledges after updating their mod -> flag clears cleanly.
        let rep3 = acknowledge_with_path(
            &store,
            &dota_dir,
            Some(&v2),
            &assets,
            &custom,
            Some(&["axe_custom".into()]),
            None,
        )
        .unwrap();
        assert!(rep3.affected.is_empty());
        assert_eq!(
            load_store_from(&store).items["axe_custom"].recorded_version,
            "7052"
        );
    }

    #[test]
    fn corrupt_store_and_unreadable_vpk_do_not_wipe_saved_baselines() {
        let f = Fixture::new();
        let dota_dir = f.game.join("dota");
        let assets = f.root.join("assets");
        let store = f.root.join("update_impact.json");
        std::fs::create_dir_all(&assets).unwrap();

        vpk::write_vpk(
            &dota_dir.join("pak01_dir.vpk"),
            &[("models/a.vmdl_c".into(), b"v1".to_vec())],
        )
        .unwrap();
        let mod_vpk = assets.join("mod.vpk");
        vpk::write_vpk(&mod_vpk, &[("models/a.vmdl_c".into(), b"mod".to_vec())]).unwrap();
        let mut custom = CustomFiles::new();
        custom.insert(
            "item1".into(),
            vec![
                FileMap {
                    from: mod_vpk.to_string_lossy().to_string(),
                    to: String::new(),
                },
                FileMap {
                    from: "extra.bin".into(),
                    to: "materials/b.vmat_c".into(),
                },
            ],
        );

        let v1 = SteamInf {
            client_version: "1".into(),
            ..Default::default()
        };
        evaluate_with_path(&store, &dota_dir, Some(&v1), &assets, &custom).unwrap();
        assert!(load_store_from(&store).items["item1"]
            .valve_crcs
            .contains_key("models/a.vmdl_c"));

        // Temporarily unreadable VPK must NOT prune its baseline CRC.
        std::fs::write(&mod_vpk, b"corrupt-locked").unwrap();
        evaluate_with_path(&store, &dota_dir, Some(&v1), &assets, &custom).unwrap();
        assert!(load_store_from(&store).items["item1"]
            .valve_crcs
            .contains_key("models/a.vmdl_c"));

        // Corrupt update_impact.json must return Err and never overwrite itself.
        std::fs::write(&store, b"{ broken").unwrap();
        assert!(evaluate_with_path(&store, &dota_dir, Some(&v1), &assets, &custom).is_err());
        assert_eq!(std::fs::read(&store).unwrap(), b"{ broken");
    }
}
