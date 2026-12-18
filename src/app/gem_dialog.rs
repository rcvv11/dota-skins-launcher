use super::*;

impl LauncherApp {
    pub(super) fn open_gems_dialog(&mut self, target_id: String, preferred: Option<GemTab>) {
        let cached_gd = crate::gamedata::cached();
        let gem_items = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let skin = self.catalog.get(&target_id);
        let hero_name = skin
            .map(|s| s.hero.as_str())
            .or_else(|| crate::gems::parse_hero_key(&target_id).map(|(h, _)| h))
            .unwrap_or("");
        let supports_prismatic =
            skin.is_some_and(|s| crate::gems::supports_gem(s, gem_items));
        let has_kinetics = cached_gd
            .as_deref()
            .and_then(|gd| {
                let npc = gd.npcs.get(&crate::schema::norm(hero_name))?.to_ascii_lowercase();
                Some(gd.kinetic_gems.iter().any(|k| k.npc == npc))
            })
            .unwrap_or(false);
        self.modals.gem_tab = match preferred {
            Some(GemTab::Prismatic) if supports_prismatic => GemTab::Prismatic,
            Some(GemTab::Kinetic) if has_kinetics => GemTab::Kinetic,
            Some(GemTab::Ethereal) => GemTab::Ethereal,
            _ if supports_prismatic => GemTab::Prismatic,
            _ => GemTab::Ethereal,
        };
        self.modals.active = Some(ActiveModal::Gem(target_id));
        self.modals.gem_search.clear();
    }

