use super::*;

impl LauncherApp {
    // ------------------------------------------------------------ card actions

    pub(super) fn handle_card_events(&mut self, events: Vec<(String, CardAction)>) {
        for (id, action) in events {
            match action {
                CardAction::Toggle => self.toggle_skin(&id),
                CardAction::Preview => self.previews.pending = Some(PreviewRequest::Item(id)),
                CardAction::Favorite => {
                    if !self.config.favorites.remove(&id) {
                        self.config.favorites.insert(id);
                    }
                    self.autosave_config();
                }
                CardAction::Files => {
                    let donor_draft = self
                        .config
                        .override_targets
                        .get(&id)
                        .cloned()
                        .unwrap_or_default();
                    self.modals.active = Some(ActiveModal::Files { id, donor_draft });
                }
                CardAction::Style(n) => self.set_style(&id, n),
                CardAction::Gem => {
                    self.open_gems_dialog(id, None);
                }
                CardAction::None => {}
            }
        }
    }

    // ------------------------------------------------------------ own files

    pub(super) fn commit_custom_files(
        &mut self,
        next: config::CustomFiles,
        notify_watcher: bool,
    ) -> Result<(), String> {
        config::save_custom_files(&next)?;
        self.persist.custom = next;
        Arc::make_mut(&mut self.catalog).merge_custom(&self.persist.custom);
        self.persist
            .store
            .set_catalog(Arc::clone(&self.catalog), self.assets.clone());
        self.catalog_state.rev = self.catalog_state.rev.wrapping_add(1);
        self.catalog_state.filter_cache = None;
        if notify_watcher {
            self.trigger_patch_check(false);
        }
        Ok(())
    }

    pub(super) fn remove_attached(&mut self, id: &str, file: &catalog::FileMap) {
        let Some(guard) = self.game_file_guard() else {
            return;
        };
        let mut next = self.persist.custom.clone();
        let Some(list) = next.get_mut(id) else { return };
        if !list.contains(file) {
            return;
        }
        list.retain(|f| f != file);
        if list.is_empty() {
            next.remove(id);
        }
        if let Err(e) = self.commit_custom_files(next, false) {
            self.set_status(StatusKind::Error, e);
            return;
        }
        let cleanup = attach::remove_unused(std::slice::from_ref(file), &self.persist.custom);
        if !cleanup.is_empty() {
            self.set_status(StatusKind::Warn, cleanup.join("; "));
        }
        // Release `GAME_FILES` before waking `PatchWatcher` so it never hits `DeferredBusy`.
        drop(guard);
        self.trigger_patch_check(false);
    }

    pub(super) fn set_status(&mut self, kind: StatusKind, msg: impl Into<String>) {
        self.status = (kind, msg.into());
        self.status_at = Instant::now();
    }

    pub(super) fn running(&self) -> bool {
        self.runtime.dota_running.load(Ordering::SeqCst)
    }

    /// Non-blocking GSI state (in-process Mutex when we own the port, background-refreshed cache otherwise).
    pub(super) fn game_state(&self, ctx: &egui::Context) -> gsi::GameState {
        gsi::query_nonblocking(ctx)
    }

    pub(super) fn set_active(&mut self, i: usize) {
        let fallback_name = crate::tr!("Основной", "Main").to_string();
        self.mutate_profiles_atomic(true, |profiles, active, _| {
            let mut changed = false;
            if profiles.is_empty() {
                profiles.push(Profile {
                    id: config::next_profile_id(),
                    name: fallback_name,
                    ..Default::default()
                });
                changed = true;
            }
            *active = crate::profile_ops::clamp_index(i, profiles.len());
            ((), changed)
        });
    }

    pub(super) fn apply_store_snapshot(
        &mut self,
        mut snap: crate::profile_ops::StoreSnapshot,
        persist_active: bool,
    ) {
        assign_profile_ids(&mut snap.profiles);
        self.profiles = snap.profiles;
        self.active = clamp_profile_index(snap.active, self.profiles.len());
        self.persist.store_rev = snap.rev;
        if persist_active && self.config.active_profile != self.active {
            self.config.active_profile = self.active;
            self.autosave_config();
        }
    }

