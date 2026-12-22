use super::*;
use std::sync::mpsc;

#[derive(Default)]
struct GemDialogActions {
    next_tab: Option<GemTab>,
    pick_prismatic: Option<Option<String>>,
    toggle_kinetic: Option<u32>,
    clear_kinetics: bool,
    pick_ethereal: Option<Option<u32>>,
    pick_ethereal_color: Option<Option<String>>,
}

struct GemDialogView<'a> {
    target_id: &'a str,
    active_tab: GemTab,
    gem_tex: Option<&'a GemTextures>,
    palette: &'a [crate::gems::GemColor],
    hero_kinetics: &'a [&'a crate::gems::KineticGem],
    all_ethereals: &'a [crate::gems::EtherealGem],
    prismatic_item_id: Option<&'a str>,
    cur_prismatic: Option<&'a str>,
    cur_kinetics: &'a [u32],
    cur_ethereal: Option<&'a crate::config::EtherealPick>,
}

impl<'a> GemDialogView<'a> {
    fn color_tex(&self) -> Option<(&'a egui::TextureHandle, &'a egui::TextureHandle)> {
        self.gem_tex.map(|t| (&t.color_base, &t.color_mask))
    }

    fn kinetic_tex(&self) -> Option<&'a egui::TextureHandle> {
        self.gem_tex.and_then(|t| t.kinetic.as_ref())
    }

    fn ethereal_tex(&self) -> Option<&'a egui::TextureHandle> {
        self.gem_tex.and_then(|t| t.ethereal.as_ref())
    }

    fn empty_stat_tex(&self) -> Option<&'a egui::TextureHandle> {
        self.gem_tex.and_then(|t| t.gem_stat_empty.as_ref())
    }
}

