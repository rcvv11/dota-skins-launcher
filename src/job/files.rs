//! Validate, stage, then switch the selected file preset and its mount.
use super::{prepare_dota_for_apply, skipped_note, JobBuild, JobEffects, Plan, Restart};
use crate::{apply, config::FileMountMode, dota, gamelang, gsi, lang_pak, vpk};

fn prepare_files(
    exe: &str,
    install: &apply::Install,
) -> Result<
    (
        crate::mount::MountEdit,
        apply::Prepared,
        crate::schema_mount::Removal,
    ),
    String,
> {
    let mount = crate::mount::prepare(exe, None, &install.mod_dir)?;
    let removal = crate::schema_mount::prepare_removal(exe)?;
    Ok((mount, apply::prepare(install)?, removal))
}

pub(super) fn run_file_mode(
    plan: &Plan,
    game_dir: Option<&std::path::Path>,
    was_running: bool,
    step: &dyn Fn(&str),
    build: JobBuild,
    effects: &mut JobEffects,
) -> Result<String, String> {
    let JobBuild {
        reqs,
        mut skipped,
        mut install,
        file_patches,
        weather,
        river,
        ..
    } = build;

    if let (false, Some(game_dir)) = (reqs.is_empty(), &game_dir) {
        step(crate::tr!(
            "Извлекаю файлы предметов из игры…",
            "Extracting item files from the game…"
        ));
        let cache = crate::config::app_dir().join("cache").join("item_files");
        let (extra, missed) = crate::extract::extract(&reqs, game_dir, &cache)?;
        skipped.extend(missed);

        if !file_patches.is_empty() && !extra.is_empty() {
            step(crate::tr!(
                "Патчу модели, стили и эффекты (.vmdl_c)…",
                "Patching models, styles, and effects (.vmdl_c)…"
            ));
            let patched = super::file_patches::apply_file_patches(
                game_dir,
                &extra,
                &file_patches,
                &mut skipped,
            )?;
            for (dst, cached_path) in &extra {
                if let Some(bytes) = patched.get(&dst.to_ascii_lowercase()) {
                    crate::config::atomic_write(cached_path, bytes)
                        .map_err(|e| format!("{}: {e}", cached_path.display()))?;
                }
            }
        }
        // Place catalog/extracted files BEFORE user-attached custom mods/VPKs so
        // last-mapping-wins in `apply::collect_sources` never lets stock self-reqs
        // overwrite a user's custom hero body mod.
        let mut combined = extra;
        combined.extend(install.files);
        install.files = combined;
    }

    let will_restart = plan.restart != Restart::No && was_running;
    step(crate::tr!("Применяю пресет…", "Applying the preset…"));
    let (written, mount_note) = match plan.file_mount {
        FileMountMode::LanguageFolder => {
            let mut pak_install = install.clone();
            pak_install.pack_vpk = true;
            let sources = apply::collect_sources(&pak_install)?;
            let pak_entries: Vec<(String, lang_pak::PakData)> = sources
                .into_iter()
                .map(|(name, src)| (name, lang_pak::PakData::Source(src)))
                .collect();

            let resolved = gamelang::resolve(&plan.dota_exe, &plan.lang_folder, &plan.launch_args);
            // Stage the complete VPK BEFORE closing Dota or modifying `boot.vcfg`.
            let staged =
                lang_pak::stage(&plan.dota_exe, &resolved.folder, pak_entries, &install.ids)?;
            prepare_dota_for_apply(plan, was_running, step, effects)?;

            let (state, count, cleanup_warnings) = staged.commit().map_err(|e| {
                if was_running && plan.restart == Restart::No {
                    crate::trf!(
                        "{e} (возможно, файлы заняты игрой, нужен перезапуск)",
                        "{e} (the game may be holding the files, a restart is needed)"
                    )
                } else {
                    e
                }
            })?;
            effects.warnings.extend(cleanup_warnings);

            if resolved.needs_boot_update {
                gamelang::ensure_boot_audio_lang(&plan.dota_exe, &resolved.folder)?;
            }
            if resolved.steam_blocks_mount {
                effects.warnings.push(
                    crate::tr!(
                        "В параметрах запуска задан конфликтующий флаг -language — Dota не смонтирует dota_<lang>; уберите этот флаг или выберите совпадающую папку",
                        "Launch options contain a conflicting -language flag — Dota will not mount dota_<lang>; remove that flag or pick the matching folder"
                    )
                    .to_string(),
                );
            }

            // Cleanly detach any previous gameinfo.gi / schema_mount entries so Valve files stay untouched.
            let mut unmount_ok = true;
            if let Some(root) = crate::mount::game_root(&plan.dota_exe) {
                if root.join("game").join("dota").join("gameinfo.gi").is_file() {
                    let uninstall_res =
                        match crate::mount::uninstall(&plan.dota_exe, &install.mod_dir) {
                            Ok(m) => Ok(m),
                            Err(e) => match crate::mount::default_mod_dir(&plan.dota_exe) {
                                Some(default_dir) if default_dir != install.mod_dir => {
                                    crate::mount::uninstall(&plan.dota_exe, &default_dir)
                                }
                                _ => Err(e),
                            },
                        };
                    if let Err(e) = uninstall_res {
                        unmount_ok = false;
                        if will_restart {
                            return Err(crate::trf!(
                                "Не удалось убрать старую запись gameinfo.gi: {e} — запуск отменён",
                                "Failed to clean legacy gameinfo.gi entry: {e} — launch cancelled"
                            ));
                        }
                        effects.warnings.push(e);
                    }
                }
            }
            if let Err(e) = crate::schema_mount::remove(&plan.dota_exe) {
                if will_restart {
                    return Err(crate::trf!(
                        "Не удалось убрать таблицу dota_local_pack: {e} — запуск отменён",
                        "Failed to remove dota_local_pack table: {e} — launch cancelled"
                    ));
                }
                effects.warnings.push(e);
            }
            if unmount_ok {
                effects.mount = Some((plan.dota_exe.clone(), std::path::PathBuf::new()));
            }
            let note = format!(" (dota_{}/pak{:02}_dir.vpk)", state.lang, state.slot);
            (count, note)
        }
        FileMountMode::GameInfo => {
            let (mount, stage, schema) = prepare_files(&plan.dota_exe, &install)?;
            prepare_dota_for_apply(plan, was_running, step, effects)?;
            let (written, cleanup_warning) = stage
                .publish_with(|| mount.commit_with(|| schema.detach()).map(|_| ()))
                .map_err(|e| {
                    if was_running && plan.restart == Restart::No {
                        crate::trf!(
                            "{e} (возможно, файлы заняты игрой, нужен перезапуск)",
                            "{e} (the game may be holding the files, a restart is needed)"
                        )
                    } else {
                        e
                    }
                })?;

            effects.mount = Some((plan.dota_exe.clone(), install.mod_dir.clone()));
            effects.warnings.extend(cleanup_warning);
            effects.warnings.extend(schema.cleanup().err());
            if let Err(e) = lang_pak::remove_all_owned(&plan.dota_exe) {
                if will_restart {
                    return Err(crate::trf!(
                        "Не удалось убрать языковой пак: {e} — запуск отменён",
                        "Failed to remove language pak: {e} — launch cancelled"
                    ));
                }
                effects.warnings.push(e);
            }
            (written, String::new())
        }
    };

    if let Some(game_dir) = vpk::game_dir_from_exe(&plan.dota_exe) {
        // The emblem effect replaces the selection ring, which is off by default.
        if let Err(e) =
            crate::autoexec::apply_checked(&game_dir, plan.emblem.is_some(), weather, river, false)
        {
            if will_restart {
                return Err(crate::trf!(
                    "Ошибка записи autoexec.cfg: {e} — запуск отменён",
                    "Failed to write autoexec.cfg: {e} — launch cancelled"
                ));
            }
            effects.warnings.push(e);
        }
        if let Err(e) = gsi::install_cfg(&game_dir) {
            if will_restart {
                return Err(crate::trf!(
                    "Ошибка установки конфига GSI: {e} — запуск отменён",
                    "Failed to install GSI config: {e} — launch cancelled"
                ));
            }
            effects.warnings.push(e);
        }
    }

    let mut summary = crate::trf!(
        "Пресет применён: предметов {}, файлов {written}{mount_note}",
        "Preset applied: items {}, files {written}{mount_note}",
        install.ids.len()
    );
    if let Some(note) = skipped_note(&skipped) {
        summary.push_str(&note);
    }

    if will_restart {
        let state = dota::steam_update_state(&plan.dota_exe);
        if let Err(e) = dota::check_installation(&plan.dota_exe) {
            if state != dota::SteamUpdateState::Ready {
                effects.blocked_update = Some(state);
            }
            effects.suggest_open_steam = true;
            return Err(e);
        }
        step(crate::tr!("Запускаю Dota 2…", "Starting Dota 2…"));
        let msg = dota::launch(&plan.dota_exe, &gsi::with_launch_flag(&plan.launch_args))?;
        effects.launched = true;
        summary = format!("{summary}. {msg}");
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tests::Fixture;
    use std::fs;

    #[test]
    fn preflight_errors_and_restart_cancellation_leave_live_files_untouched() {
        let f = Fixture::new();
        let info = f.game.join("dota/gameinfo.gi");
        let text = "SearchPaths\n{\n Game dota\n}\n";
        fs::write(&info, text).unwrap();
        let mut plan = f.plan();
        let src = plan.files[0].1.clone();
        fs::remove_file(&src).unwrap();
        assert!(prepare_files(&f.exe, &plan).is_err());
        fs::write(&src, b"ok").unwrap();
        let vpk = f.root.join("input.vpk");
        fs::write(&vpk, b"truncated").unwrap();
        plan.files.push((String::new(), vpk));
        assert!(prepare_files(&f.exe, &plan).is_err());
        plan.files.pop();
        let stage = prepare_files(&f.exe, &plan).unwrap();
        drop(stage);
        assert!(!plan.mod_dir.exists());
        assert_eq!(fs::read_to_string(&info).unwrap(), text);
        assert_eq!(fs::read_dir(&f.game).unwrap().count(), 1);
    }

    #[test]
    fn locked_metadata_rolls_back_mount_branch_and_preset_together() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = Fixture::new();
        let info = f.game.join("dota/gameinfo.gi");
        let text = "SearchPaths\n{\n Game dota\n}\n";
        fs::write(&info, text).unwrap();
        let branch = f.game.join("dota/gameinfo_branchspecific.gi");
        let original =
            "FileSystem\n{\n\t\t// dota-skins-launcher\n\t\tSearchPaths\n\t\t{\n\t\t}\n\t}\n";
        fs::write(&branch, original).unwrap();
        let meta = f.game.join("bin/win64/dota.signatures");
        fs::create_dir_all(meta.parent().unwrap()).unwrap();
        let contents = r"...\..\..\dota\gameinfo_branchspecific.gi~test";
        fs::write(&meta, contents).unwrap();
        let plan = f.plan();
        apply::install(&plan).unwrap();
        fs::write(&plan.files[0].1, b"replacement").unwrap();
        let (mount, stage, schema) = prepare_files(&f.exe, &plan).unwrap();
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&meta)
            .unwrap();
        let result = stage.publish_with(|| mount.commit_with(|| schema.detach()).map(|_| ()));
        assert!(result.unwrap_err().contains("dota.signatures"));
        assert_eq!(fs::read_to_string(info).unwrap(), text);
        assert_eq!(fs::read_to_string(branch).unwrap(), original);
        assert_eq!(fs::read_to_string(meta).unwrap(), contents);
        assert_eq!(
            fs::read(plan.mod_dir.join("models/item.bin")).unwrap(),
            b"item"
        );
    }

    #[test]
    fn language_folder_mode_mounts_without_editing_gameinfo_and_supports_off_toggle() {
        let f = Fixture::new();
        let info = f.game.join("dota/gameinfo.gi");
        let original_gi = "SearchPaths\n{\n\tGame\t\t\t\tdota\n}\n";
        fs::write(&info, original_gi).unwrap();
        let branch = f.game.join("dota/gameinfo_branchspecific.gi");
        fs::write(&branch, "\"GameInfo\" {}\n").unwrap();
        vpk::write_vpk(
            &f.game.join("dota/pak01_dir.vpk"),
            &[("dummy.txt".into(), vec![1])],
        )
        .unwrap();

        let install = f.plan();
        let plan = Plan {
            apply_tick: 0,
            install: install.clone(),
            overrides: Vec::new(),
            schema_picks: Vec::new(),
            unsupported: Vec::new(),
            general: Vec::new(),
            hero_items: Vec::new(),
            emblem: None,
            dota_exe: f.exe.clone(),
            launch_args: String::new(),
            restart: Restart::No,
            memory_swap: false,
            file_mount: FileMountMode::LanguageFolder,
            lang_folder: String::new(),
            owned: Default::default(),
            gems: Vec::new(),
            kinetic_gems: Vec::new(),
            kinetic_item_gems: Vec::new(),
            ethereal_gems: Vec::new(),
            menu_only: Default::default(),
            ability_effects: Vec::new(),
            catalog: std::sync::Arc::new(crate::catalog::Catalog::default()),
        };

        let mut effects = JobEffects::default();
        let msg = run_file_mode(
            &plan,
            None,
            false,
            &|_| {},
            JobBuild::from_plan(&plan),
            &mut effects,
        )
        .unwrap();
        assert!(msg.contains("dota_russian/pak02_dir.vpk"), "msg={msg}");

        // gameinfo.gi must remain byte-for-byte untouched!
        assert_eq!(fs::read_to_string(&info).unwrap(), original_gi);

        // boot.vcfg must have AudioLanguage = russian.
        let boot_cfg = fs::read_to_string(f.game.join("dota/cfg/boot.vcfg")).unwrap();
        assert_eq!(
            gamelang::parse_boot_vcfg(&boot_cfg).0.as_deref(),
            Some("russian")
        );

        // Published VPK must contain the payload + our ownership manifest.
        let pak = f.game.join("dota_russian/pak02_dir.vpk");
        assert!(pak.is_file());
        let entries = vpk::read_all(&pak).unwrap();
        assert!(entries
            .iter()
            .any(|(p, data)| p == "models/item.bin" && data == b"item"));
        assert!(entries.iter().any(|(p, _)| p == lang_pak::MANIFEST_ENTRY));

        // .off toggle disables and re-enables without rebuilding.
        let off = lang_pak::set_enabled_unchecked(&f.exe, false).unwrap();
        assert!(!off.enabled);
        assert!(!pak.exists());
        assert!(f.game.join("dota_russian/pak02_dir.vpk.off").is_file());

        let on = lang_pak::set_enabled_unchecked(&f.exe, true).unwrap();
        assert!(on.enabled);
        assert!(pak.is_file());
    }
}