    /// Runs a UI profile-list mutation directly under `SharedStore`'s lock so background
    /// in-game picks are never overwritten and `profiles.json` persists before `config.json`.
    pub(super) fn mutate_profiles_atomic<T, F>(&mut self, persist_active: bool, f: F) -> Option<T>
    where
        F: FnOnce(&mut Vec<Profile>, &mut usize, &Catalog) -> (T, bool),
    {
        match self.persist.store.update_profiles(f) {
            Ok((val, snap)) => {
                self.apply_store_snapshot(snap, persist_active);
                Some(val)
            }
            Err(e) => {
                self.set_status(StatusKind::Error, e);
                None
            }
        }
    }

    /// Runs a UI mutation against the active profile under `SharedStore`'s lock.
    pub(super) fn mutate_active_atomic<T, F>(&mut self, f: F) -> Option<T>
    where
        F: FnOnce(&mut Profile, &Catalog) -> (T, bool),
    {
        let fallback_name = crate::tr!("Основной", "Main").to_string();
        self.mutate_profiles_atomic(false, |profiles, active, catalog| {
            let mut ensured = false;
            if profiles.is_empty() {
                profiles.push(Profile {
                    id: config::next_profile_id(),
                    name: fallback_name,
                    ..Default::default()
                });
                *active = 0;
                ensured = true;
            }
            let idx = clamp_profile_index(*active, profiles.len());
            *active = idx;
            let (val, changed) = f(&mut profiles[idx], catalog);
            (val, changed || ensured)
        })
    }

    pub(super) fn sync_store_from_bg(&mut self) {
        if let Some(snap) = self
            .persist
            .store
            .snapshot_if_changed(self.persist.store_rev)
        {
            let changed = !snap.profiles.is_empty() && snap.profiles != self.profiles;
            self.apply_store_snapshot(snap, false);
            if changed {
                self.set_status(
                    StatusKind::Ok,
                    crate::tr!("Пресет изменён из игры.", "Preset changed from the game."),
                );
            }
        }
    }

    pub(super) fn profile_index_by_id(&self, id: u64) -> Option<usize> {
        self.profiles.iter().position(|p| p.id == id)
    }

    pub(super) fn refresh_fs_probes(&mut self, ctx: &egui::Context) {
        let had_dota = self.runtime.fs_probe.has_dota;
        self.runtime.fs_probe.refresh(
            &self.config.dota_path,
            &self.config.lang_folder,
            &self.config.launch_args,
            self.config.memory_swap,
        );
        if had_dota != self.runtime.fs_probe.has_dota
            && self.persist.applied_dota_path == self.config.dota_path
        {
            self.reload_game_data(ctx);
        }
    }

    pub(crate) fn has_dota(&self) -> bool {
        self.runtime.fs_probe.has_dota
    }

    pub(super) fn active_index(&self) -> usize {
        clamp_profile_index(self.active, self.profiles.len())
    }

    pub(super) fn active_profile(&self) -> &Profile {
        profile_at(&self.profiles, self.active_index())
    }

    pub(super) fn selected_ids(&self) -> BTreeSet<String> {
        self.active_profile().skins.iter().cloned().collect()
    }

    /// Puts a whole set on (replacing the items of the same slots), or takes it
    /// off when every piece is worn already.
    pub(super) fn wear_set(&mut self, name: &str, members: &[String]) {
        let Some(removed) = self.mutate_active_atomic(|profile, catalog| {
            if members.iter().all(|m| profile.skins.contains(m)) {
                let before = profile.skins.len();
                profile.skins.retain(|id| !members.contains(id));
                (true, profile.skins.len() != before)
            } else {
                let items: Vec<&Skin> = members.iter().filter_map(|m| catalog.get(m)).collect();
                let changed = crate::picks::wear(profile, catalog, &items);
                (false, changed)
            }
        }) else {
            return;
        };
        if removed {
            self.set_status(
                StatusKind::Ok,
                crate::trf!("Набор «{name}» снят", "Set “{name}” taken off"),
            );
        } else {
            self.set_status(
                StatusKind::Ok,
                crate::trf!(
                    "Надет набор «{name}»: предметов {}",
                    "Set “{name}” put on: {} items",
                    members.len()
                ),
            );
        }
    }

