//! Validate, stage, then switch the selected file preset and its mount.
use super::{prepare_dota_for_apply, skipped_note, JobBuild, JobEffects, Plan, Restart};
use crate::{apply, dota, gsi, vpk};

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
        install.files.extend(extra);
    }

    step(crate::tr!("Применяю пресет…", "Applying the preset…"));
    let (mount, stage, schema) = prepare_files(&plan.dota_exe, &install)?;
    prepare_dota_for_apply(plan, was_running, step)?;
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
    if let Some(game_dir) = vpk::game_dir_from_exe(&plan.dota_exe) {
        // The emblem effect replaces the selection ring, which is off by default.
        if let Err(e) =
            crate::autoexec::apply_checked(&game_dir, plan.emblem.is_some(), weather, river, false)
        {
            effects.warnings.push(e);
        }
        if let Err(e) = gsi::install_cfg(&game_dir) {
            effects.warnings.push(e);
        }
    }

    let mut summary = crate::trf!(
        "Пресет применён: предметов {}, файлов {written}",
        "Preset applied: items {}, files {written}",
        install.ids.len()
    );
    if let Some(note) = skipped_note(&skipped) {
        summary.push_str(&note);
    }

    if plan.restart != Restart::No && was_running {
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
}