impl LauncherApp {
    pub(super) fn open_gems_dialog(&mut self, target_id: String, preferred: Option<GemTab>) {
        let cached_gd = crate::gamedata::cached();
        let gem_items = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let skin = self.catalog.get(&target_id);
        let hero_names: Vec<&str> = if let Some(s) = skin {
            s.hero_names()
        } else if let Some((h, _)) = crate::gems::parse_hero_key(&target_id) {
            vec![h]
        } else {
            Vec::new()
        };
        let supports_prismatic = skin.is_some_and(|s| crate::gems::supports_gem(s, gem_items));
        let has_kinetics = cached_gd.as_deref().is_some_and(|gd| {
            hero_names.iter().any(|h| {
                gd.npcs.get(&crate::schema::norm(h)).is_some_and(|npc| {
                    let npc_low = npc.to_ascii_lowercase();
                    gd.kinetic_gems.iter().any(|k| k.npc == npc_low)
                })
            })
        });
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
        let mut prev_fails = 0u32;
        if let Some((path, state)) = self.catalog_state.gem_textures.as_ref() {
            if *path == self.config.dota_path {
                match state {
                    GemTexturesState::Ready(tex) => return Some(tex.clone()),
                    GemTexturesState::Loading { rx, prev_fails: pf } => match rx.try_recv() {
                        Ok(Some(dec)) => {
                            let upload = |img: egui::ColorImage, name: &str| {
                                ctx.load_texture(name, img, egui::TextureOptions::LINEAR)
                            };
                            let tex = GemTextures {
                                color_base: upload(dec.color_base, "dsl_gem_color"),
                                color_mask: upload(dec.color_mask, "dsl_gem_color_mask"),
                                kinetic: dec.kinetic.map(|i| upload(i, "dsl_gem_kinetic")),
                                ethereal: dec.ethereal.map(|i| upload(i, "dsl_gem_ethereal")),
                                socket_empty: dec
                                    .socket_empty
                                    .map(|i| upload(i, "dsl_socket_empty")),
                                socket_full: dec.socket_full.map(|i| upload(i, "dsl_socket_full")),
                                gem_stat_empty: dec
                                    .gem_stat_empty
                                    .map(|i| upload(i, "dsl_gem_stat_empty")),
                            };
                            self.catalog_state.gem_textures = Some((
                                self.config.dota_path.clone(),
                                GemTexturesState::Ready(tex.clone()),
                            ));
                            return Some(tex);
                        }
                        Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                            let next_fails = pf.saturating_add(1);
                            self.catalog_state.gem_textures = Some((
                                self.config.dota_path.clone(),
                                GemTexturesState::Failed {
                                    at: Instant::now(),
                                    fails: next_fails,
                                },
                            ));
                            return None;
                        }
                        Err(mpsc::TryRecvError::Empty) => return None,
                    },
                    GemTexturesState::Failed { fails, .. } if *fails >= MAX_RETRIES => return None,
                    GemTexturesState::Failed { at, fails } => {
                        let backoff = Duration::from_secs(
                            (5u64 * 3u64.pow(fails.saturating_sub(1).min(3))).min(120),
                        );
                        if at.elapsed() < backoff {
                            return None;
                        }
                        prev_fails = *fails;
                    }
                }
            }
        }
        let Some(dir) = crate::vpk::game_dir_from_exe(&self.config.dota_path) else {
            self.catalog_state.gem_textures = Some((
                self.config.dota_path.clone(),
                GemTexturesState::Failed {
                    at: Instant::now(),
                    fails: prev_fails.saturating_add(1),
                },
            ));
            return None;
        };
        let (tx, rx) = mpsc::channel();
        let repaint_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("gem-tex-load".into())
            .spawn(move || {
                const PATHS: &[&str] = &[
                    "panorama/images/econ/sockets/gem_color_png.vtex_c",
                    "panorama/images/econ/sockets/gem_color_mask_png.vtex_c",
                    "panorama/images/econ/sockets/gem_animation_png.vtex_c",
                    "panorama/images/econ/sockets/gem_effect_png.vtex_c",
                    "panorama/images/control_icons/socket_empty_png.vtex_c",
                    "panorama/images/control_icons/socket_full_png.vtex_c",
                    "panorama/images/econ/sockets/gem_stat_empty_png.vtex_c",
                ];
                let decoded = crate::vpk::read_matching(&dir, |p| PATHS.contains(&p))
                    .ok()
                    .and_then(|blobs| {
                        let decode_one = |vpk_path: &str| -> Option<egui::ColorImage> {
                            let blob = blobs.get(vpk_path)?;
                            let (size, rgba) = crate::s2res::decode_vtex_rgba(blob)?;
                            Some(egui::ColorImage::from_rgba_unmultiplied(size, &rgba))
                        };
                        Some(DecodedGemTextures {
                            color_base: decode_one(PATHS[0])?,
                            color_mask: decode_one(PATHS[1])?,
                            kinetic: decode_one(PATHS[2]),
                            ethereal: decode_one(PATHS[3]),
                            socket_empty: decode_one(PATHS[4]),
                            socket_full: decode_one(PATHS[5]),
                            gem_stat_empty: decode_one(PATHS[6]),
                        })
                    });
                let _ = tx.send(decoded);
                repaint_ctx.request_repaint();
            });
        if spawned.is_ok() {
            self.catalog_state.gem_textures = Some((
                self.config.dota_path.clone(),
                GemTexturesState::Loading { rx, prev_fails },
            ));
        } else {
            self.catalog_state.gem_textures = Some((
                self.config.dota_path.clone(),
                GemTexturesState::Failed {
                    at: Instant::now(),
                    fails: prev_fails.saturating_add(1),
                },
            ));
        }
        None
    }

    pub(super) fn gem_dialog(&mut self, ctx: &egui::Context) {
        let Some(ActiveModal::Gem(target_id)) = self.modals.active.clone() else {
            return;
        };
        let gem_tex = self.ensure_gem_textures(ctx);

        let skin_opt = self.catalog.get(&target_id).cloned();
        let parsed_hero_key = crate::gems::parse_hero_key(&target_id)
            .map(|(h, s)| (h.to_string(), s.map(str::to_string)));
        let hero_names: Vec<String> = if let Some(ref skin) = skin_opt {
            skin.hero_names().into_iter().map(str::to_string).collect()
        } else if let Some((ref h, _)) = parsed_hero_key {
            vec![h.clone()]
        } else {
            self.modals.active = None;
            return;
        };
        let hero_name = hero_names
            .first()
            .cloned()
            .or_else(|| skin_opt.as_ref().map(|s| s.hero.clone()))
            .unwrap_or_default();

        let cached_gd = crate::gamedata::cached();
        if cached_gd.is_none() && self.has_dota() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let gem_items = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let palette: &[crate::gems::GemColor] = cached_gd
            .as_deref()
            .map(|gd| gd.gem_palette.as_slice())
            .unwrap_or(&[]);
        let hero_npcs: std::collections::HashSet<String> = cached_gd
            .as_deref()
            .map(|gd| {
                hero_names
                    .iter()
                    .filter_map(|h| gd.npcs.get(&crate::schema::norm(h)))
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let mut seen_kin_ids = std::collections::HashSet::new();
        let hero_kinetics: Vec<&crate::gems::KineticGem> = match cached_gd.as_deref() {
            Some(gd) if !hero_npcs.is_empty() => gd
                .kinetic_gems
                .iter()
                .filter(|k| hero_npcs.contains(&k.npc) && seen_kin_ids.insert(k.id))
                .collect(),
            _ => Vec::new(),
        };
        let all_ethereals: &[crate::gems::EtherealGem] = cached_gd
            .as_deref()
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);

        let profile = self.active_profile();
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
        let cur_kinetics = collect_active_kinetics(profile, &self.catalog, &target_id, &hero_name);
        let cur_ethereal = profile
            .ethereal_gems
            .get(&target_id)
            .or_else(|| {
                skin_opt
                    .as_ref()
                    .and_then(|s| profile.ethereal_gems.get(&s.name))
            })
            .cloned();

        let mut active_tab = self.modals.gem_tab;
        if active_tab == GemTab::Prismatic && prismatic_item_id.is_none() {
            active_tab = GemTab::Ethereal;
        }
        if active_tab == GemTab::Kinetic && hero_kinetics.is_empty() {
            active_tab = GemTab::Ethereal;
        }
        self.modals.gem_tab = active_tab;

        let title = gem_dialog_title(
            skin_opt.as_ref(),
            parsed_hero_key.as_ref(),
            &hero_name,
            is_hero_ctx,
        );
        let screen = ctx.screen_rect();
        let default_pos = egui::pos2(
            (screen.center().x - 330.0).max(screen.min.x + 12.0),
            (screen.center().y - 280.0).max(screen.min.y + 12.0),
        );

        let mut open = true;
        let mut actions = GemDialogActions::default();
        let view = GemDialogView {
            target_id: &target_id,
            active_tab,
            gem_tex: gem_tex.as_ref(),
            palette,
            hero_kinetics: &hero_kinetics,
            all_ethereals,
            prismatic_item_id: prismatic_item_id.as_deref(),
            cur_prismatic: cur_prismatic.as_deref(),
            cur_kinetics: &cur_kinetics,
            cur_ethereal: cur_ethereal.as_ref(),
        };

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
                    let msg = if !self.has_dota() {
                        crate::tr!(
                            "Укажите путь к Dota 2 в настройках, чтобы загрузить список самоцветов.",
                            "Set the Dota 2 path in settings to load gems from the game."
                        )
                    } else {
                        crate::tr!(
                            "Загрузка данных самоцветов из игры…",
                            "Loading gem data from game…"
                        )
                    };
                    ui.label(egui::RichText::new(msg).size(13.0).color(theme::TEXT_DIM));
                    return;
                }

                draw_socket_cards(ui, &view, &mut actions);
                ui.add_space(10.0);

                if active_tab == GemTab::Ethereal {
                    draw_ethereal_tint_strip(ui, &view, &mut actions);
                }

                draw_gem_search_bar(ui, active_tab, &mut self.modals.gem_search);
                ui.add_space(8.0);

                let q = self.modals.gem_search.trim().to_lowercase();
                let avail = ui.available_width() - 8.0;
                match active_tab {
                    GemTab::Prismatic => draw_prismatic_tab(ui, &view, &q, avail, &mut actions),
                    GemTab::Kinetic => draw_kinetic_tab(ui, &view, &q, avail, &mut actions),
                    GemTab::Ethereal => draw_ethereal_tab(ui, &view, &q, avail, &mut actions),
                }
            });

        self.apply_gem_dialog_actions(
            actions,
            &target_id,
            &hero_name,
            prismatic_item_id.as_deref(),
            open,
        );
    }

    fn apply_gem_dialog_actions(
        &mut self,
        actions: GemDialogActions,
        target_id: &str,
        hero_name: &str,
        prismatic_item_id: Option<&str>,
        open: bool,
    ) {
        if let Some(t) = actions.next_tab {
            self.modals.gem_tab = t;
            self.modals.gem_search.clear();
        }
        if let Some(choice) = actions.pick_prismatic {
            if let Some(pid) = prismatic_item_id {
                self.set_gem(pid, choice.as_deref());
            }
        }
        if let Some(kid) = actions.toggle_kinetic {
            self.toggle_kinetic_gem(target_id, hero_name, kid);
        }
        if actions.clear_kinetics {
            self.clear_kinetic_gems(target_id, hero_name);
        }
        if let Some(choice) = actions.pick_ethereal {
            self.set_ethereal_gem(target_id, choice);
        }
        if let Some(col_choice) = actions.pick_ethereal_color {
            self.set_ethereal_color(target_id, col_choice);
        }
        if !open {
            self.modals.active = None;
        }
    }
}

