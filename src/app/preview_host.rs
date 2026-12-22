use super::*;

impl LauncherApp {
    /// Builds lightweight effect descriptors for worn skins (with chosen style & gems).
    pub(super) fn fx_items_for(
        &self,
        skins: &[&catalog::Skin],
        hero: Option<&str>,
    ) -> Vec<crate::preview_fx::PreviewFxItem> {
        let profile = self.active_profile();
        let mut out: Vec<crate::preview_fx::PreviewFxItem> = skins
            .iter()
            .map(|s| crate::preview_fx::PreviewFxItem {
                name: s.name.clone(),
                slot: s.slot.clone(),
                index: s.index,
                style: profile.styles.get(&s.name).copied().unwrap_or(0),
                model: s.model.clone(),
                gem: profile
                    .gems
                    .get(&s.id)
                    .or_else(|| profile.gems.get(&s.name))
                    .cloned(),
                kinetics: profile
                    .kinetic_gems
                    .get(&s.id)
                    .or_else(|| profile.kinetic_gems.get(&s.name))
                    .cloned()
                    .unwrap_or_default(),
                ethereal: profile
                    .ethereal_gems
                    .get(&s.id)
                    .or_else(|| profile.ethereal_gems.get(&s.name))
                    .cloned(),
            })
            .collect();
        if let Some(h) = hero.filter(|h| !h.is_empty() && *h != NO_HERO) {
            let mut h_kin: Vec<u32> = Vec::new();
            for (k, ids) in &profile.kinetic_gems {
                if crate::gems::parse_hero_key(k).is_some_and(|(kh, _)| kh == h) {
                    for &id in ids {
                        if !h_kin.contains(&id) {
                            h_kin.push(id);
                        }
                    }
                }
            }
            if !h_kin.is_empty() {
                out.push(crate::preview_fx::PreviewFxItem {
                    name: String::new(),
                    slot: String::new(),
                    index: None,
                    style: 0,
                    model: None,
                    gem: None,
                    kinetics: h_kin,
                    ethereal: None,
                });
            }
            for (k, pick) in &profile.ethereal_gems {
                if let Some((kh, slot)) = crate::gems::parse_hero_key(k) {
                    if kh == h {
                        let mut pick = pick.clone();
                        if let Some(s) = slot {
                            if pick.target == config::EtherealTarget::Hero {
                                pick.target = config::EtherealTarget::Slot(s.to_string());
                            }
                        }
                        out.push(crate::preview_fx::PreviewFxItem {
                            name: String::new(),
                            slot: slot.unwrap_or("").to_string(),
                            index: None,
                            style: 0,
                            model: None,
                            gem: None,
                            kinetics: Vec::new(),
                            ethereal: Some(pick),
                        });
                    }
                }
            }
        }
        out
    }

    /// Resolves a request into a subject, its model list, and its worn items for effects.
    pub(super) fn preview_plan(
        &self,
        req: &PreviewRequest,
    ) -> Result<
        (
            String,
            Subject,
            Vec<String>,
            Vec<crate::preview_fx::PreviewFxItem>,
        ),
        String,
    > {
        let selected = self.selected_ids();
        let persona_items = &self.active_profile().persona_items;
        match req {
            PreviewRequest::Item(id) => {
                let skin = self.catalog.get(id).ok_or_else(|| {
                    crate::trf!(
                        "Предмет {id} не найден в каталоге",
                        "Item {id} is not in the catalog"
                    )
                })?;
                let persona = catalog::is_persona_slot(&skin.slot);
                let on_hero = skin.hero_names().into_iter().find_map(|h| {
                    self.catalog
                        .outfit_models_and_skins_with_persona(
                            h,
                            persona,
                            &selected,
                            persona_items,
                            Some(id),
                        )
                        .map(|(models, worn)| {
                            let refs: Vec<&Skin> = worn.iter().collect();
                            (h.to_string(), models, self.fx_items_for(&refs, Some(h)))
                        })
                });
                Ok(match on_hero {
                    Some((hero, models, fx_items)) => (
                        format!("{hero} – {}", skin.name),
                        Subject::Hero {
                            hero,
                            persona,
                            forced: Some(id.clone()),
                        },
                        models,
                        fx_items,
                    ),
                    None => {
                        let model = skin.model.clone().ok_or_else(|| {
                            crate::trf!(
                                "У «{}» нет 3D-модели в схеме",
                                "«{}» has no 3D model in the schema",
                                skin.name
                            )
                        })?;
                        let fx_items = self.fx_items_for(&[skin], None);
                        (skin.name.clone(), Subject::Item, vec![model], fx_items)
                    }
                })
            }
            PreviewRequest::Hero { hero, persona } => {
                let (models, worn) = self
                    .catalog
                    .outfit_models_and_skins_with_persona(
                        hero,
                        *persona,
                        &selected,
                        persona_items,
                        None,
                    )
                    .ok_or_else(|| {
                        crate::trf!(
                            "Нет данных о модели героя {hero}: пересоберите каталог",
                            "No hero model data for {hero}: rebuild the catalog"
                        )
                    })?;
                let refs: Vec<&Skin> = worn.iter().collect();
                let fx_items = self.fx_items_for(&refs, Some(hero));
                let title = if *persona {
                    crate::trf!("{hero} – персона", "{hero} – persona")
                } else {
                    hero.clone()
                };
                Ok((
                    title,
                    Subject::Hero {
                        hero: hero.clone(),
                        persona: *persona,
                        forced: None,
                    },
                    models,
                    fx_items,
                ))
            }
        }
    }