    pub(crate) fn ensure_gem_textures(&mut self, ctx: &egui::Context) -> Option<GemTextures> {
        const MAX_RETRIES: u32 = 4;
        let prev_fails = if let Some((path, state)) = &self.gem_textures {
            if *path == self.config.dota_path {
                match state {
                    Ok(tex) => return Some(tex.clone()),
                    Err((_, fails)) if *fails >= MAX_RETRIES => return None,
                    Err((failed_at, fails)) => {
                        let backoff = Duration::from_secs((5u64 * 3u64.pow(fails.saturating_sub(1).min(3))).min(120));
                        if failed_at.elapsed() < backoff {
                            return None;
                        }
                        *fails
                    }
                }
            } else {
                0
            }
        } else {
            0
        };
        let loaded = crate::vpk::game_dir_from_exe(&self.config.dota_path).and_then(|dir| {
            const PATHS: &[&str] = &[
                "panorama/images/econ/sockets/gem_color_png.vtex_c",
                "panorama/images/econ/sockets/gem_color_mask_png.vtex_c",
                "panorama/images/econ/sockets/gem_animation_png.vtex_c",
                "panorama/images/econ/sockets/gem_effect_png.vtex_c",
                "panorama/images/control_icons/socket_empty_png.vtex_c",
                "panorama/images/control_icons/socket_full_png.vtex_c",
                "panorama/images/econ/sockets/gem_stat_empty_png.vtex_c",
            ];
            let blobs = crate::vpk::read_matching(&dir, |p| PATHS.contains(&p)).ok()?;
            let load_one = |vpk_path: &str, name: &str| -> Option<egui::TextureHandle> {
                let blob = blobs.get(vpk_path)?;
                let (size, rgba) = crate::s2res::decode_vtex_rgba(blob)?;
                let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR))
            };
            let color_base = load_one(PATHS[0], "dsl_gem_color")?;
            let color_mask = load_one(PATHS[1], "dsl_gem_color_mask")?;
            let kinetic = load_one(PATHS[2], "dsl_gem_kinetic");
            let ethereal = load_one(PATHS[3], "dsl_gem_ethereal");
            let socket_empty = load_one(PATHS[4], "dsl_socket_empty");
            let socket_full = load_one(PATHS[5], "dsl_socket_full");
            let gem_stat_empty = load_one(PATHS[6], "dsl_gem_stat_empty");
            Some(GemTextures {
                color_base,
                color_mask,
                kinetic,
                ethereal,
                socket_empty,
                socket_full,
                gem_stat_empty,
            })
        });
        let entry = match &loaded {
            Some(tex) => Ok(tex.clone()),
            None => Err((Instant::now(), prev_fails.saturating_add(1))),
        };
        self.gem_textures = Some((self.config.dota_path.clone(), entry));
        loaded
    }

    pub(super) fn gem_dialog(&mut self, ctx: &egui::Context) {
        let Some(ActiveModal::Gem(target_id)) = self.modals.active.clone() else { return };
        let gem_tex = self.ensure_gem_textures(ctx);

        let skin_opt = self.catalog.get(&target_id).cloned();
        let parsed_hero_key = crate::gems::parse_hero_key(&target_id).map(|(h, s)| (h.to_string(), s.map(str::to_string)));
        let hero_name = if let Some(ref skin) = skin_opt {
            skin.hero.clone()
        } else if let Some((ref h, _)) = parsed_hero_key {
            h.clone()
        } else {
            self.modals.active = None;
            return;
        };

        let cached_gd = crate::gamedata::cached();
        if cached_gd.is_none() && !self.config.dota_path.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let gem_items = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let palette: &[crate::gems::GemColor] = cached_gd
            .as_deref()
            .map(|gd| gd.gem_palette.as_slice())
            .unwrap_or(&[]);
        let hero_npc = cached_gd
            .as_deref()
            .and_then(|gd| gd.npcs.get(&crate::schema::norm(&hero_name)))
            .map(|s| s.to_ascii_lowercase());
        let hero_kinetics: Vec<&crate::gems::KineticGem> = match (cached_gd.as_deref(), hero_npc.as_deref()) {
            (Some(gd), Some(npc)) => gd.kinetic_gems.iter().filter(|k| k.npc == npc).collect(),
            _ => Vec::new(),
        };
        let all_ethereals: &[crate::gems::EtherealGem] = cached_gd
            .as_deref()
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);

        let profile = self.active_profile();
        let selected_set: std::collections::HashSet<&str> = profile.skins.iter().map(String::as_str).collect();
        let is_hero_ctx = !hero_name.is_empty() && hero_name != NO_HERO;

        let prismatic_item_id: Option<String> = skin_opt
            .as_ref()
            .filter(|s| crate::gems::supports_gem(s, gem_items))
            .map(|s| s.id.clone());
        let cur_prismatic: Option<String> = prismatic_item_id.as_ref().and_then(|pid| {
            let pskin = self.catalog.get(pid);
            profile
                .gems
                .get(pid)
                .or_else(|| pskin.and_then(|s| profile.gems.get(&s.name)))
                .cloned()
        });

        // Collect ALL active kinetic gem IDs for this hero (across worn items + hero keys),
        // so kinetics stay consistent regardless of which slot chip is clicked.
        let mut cur_kinetics: Vec<u32> = Vec::new();
        if is_hero_ctx {
            for (k, ids) in &profile.kinetic_gems {
                let belongs_hero = crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero_name)
                    || self
                        .catalog
                        .get(k)
                        .into_iter()
                        .chain(self.catalog.skins_by_name(k))
                        .any(|s| {
                            (s.id == *k || s.name == *k)
                                && s.fits_hero(&hero_name)
                                && (selected_set.contains(s.id.as_str()) || s.id == target_id)
                        });
                if belongs_hero {
                    for &kid in ids {
                        if !cur_kinetics.contains(&kid) {
                            cur_kinetics.push(kid);
                        }
                    }
                }
            }
        } else if let Some(ids) = profile.kinetic_gems.get(&target_id) {
            cur_kinetics.extend(ids.iter().copied());
        }

        let cur_ethereal = profile
            .ethereal_gems
            .get(&target_id)
            .or_else(|| skin_opt.as_ref().and_then(|s| profile.ethereal_gems.get(&s.name)))
            .cloned();

        // Keep `self.modals.gem_tab` valid for the current target.
        let mut active_tab = self.modals.gem_tab;
        if active_tab == GemTab::Prismatic && prismatic_item_id.is_none() {
            active_tab = GemTab::Ethereal;
        }
        if active_tab == GemTab::Kinetic && hero_kinetics.is_empty() {
            active_tab = GemTab::Ethereal;
        }
        self.modals.gem_tab = active_tab;

        let mut open = true;
        let mut next_tab: Option<GemTab> = None;
        let mut pick_prismatic: Option<Option<String>> = None;
        let mut toggle_kinetic: Option<u32> = None;
        let mut clear_kinetics = false;
        let mut pick_ethereal: Option<Option<u32>> = None;
        let mut pick_ethereal_color: Option<Option<String>> = None;

        let title = if let Some(ref s) = skin_opt {
            crate::trf!("Самоцветы — {}", "Gems — {}", s.name)
        } else if let Some((ref h, Some(ref slot))) = parsed_hero_key {
            crate::trf!("Самоцветы — {h}: {}", "Gems — {h}: {}", catalog::slot_label(slot))
        } else if is_hero_ctx {
            crate::trf!("Самоцветы — {}", "Gems — {}", hero_name)
        } else {
            crate::tr!("Самоцветы", "Gems").to_string()
        };

        let screen = ctx.screen_rect();
        let default_pos = egui::pos2(
            (screen.center().x - 330.0).max(screen.min.x + 12.0),
            (screen.center().y - 280.0).max(screen.min.y + 12.0),
        );
        egui::Window::new(title)
            .id(egui::Id::new("dsl_gems_modal"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(660.0)
            .min_width(500.0)
            .max_height(660.0)
            .default_pos(default_pos)
            .show(ctx, |ui| {
                if cached_gd.is_none() {
                    let msg = if self.config.dota_path.is_empty() {
                        crate::tr!(
                            "Укажите путь к Dota 2 в настройках, чтобы загрузить список самоцветов.",
                            "Set the Dota 2 path in settings to load gems from the game."
                        )
                    } else {
                        crate::tr!("Загрузка данных самоцветов из игры…", "Loading gem data from game…")
                    };
                    ui.label(egui::RichText::new(msg).size(13.0).color(theme::TEXT_DIM));
                    return;
                }

                // ---- 1. Visual Dota-style Socket Cards (show what's socketed + click to edit)
                let color_tex_ref = gem_tex.as_ref().map(|t| (&t.color_base, &t.color_mask));
                let kinetic_tex_ref = gem_tex.as_ref().and_then(|t| t.kinetic.as_ref());
                let ethereal_tex_ref = gem_tex.as_ref().and_then(|t| t.ethereal.as_ref());

                let mut socket_kinds: Vec<GemTab> = Vec::new();
                if prismatic_item_id.is_some() {
                    socket_kinds.push(GemTab::Prismatic);
                }
                socket_kinds.push(GemTab::Ethereal);
                if !hero_kinetics.is_empty() {
                    socket_kinds.push(GemTab::Kinetic);
                }
                let sock_gap = 8.0f32;
                let sock_avail = ui.available_width();
                let sock_w = (sock_avail - sock_gap * (socket_kinds.len().saturating_sub(1) as f32))
                    / socket_kinds.len().max(1) as f32;

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = sock_gap;
                    for &kind in &socket_kinds {
                        let selected_card = active_tab == kind;
                        match kind {
                            GemTab::Prismatic => {
                                let gc = cur_prismatic
                                    .as_deref()
                                    .and_then(|n| palette.iter().find(|c| c.name.eq_ignore_ascii_case(n.trim())));
                                let val = gc
                                    .map(|c| c.label.as_str())
                                    .unwrap_or(crate::tr!("По умолчанию", "Default"));
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Призматический", "Prismatic"),
                                    val,
                                    SocketCardIcon::Prismatic(color_tex_ref, gc.map(|c| c.rgb)),
                                    gc.map(|c| c.rgb),
                                    selected_card,
                                    cur_prismatic.is_some(),
                                    sock_w,
                                );
                                if cleared {
                                    pick_prismatic = Some(None);
                                } else if clicked {
                                    next_tab = Some(GemTab::Prismatic);
                                }
                            }
                            GemTab::Ethereal => {
                                let eth = cur_ethereal
                                    .as_ref()
                                    .and_then(|p| all_ethereals.iter().find(|e| e.id == p.effect));
                                let rgb = eth.map(|e| {
                                    crate::gems::ethereal_rgb(
                                        e,
                                        cur_ethereal.as_ref().and_then(|p| p.color.as_deref()),
                                        &palette,
                                    )
                                    .unwrap_or([0x88, 0xD4, 0xFF])
                                });
                                let val = eth
                                    .map(|e| e.label())
                                    .unwrap_or(crate::tr!("Пусто", "Empty"));
                                let eth_icon = if cur_ethereal.is_some() {
                                    ethereal_tex_ref
                                } else {
                                    gem_tex.as_ref().and_then(|t| t.gem_stat_empty.as_ref()).or(ethereal_tex_ref)
                                };
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Потусторонний", "Ethereal"),
                                    val,
                                    SocketCardIcon::Plain(eth_icon),
                                    rgb,
                                    selected_card,
                                    cur_ethereal.is_some(),
                                    sock_w,
                                );
                                if cleared {
                                    pick_ethereal = Some(None);
                                } else if clicked {
                                    next_tab = Some(GemTab::Ethereal);
                                }
                            }
                            GemTab::Kinetic => {
                                let val = if cur_kinetics.is_empty() {
                                    crate::tr!("Пусто", "Empty").to_string()
                                } else if cur_kinetics.len() == 1 {
                                    hero_kinetics
                                        .iter()
                                        .find(|k| k.id == cur_kinetics[0])
                                        .map(|k| k.label().to_string())
                                        .unwrap_or_else(|| "1".to_string())
                                } else {
                                    crate::trf!("Выбрано: {}", "Active: {}", cur_kinetics.len())
                                };
                                let kin_icon = if !cur_kinetics.is_empty() {
                                    kinetic_tex_ref
                                } else {
                                    gem_tex.as_ref().and_then(|t| t.gem_stat_empty.as_ref()).or(kinetic_tex_ref)
                                };
                                let (clicked, cleared) = gem_socket_card(
                                    ui,
                                    crate::tr!("Кинетические", "Kinetic"),
                                    &val,
                                    SocketCardIcon::Plain(kin_icon),
                                    (!cur_kinetics.is_empty()).then_some([0xD4, 0xA8, 0x6A]),
                                    selected_card,
                                    !cur_kinetics.is_empty(),
                                    sock_w,
                                );
                                if cleared {
                                    clear_kinetics = true;
                                } else if clicked {
                                    next_tab = Some(GemTab::Kinetic);
                                }
                            }
                        }
                    }
                });
                ui.add_space(10.0);

                // ---- 3. Inline color swatch strip for tintable classic Ethereal gems (zero screen switching!)
                if active_tab == GemTab::Ethereal {
                    let selected_eth = cur_ethereal
                        .as_ref()
                        .and_then(|p| all_ethereals.iter().find(|e| e.id == p.effect));
                    if let Some(eth) = selected_eth.filter(|e| e.colorable) {
                        let cur_col = cur_ethereal.as_ref().and_then(|p| p.color.as_deref());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(crate::tr!("Цвет эффекта:", "Effect color:"))
                                    .size(12.0)
                                    .color(theme::TEXT_DIM),
                            );
                            egui::ScrollArea::horizontal()
                                .id_salt(("ethereal_swatch_strip", &target_id))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        let def_rgb = eth.default_color.unwrap_or([0xD0, 0x3D, 0x33]);
                                        if color_swatch_dot(
                                            ui,
                                            def_rgb,
                                            cur_col.is_none(),
                                            crate::tr!("По умолчанию", "Default"),
                                        )
                                        .clicked()
                                        {
                                            pick_ethereal_color = Some(None);
                                        }
                                        for c in palette {
                                            let is_cur = cur_col.is_some_and(|n| n.eq_ignore_ascii_case(&c.name));
                                            if color_swatch_dot(ui, c.rgb, is_cur, &c.label).clicked() {
                                                pick_ethereal_color = Some(Some(c.name.clone()));
                                            }
                                        }
                                    });
                                });
                        });
                        ui.add_space(8.0);
                    }
                }

                // ---- 4. Search bar
                ui.horizontal(|ui| {
                    let hint = match active_tab {
                        GemTab::Prismatic => crate::tr!("Поиск цвета…", "Search color…"),
                        GemTab::Kinetic => crate::tr!("Поиск кинетического самоцвета…", "Search kinetic gem…"),
                        GemTab::Ethereal => crate::tr!("Поиск эффекта (Frostbloom, Flame…)", "Search effect (Frostbloom, Flame…)"),
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.modals.gem_search)
                            .hint_text(hint)
                            .desired_width(280.0)
                            .margin(egui::Margin::symmetric(10.0, 6.0)),
                    );
                    if !self.modals.gem_search.is_empty()
                        && theme::icon_button_ex(ui, Icon::Close, 26.0, theme::TEXT_DIM, crate::tr!("Очистить", "Clear"))
                            .clicked()
                    {
                        self.modals.gem_search.clear();
                    }
                });
                ui.add_space(8.0);

                // ---- 5. Picker grid
                let q = self.modals.gem_search.trim().to_ascii_lowercase();
                let avail = ui.available_width() - 8.0;
                let gap = 8.0f32;

                match active_tab {
                    GemTab::Prismatic => {
                        let filtered: Vec<&crate::gems::GemColor> = palette
                            .iter()
                            .filter(|c| {
                                q.is_empty()
                                    || c.label.to_ascii_lowercase().contains(&q)
                                    || c.name.to_ascii_lowercase().contains(&q)
                                    || c.hex.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let cols = (((avail + gap) / (190.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_prismatic", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if q.is_empty() {
                                    if gem_color_tile(
                                        ui,
                                        crate::tr!("По умолчанию", "Default"),
                                        crate::tr!("Оригинальный цвет", "Original color"),
                                        None,
                                        color_tex_ref,
                                        cur_prismatic.is_none(),
                                        avail,
                                        44.0,
                                    )
                                    .clicked()
                                    {
                                        pick_prismatic = Some(None);
                                    }
                                    ui.add_space(8.0);
                                }
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for c in row {
                                            let active = cur_prismatic
                                                .as_deref()
                                                .is_some_and(|cur| cur.eq_ignore_ascii_case(&c.name));
                                            let hex_txt = format!("#{}", c.hex);
                                            if gem_color_tile(ui, &c.label, &hex_txt, Some(c.rgb), color_tex_ref, active, cell_w, 48.0).clicked() {
                                                pick_prismatic = Some(Some(c.name.clone()));
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    }
                    GemTab::Kinetic => {
                        let filtered: Vec<&crate::gems::KineticGem> = hero_kinetics
                            .iter()
                            .copied()
                            .filter(|k| {
                                q.is_empty()
                                    || k.label().to_ascii_lowercase().contains(&q)
                                    || k.label_en.to_ascii_lowercase().contains(&q)
                                    || k.name.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let cols = (((avail + gap) / (250.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_kinetic", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for k in row {
                                            let active = cur_kinetics.contains(&k.id);
                                            let mut tags = Vec::new();
                                            if k.has_activity() { tags.push(crate::tr!("Анимации", "Animations")); }
                                            if k.has_particle() { tags.push(crate::tr!("Эффекты", "Effects")); }
                                            if k.has_ability_icon() { tags.push(crate::tr!("Иконка", "Icon")); }
                                            let sub = tags.join(" · ");
                                            if gem_socket_tile(ui, k.label(), &sub, kinetic_tex_ref, Some([0xD4, 0xA8, 0x6A]), active, cell_w, 52.0).clicked() {
                                                toggle_kinetic = Some(k.id);
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    }
                    GemTab::Ethereal => {
                        let filtered: Vec<&crate::gems::EtherealGem> = all_ethereals
                            .iter()
                            .filter(|e| {
                                q.is_empty()
                                    || e.label().to_ascii_lowercase().contains(&q)
                                    || e.label_en.to_ascii_lowercase().contains(&q)
                                    || e.system.to_ascii_lowercase().contains(&q)
                            })
                            .collect();
                        let seasonal: Vec<&crate::gems::EtherealGem> = filtered.iter().copied().filter(|e| e.seasonal).collect();
                        let classic: Vec<&crate::gems::EtherealGem> = filtered.iter().copied().filter(|e| !e.seasonal).collect();
                        let cols = (((avail + gap) / (196.0 + gap)).floor() as usize).max(1);
                        let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
                        egui::ScrollArea::vertical()
                            .id_salt(("gem_picker_ethereal", &target_id))
                            .max_height(370.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    ui.label(egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found")).size(12.5).color(theme::TEXT_FAINT));
                                    return;
                                }
                                if !seasonal.is_empty() {
                                    theme::caption(ui, crate::tr!("Необычные эффекты", "Unusual effects"));
                                    ui.add_space(4.0);
                                    for row in seasonal.chunks(cols) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for e in row {
                                                let active = cur_ethereal.as_ref().is_some_and(|p| p.effect == e.id);
                                                if gem_socket_tile(ui, e.label(), crate::tr!("Необычный", "Unusual"), ethereal_tex_ref, Some([0x88, 0xD4, 0xFF]), active, cell_w, 52.0).clicked() {
                                                    pick_ethereal = Some(if active { None } else { Some(e.id) });
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                    ui.add_space(6.0);
                                }
                                if !classic.is_empty() {
                                    theme::caption(ui, crate::tr!("Классические потусторонние", "Classic ethereal"));
                                    ui.add_space(4.0);
                                    for row in classic.chunks(cols) {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for e in row {
                                                let active = cur_ethereal.as_ref().is_some_and(|p| p.effect == e.id);
                                                let dot = if active {
                                                    crate::gems::ethereal_rgb(
                                                        e,
                                                        cur_ethereal.as_ref().and_then(|p| p.color.as_deref()),
                                                        &palette,
                                                    )
                                                } else {
                                                    e.default_color
                                                };
                                                let sub = if e.colorable {
                                                    crate::tr!("Смена цвета", "Tintable")
                                                } else {
                                                    crate::tr!("Эффект", "Effect")
                                                };
                                                if gem_socket_tile(ui, e.label(), sub, ethereal_tex_ref, dot, active, cell_w, 52.0).clicked() {
                                                    pick_ethereal = Some(if active { None } else { Some(e.id) });
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                }
                            });
                    }
                }
            });

        if let Some(t) = next_tab {
            self.modals.gem_tab = t;
            self.modals.gem_search.clear();
        }
        if let Some(choice) = pick_prismatic {
            if let Some(pid) = prismatic_item_id {
                self.set_gem(&pid, choice.as_deref());
            }
        }
        if let Some(kid) = toggle_kinetic {
            self.toggle_kinetic_gem(&target_id, &hero_name, kid);
        }
        if clear_kinetics {
            self.clear_kinetic_gems(&target_id, &hero_name);
        }
        if let Some(choice) = pick_ethereal {
            self.set_ethereal_gem(&target_id, choice);
        }
        if let Some(col_choice) = pick_ethereal_color {
            self.set_ethereal_color(&target_id, col_choice);
        }
        if !open {
            self.modals.active = None;
        }
    }
}