fn collect_active_kinetics(
    profile: &crate::config::Profile,
    catalog: &Catalog,
    target_id: &str,
    hero_name: &str,
) -> Vec<u32> {
    let active =
        crate::profile_ops::active_kinetic_keys(profile, catalog, Some(target_id), hero_name);
    let mut cur = Vec::new();
    for (key, ids) in &profile.kinetic_gems {
        if active.contains(key) {
            for &id in ids {
                if !cur.contains(&id) {
                    cur.push(id);
                }
            }
        }
    }
    cur
}

fn gem_dialog_title(
    skin: Option<&Skin>,
    parsed_hero_key: Option<&(String, Option<String>)>,
    hero_name: &str,
    is_hero_ctx: bool,
) -> String {
    if let Some(s) = skin {
        crate::trf!("Самоцветы — {}", "Gems — {}", s.name)
    } else if let Some((h, Some(slot))) = parsed_hero_key {
        crate::trf!(
            "Самоцветы — {h}: {}",
            "Gems — {h}: {}",
            catalog::slot_label(slot)
        )
    } else if is_hero_ctx {
        crate::trf!("Самоцветы — {}", "Gems — {}", hero_name)
    } else {
        crate::tr!("Самоцветы", "Gems").to_string()
    }
}

fn draw_socket_cards(ui: &mut egui::Ui, v: &GemDialogView<'_>, out: &mut GemDialogActions) {
    let mut socket_kinds = Vec::new();
    if v.prismatic_item_id.is_some() {
        socket_kinds.push(GemTab::Prismatic);
    }
    socket_kinds.push(GemTab::Ethereal);
    if !v.hero_kinetics.is_empty() {
        socket_kinds.push(GemTab::Kinetic);
    }
    let gap = 8.0f32;
    let sock_w = (ui.available_width() - gap * (socket_kinds.len().saturating_sub(1) as f32))
        / socket_kinds.len().max(1) as f32;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for &kind in &socket_kinds {
            let selected = v.active_tab == kind;
            match kind {
                GemTab::Prismatic => {
                    let gc = v.cur_prismatic.and_then(|n| {
                        v.palette
                            .iter()
                            .find(|c| c.name.eq_ignore_ascii_case(n.trim()))
                    });
                    let value = gc
                        .map(|c| c.label.as_str())
                        .unwrap_or(crate::tr!("По умолчанию", "Default"));
                    let (clicked, cleared) = gem_socket_card(
                        ui,
                        &GemSocketCard {
                            title: crate::tr!("Призматический", "Prismatic"),
                            value,
                            icon: SocketCardIcon::Prismatic(v.color_tex(), gc.map(|c| c.rgb)),
                            accent_rgb: gc.map(|c| c.rgb),
                            selected,
                            can_clear: v.cur_prismatic.is_some(),
                            w: sock_w,
                        },
                    );
                    if cleared {
                        out.pick_prismatic = Some(None);
                    } else if clicked {
                        out.next_tab = Some(GemTab::Prismatic);
                    }
                }
                GemTab::Ethereal => {
                    let eth = v
                        .cur_ethereal
                        .and_then(|p| v.all_ethereals.iter().find(|e| e.id == p.effect));
                    let rgb = eth.map(|e| {
                        crate::gems::ethereal_rgb(
                            e,
                            v.cur_ethereal.and_then(|p| p.color.as_deref()),
                            v.palette,
                        )
                        .unwrap_or([0x88, 0xD4, 0xFF])
                    });
                    let value = eth
                        .map(|e| e.label())
                        .unwrap_or(crate::tr!("Пусто", "Empty"));
                    let icon = if v.cur_ethereal.is_some() {
                        v.ethereal_tex()
                    } else {
                        v.empty_stat_tex().or_else(|| v.ethereal_tex())
                    };
                    let (clicked, cleared) = gem_socket_card(
                        ui,
                        &GemSocketCard {
                            title: crate::tr!("Потусторонний", "Ethereal"),
                            value,
                            icon: SocketCardIcon::Plain(icon),
                            accent_rgb: rgb,
                            selected,
                            can_clear: v.cur_ethereal.is_some(),
                            w: sock_w,
                        },
                    );
                    if cleared {
                        out.pick_ethereal = Some(None);
                    } else if clicked {
                        out.next_tab = Some(GemTab::Ethereal);
                    }
                }
                GemTab::Kinetic => {
                    let value = if v.cur_kinetics.is_empty() {
                        crate::tr!("Пусто", "Empty").to_string()
                    } else if v.cur_kinetics.len() == 1 {
                        v.hero_kinetics
                            .iter()
                            .find(|k| k.id == v.cur_kinetics[0])
                            .map(|k| k.label().to_string())
                            .unwrap_or_else(|| "1".to_string())
                    } else {
                        crate::trf!("Выбрано: {}", "Active: {}", v.cur_kinetics.len())
                    };
                    let icon = if !v.cur_kinetics.is_empty() {
                        v.kinetic_tex()
                    } else {
                        v.empty_stat_tex().or_else(|| v.kinetic_tex())
                    };
                    let (clicked, cleared) = gem_socket_card(
                        ui,
                        &GemSocketCard {
                            title: crate::tr!("Кинетические", "Kinetic"),
                            value: &value,
                            icon: SocketCardIcon::Plain(icon),
                            accent_rgb: (!v.cur_kinetics.is_empty()).then_some([0xD4, 0xA8, 0x6A]),
                            selected,
                            can_clear: !v.cur_kinetics.is_empty(),
                            w: sock_w,
                        },
                    );
                    if cleared {
                        out.clear_kinetics = true;
                    } else if clicked {
                        out.next_tab = Some(GemTab::Kinetic);
                    }
                }
            }
        }
    });
}