    pub(super) fn open_preview(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
        req: &PreviewRequest,
    ) {
        let (title, subject, models, fx_items) = match self.preview_plan(req) {
            Ok(plan) => plan,
            Err(e) => {
                self.set_status(StatusKind::Warn, e);
                return;
            }
        };
        let Some(game_dir) = vpk::game_dir_from_exe(&self.config.dota_path) else {
            self.set_status(
                StatusKind::Warn,
                crate::tr!(
                    "Не найдена установка Dota 2 (настройки → dota2.exe)",
                    "Dota 2 installation not found (settings → dota2.exe)"
                ),
            );
            return;
        };
        if let Some(mut old) = self.previews.item.take() {
            old.destroy(gl);
        }
        self.previews.sync_key = None;
        self.previews.item = Some(Preview::new(
            ctx,
            title,
            subject,
            game_dir.join("pak01_dir.vpk"),
            models,
            fx_items,
        ));
    }

    /// Keeps an open hero preview in sync with the preset (items, styles, or gems changed).
    pub(super) fn sync_preview(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
    ) {
        let Some(p) = &self.previews.item else {
            self.previews.sync_key = None;
            return;
        };
        // A separate item window also needs invalidation, even for a non-hero subject.
        if !p.belongs_to(&self.config.dota_path) {
            if let Some(mut old) = self.previews.item.take() {
                old.destroy(gl);
            }
            self.previews.sync_key = None;
            return;
        }
        let Subject::Hero {
            hero,
            persona,
            forced,
        } = &p.subject
        else {
            return;
        };
        let active_idx = self.active_index();
        let sync_key = (
            self.persist.store_rev,
            self.catalog_state.rev,
            active_idx,
            hero.clone(),
            *persona,
            forced.clone(),
        );
        if self.previews.sync_key.as_ref() == Some(&sync_key) {
            return;
        }
        let hero = sync_key.3.clone();
        let persona = sync_key.4;
        let forced = sync_key.5.clone();
        self.previews.sync_key = Some(sync_key);
        let selected = self.selected_ids();
        let persona_items = &self.active_profile().persona_items;
        let Some((models, worn)) = self.catalog.outfit_models_and_skins_with_persona(
            &hero,
            persona,
            &selected,
            persona_items,
            forced.as_deref(),
        ) else {
            return;
        };
        let refs: Vec<&Skin> = worn.iter().collect();
        let fx_items = self.fx_items_for(&refs, Some(&hero));
        if let Some(p) = &mut self.previews.item {
            p.sync_outfit(ctx, models, fx_items);
        }
    }

    /// Resolve the outfit only when its inputs change, not on animation frames.
    pub(super) fn sync_hero_preview(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
    ) {
        if self.view != View::Heroes || self.filters.hero.is_empty() || self.filters.hero == NO_HERO
        {
            if let Some(mut old) = self.previews.hero.take() {
                old.destroy(gl);
            }
            self.previews.hero_input = None;
            self.previews.hero_error = None;
            return;
        }
        let active_idx = self.active_index();
        let effective_persona = self.hero.persona
            && self
                .catalog
                .hero_skin_indices(&self.filters.hero)
                .iter()
                .filter_map(|&i| self.catalog.skins.get(i))
                .any(|s| catalog::is_persona_slot(&s.slot));
        let unchanged = self.previews.hero_input.as_ref().is_some_and(|input| {
            input.hero == self.filters.hero
                && input.persona == effective_persona
                && input.dota_path == self.config.dota_path
                && input.store_rev == self.persist.store_rev
                && input.active == active_idx
                && input.catalog_rev == self.catalog_state.rev
        });
        if unchanged {
            return;
        }
        let same_install = self
            .previews
            .hero_input
            .as_ref()
            .is_some_and(|input| input.dota_path == self.config.dota_path);
        self.previews.hero_input = Some(HeroPreviewInput {
            hero: self.filters.hero.clone(),
            persona: effective_persona,
            dota_path: self.config.dota_path.clone(),
            store_rev: self.persist.store_rev,
            active: active_idx,
            catalog_rev: self.catalog_state.rev,
        });
        let plan = crate::vpk::game_dir_from_exe(&self.config.dota_path)
            .ok_or_else(|| {
                crate::tr!(
                    "Укажите путь к Dota 2 в настройках",
                    "Set the Dota 2 path in Settings"
                )
                .to_string()
            })
            .and_then(|dir| {
                self.preview_plan(&PreviewRequest::Hero {
                    hero: self.filters.hero.clone(),
                    persona: effective_persona,
                })
                .map(|plan| (dir.join("pak01_dir.vpk"), plan))
            });
        match plan {
            Ok((pak, (title, subject, models, fx_items))) => {
                self.previews.hero_error = None;
                if let Some(p) = &mut self.previews.hero {
                    if same_install && p.subject == subject {
                        p.sync_outfit(ctx, models, fx_items);
                        return;
                    }
                }
                if let Some(mut old) = self.previews.hero.take() {
                    old.destroy(gl);
                }
                self.previews.hero = Some(Preview::new(ctx, title, subject, pak, models, fx_items));
            }
            Err(message) => {
                if let Some(mut old) = self.previews.hero.take() {
                    old.destroy(gl);
                }
                self.previews.hero_error = Some(message);
            }
        }
    }
}
