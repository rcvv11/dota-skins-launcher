use super::*;

fn has_file_selection(profile: &Profile, catalog: &Catalog) -> bool {
    profile.skins.iter().any(|id| catalog.get(id).is_some())
        || !crate::catalog::persona_slot_skins(catalog, &profile.persona_items).is_empty()
        || !crate::ability_fx::chosen(catalog, &profile.ability_effects, &profile.styles).is_empty()
}

impl LauncherApp {
    // ------------------------------------------------------------ catalog refresh

    /// Re-downloads the item schema and rebuilds catalog.json in the current assets folder.
    pub(super) fn start_catalog_refresh(&mut self, ctx: &egui::Context) {
        if self.catalog_state.job.is_some() || self.runtime.update.install.is_some() {
            return;
        }
        let out = self.assets.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("catalog-refresh".into())
            .spawn(move || {
                let result = crate::gencatalog::build_catalog(&out, true).map(|_| out);
                let _ = tx.send(result);
                ctx.request_repaint();
            })
            .ok();
        self.catalog_state.job = Some(rx);
        self.set_status(
            StatusKind::Warn,
            crate::tr!(
                "Обновляю каталог: скачиваю свежую схему предметов…",
                "Updating the catalog: downloading a fresh item schema…"
            ),
        );
    }

    /// Build the item catalog on first start; all resource readers are native.
    pub(super) fn first_start_setup(&mut self, ctx: &egui::Context) {
        if self.catalog_state.setup_started {
            return;
        }
        self.catalog_state.setup_started = true;
        if self.catalog_state.error.is_some() {
            self.start_catalog_refresh(ctx);
        }
    }