fn draw_ethereal_tint_strip(ui: &mut egui::Ui, v: &GemDialogView<'_>, out: &mut GemDialogActions) {
    let selected_eth = v
        .cur_ethereal
        .and_then(|p| v.all_ethereals.iter().find(|e| e.id == p.effect));
    let Some(eth) = selected_eth.filter(|e| e.colorable) else {
        return;
    };
    let cur_col = v.cur_ethereal.and_then(|p| p.color.as_deref());
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(crate::tr!("Цвет эффекта:", "Effect color:"))
                .size(12.0)
                .color(theme::TEXT_DIM),
        );
        egui::ScrollArea::horizontal()
            .id_salt(("ethereal_swatch_strip", v.target_id))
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
                        out.pick_ethereal_color = Some(None);
                    }
                    for c in v.palette {
                        let is_cur = cur_col.is_some_and(|n| n.eq_ignore_ascii_case(&c.name));
                        if color_swatch_dot(ui, c.rgb, is_cur, &c.label).clicked() {
                            out.pick_ethereal_color = Some(Some(c.name.clone()));
                        }
                    }
                });
            });
    });
    ui.add_space(8.0);
}

fn draw_gem_search_bar(ui: &mut egui::Ui, active_tab: GemTab, search: &mut String) {
    ui.horizontal(|ui| {
        let hint = match active_tab {
            GemTab::Prismatic => crate::tr!("Поиск цвета…", "Search color…"),
            GemTab::Kinetic => crate::tr!("Поиск кинетического самоцвета…", "Search kinetic gem…"),
            GemTab::Ethereal => crate::tr!("Поиск эффекта…", "Search effect…"),
        };
        ui.add(
            egui::TextEdit::singleline(search)
                .hint_text(hint)
                .desired_width(280.0)
                .margin(egui::Margin::symmetric(10.0, 6.0)),
        );
        if !search.is_empty()
            && theme::icon_button_ex(
                ui,
                Icon::Close,
                26.0,
                theme::TEXT_DIM,
                crate::tr!("Очистить", "Clear"),
            )
            .clicked()
        {
            search.clear();
        }
    });
}

