//! File-mode lifecycle tests use a fresh, synthetic game tree. No installed
//! game or changes to APPDATA are required.
use crate::{apply, mount, schema_mount};
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;

pub(crate) struct Fixture {
    pub(crate) root: PathBuf,
    pub(crate) game: PathBuf,
    pub(crate) exe: String,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "dsl-files-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap().replace(':', "_")
        ));
        fs::create_dir(&root).unwrap();
        let game = root.join("game");
        fs::create_dir_all(game.join("dota")).unwrap();
        let exe = game
            .join("bin/win64/dota2.exe")
            .to_string_lossy()
            .into_owned();
        Self { root, game, exe }
    }

    pub(crate) fn plan(&self) -> apply::Install {
        let src = self.root.join("item.bin");
        fs::write(&src, b"item").unwrap();
        apply::Install {
            files: vec![("models/item.bin".into(), src)],
            ids: vec!["123".into()],
            mod_dir: self.game.join("dota_skins"),
            pack_vpk: false,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn revert_preserves_original_paths_and_rejects_reserved_folders() {
    let f = Fixture::new();
    let info = f.game.join("dota/gameinfo.gi");
    let original = "SearchPaths\r\n{\r\n\tGame dota\r\n\tGame core\n\tGame other/\r\n}\r\nGame mods/test/ // dota-skins-launcher:overrides\r\n";
    fs::write(&info, original).unwrap();
    for folder in [
        "dota",
        "core",
        "dota_local_pack",
        "dota_skins_schema",
        "bin/win64",
    ] {
        let dir = f.game.join(folder);
        assert!(mount::ensure(&f.exe, &dir).is_err());
        assert!(mount::uninstall(&f.exe, &dir).is_err());
    }
    let other = f.game.join("other");
    mount::ensure(&f.exe, &other).unwrap();
    mount::remove(&f.exe, &other).unwrap();
    assert_eq!(fs::read_to_string(&info).unwrap(), original);

    let dir = f.game.join("mods/test");
    mount::ensure(&f.exe, &dir).unwrap();
    let mounted = fs::read_to_string(&info).unwrap();
    assert_eq!(mounted.matches("mods/test/").count(), 2);
    mount::ensure(&f.exe, &dir).unwrap();
    assert!(mount::remount(&f.exe, Some(&dir), &f.game.join("dota")).is_err());
    assert_eq!(fs::read_to_string(&info).unwrap(), mounted);
    let new_dir = f.game.join("new");
    mount::remount(&f.exe, Some(&dir), &new_dir).unwrap();
    assert_eq!(
        fs::read_to_string(&info)
            .unwrap()
            .matches("mods/test/")
            .count(),
        1
    );
    mount::uninstall(&f.exe, &new_dir).unwrap();
    mount::uninstall(&f.exe, &new_dir).unwrap();
    assert_eq!(fs::read_to_string(&info).unwrap(), original);
}

#[test]
fn unrelated_installed_txt_is_not_a_license_to_replace_or_delete() {
    let f = Fixture::new();
    let plan = f.plan();
    fs::create_dir(&plan.mod_dir).unwrap();
    apply::clear_mod(&plan.mod_dir).unwrap();
    assert!(plan.mod_dir.is_dir());
    let keep = plan.mod_dir.join("keep.txt");
    fs::write(plan.mod_dir.join("installed.txt"), b"another app").unwrap();
    fs::write(&keep, b"user data").unwrap();
    assert!(apply::install(&plan).is_err());
    assert!(apply::clear_mod(&plan.mod_dir).is_err());
    assert_eq!(fs::read(&keep).unwrap(), b"user data");
}

#[test]
fn atomic_publication_handles_long_windows_paths() {
    let f = Fixture::new();
    let dir = f.game.join("nested/".repeat(40));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("profiles.json");
    assert!(file.as_os_str().len() > 260);
    crate::config::atomic_write(&file, b"old").unwrap();
    crate::config::atomic_write(&file, b"new").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new");
}

#[test]
fn later_mappings_win_and_missing_owned_files_allow_cleanup_retry() {
    let f = Fixture::new();
    let mut plan = f.plan();
    let other = f.root.join("second.bin");
    fs::write(&other, b"last").unwrap();
    plan.files.push(("MODELS/item.bin".into(), other));
    assert_eq!(apply::install(&plan).unwrap(), 1);
    let installed = plan.mod_dir.join("models/item.bin");
    assert_eq!(fs::read(&installed).unwrap(), b"last");
    fs::remove_file(installed).unwrap();
    apply::clear_mod(&plan.mod_dir).unwrap();
    apply::clear_mod(&plan.mod_dir).unwrap();
    assert!(!plan.mod_dir.exists());
}

#[test]
fn clear_removes_only_owned_files_and_preserves_user_edits() {
    let f = Fixture::new();
    let mut plan = f.plan();
    apply::install(&plan).unwrap();
    let keep = plan.mod_dir.join("models/keep.txt");
    fs::write(&keep, b"added").unwrap();
    assert!(apply::install(&plan).is_err());
    apply::clear_mod(&plan.mod_dir).unwrap();
    assert_eq!(fs::read(&keep).unwrap(), b"added");
    assert!(!plan.mod_dir.join("models/item.bin").exists());
    assert!(!plan.mod_dir.join("installed.txt").exists());

    plan.pack_vpk = true;
    plan.mod_dir = f.game.join("packed");
    apply::install(&plan).unwrap();
    let pack = plan.mod_dir.join("pak01_dir.vpk");
    fs::write(&pack, b"edited").unwrap();
    assert!(apply::clear_mod(&plan.mod_dir).is_err());
    assert_eq!(fs::read(&pack).unwrap(), b"edited");
}

#[test]
fn schema_cleanup_rejects_locked_files_before_any_edits() {
    let f = Fixture::new();
    let branch = f.game.join("dota/gameinfo_branchspecific.gi");
    let contents =
        b"FileSystem\n{\n\t\t// dota-skins-launcher\n\t\tSearchPaths\n\t\t{\n\t\t}\n\t}\n";
    fs::write(&branch, contents).unwrap();
    let sig = f.game.join("bin/win64/dota.signatures");
    fs::create_dir_all(sig.parent().unwrap()).unwrap();
    fs::write(&sig, b"unrelated").unwrap();
    for path in [&branch, &sig] {
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        assert!(schema_mount::remove(&f.exe).is_err());
        drop(lock);
        assert_eq!(fs::read(&branch).unwrap(), contents);
    }
}

#[test]
fn schema_cleanup_preserves_unrelated_files_and_is_repeatable() {
    let f = Fixture::new();
    let dir = f.game.join("dota_skins_schema");
    fs::create_dir(&dir).unwrap();
    let keep = dir.join("keep.txt");
    fs::write(&keep, b"keep").unwrap();
    schema_mount::remove(&f.exe).unwrap();
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
    let pak = dir.join("pak01_dir.vpk");
    let stamp = dir.join("stamp.txt");
    fs::write(&pak, b"foreign").unwrap();
    assert!(schema_mount::remove(&f.exe).is_err());
    assert_eq!(fs::read(&pak).unwrap(), b"foreign");
    fs::write(&stamp, format!("v5 {}", "a".repeat(64))).unwrap();
    assert!(schema_mount::remove(&f.exe).is_err());
    crate::vpk::write_vpk(
        &pak,
        &[(crate::schema::SCHEMA_PATH.into(), b"test".to_vec())],
    )
    .unwrap();
    schema_mount::remove(&f.exe).unwrap();
    schema_mount::remove(&f.exe).unwrap();
    assert!(!pak.exists() && !stamp.exists());
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
}

#[test]
fn schema_cleanup_handles_current_pack_folder() {
    let f = Fixture::new();
    let dir = f.game.join("dota_local_pack");
    fs::create_dir(&dir).unwrap();
    let keep = dir.join("keep.txt");
    fs::write(&keep, b"keep").unwrap();
    let pak = dir.join("pak01_dir.vpk");
    let stamp = dir.join("stamp.txt");
    crate::vpk::write_vpk(
        &pak,
        &[(crate::schema::SCHEMA_PATH.into(), b"test".to_vec())],
    )
    .unwrap();
    fs::write(&stamp, format!("v6 {}", "a".repeat(64))).unwrap();
    schema_mount::remove(&f.exe).unwrap();
    assert!(!pak.exists() && !stamp.exists());
    assert_eq!(fs::read(&keep).unwrap(), b"keep");
}

#[test]
fn config_rollback_without_archive_preserves_custom_gsi() {
    let f = Fixture::new();
    let dir = f.game.join("dota");
    fs::write(dir.join("gameinfo.gi"), b"GameInfo {}").unwrap();
    assert_eq!(crate::gsi::config_game_dir(&f.exe).unwrap(), dir);
    assert!(crate::gsi::install_cfg(&dir).unwrap());
    assert!(!crate::gsi::install_cfg(&dir).unwrap());
    crate::gsi::remove_cfg(&dir).unwrap();
    let file = dir.join("cfg/gamestate_integration/gamestate_integration_local.cfg");
    assert!(!file.exists());
    fs::write(&file, b"user edits").unwrap();
    assert!(crate::gsi::install_cfg(&dir).is_err());
    assert!(crate::gsi::remove_cfg(&dir).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"user edits");
}

#[test]
fn mount_commit_rolls_back_exact_bytes_and_never_clobbers_external_edits() {
    let f = Fixture::new();
    let info = f.game.join("dota/gameinfo.gi");
    let original = "SearchPaths\r\n{\n Game user/\r\n Game old/ // dota-skins-launcher:overrides\n Game dota\r\n}";
    fs::write(&info, original).unwrap();
    let dir = f.game.join("new");
    let err = mount::remount_with(&f.exe, None, &dir, || {
        assert!(fs::read_to_string(&info).unwrap().contains("new/"));
        Err("config locked".into())
    })
    .unwrap_err();
    assert_eq!(err, "config locked");
    assert_eq!(fs::read_to_string(&info).unwrap(), original);

    let edit = mount::prepare(&f.exe, None, &dir).unwrap();
    fs::write(&info, "Steam changed gameinfo").unwrap();
    assert!(edit
        .commit_with(|| -> Result<(), String> { panic!("stale mount") })
        .is_err());
    assert_eq!(fs::read_to_string(&info).unwrap(), "Steam changed gameinfo");
    fs::write(&info, original).unwrap();
    let failure = mount::remount_with(&f.exe, None, &dir, || {
        fs::write(&info, "concurrent edit").unwrap();
        Err("locked".into())
    })
    .unwrap_err();
    assert!(failure.contains("locked") && failure.contains("gameinfo.gi"));
    assert_eq!(fs::read_to_string(&info).unwrap(), "concurrent edit");
}

#[test]
fn remount_after_revert_and_reapply_uses_disk_state() {
    let f = Fixture::new();
    let plan = f.plan();
    let info = f.game.join("dota/gameinfo.gi");
    let original = "SearchPaths\n{\n Game dota\n Game core\n}\n";
    fs::write(&info, original).unwrap();
    mount::ensure(&f.exe, &plan.mod_dir).unwrap();
    mount::uninstall(&f.exe, &plan.mod_dir).unwrap();
    mount::ensure(&f.exe, &plan.mod_dir).unwrap();
    apply::install(&plan).unwrap();
    let new_dir = f.game.join("new");
    mount::remount(&f.exe, None, &new_dir).unwrap();
    mount::uninstall(&f.exe, &new_dir).unwrap();
    assert_eq!(fs::read_to_string(info).unwrap(), original);
    assert_eq!(
        fs::read(plan.mod_dir.join("models/item.bin")).unwrap(),
        b"item"
    );
}

#[test]
fn independent_numbered_archives_are_not_split_volumes() {
    let f = Fixture::new();
    let mut maps = crate::config::CustomFiles::new();
    for file in ["mod_dir.vpk", "mod_001.vpk"] {
        let path = f.root.join(file);
        crate::vpk::write_vpk(&path, &[(format!("models/{file}.bin"), vec![1, 2, 3])]).unwrap();
        maps.entry("item".into())
            .or_default()
            .push(crate::catalog::FileMap {
                from: path.to_string_lossy().into(),
                to: String::new(),
            });
    }
    crate::attach::normalize_mappings(&mut maps);
    assert_eq!(maps["item"].len(), 2);
}

#[test]
fn truncated_source_cannot_replace_a_previous_archive() {
    let f = Fixture::new();
    let input = f.root.join("data");
    let out = f.root.join("old.vpk");
    fs::write(&out, b"old").unwrap();
    fs::write(&input, b"length before indexing").unwrap();
    let source = crate::vpk::Source::file(&input).unwrap();
    fs::write(&input, b"short").unwrap();
    assert!(crate::vpk::pack(&out, &[("file.bin".into(), source)]).is_err());
    assert_eq!(fs::read(out).unwrap(), b"old");
}

#[test]
fn staged_split_archives_preserve_preloads_order_and_crc() {
    use crate::vpk;
    let f = Fixture::new();
    let mut plan = f.plan();
    let index = f.root.join("input_dir.vpk");
    let bytes = vec![42; 80_000];
    vpk::write_vpk(&index, &[("models/item.bin".into(), bytes.clone())]).unwrap();
    let mut raw = fs::read(&index).unwrap();
    let tree_size = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    raw.truncate(28 + tree_size as usize);
    raw[8..12].copy_from_slice(&(tree_size + 3).to_le_bytes());
    raw[12..16].fill(0);
    let at = 28 + b"bin\0models\0item\0".len();
    raw[at + 4..at + 6].copy_from_slice(&3u16.to_le_bytes());
    raw[at + 6..at + 8].copy_from_slice(&9u16.to_le_bytes());
    raw.splice(at + 18..at + 18, *b"pre");
    fs::write(&index, raw).unwrap();
    fs::write(f.root.join("input_009.vpk"), &bytes).unwrap();
    plan.files.push((String::new(), index));
    let expected = [b"pre".as_slice(), &bytes].concat();
    for pack in [false, true] {
        plan.pack_vpk = pack;
        assert_eq!(apply::install(&plan), Ok(1));
        if pack {
            let out = plan.mod_dir.join("pak01_dir.vpk");
            let raw = fs::read(&out).unwrap();
            assert_eq!(raw[at..at + 4], vpk::crc32(&expected).to_le_bytes());
            assert_eq!(vpk::read_all(&out).unwrap()[0].1, expected);
        } else {
            assert_eq!(
                fs::read(plan.mod_dir.join("models/item.bin")).unwrap(),
                expected
            );
        }
    }
}

#[test]
#[ignore = "large temporary files; run this test in isolation to measure peak working set"]
fn large_vpk_working_set() {
    use crate::vpk;
    let f = Fixture::new();
    let input = f.root.join("data.bin");
    fs::File::create_new(&input)
        .unwrap()
        .set_len(16 * 1024 * 1024)
        .unwrap();
    let mut plan = f.plan();
    plan.pack_vpk = true;
    plan.files = (0..16)
        .map(|i| (format!("models/{i}.bin"), input.clone()))
        .collect();
    apply::install(&plan).unwrap();
    let source = plan.mod_dir.join("pak01_dir.vpk");
    plan.mod_dir = f.game.join("repacked");
    plan.files = vec![(String::new(), source)];
    assert_eq!(apply::install(&plan), Ok(16));
    let out = plan.mod_dir.join("pak01_dir.vpk");
    vpk::validate_attachment(&out).unwrap();
    assert!(out.metadata().unwrap().len() > 256 * 1024 * 1024);
}