    pub(super) fn poll_update(&mut self) {
        if let Some(rx) = &self.runtime.update.check {
            match rx.try_recv() {
                Ok(rel) => {
                    self.runtime.update.available = rel;
                    self.runtime.update.check = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.runtime.update.check = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let mut pending_update = None;
        let mut install_err: Option<String> = None;
        let mut clear_install = false;
        if let Some(task) = &self.runtime.update.install {
            loop {
                match task.events.try_recv() {
                    Ok(crate::update::InstallEvent::Progress(msg)) => {
                        self.runtime.update.install_msg = Some(msg);
                    }
                    Ok(crate::update::InstallEvent::ReadyToRestart(digest)) => {
                        pending_update = Some(digest);
                        clear_install = true;
                        break;
                    }
                    Ok(crate::update::InstallEvent::Error(err)) => {
                        install_err = Some(err);
                        clear_install = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        clear_install = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
        }
        // The guard stays held until the replacement process has started or the update failed.
        let _completed = if clear_install {
            self.runtime.update.install_msg = None;
            self.runtime.update.install.take()
        } else {
            None
        };
        if let Some(err) = install_err {
            self.set_status(StatusKind::Error, err);
        }
        if let Some(digest) = pending_update {
            if let Err(e) = self.persist_config() {
                self.set_status(
                    StatusKind::Error,
                    crate::trf!(
                        "Установка обновления отложена из-за ошибки сохранения: {e}",
                        "Update postponed because saving failed: {e}"
                    ),
                );
                return;
            }
            match crate::update::spawn_install_helper(&digest) {
                Ok(_) => {
                    self.runtime.tray = None;
                    std::process::exit(0);
                }
                Err(e) => {
                    self.set_status(
                        StatusKind::Error,
                        crate::trf!(
                            "Не удалось запустить установщик обновления: {e}",
                            "Could not start the updater: {e}"
                        ),
                    );
                }
            }
        }
    }

    pub(super) fn poll_catalog_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.catalog_state.job else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.catalog_state.job = None;
                self.set_status(
                    StatusKind::Error,
                    crate::tr!(
                        "Фоновое обновление каталога прервалось",
                        "Background catalog refresh stopped unexpectedly"
                    ),
                );
                return;
            }
        };
        self.catalog_state.job = None;
        match result {
            Ok(published) => {
                if !self.reload_catalog(ctx) {
                    return;
                }
                if self.catalog_state.error.is_some()
                    || self.assets != published
                    || self.catalog.items_hash.is_none()
                {
                    self.set_status(StatusKind::Warn, crate::tr!(
                        "Новый каталог записан, но не загружен. Проверьте папку каталога.",
                        "The new catalog was written but could not be loaded. Check the catalog folder."
                    ));
                    return;
                }
                let build = config::dota_build_id(&self.config.dota_path);
                if let Some(build) = build {
                    if !same_item_table(&self.config.dota_path, self.catalog.items_hash) {
                        self.catalog_state.outdated = Some(build);
                        self.set_status(
                            StatusKind::Warn,
                            crate::tr!(
                                "Загруженный каталог отличается от установленной версии игры.",
                                "The downloaded catalog differs from the installed game."
                            ),
                        );
                        return;
                    }
                    self.config.catalog_build = build;
                    if let Err(e) = self.persist_config() {
                        self.set_status(StatusKind::Error, e);
                        return;
                    }
                }
                self.catalog_state.outdated = None;
            }
            Err(e) => self.set_status(
                StatusKind::Error,
                crate::trf!(
                    "Обновление каталога не удалось: {e}",
                    "Catalog update failed: {e}"
                ),
            ),
        }
    }

    pub(super) fn on_language_changed(&mut self, ctx: &egui::Context) {
        Arc::make_mut(&mut self.catalog).rebuild_localized();
        self.persist
            .store
            .set_catalog(Arc::clone(&self.catalog), self.assets.clone());
        self.catalog_state.rev = self.catalog_state.rev.wrapping_add(1);
        self.catalog_state.filter_cache = None;
        self.hero.sets = None;
        crate::styles::reset();
        crate::styles::load_in_background(self.config.dota_path.clone(), ctx.clone());
        crate::bundles::reset();
        crate::bundles::load_in_background(self.config.dota_path.clone(), ctx.clone());
    }

    pub(super) fn reload_catalog(&mut self, ctx: &egui::Context) -> bool {
        let (assets, mut catalog, error) = load_catalog_with_fallback();
        catalog.merge_custom(&self.persist.custom);
        let catalog = Arc::new(catalog);
        match self.persist.store.replace_catalog(
            Arc::clone(&catalog),
            assets.clone(),
            config::save_profiles,
        ) {
            Ok(snapshot) => self.apply_store_snapshot(snapshot, false),
            Err(error) => {
                self.set_status(
                    StatusKind::Error,
                    crate::trf!(
                        "Не удалось обновить пресеты. Используется прежний каталог. {error}",
                        "Could not update presets. Kept the previous catalog. {error}"
                    ),
                );
                return false;
            }
        }
        self.assets = assets;
        self.catalog = catalog;
        self.catalog_state.rev = self.catalog_state.rev.wrapping_add(1);
        self.catalog_state.cached_rarities =
            (self.catalog_state.rev, present_rarities(&self.catalog));
        self.catalog_state.filter_cache = None;
        self.hero.sets = None;
        self.catalog_state.error = error;
        // Reload game data & trigger patch check AFTER updating `self.assets` / `self.catalog`
        // so `PatchWatcher` sees the fresh catalog and its updated `items_hash`.
        self.reload_game_data(ctx);
        match self.catalog_state.error.clone() {
            Some(err) => self.set_status(
                StatusKind::Warn,
                crate::trf!("Перезагрузка: {err}", "Reload: {err}"),
            ),
            None => self.set_status(
                StatusKind::Ok,
                crate::trf!(
                    "Перезагружено предметов: {}, {}",
                    "Items reloaded: {}, {}",
                    self.catalog.skins.len(),
                    self.icons.source
                ),
            ),
        }
        true
    }

    pub(super) fn reload_game_data(&mut self, ctx: &egui::Context) {
        self.previews.hero_input = None;
        self.catalog_state.gem_textures = None;
        if self.persist.applied_dota_path != self.config.dota_path {
            self.persist.mounted_mod_dir.clear();
            self.persist.applied_dota_path = self.config.dota_path.clone();
        }
        let game_dir = vpk::game_dir_from_exe(&self.config.dota_path);
        crate::gamedata::activate(game_dir.as_deref());
        if !self.config.dota_path.is_empty() {
            crate::gamedata::warm_up(self.config.dota_path.clone());
        }
        self.runtime.names.reload(&self.config.dota_path);
        self.icons = IconLoader::new(ctx, game_dir);
        crate::styles::reset();
        crate::styles::load_in_background(self.config.dota_path.clone(), ctx.clone());
        crate::bundles::reset();
        crate::bundles::load_in_background(self.config.dota_path.clone(), ctx.clone());
        crate::ability_fx::reset();
        crate::ability_fx::load_in_background(self.config.dota_path.clone(), ctx.clone());
        self.trigger_patch_check(false);
    }

    pub(super) fn watch_snapshot(&self) -> crate::patch_watch::WatchSnapshot {
        crate::patch_watch::WatchSnapshot {
            config: self.config.clone(),
            assets: self.assets.clone(),
            custom: self.persist.custom.clone(),
            catalog: Arc::clone(&self.catalog),
            catalog_fallback: self.catalog_state.error.is_some(),
            custom_valid: config::load_error().is_none(),
        }
    }

    pub(super) fn trigger_patch_check(&mut self, manual: bool) {
        self.runtime.patch.checking = true;
        let snap = self.watch_snapshot();
        self.runtime.patch.watcher.sync(snap, true, manual);
    }

    pub(super) fn acknowledge_patch_impact(&mut self, item_ids: Option<Vec<String>>) {
        self.runtime.patch.checking = true;
        let snap = self.watch_snapshot();
        self.runtime
            .patch
            .watcher
            .acknowledge(snap, item_ids, None, true);
    }

    pub(super) fn acknowledge_patch_impact_silent(&mut self, item_id: String, paths: Vec<String>) {
        let snap = self.watch_snapshot();
        self.runtime
            .patch
            .watcher
            .acknowledge(snap, Some(vec![item_id]), Some(paths), false);
    }

    pub(super) fn poll_patch_watcher(&mut self) {
        let (reports, disconnected) = self.runtime.patch.watcher.drain_reports();
        if disconnected {
            self.runtime.patch.checking = false;
        }
        for report in reports {
            let prev_affected = self.runtime.patch.impact.affected_count();
            self.runtime.patch.checking = false;
            self.runtime.patch.steam_inf = report.steam_inf.clone();
            if let Some(repair) = report.repair.clone() {
                self.runtime.patch.last_repair = repair;
            }
            if let Some(impact) = report.impact {
                self.runtime.patch.impact = impact;
            }
            if self.runtime.patch.impact.affected_count() > prev_affected {
                self.runtime.patch.banner_dismissed = false;
            }
            if let Some(outdated) = report.catalog_outdated {
                self.catalog_state.outdated = outdated;
            }

            match report.repair {
                Some(crate::patch_watch::RepairStatus::Repaired(msg)) => {
                    self.runtime
                        .fs_probe
                        .refresh_lang_pak(&self.config.dota_path);
                    self.set_status(StatusKind::Ok, msg);
                }
                Some(crate::patch_watch::RepairStatus::Failed(err)) => {
                    self.set_status(
                        StatusKind::Warn,
                        crate::trf!(
                            "Автопочинка после патча не удалась: {err}",
                            "Post-patch auto-repair failed: {err}"
                        ),
                    );
                }
                Some(
                    crate::patch_watch::RepairStatus::Healthy
                    | crate::patch_watch::RepairStatus::DeferredBusy,
                )
                | None => {
                    if let Some((old_v, new_v)) = report.version_changed {
                        let affected = self.runtime.patch.impact.affected_count();
                        if affected > 0 {
                            self.set_status(
                                StatusKind::Warn,
                                crate::trf!(
                                    "Обнаружен патч Dota 2 (v{old_v} → v{new_v}): затронуто модов — {affected}",
                                    "Dota 2 patch detected (v{old_v} → v{new_v}): {affected} custom mod(s) affected"
                                ),
                            );
                        } else {
                            self.set_status(
                                StatusKind::Ok,
                                crate::trf!(
                                    "Обнаружен патч Dota 2: v{old_v} → v{new_v}",
                                    "Dota 2 patch detected: v{old_v} → v{new_v}"
                                ),
                            );
                        }
                    } else if report.show_status {
                        let ver = self
                            .runtime
                            .patch
                            .steam_inf
                            .as_ref()
                            .map(crate::patch_watch::SteamInf::display_label)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "?".to_string());
                        let affected = self.runtime.patch.impact.affected_count();
                        if affected > 0 {
                            self.set_status(
                                StatusKind::Warn,
                                crate::trf!(
                                    "Dota {ver}: затронуто прикреплённых модов — {affected}",
                                    "Dota {ver}: {affected} attached mod(s) affected"
                                ),
                            );
                        } else {
                            self.set_status(
                                StatusKind::Ok,
                                crate::trf!(
                                    "Dota {ver}: подписи и моды проверены, проблем не найдено",
                                    "Dota {ver}: signatures and mods checked, no issues found"
                                ),
                            );
                        }
                    }
                }
            }
        }
    }

    pub(super) fn open_assets_folder(&mut self) {
        let _ = std::fs::create_dir_all(&self.assets);
        match std::process::Command::new("explorer")
            .arg(&self.assets)
            .spawn()
        {
            Ok(_) => self.set_status(
                StatusKind::Ok,
                crate::trf!(
                    "Открыта папка {}",
                    "Opened folder {}",
                    self.assets.display()
                ),
            ),
            Err(e) => self.set_status(
                StatusKind::Error,
                crate::trf!(
                    "Не удалось открыть папку: {e}",
                    "Could not open the folder: {e}"
                ),
            ),
        }
    }

    pub(super) fn game_file_guard(&mut self) -> Option<std::sync::MutexGuard<'static, ()>> {
        if self.runtime.busy() {
            self.set_status(
                StatusKind::Warn,
                crate::tr!(
                    "Дождитесь завершения текущей операции.",
                    "Wait for the current operation to finish."
                ),
            );
            return None;
        }
        match job::try_game_files() {
            Ok(guard) => Some(guard),
            Err(e) => {
                self.set_status(StatusKind::Warn, e);
                None
            }
        }
    }

    pub(super) fn show_launch_blocked(
        &mut self,
        message: String,
        blocked_update: Option<dota::SteamUpdateState>,
        open_steam: bool,
    ) {
        self.set_status(StatusKind::Error, message.clone());
        let title = match blocked_update {
            Some(dota::SteamUpdateState::UpdateRequired) => {
                crate::tr!("Требуется обновление Dota 2", "Dota 2 update required")
            }
            Some(dota::SteamUpdateState::Updating) => {
                crate::tr!(
                    "Идёт обновление Dota 2 в Steam",
                    "Dota 2 is updating in Steam"
                )
            }
            Some(dota::SteamUpdateState::FilesDamaged) => {
                crate::tr!("Повреждены файлы Dota 2", "Dota 2 files damaged")
            }
            _ => crate::tr!("Запуск отменён", "Launch cancelled"),
        }
        .to_string();
        self.modals.active = Some(ActiveModal::LaunchBlocked {
            title,
            message,
            open_steam,
            just_opened: true,
        });
    }

    pub(super) fn start_job(&mut self, ctx: &egui::Context, restart: job::Restart) {
        if self.runtime.busy() {
            return;
        }
        let intends_launch =
            (self.config.memory_swap && !self.running()) || restart != job::Restart::No;
        if let Err(e) = self.persist_config() {
            if intends_launch {
                self.show_launch_blocked(
                    crate::trf!(
                        "Не удалось сохранить настройки: {e} — запуск отменён",
                        "Could not save settings: {e} — launch cancelled"
                    ),
                    None,
                    false,
                );
            } else {
                self.set_status(StatusKind::Error, e);
            }
            return;
        }
        // Plan::build reads the local inventory cache. Snapshot UI state now,
        // but do the filesystem work on the apply thread.
        let config = self.config.clone();
        let catalog = Arc::clone(&self.catalog);
        let assets = self.assets.clone();
        let profile = self.active_profile().clone();
        self.runtime.job_is_launch = intends_launch;
        self.runtime.job = Some(job::spawn(
            move || job::Plan::build(&config, &catalog, &assets, &profile, restart),
            ctx.clone(),
        ));
        self.set_status(StatusKind::Warn, crate::tr!("Выполняется…", "Working…"));
    }

    /// Apply button: plain apply when Dota is closed; when it runs, restart it
    /// but only from the menu (GSI), asking first if the state is unknown.
    pub(super) fn request_apply(&mut self, ctx: &egui::Context) {
        if self.config.memory_swap {
            // No restart: a running Dota gets the new table; an empty preset
            // brings the default looks back.
            self.start_job(ctx, job::Restart::No);
            return;
        }
        if !has_file_selection(self.active_profile(), &self.catalog) {
            self.set_status(
                StatusKind::Warn,
                crate::tr!(
                    "В этом пресете ничего не выбрано.",
                    "Nothing is selected in this preset."
                ),
            );
            return;
        }
        if !self.running() {
            self.start_job(ctx, job::Restart::No);
            return;
        }
        let state = self.game_state(ctx);
        if state.safe_to_close() {
            self.start_job(ctx, job::Restart::IfSafe);
        } else if state == gsi::GameState::Unknown {
            self.modals.active = Some(ActiveModal::ConfirmRestart);
        } else {
            self.set_status(
                StatusKind::Warn,
                crate::tr!(
                    "Идёт матч: перезапуск возможен только в меню или после игры.",
                    "A match is on: restarting is only possible in the menu or after the game."
                ),
            );
        }
    }

    pub(super) fn launch_current(&mut self, ctx: &egui::Context) {
        if self.running() {
            self.set_status(
                StatusKind::Warn,
                crate::tr!("Dota 2 уже запущена.", "Dota 2 is already running."),
            );
            return;
        }
        // Always cancel launch immediately if Steam requires an update or the install is damaged.
        let update_state = dota::steam_update_state(&self.config.dota_path);
        self.runtime.fs_probe.steam_update = update_state;
        if let Err(e) = dota::check_installation(&self.config.dota_path) {
            let blocked_update =
                (update_state != dota::SteamUpdateState::Ready).then_some(update_state);
            let suggest_steam = blocked_update.is_some() || e.contains("Steam");
            self.show_launch_blocked(e, blocked_update, suggest_steam);
            return;
        }
        if self.config.memory_swap {
            // The DLL must be injected at start; the job builds its table and launches.
            self.start_job(ctx, job::Restart::No);
            return;
        }
        let Some(_guard) = self.game_file_guard() else {
            return;
        };
        if let Some(dir) = vpk::game_dir_from_exe(&self.config.dota_path) {
            if let Err(e) = gsi::install_cfg(&dir) {
                self.show_launch_blocked(
                    crate::trf!(
                        "Ошибка установки конфига GSI: {e} — запуск отменён",
                        "Failed to install GSI config: {e} — launch cancelled"
                    ),
                    None,
                    false,
                );
                return;
            }
        }
        match self.config.file_mount {
            config::FileMountMode::LanguageFolder => {
                if let Some(lp) = crate::lang_pak::active_state(&self.config.dota_path) {
                    if lp.enabled {
                        if let Err(e) = crate::gamelang::ensure_boot_audio_lang(
                            &self.config.dota_path,
                            &lp.lang,
                        ) {
                            self.show_launch_blocked(
                                crate::trf!(
                                    "Ошибка обновления boot.vcfg: {e} — запуск отменён",
                                    "Failed to update boot.vcfg: {e} — launch cancelled"
                                ),
                                None,
                                false,
                            );
                            return;
                        }
                    }
                }
            }
            config::FileMountMode::GameInfo => {
                // Steam may rewrite gameinfo.gi on update; re-check before launching.
                let mod_dir = config::resolve_mod_dir(&self.config);
                match crate::mount::ensure(&self.config.dota_path, &mod_dir) {
                    Ok(_) => self.persist.mounted_mod_dir = mod_dir,
                    Err(e) => {
                        self.show_launch_blocked(
                            crate::trf!(
                                "Монтирование оверрайдов: {e} — запуск отменён",
                                "Mounting the overrides: {e} — launch cancelled"
                            ),
                            None,
                            false,
                        );
                        return;
                    }
                }
            }
        }
        let args = gsi::with_launch_flag(&self.config.launch_args);
        match dota::launch(&self.config.dota_path, &args) {
            Ok(msg) => {
                self.set_status(StatusKind::Ok, msg);
                if self.config.minimize_to_tray_on_launch {
                    crate::tray::set_window_hidden(true);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
            }
            Err(e) => self.show_launch_blocked(
                crate::trf!("Запуск отменён: {e}", "Launch cancelled: {e}"),
                None,
                false,
            ),
        }
    }

    pub(super) fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.runtime.job else { return };
        let mut finished = false;
        let mut hide = false;
        let mut failed_launch: Option<(String, Option<dota::SteamUpdateState>, bool)> = None;
        let mut latest: Option<(StatusKind, String)> = None;
        loop {
            match rx.try_recv() {
                Ok(job::Msg::Step(s)) => latest = Some((StatusKind::Warn, s)),
                Ok(job::Msg::Done(result, effects)) => {
                    hide =
                        effects.should_hide(self.config.minimize_to_tray_on_launch, result.is_ok());
                    if let Some((exe, dir)) = effects.mount {
                        if exe == self.config.dota_path {
                            self.persist.mounted_mod_dir = dir;
                        }
                    }
                    let (mut kind, mut message) = match result {
                        Ok(msg) => (StatusKind::Ok, msg),
                        Err(err) => {
                            if effects.launch_attempted {
                                failed_launch = Some((
                                    err.clone(),
                                    effects.blocked_update,
                                    effects.suggest_open_steam,
                                ));
                            }
                            (StatusKind::Error, err)
                        }
                    };
                    if !effects.warnings.is_empty() {
                        if matches!(kind, StatusKind::Ok) {
                            kind = StatusKind::Warn;
                        }
                        message.push_str(". ");
                        message.push_str(&effects.warnings.join(". "));
                    }
                    latest = Some((kind, message));
                    finished = true;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let msg: String = crate::tr!(
                        "Фоновая задача завершилась аварийно",
                        "Background task terminated unexpectedly"
                    )
                    .into();
                    if self.runtime.job_is_launch {
                        failed_launch = Some((msg.clone(), None, false));
                    }
                    latest = Some((StatusKind::Error, msg));
                    finished = true;
                    break;
                }
            }
        }
        if let Some((k, s)) = latest {
            self.set_status(k, s);
        }
        if finished {
            self.runtime.job = None;
            self.runtime.job_is_launch = false;
            self.runtime
                .fs_probe
                .refresh_lang_pak(&self.config.dota_path);
            // Record the launcher's own file edits as the new watcher baseline so they
            // are not mistaken for an external Steam patch 10 seconds later.
            self.runtime
                .patch
                .watcher
                .refresh_baseline(self.watch_snapshot());
            if let Some((err, blocked_update, open_steam)) = failed_launch {
                if let Some(st) = blocked_update {
                    self.runtime.fs_probe.steam_update = st;
                }
                self.show_launch_blocked(err, blocked_update, open_steam);
            }
            if hide {
                crate::tray::set_window_hidden(true);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }

    /// Instantly enables or disables applied language-folder overrides by renaming
    /// `pakNN_dir.vpk` <-> `pakNN_dir.vpk.off` without deleting or rebuilding.
    pub(super) fn toggle_file_overrides(&mut self) {
        let Some(_guard) = self.game_file_guard() else {
            return;
        };
        let Some(current) = crate::lang_pak::active_state(&self.config.dota_path) else {
            self.runtime.fs_probe.lang_pak = None;
            self.set_status(
                StatusKind::Warn,
                crate::tr!(
                    "Файловый пресет ещё не применён.",
                    "File preset has not been applied yet."
                ),
            );
            return;
        };
        let want_enable = !current.enabled;
        match crate::lang_pak::set_enabled(&self.config.dota_path, want_enable) {
            Ok(updated) => {
                let msg = if updated.enabled {
                    crate::trf!(
                        "Оверрайды включены (dota_{}/pak{:02}_dir.vpk)",
                        "Overrides enabled (dota_{}/pak{:02}_dir.vpk)",
                        updated.lang,
                        updated.slot
                    )
                } else {
                    crate::trf!(
                        "Оверрайды отключены (dota_{}/pak{:02}_dir.vpk.off)",
                        "Overrides disabled (dota_{}/pak{:02}_dir.vpk.off)",
                        updated.lang,
                        updated.slot
                    )
                };
                self.runtime.fs_probe.lang_pak = Some(updated);
                self.runtime
                    .fs_probe
                    .refresh_lang_pak(&self.config.dota_path);
                self.set_status(StatusKind::Ok, msg);
            }
            Err(e) => {
                self.runtime
                    .fs_probe
                    .refresh_lang_pak(&self.config.dota_path);
                self.set_status(StatusKind::Warn, e);
            }
        }
    }

    /// Reverts all launcher changes (memory swap table, schema mount, file overrides, autoexec, GSI); keeps presets.
    pub(super) fn revert_all(&mut self) {
        let Some(_guard) = self.game_file_guard() else {
            return;
        };
        let dota = self.config.dota_path.clone();
        let mod_dir = config::resolve_mod_dir(&self.config);
        let mut errors: Vec<String> = Vec::new();
        // an empty table: the DLL drops its swaps, glows, taunts and slot icons
        if let Err(e) = crate::inject::write_config(
            &[],
            &[],
            &std::collections::HashMap::new(),
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
        ) {
            errors.push(e);
        }
        if !dota.is_empty() {
            if let Err(e) = crate::schema_mount::remove(&dota) {
                errors.push(e);
            }
            if let Err(e) = crate::lang_pak::remove_all_owned(&dota) {
                errors.push(e);
            }
            let uninstall_res = match crate::mount::uninstall(&dota, &mod_dir) {
                Ok(m) => Ok(m),
                Err(e) => match crate::mount::default_mod_dir(&dota) {
                    Some(default_dir) if default_dir != mod_dir => {
                        crate::mount::uninstall(&dota, &default_dir)
                    }
                    _ => Err(e),
                },
            };
            match uninstall_res {
                Ok(_) => self.persist.mounted_mod_dir.clear(),
                Err(e) => errors.push(e),
            }
            self.runtime.fs_probe.refresh_lang_pak(&dota);
        } else {
            errors.push(crate::tr!("Не указан путь к Dota 2", "Dota 2 path is missing").into());
        }
        if !dota.is_empty() {
            match crate::gsi::config_game_dir(&dota) {
                Ok(dir) => {
                    for result in [
                        crate::autoexec::apply_checked(&dir, false, None, None, false),
                        crate::gsi::remove_cfg(&dir),
                    ] {
                        if let Err(e) = result {
                            errors.push(e);
                        }
                    }
                }
                Err(e) => errors.push(e),
            }
        }
        let loaded = config::app_dir().join("schema_loaded.txt");
        if let Err(e) = std::fs::remove_file(&loaded) {
            if e.kind() != std::io::ErrorKind::NotFound {
                errors.push(format!("{}: {e}", loaded.display()));
            }
        }
        // Sync PatchWatcher's baseline so the revert itself does not trigger an auto-repair scan.
        self.runtime
            .patch
            .watcher
            .refresh_baseline(self.watch_snapshot());
        self.runtime.patch.last_repair = crate::patch_watch::RepairStatus::Healthy;
        if errors.is_empty() {
            let mut msg =
                crate::tr!("Изменения лаунчера отменены", "Launcher changes reverted").to_string();
            if self.running() {
                msg.push_str(crate::tr!(" – в запущенной Dota модели вернутся со следующей загрузки, всё остальное — после перезапуска",
                    " – in the running Dota models come back on their next load, the rest after a restart"));
            }
            self.set_status(StatusKind::Ok, msg);
        } else {
            self.set_status(
                StatusKind::Error,
                crate::trf!(
                    "Откат не полный: {}",
                    "Revert incomplete: {}",
                    errors.join("; ")
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn updater_excludes_game_file_writers_until_handoff() {
        let (tx, events) = std::sync::mpsc::channel();
        let task = InstallTask {
            events,
            _guard: job::try_game_files().unwrap(),
        };
        tx.send(crate::update::InstallEvent::ReadyToRestart([0; 32]))
            .unwrap();
        assert!(task.events.try_recv().is_ok());
        assert!(std::thread::spawn(|| job::try_game_files().is_err())
            .join()
            .unwrap());
        drop(task);
        assert!(job::try_game_files().is_ok());
    }

    #[test]
    fn ability_only_profile_can_apply() {
        let mut catalog: Catalog = serde_json::from_str(
            r#"{"skins":[{"id":"a","name":"Effect","hero":"Hero","slot":"head","rarity":"rare"}]}"#,
        )
        .unwrap();
        catalog.rebuild_index();
        let mut profile = Profile::default();
        assert!(!has_file_selection(&profile, &catalog));
        profile.ability_effects.insert("Hero|1".into(), "a".into());
        assert!(has_file_selection(&profile, &catalog));
    }
}