fn draw_prismatic_tab(
    ui: &mut egui::Ui,
    v: &GemDialogView<'_>,
    q: &str,
    avail: f32,
    out: &mut GemDialogActions,
) {
    let gap = 8.0f32;
    let filtered: Vec<&crate::gems::GemColor> = v
        .palette
        .iter()
        .filter(|c| {
            q.is_empty()
                || c.label.to_lowercase().contains(q)
                || c.name.to_lowercase().contains(q)
                || c.hex.to_lowercase().contains(q)
        })
        .collect();
    let cols = (((avail + gap) / (190.0 + gap)).floor() as usize).max(1);
    let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
    egui::ScrollArea::vertical()
        .id_salt(("gem_picker_prismatic", v.target_id))
        .max_height(370.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if q.is_empty() {
                if gem_color_tile(
                    ui,
                    &GemTile {
                        label: crate::tr!("По умолчанию", "Default"),
                        sub: crate::tr!("Оригинальный цвет", "Original color"),
                        active: v.cur_prismatic.is_none(),
                        w: avail,
                        h: 44.0,
                    },
                    None,
                    v.color_tex(),
                )
                .clicked()
                {
                    out.pick_prismatic = Some(None);
                }
                ui.add_space(8.0);
            }
            if filtered.is_empty() {
                ui.label(
                    egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found"))
                        .size(12.5)
                        .color(theme::TEXT_FAINT),
                );
                return;
            }
            for row in filtered.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for c in row {
                        let active = v
                            .cur_prismatic
                            .is_some_and(|cur| cur.eq_ignore_ascii_case(&c.name));
                        let hex_txt = format!("#{}", c.hex);
                        if gem_color_tile(
                            ui,
                            &GemTile {
                                label: &c.label,
                                sub: &hex_txt,
                                active,
                                w: cell_w,
                                h: 48.0,
                            },
                            Some(c.rgb),
                            v.color_tex(),
                        )
                        .clicked()
                        {
                            out.pick_prismatic = Some(Some(c.name.clone()));
                        }
                    }
                });
                ui.add_space(gap);
            }
        });
}