    /// Adds or removes an item; adding replaces items of the same hero and slot.
    pub(super) fn toggle_skin(&mut self, id: &str) {
        if let Some(crate::profile_ops::ToggleOutcome::Added { replaced }) = self
            .mutate_active_atomic(|profile, catalog| {
                (crate::profile_ops::toggle_skin(profile, catalog, id), true)
            })
        {
            if !replaced.is_empty() {
                self.set_status(
                    StatusKind::Ok,
                    crate::trf!("Заменено: {}", "Replaced: {}", replaced.join(", ")),
                );
            }
        }
    }

    /// Equips or removes a regular hero item inside a persona slot (Automaton `CanEquipFromSlotType`),
    /// independently of the hero's classic loadout.
    pub(super) fn toggle_persona_item(&mut self, hero: &str, persona_slot: &str, id: &str) {
        self.mutate_active_atomic(|profile, catalog| {
            crate::profile_ops::toggle_persona_item(profile, catalog, hero, persona_slot, id);
            ((), true)
        });
    }

    /// Chosen style of an item (and of its set's worn pieces) in the active preset.
    pub(super) fn set_style(&mut self, id: &str, style: u32) {
        let Some(name) = self.catalog.get(id).map(|s| s.name.clone()) else {
            return;
        };
        if self
            .mutate_active_atomic(|profile, catalog| {
                let changed =
                    crate::profile_ops::set_styles(profile, catalog, [name.as_str()], style, false);
                ((), changed)
            })
            .is_none()
        {
            return;
        }
        let styles = crate::styles::of(&name);
        if let Some(n) = styles.get(style as usize) {
            let msg = if self.config.memory_swap {
                crate::trf!("Стиль «{}»: {n}", "Style of “{}”: {n}", name)
            } else {
                crate::trf!(
                    "Стиль «{}»: {n} — нажмите «Применить»",
                    "Style of “{}”: {n} — press Apply",
                    name
                )
            };
            self.set_status(StatusKind::Ok, msg);
        }
    }

    /// Chosen prismatic gem of an item in the active preset (`None` = item's own default colour).
    pub(super) fn set_gem(&mut self, id: &str, color: Option<&str>) {
        self.mutate_active_atomic(|profile, catalog| {
            let changed = crate::profile_ops::set_prismatic_gem(profile, catalog, id, color);
            ((), changed)
        });
    }

    pub(super) fn toggle_kinetic_gem(&mut self, target_id: &str, hero_name: &str, kinetic_id: u32) {
        self.mutate_active_atomic(|profile, catalog| {
            crate::profile_ops::toggle_kinetic_gem(
                profile, catalog, target_id, hero_name, kinetic_id,
            );
            ((), true)
        });
    }

    pub(super) fn clear_kinetic_gems(&mut self, target_id: &str, hero_name: &str) {
        self.mutate_active_atomic(|profile, catalog| {
            let changed = crate::profile_ops::clear_kinetic_gems(
                profile,
                catalog,
                Some(target_id),
                hero_name,
            );
            ((), changed)
        });
    }

    pub(super) fn set_ethereal_gem(&mut self, target_id: &str, effect: Option<u32>) {
        let gd = crate::gamedata::cached();
        let keep_color =
            effect.is_some_and(|e| crate::profile_ops::is_ethereal_colorable(gd.as_deref(), e));
        self.mutate_active_atomic(|profile, catalog| {
            crate::profile_ops::set_ethereal_gem(profile, catalog, target_id, effect, keep_color);
            ((), true)
        });
    }

    pub(super) fn set_ethereal_color(&mut self, target_id: &str, color: Option<String>) {
        self.mutate_active_atomic(|profile, catalog| {
            let changed =
                crate::profile_ops::set_ethereal_color(profile, catalog, target_id, color);
            ((), changed)
        });
    }
}
