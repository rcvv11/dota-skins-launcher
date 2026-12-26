use super::*;

impl LauncherApp {
    // ------------------------------------------------------------ top bar

    /// The bar at the top of the content panel: search and filters, catalog actions.
    /// Returns its bottom edge.
    pub(super) fn top_bar(&mut self, ctx: &egui::Context) -> f32 {
        let catalog = Arc::clone(&self.catalog);
        let mut want_refresh = false;
        let refreshing = self.catalog_state.job.is_some();
        let outdated = self.catalog_state.outdated.is_some();
        let show_search = self.view == View::Catalog;
        if show_search
            && !self.has_blocking_modal()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            self.focus_search = true;
        }

        let bar = egui::TopBottomPanel::top("top")
            .frame(
                egui::Frame::none()
                    .outer_margin(egui::Margin { left: 0.0, right: PANEL_GAP, top: PANEL_GAP, bottom: 0.0 })
                    .inner_margin(egui::Margin { left: 18.0, right: 12.0, top: 12.0, bottom: 12.0 }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(theme::CONTROL_H);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    // a narrow window: the catalog button keeps its icon only and the
                    // search and dropdowns give up some width
                    let narrow = ui.available_width() < 900.0;
                    if self.view == View::Settings {
                        ui.label(
                            egui::RichText::new(crate::tr!("Настройки", "Settings"))
                                .font(bold_font(16.0))
                                .color(theme::TEXT),
                        );
                    } else {
                        let (search_w, hero_w, slot_w) = if narrow { (150.0, 140.0, 120.0) } else { (270.0, 175.0, 155.0) };
                        if show_search {
                            let hint = if narrow {
                                crate::tr!("Поиск", "Search")
                            } else {
                                crate::tr!("Поиск: предмет, герой, слот", "Search: item, hero, slot")
                            };
                            let search_resp = theme::input_ex(
                                ui,
                                &mut self.filters.search,
                                hint,
                                search_w,
                                Some(Icon::Search),
                                true,
                                if narrow { None } else { Some("Ctrl+F") },
                            );
                            if std::mem::take(&mut self.focus_search) {
                                search_resp.request_focus();
                            }
                        } else {
                            self.focus_search = false;
                        }

                        let prev_hero = self.filters.hero.clone();
                        combo(ui, "hero_filter", crate::tr!("Все герои", "All heroes"), hero_w, &mut self.filters.hero, catalog.heroes_with_general(), |h| {
                            if h == NO_HERO {
                                crate::tr!("Без героя (общие)", "No hero (general)").to_string()
                            } else {
                                h.to_string()
                            }
                        });
                        if self.filters.hero != prev_hero {
                            self.hero.persona = false;
                            self.hero.slot = None;
                        }
                        if self.view == View::Catalog {
                            combo(ui, "slot_filter", crate::tr!("Все слоты", "All slots"), slot_w, &mut self.filters.slot, catalog.slots(), |s| {
                                catalog::slot_label(s)
                            });
                        }

                        let on_hero_page =
                            self.view == View::Heroes && !self.filters.hero.is_empty();
                        let any_filter = !on_hero_page
                            && (self.filters.any_active(show_search) || self.hero.only_equipped);
                        let reset = |ui: &mut egui::Ui| {
                            if narrow {
                                theme::icon_button(ui, Icon::Close, "")
                            } else {
                                theme::button(ui, Some(Icon::Close), crate::tr!("Сбросить", "Reset"), egui::Vec2::ZERO, Kind::Ghost)
                            }
                        };
                        if any_filter && reset(ui).on_hover_text(crate::tr!("Сбросить все фильтры", "Reset all filters")).clicked() {
                            self.filters.clear();
                            self.hero.only_equipped = false;
                            self.hero.persona = false;
                            self.hero.slot = None;
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let hint = if outdated {
                            crate::tr!("Dota обновилась после последнего обновления каталога: скачать свежую схему предметов", "Dota has updated since the last catalog update: download a fresh item schema")
                        } else {
                            crate::tr!("Скачать свежую схему предметов и пересобрать каталог (около минуты)", "Download a fresh item schema and rebuild the catalog (about a minute)")
                        };
                        if refreshing {
                            if !narrow {
                                theme::button(ui, None, crate::tr!("Обновление…", "Updating…"), egui::Vec2::ZERO, Kind::Secondary).on_hover_text(hint);
                            }
                            ui.add(egui::Spinner::new().size(14.0).color(theme::TEXT_DIM)).on_hover_text(hint);
                        } else {
                            let label = if narrow { "" } else { crate::tr!("Обновить каталог", "Update catalog") };
                            let size = if narrow { egui::vec2(theme::CONTROL_H, 0.0) } else { egui::Vec2::ZERO };
                            let update = theme::button(ui, Some(Icon::Download), label, size, Kind::Secondary)
                                .on_hover_text(hint);
                            if outdated {
                                theme::dot(ui.painter(), update.rect.right_top() + egui::vec2(-5.0, 5.0), theme::FAVORITE);
                            }
                            if update.clicked() {
                                want_refresh = true;
                            }
                        }
                    });
                });
            });

        if want_refresh {
            self.start_catalog_refresh(ctx);
        }
        bar.response.rect.max.y
    }

    // ------------------------------------------------------------ side panel

    pub(super) fn side_panel(&mut self, ctx: &egui::Context) {
        let mut want_apply = false;
        let mut want_launch = false;
        let mut want_toggle_off = false;
        let selected_count = self.active_profile().skins.len();
        let running = self.running();
        let busy = self.runtime.busy();
        let modal_open = self.has_blocking_modal();

        egui::SidePanel::left("side")
            .exact_width(SIDE_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin { left: 12.0, right: 12.0, top: 14.0, bottom: 12.0 }),
            )
            .show(ctx, |ui| {
                if modal_open {
                    ui.disable();
                }
                let full_w = ui.available_width();

                // Bottom block first, so it stays pinned while the rest scrolls.
                egui::TopBottomPanel::bottom("side_actions")
                    .frame(egui::Frame::none().inner_margin(egui::Margin {
                        left: 0.0,
                        right: 0.0,
                        top: 12.0,
                        bottom: 0.0,
                    }))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        let memory = self.config.memory_swap;
                        let dll_found = self.runtime.fs_probe.dll_found;
                        let lang_pak = self.runtime.fs_probe.lang_pak.clone();
                        let uses_lang_folder =
                            !memory && self.config.file_mount == config::FileMountMode::LanguageFolder;
                        // Subtle mode pill showing active swap mode; clicking opens Settings.
                        let (mode_icon, mode_text, mode_color) = if memory {
                            if dll_found {
                                (Icon::Bolt, crate::tr!("Режим памяти", "Memory mode"), theme::EQUIPPED)
                            } else {
                                (Icon::Warning, crate::tr!("changer.dll не найдена", "changer.dll missing"), theme::DANGER)
                            }
                        } else if uses_lang_folder {
                            match &lang_pak {
                                Some(lp) if !lp.enabled => (
                                    Icon::Folder,
                                    crate::tr!("Файловый · ВЫКЛ (.off)", "File mode · OFF (.off)"),
                                    theme::WARN,
                                ),
                                Some(_) => (
                                    Icon::Folder,
                                    crate::tr!("Файловый · dota_lang", "File mode · dota_lang"),
                                    theme::EQUIPPED,
                                ),
                                None => (
                                    Icon::Folder,
                                    crate::tr!("Файловый режим", "File mode"),
                                    theme::TEXT_DIM,
                                ),
                            }
                        } else {
                            (Icon::Folder, crate::tr!("Файловый (gameinfo)", "File mode (gameinfo)"), theme::TEXT_DIM)
                        };
                        if mode_pill(ui, full_w, mode_icon, mode_text, mode_color)
                            .on_hover_text(crate::tr!("Открыть настройки режима подмены", "Open swap mode settings"))
                            .clicked()
                        {
                            self.view = View::Settings;
                        }
                        // Quick .off master toggle when a language-folder pak is installed.
                        if uses_lang_folder {
                            if let Some(lp) = &lang_pak {
                                let (toggle_label, toggle_hint) = if lp.enabled {
                                    (
                                        crate::tr!("Оверрайды: ВКЛ", "Overrides: ON"),
                                        crate::trf!(
                                            "Мгновенно отключить dota_{}/pak{:02}_dir.vpk (переименует в .off без удаления и пересборки)",
                                            "Instantly disable dota_{}/pak{:02}_dir.vpk (renames to .off without deleting or rebuilding)",
                                            lp.lang,
                                            lp.slot
                                        ),
                                    )
                                } else {
                                    (
                                        crate::tr!("Оверрайды: ВЫКЛ (.off)", "Overrides: OFF (.off)"),
                                        crate::trf!(
                                            "Вернуть оверрайды обратно (переименует dota_{}/pak{:02}_dir.vpk.off в .vpk)",
                                            "Re-enable overrides (renames dota_{}/pak{:02}_dir.vpk.off back to .vpk)",
                                            lp.lang,
                                            lp.slot
                                        ),
                                    )
                                };
                                let toggle_kind = if lp.enabled { Kind::Secondary } else { Kind::Primary };
                                if theme::button(
                                    ui,
                                    Some(if lp.enabled { Icon::Check } else { Icon::Revert }),
                                    toggle_label,
                                    egui::vec2(full_w, 32.0),
                                    toggle_kind,
                                )
                                .on_hover_text(toggle_hint)
                                .clicked()
                                    && !busy
                                {
                                    want_toggle_off = true;
                                }
                            }
                        }
                        // In memory mode the preset is applied by launching, so
                        // there is no separate apply button.
                        if !memory {
                            let base = if busy {
                                crate::tr!("Выполняется…", "Working…")
                            } else if running {
                                crate::tr!("Применить и перезапустить", "Apply and restart")
                            } else {
                                crate::tr!("Применить пресет", "Apply preset")
                            };
                            let apply_label = if selected_count == 0 || busy {
                                base.to_string()
                            } else {
                                format!("{base} · {selected_count}")
                            };
                            let hint = if running {
                                crate::tr!("Dota запущена: лаунчер закроет её (только в меню), применит пресет и запустит снова через Steam", "Dota is running: the launcher will close it (menu only), apply the preset and start it again through Steam")
                            } else {
                                crate::tr!("Собрать файлы выбранных предметов в папку оверрайдов", "Put the files of the selected items into the overrides folder")
                            };
                            if theme::button(ui, Some(Icon::Check), &apply_label, egui::vec2(full_w, 38.0), Kind::Secondary)
                                .on_hover_text(hint)
                                .clicked()
                                && !busy
                            {
                                want_apply = true;
                            }
                        }
                        let (launch_icon, launch_label) = match (memory, busy, running) {
                            (true, true, _) => (None, crate::tr!("Выполняется…", "Working…")),
                            (true, false, true) => (Some(Icon::Check), crate::tr!("Применить пресет", "Apply preset")),
                            (false, _, true) => (None, crate::tr!("Dota 2 запущена", "Dota 2 is running")),
                            _ => (Some(Icon::Play), crate::tr!("Запустить Dota 2", "Launch Dota 2")),
                        };
                        let launch = theme::cta_button(ui, launch_icon, launch_label, egui::vec2(full_w, 46.0), busy);
                        let launch = if memory {
                            launch.on_hover_text(if running {
                                crate::tr!("Без перезапуска: уже загруженные модели сменятся со следующей загрузки героя \
                                 (например, в следующем матче)", "Without a restart: models already loaded change on the hero's next load (the next match, say)")
                            } else {
                                crate::tr!("Запустить Dota с выбранным пресетом", "Launch Dota with the selected preset")
                            })
                        } else {
                            launch
                        };
                        if launch.clicked() && !busy {
                            if memory && running {
                                want_apply = true;
                            } else {
                                want_launch = true;
                            }
                        }
                    });

                brand(ui);
                ui.add_space(18.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                let pages = [
                    (View::Heroes, Icon::Heroes, crate::tr!("Герои", "Heroes"), crate::tr!("Слоты героя, как в арсенале Dota", "Hero slots, as in the Dota armory")),
                    (View::Catalog, Icon::Catalog, crate::tr!("Каталог", "Catalog"), crate::tr!("Все предметы с фильтрами", "Every item, with filters")),
                    (View::Settings, Icon::Settings, crate::tr!("Настройки", "Settings"), crate::tr!("Путь к игре, режим подмены, язык", "Game path, swap mode, language")),
                ];
                for (view, icon, label, hint) in pages {
                    if theme::nav_item(ui, icon, label, self.view == view).on_hover_text(hint).clicked() {
                        if view == View::Heroes {
                            self.hero.slot = None;
                        }
                        self.view = view;
                    }
                }
                ui.add_space(20.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.profiles_section(ui, full_w);
                    });
            });

        if want_toggle_off {
            self.toggle_file_overrides();
        }
        if want_apply {
            self.request_apply(ctx);
        }
        if want_launch {
            self.launch_current(ctx);
        }
    }

    // ------------------------------------------------------------ status bar

    pub(super) fn status_bar(&mut self, ctx: &egui::Context) {
        const OK_TTL: Duration = Duration::from_secs(5);
        const NOTICE_TTL: Duration = Duration::from_secs(10);
        let busy = self.runtime.busy() || self.catalog_state.job.is_some();
        let ttl = match self.status.0 {
            StatusKind::Ok => OK_TTL,
            StatusKind::Warn | StatusKind::Error => NOTICE_TTL,
        };
        let elapsed = self.status_at.elapsed();
        let show_status = !self.status.1.is_empty() && (busy || elapsed < ttl);
        if show_status && !busy {
            ctx.request_repaint_after(ttl.saturating_sub(elapsed));
        }
        let text_color = if busy {
            theme::TEXT_DIM
        } else {
            match self.status.0 {
                StatusKind::Ok => theme::TEXT_DIM,
                other => other.color(),
            }
        };
        let game = if self.running() {
            let gs = self.game_state(ctx);
            let c = match gs {
                gsi::GameState::InMatch(_) => theme::ACCENT_HI,
                gsi::GameState::Unknown => theme::TEXT_FAINT,
                _ => theme::EQUIPPED,
            };
            (format!("Dota 2: {}", gs.label()), c)
        } else {
            (
                crate::tr!("Dota 2 не запущена", "Dota 2 is not running").to_string(),
                theme::TEXT_FAINT,
            )
        };
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::none()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin {
                        left: 10.0,
                        right: 16.0,
                        top: 6.0,
                        bottom: 7.0,
                    }),
            )
            .show_separator_line(false)
            .show(ctx, |ui| {
                if let Some(error) = &self.runtime.recovery_error {
                    let dismiss = ui
                        .horizontal(|ui| {
                            let dismiss =
                                ui.small_button(crate::tr!("Закрыть", "Dismiss")).clicked();
                            ui.colored_label(
                                theme::DANGER,
                                crate::tr!("Ошибка восстановления", "Recovery failed"),
                            );
                            ui.add(egui::Label::new(error).truncate())
                                .on_hover_text(error);
                            dismiss
                        })
                        .inner;
                    if dismiss {
                        self.runtime.recovery_error = None;
                    }
                }
                if let Some(error) = &self.persist.saves.error {
                    let mut retry = false;
                    ui.horizontal(|ui| {
                        retry = ui.small_button(crate::tr!("Повторить", "Retry")).clicked();
                        ui.colored_label(
                            theme::DANGER,
                            crate::tr!("Настройки не сохранены", "Unsaved settings"),
                        );
                        ui.add(egui::Label::new(error).truncate())
                            .on_hover_text(error);
                    });
                    if retry {
                        self.autosave_config();
                    }
                }
                if let Some(import) = &self.runtime.import {
                    import.show(ui);
                }
                ui.horizontal(|ui| {
                    if busy {
                        ui.add(egui::Spinner::new().size(12.0).color(theme::WARN));
                        ui.add_space(2.0);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Compact pill badge for Dota 2 status
                        let pill_bg = if self.running() {
                            game.1.gamma_multiply(0.11)
                        } else {
                            theme::SURFACE
                        };
                        let pill_stroke = if self.running() {
                            game.1.gamma_multiply(0.32)
                        } else {
                            theme::BORDER
                        };
                        egui::Frame::none()
                            .fill(pill_bg)
                            .stroke(Stroke::new(1.0_f32, pill_stroke))
                            .rounding(Rounding::same(11.0))
                            .inner_margin(egui::Margin::symmetric(9.0, 2.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (d, _) = ui
                                        .allocate_exact_size(egui::vec2(7.0, 14.0), Sense::hover());
                                    if self.running() {
                                        theme::dot(ui.painter(), d.center(), game.1);
                                    } else {
                                        ui.painter().circle_filled(d.center(), 3.0, game.1);
                                    }
                                    ui.label(egui::RichText::new(&game.0).size(11.5).color(game.1));
                                });
                            });
                        ui.add_space(12.0);
                        if show_status {
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&self.status.1)
                                                .size(12.0)
                                                .color(text_color),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        }
                    });
                });
            });
    }

    // ------------------------------------------------------------ central grid

    pub(super) fn central(&mut self, ctx: &egui::Context) {
        let gem_textures = self.ensure_gem_textures(ctx);
        let active_idx = self.active_index();
        let query = self.filters.search.trim().to_lowercase();
        let rarity = self.filters.rarity.clone();
        let only_selected = self.filters.only_selected;

        let mut events: Vec<(String, CardAction)> = Vec::new();
        let mut want_reload = false;
        let mut want_open = false;
        let mut new_rarity: Option<Option<String>> = None;
        let mut toggle_only_selected = false;
        let mut toggle_only_fav = false;
        let mut new_sort: Option<SortMode> = None;
        let has_dota = self.has_dota();
        let total = self.catalog.skins.len();
        let empty = total == 0;
        let error_text = self.catalog_state.error.clone().unwrap_or_else(|| {
            crate::tr!("catalog.json пуст", "catalog.json is empty").to_string()
        });

        let sort = self.filters.sort;
        let only_fav = self.filters.only_favorites;
        let filter_key = CatalogFilterKey {
            catalog_rev: self.catalog_state.rev,
            query: query.clone(),
            hero: self.filters.hero.clone(),
            slot: self.filters.slot.clone(),
            rarity: rarity.clone(),
            only_selected,
            only_favorites: only_fav,
            sort,
            selected_rev: only_selected.then_some((self.persist.store_rev, active_idx)),
            favorites: if only_fav {
                self.config.favorites.clone()
            } else {
                BTreeSet::new()
            },
        };
        let cache_hit = self
            .catalog_state
            .filter_cache
            .as_ref()
            .is_some_and(|(k, _)| *k == filter_key);
        if !cache_hit {
            let hero = &self.filters.hero;
            let slot = &self.filters.slot;
            let favorites = &self.config.favorites;
            let selected_set: std::collections::HashSet<&str> = if only_selected {
                profile_at(&self.profiles, active_idx)
                    .skins
                    .iter()
                    .map(String::as_str)
                    .collect()
            } else {
                std::collections::HashSet::new()
            };
            let mut filtered: Vec<(usize, &Skin)> = self
                .catalog
                .skins
                .iter()
                .enumerate()
                .filter(|(_, skin)| {
                    (!only_selected || selected_set.contains(skin.id.as_str()))
                        && (!only_fav || favorites.contains(&skin.id))
                        && rarity.as_ref().is_none_or(|r| skin.rarity == *r)
                        && (slot.is_empty() || skin.slot == *slot)
                        && (hero.is_empty()
                            || (hero == NO_HERO && skin.is_general())
                            || skin.fits_hero(hero))
                        && (query.is_empty()
                            || query.split_whitespace().all(|w| skin.search.contains(w)))
                })
                .collect();
            sort_indexed_skins(&mut filtered, sort);
            let indices = filtered.into_iter().map(|(i, _)| i).collect();
            self.catalog_state.filter_cache = Some((filter_key, indices));
        }

        let cat = &self.catalog;
        let rarities = &self.catalog_state.cached_rarities.1;
        let favorites = &self.config.favorites;
        let profile = profile_at(&self.profiles, active_idx);
        let selected: std::collections::HashSet<&str> =
            profile.skins.iter().map(String::as_str).collect();
        let active_styles = &profile.styles;
        let active_gems = &profile.gems;
        let active_kinetics = &profile.kinetic_gems;
        let active_ethereals = &profile.ethereal_gems;
        let cached_gd = crate::gamedata::cached();
        let gem_items_list: Option<&[String]> =
            cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let gem_palette: &[crate::gems::GemColor] = cached_gd
            .as_deref()
            .map(|gd| gd.gem_palette.as_slice())
            .unwrap_or(&[]);
        let ethereal_list: &[crate::gems::EtherealGem] = cached_gd
            .as_deref()
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);
        let visible_idxs: &[usize] = self
            .catalog_state
            .filter_cache
            .as_ref()
            .map(|(_, idxs)| idxs.as_slice())
            .unwrap_or(&[]);

        let assets = &self.assets;
        let icons = &mut self.icons;
        let patch_impact = &self.runtime.patch.impact;
        icons.begin_frame(ctx);

        egui::CentralPanel::default()
            .frame(page_frame())
            .show(ctx, |ui| {
                if empty {
                    empty_state(ui, &error_text, assets, &mut want_reload, &mut want_open);
                    return;
                }

                // ---- filter row
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if theme::chip(ui, crate::tr!("Все", "All"), rarity.is_none(), None).clicked()
                    {
                        new_rarity = Some(None);
                    }
                    for r in rarities {
                        let active = rarity.as_deref() == Some(r.as_str());
                        let label = catalog::rarity_label(r);
                        if theme::chip(ui, &label, active, Some(catalog::rarity_color(r))).clicked()
                        {
                            new_rarity = Some(if active { None } else { Some(r.clone()) });
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if theme::toggle_chip(
                        ui,
                        Icon::Check,
                        crate::tr!("Выбранные", "Selected"),
                        selected.len(),
                        only_selected,
                        theme::EQUIPPED,
                    )
                    .clicked()
                    {
                        toggle_only_selected = true;
                    }
                    if theme::toggle_chip(
                        ui,
                        Icon::StarFill,
                        crate::tr!("Избранное", "Favorites"),
                        favorites.len(),
                        only_fav,
                        theme::FAVORITE,
                    )
                    .clicked()
                    {
                        toggle_only_fav = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(8.0);
                        if let Some(s) = sort_combo(ui, "catalog_sort", sort) {
                            new_sort = Some(s);
                        }
                        ui.label(
                            egui::RichText::new(crate::trf!(
                                "{} из {}",
                                "{} of {}",
                                visible_idxs.len(),
                                total
                            ))
                            .size(12.5)
                            .color(theme::TEXT_FAINT),
                        );
                    });
                });
                ui.add_space(12.0);

                if visible_idxs.is_empty() {
                    nothing_found(
                        ui,
                        crate::tr!(
                            "Попробуйте другого героя, слот, редкость или запрос",
                            "Try another hero, slot, rarity or query"
                        ),
                    );
                    return;
                }

                // ---- responsive, virtualized grid
                let (cols, card_w) = card_grid_layout(ui.available_width());
                let rows = visible_idxs.len().div_ceil(cols);
                let row_h = CARD_H + CARD_GAP;
                let mut card_env = SkinCardEnv {
                    icons,
                    assets,
                    favorites,
                    active_styles,
                    active_gems,
                    active_kinetics,
                    active_ethereals,
                    gem_items_list,
                    gem_palette,
                    ethereal_list,
                    gem_textures: gem_textures.as_ref(),
                    patch_impact,
                };

                egui::ScrollArea::vertical()
                    .id_salt("catalog_page")
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, rows, |ui, range| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for row_index in range {
                            let start = row_index * cols;
                            let end = (start + cols).min(visible_idxs.len());
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = CARD_GAP;
                                for &skin_idx in &visible_idxs[start..end] {
                                    let Some(skin) = cat.skins.get(skin_idx) else {
                                        continue;
                                    };
                                    let is_selected = selected.contains(skin.id.as_str());
                                    let can_3d = has_dota && cat.can_preview(skin);
                                    let action = draw_skin_card(
                                        ui,
                                        &mut card_env,
                                        skin,
                                        is_selected,
                                        card_w,
                                        can_3d,
                                        true,
                                    );
                                    if action != CardAction::None {
                                        events.push((skin.id.clone(), action));
                                    }
                                }
                            });
                            ui.add_space(CARD_GAP);
                        }
                    });
            });

        self.handle_card_events(events);
        if toggle_only_fav {
            self.filters.only_favorites = !self.filters.only_favorites;
        }
        if let Some(s) = new_sort {
            self.filters.sort = s;
        }
        if let Some(r) = new_rarity {
            self.filters.rarity = r;
        }
        if toggle_only_selected {
            self.filters.only_selected = !self.filters.only_selected;
        }
        if want_open {
            self.open_assets_folder();
        }
        if want_reload {
            self.reload_catalog(ctx);
        }
    }
}

/// Rarities that actually occur in the catalog, in canonical order.
pub(super) fn present_rarities(catalog: &Catalog) -> Vec<String> {
    let found: BTreeSet<&str> = catalog
        .skins
        .iter()
        .map(|s| s.rarity.as_str())
        .filter(|r| !r.is_empty())
        .collect();
    let mut out: Vec<String> = RARITY_ORDER
        .iter()
        .filter(|r| found.contains(**r))
        .map(|r| r.to_string())
        .collect();
    for r in found {
        if !RARITY_ORDER.contains(&r) {
            out.push(r.to_string());
        }
    }
    out
}