fn draw_kinetic_tab(
    ui: &mut egui::Ui,
    v: &GemDialogView<'_>,
    q: &str,
    avail: f32,
    out: &mut GemDialogActions,
) {
    let gap = 8.0f32;
    let filtered: Vec<&crate::gems::KineticGem> = v
        .hero_kinetics
        .iter()
        .copied()
        .filter(|k| {
            q.is_empty()
                || k.label().to_lowercase().contains(q)
                || k.label_en.to_lowercase().contains(q)
                || k.name.to_lowercase().contains(q)
        })
        .collect();
    let cols = (((avail + gap) / (250.0 + gap)).floor() as usize).max(1);
    let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
    egui::ScrollArea::vertical()
        .id_salt(("gem_picker_kinetic", v.target_id))
        .max_height(370.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if filtered.is_empty() {
                ui.label(
                    egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found"))
                        .size(12.5)
                        .color(theme::TEXT_FAINT),
                );
                return;
            }
            for row in filtered.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for k in row {
                        let active = v.cur_kinetics.contains(&k.id);
                        let mut tags = Vec::new();
                        if k.has_activity() {
                            tags.push(crate::tr!("Анимации", "Animations"));
                        }
                        if k.has_particle() {
                            tags.push(crate::tr!("Эффекты", "Effects"));
                        }
                        if k.has_ability_icon() {
                            tags.push(crate::tr!("Иконка", "Icon"));
                        }
                        let sub = tags.join(" · ");
                        if gem_socket_tile(
                            ui,
                            &GemTile {
                                label: k.label(),
                                sub: &sub,
                                active,
                                w: cell_w,
                                h: 52.0,
                            },
                            v.kinetic_tex(),
                            Some([0xD4, 0xA8, 0x6A]),
                        )
                        .clicked()
                        {
                            out.toggle_kinetic = Some(k.id);
                        }
                    }
                });
                ui.add_space(gap);
            }
        });
}

fn draw_ethereal_tab(
    ui: &mut egui::Ui,
    v: &GemDialogView<'_>,
    q: &str,
    avail: f32,
    out: &mut GemDialogActions,
) {
    let gap = 8.0f32;
    let filtered: Vec<&crate::gems::EtherealGem> = v
        .all_ethereals
        .iter()
        .filter(|e| {
            q.is_empty()
                || e.label().to_lowercase().contains(q)
                || e.label_en.to_lowercase().contains(q)
                || e.system.to_lowercase().contains(q)
        })
        .collect();
    let seasonal: Vec<&crate::gems::EtherealGem> =
        filtered.iter().copied().filter(|e| e.seasonal).collect();
    let classic: Vec<&crate::gems::EtherealGem> =
        filtered.iter().copied().filter(|e| !e.seasonal).collect();
    let cols = (((avail + gap) / (196.0 + gap)).floor() as usize).max(1);
    let cell_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
    egui::ScrollArea::vertical()
        .id_salt(("gem_picker_ethereal", v.target_id))
        .max_height(370.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if filtered.is_empty() {
                ui.label(
                    egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found"))
                        .size(12.5)
                        .color(theme::TEXT_FAINT),
                );
                return;
            }
            if !seasonal.is_empty() {
                theme::caption(ui, crate::tr!("Необычные эффекты", "Unusual effects"));
                ui.add_space(4.0);
                for row in seasonal.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for e in row {
                            let active = v.cur_ethereal.is_some_and(|p| p.effect == e.id);
                            if gem_socket_tile(
                                ui,
                                &GemTile {
                                    label: e.label(),
                                    sub: crate::tr!("Необычный", "Unusual"),
                                    active,
                                    w: cell_w,
                                    h: 52.0,
                                },
                                v.ethereal_tex(),
                                Some([0x88, 0xD4, 0xFF]),
                            )
                            .clicked()
                            {
                                out.pick_ethereal = Some(if active { None } else { Some(e.id) });
                            }
                        }
                    });
                    ui.add_space(gap);
                }
                ui.add_space(6.0);
            }
            if !classic.is_empty() {
                theme::caption(
                    ui,
                    crate::tr!("Классические потусторонние", "Classic ethereal"),
                );
                ui.add_space(4.0);
                for row in classic.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for e in row {
                            let active = v.cur_ethereal.is_some_and(|p| p.effect == e.id);
                            let dot = if active {
                                crate::gems::ethereal_rgb(
                                    e,
                                    v.cur_ethereal.and_then(|p| p.color.as_deref()),
                                    v.palette,
                                )
                            } else {
                                e.default_color
                            };
                            let sub = if e.colorable {
                                crate::tr!("Смена цвета", "Tintable")
                            } else {
                                crate::tr!("Эффект", "Effect")
                            };
                            if gem_socket_tile(
                                ui,
                                &GemTile {
                                    label: e.label(),
                                    sub,
                                    active,
                                    w: cell_w,
                                    h: 52.0,
                                },
                                v.ethereal_tex(),
                                dot,
                            )
                            .clicked()
                            {
                                out.pick_ethereal = Some(if active { None } else { Some(e.id) });
                            }
                        }
                    });
                    ui.add_space(gap);
                }
            }
        });
}
