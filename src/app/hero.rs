//! "Heroes" tab: pick a hero, see its slots like the in-game armory, and choose
//! an item per slot for the active preset.

use super::*;

const TILE_W: f32 = 128.0;
const TILE_H: f32 = 104.0;
const HERO_W: f32 = 150.0;
const HERO_H: f32 = 100.0;
const GAP: f32 = 12.0;

fn draw_ability_group(ui: &mut egui::Ui,icons: &mut crate::icons::IconLoader,
    abilities: &[crate::ability_fx::HeroAbility],innate: bool,title: &str) {
    let list:Vec<_>=abilities.iter().filter(|a|a.innate==innate).collect();
    if list.is_empty() {return;}
    let width=(list.len() as f32*44.0-6.0).max(96.0).min(ui.max_rect().width());
    ui.allocate_ui_with_layout(egui::vec2(width,56.0),egui::Layout::top_down(egui::Align::Min),|ui| {
        theme::caption(ui,title);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing=egui::vec2(6.0,6.0);
            for ability in list {
                let key=format!("ability:{}",ability.icon);
                let texture=icons.get(&key,Some(&ability.icon),None);
                let (rect,response)=ui.allocate_exact_size(egui::vec2(38.0,38.0),Sense::hover());
                let h = ui.ctx().animate_bool_with_time(response.id.with("h"), response.hovered(), 0.1);
                let r = Rounding::same(6.0);
                ui.painter().rect_filled(rect,r,theme::SURFACE_HI);
                if let Some(texture)=texture {
                    egui::Image::new(egui::load::SizedTexture::new(texture.id(),rect.size()))
                        .rounding(r)
                        .tint(theme::lerp_color(Color32::from_gray(232), Color32::WHITE, h))
                        .paint_at(ui,rect);
                }
                let border = theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, h);
                ui.painter().rect_stroke(rect,r,Stroke::new(1.0 + 0.5 * h,border));
                response.on_hover_text(ability.label());
            }
        });
    });
}

/// Display order of slots; unknown slots go last, persona variants after their base.
const SLOT_ORDER: &[&str] = &[
    "weapon", "offhand_weapon", "weapon2", "head", "shoulder", "arms", "armor", "back", "belt",
    "neck", "legs", "tail", "gloves", "mount", "summon", "misc", "body_head", "costume",
    "shapeshift", "hero_base", "ability1", "ability2", "ability3", "ability4", "ability_ultimate",
    "ambient_effects", "taunt", "voice", "persona_selector",
    // general (not hero) slots
    "courier", "ward", "terrain", "weather", "river_vial", "emblem", "hud_skin", "cursor_pack", "announcer",
    "mega_kills", "music", "loading_screen", "versus_screen", "teleport_effect", "streak_effect",
    "map_effect", "multikill_banner", "heroic_statue", "pet_effigy", "radiant_creeps",
    "dire_creeps", "radiant_siege_creeps", "dire_siege_creeps", "radiant_towers", "dire_towers",
    "roshan", "tormentor",
];

/// The "Sets" tile's key among the slots.
const SETS: &str = "__sets";
/// The "Ability Effects" tile's key among the slots.
const ABILITY_FX: &str = "__ability_fx";

pub(super) fn slot_rank(slot: &str) -> (usize, usize, String) {
    let (base, persona) = match slot.strip_suffix("_persona_1") {
        Some(b) => (b, 1),
        None => (slot, 0),
    };
    let pos = SLOT_ORDER.iter().position(|s| *s == base).unwrap_or(SLOT_ORDER.len());
    (persona, pos, slot.to_string())
}

use crate::catalog::is_persona_slot;

/// Slot caption without the "(persona)" suffix — the tab already says it.
fn tile_label(slot: &str) -> String {
    if slot == SETS {
        return crate::tr!("Наборы", "Sets").to_string();
    }
    if slot == ABILITY_FX {
        return crate::tr!("Эффекты способностей", "Ability Effects").to_string();
    }
    match slot.strip_suffix("_persona_1") {
        Some(base) => catalog::slot_label(base),
        None if slot == "persona_selector" => crate::tr!("Персона", "Persona").to_string(),
        None => catalog::slot_label(slot),
    }
}

fn show_virtual_rows(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    row_h: f32,
    total_rows: usize,
    mut add_row: impl FnMut(&mut egui::Ui, usize),
) {
    if total_rows == 0 || row_h <= 0.0 {
        return;
    }
    ui.push_id(id_salt, |ui| {
        let prev_spacing_y = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        let top_y = ui.cursor().top();
        let clip = ui.clip_rect();
        let total_h = total_rows as f32 * row_h;
        if clip.max.y < top_y - row_h || clip.min.y > top_y + total_h + row_h {
            ui.allocate_space(egui::vec2(ui.available_width().max(0.0), total_h));
            ui.spacing_mut().item_spacing.y = prev_spacing_y;
            return;
        }
        let min_row = (((clip.min.y - top_y) / row_h).floor().max(0.0) as usize).min(total_rows);
        let max_row = (((clip.max.y - top_y) / row_h).ceil().max(0.0) as usize).min(total_rows);
        let start = min_row.saturating_sub(1);
        let end = (max_row + 1).min(total_rows);
        if start > 0 {
            ui.allocate_space(egui::vec2(ui.available_width().max(0.0), start as f32 * row_h));
            ui.skip_ahead_auto_ids(start - 1);
        }
        for row_idx in start..end {
            ui.push_id(row_idx, |ui| add_row(ui, row_idx));
        }
        if end < total_rows {
            ui.allocate_space(egui::vec2(ui.available_width().max(0.0), (total_rows - end) as f32 * row_h));
        }
        ui.spacing_mut().item_spacing.y = prev_spacing_y;
    });
}

fn hero_title(hero: &str) -> &str {
    if hero == NO_HERO {
        crate::tr!("Общее", "General")
    } else {
        hero
    }
}

impl LauncherApp {
    pub(super) fn heroes_central(&mut self, ctx: &egui::Context, gl: Option<&Arc<eframe::glow::Context>>) {
        self.icons.begin_frame(ctx);
        if self.filters.hero.is_empty() {
            self.hero_picker(ctx);
        } else {
            let hero = self.filters.hero.clone();
            self.hero_slots(ctx, &hero, gl);
        }
    }

    // ------------------------------------------------------------ hero grid

    fn hero_picker(&mut self, ctx: &egui::Context) {
        let active_idx = self.active_index();
        let cache_key = (self.catalog_rev, self.store_rev, active_idx);
        if self.hero_picker_cache.as_ref().map(|(k, _)| *k) != Some(cache_key) {
            let profile = profile_at(&self.profiles, active_idx);
            let selected: std::collections::HashSet<&str> =
                profile.skins.iter().map(String::as_str).collect();
            let active_ab_fx = &profile.ability_effects;
            let active_persona_items = &profile.persona_items;
            // hero -> (portrait, item count, equipped count); portraits come from single-hero items
            let mut heroes: std::collections::BTreeMap<String, (Option<String>, usize, usize)> =
                Default::default();
            let mut general = (0usize, 0usize);
            for skin in &self.catalog.skins {
                let eq = usize::from(selected.contains(skin.id.as_str()));
                if skin.is_general() {
                    general.0 += 1;
                    general.1 += eq;
                    continue;
                }
                let names = skin.hero_names();
                for h in &names {
                    let entry = heroes.entry(h.to_string()).or_default();
                    entry.1 += 1;
                    entry.2 += eq;
                    if entry.0.is_none() && names.len() == 1 {
                        entry.0 = skin.preview.clone();
                    }
                }
            }
            for key in active_ab_fx.keys().chain(active_persona_items.keys()) {
                if let Some((h, _)) = key.rsplit_once('|') {
                    if let Some(entry) = heroes.get_mut(h) {
                        entry.2 += 1;
                    }
                }
            }
            let mut tiles: Vec<(String, Option<String>, usize, usize)> = Vec::with_capacity(heroes.len() + 1);
            if general.0 > 0 {
                tiles.push((NO_HERO.to_string(), None, general.0, general.1));
            }
            tiles.extend(heroes.into_iter().map(|(h, (p, n, eq))| (h, p, n, eq)));
            let equipped_heroes = tiles.iter().filter(|(_, _, _, eq)| *eq > 0).count();
            self.hero_picker_cache = Some((cache_key, HeroPickerCache { tiles, equipped_heroes }));
        }
        let only_equipped = self.heroes_only_equipped;

        // type-to-find: letters typed while no text field has the keyboard light up
        // the heroes whose names fit and dim the rest; Backspace takes a letter back,
        // Esc clears, Enter opens the first one. The letters fade after a moment.
        const TYPED_FOR: Duration = Duration::from_millis(3000);
        if !self.hero_typed.is_empty() && self.hero_typed_at.elapsed() > TYPED_FOR {
            self.hero_typed.clear();
        }
        let mut typed_changed = false;
        let mut open_typed = false;
        if ctx.memory(|m| m.focused().is_none()) {
            let events = ctx.input(|i| i.events.clone());
            for e in events {
                match e {
                    egui::Event::Text(t) => {
                        let t: String = t.chars().filter(|c| !c.is_control()).collect();
                        if !t.is_empty() && !(self.hero_typed.is_empty() && t.trim().is_empty()) {
                            self.hero_typed.push_str(&t);
                            typed_changed = true;
                        }
                    }
                    egui::Event::Key { key: egui::Key::Backspace, pressed: true, .. } if !self.hero_typed.is_empty() => {
                        self.hero_typed.pop();
                        typed_changed = true;
                    }
                    egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } if !self.hero_typed.is_empty() => {
                        self.hero_typed.clear();
                        typed_changed = true;
                    }
                    egui::Event::Key { key: egui::Key::Enter, pressed: true, .. } => open_typed = true,
                    _ => {}
                }
            }
        }
        if typed_changed {
            self.hero_typed_at = Instant::now();
        }
        let typed = self.hero_typed.to_lowercase();
        let cached_picker = &self.hero_picker_cache.as_ref().expect("populated above").1;
        let equipped_heroes = cached_picker.equipped_heroes;
        let visible_tiles: Vec<&(String, Option<String>, usize, usize)> = cached_picker
            .tiles
            .iter()
            .filter(|(_, _, _, eq)| !only_equipped || *eq > 0)
            .collect();
        // the names that start so; else those with a word that does; else any that hold it
        let matches: Vec<usize> = if typed.is_empty() {
            Vec::new()
        } else {
            let names: Vec<String> = visible_tiles.iter().map(|t| hero_title(&t.0).to_lowercase()).collect();
            let pick = |f: &dyn Fn(&str) -> bool| (0..names.len()).filter(|&i| f(&names[i])).collect::<Vec<_>>();
            let starts = pick(&|n| n.starts_with(&typed));
            let words = if starts.is_empty() { pick(&|n| n.split([' ', '-']).any(|w| w.starts_with(&typed))) } else { starts };
            if words.is_empty() { pick(&|n| n.contains(&typed)) } else { words }
        };
        let matched = matches.first().copied();
        // the letters stay a moment, then fade out
        let shown = self.hero_typed_at.elapsed().as_secs_f32();
        let fade = 1.0 - ((shown - 1.5) / 1.5).clamp(0.0, 1.0);
        if !self.hero_typed.is_empty() {
            // Avoid spinning at monitor refresh rate while opacity is still solid (first 1.5 s).
            if shown < 1.5 {
                ctx.request_repaint_after(Duration::from_secs_f32((1.5 - shown).max(0.016)));
            } else {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
        }
        let typed_text = self.hero_typed.clone();

        let mut picked: Option<String> = None;
        let mut clear_from_grid: Option<String> = None;
        let mut toggle_only_equipped = false;
        if open_typed {
            if let Some(i) = matched {
                picked = Some(visible_tiles[i].0.clone());
            }
        }
        let assets = &self.assets;
        let icons = &mut self.icons;

        content_panel(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(crate::tr!("Выберите героя", "Choose a hero"))
                        .font(bold_font(20.0))
                        .color(theme::TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(8.0);
                    if theme::toggle_chip(
                        ui,
                        Icon::Check,
                        crate::tr!("С предметами", "Customized"),
                        equipped_heroes,
                        only_equipped,
                        theme::EQUIPPED,
                    )
                    .on_hover_text(crate::tr!(
                        "Показать только героев с выбранными предметами в этом пресете",
                        "Show only heroes with selected items in this preset"
                    ))
                    .clicked()
                    {
                        toggle_only_equipped = true;
                    }
                });
            });
            ui.add_space(12.0);
            if visible_tiles.is_empty() {
                let hint = if only_equipped && equipped_heroes == 0 {
                    crate::tr!("В этом пресете пока не выбрано ни одного предмета", "No items selected in this preset yet")
                } else {
                    crate::tr!("Попробуйте другое имя или сбросьте фильтр", "Try another name or reset the filter")
                };
                nothing_found(ui, hint);
                return;
            }

            let avail = ui.available_width() - 8.0;
            let cols = (((avail + GAP) / (HERO_W + GAP)).floor() as usize).max(1);
            let w = (avail - GAP * (cols as f32 - 1.0)) / cols as f32;
            let rows = visible_tiles.len().div_ceil(cols);
            let panel = ui.max_rect();
            let pitch = HERO_H + GAP;
            let mut scroll = egui::ScrollArea::vertical().id_salt("hero_picker_page").auto_shrink([false, false]);
            if typed_changed {
                if let Some(i) = matched {
                    // the found hero's row near the top
                    scroll = scroll.vertical_scroll_offset(((i / cols) as f32 - 0.5).max(0.0) * pitch);
                }
            }
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                scroll.show_rows(ui, pitch, rows, |ui, range| {
                    for row in range {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for (k, (hero, portrait, count, eq)) in
                                visible_tiles[row * cols..((row + 1) * cols).min(visible_tiles.len())]
                                    .iter()
                                    .copied()
                                    .enumerate()
                            {
                                let key = format!("hero:{hero}");
                                let tex = icons.get(&key, None, portrait.as_deref().map(|p| assets.join(p)));
                                let mark = (!typed.is_empty()).then(|| matches.contains(&(row * cols + k)));
                                let resp = hero_tile(ui, w, hero_title(hero), *count, tex.as_ref(), hero == NO_HERO, mark);
                                if *eq > 0 {
                                    resp.context_menu(|ui| {
                                        ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
                                        let lbl = crate::trf!("Снять всё с героя ({eq})", "Remove all from hero ({eq})");
                                        if ui.button(lbl).clicked() {
                                            clear_from_grid = Some(hero.clone());
                                            ui.close_menu();
                                        }
                                    });
                                }
                                if resp.clicked() {
                                    picked = Some(hero.clone());
                                }
                            }
                        });
                        ui.add_space(GAP);
                    }
                });
            });

            if !typed_text.is_empty() {
                typed_overlay(ui.ctx(), panel, &typed_text, fade);
            }
        });
        if toggle_only_equipped {
            self.heroes_only_equipped = !self.heroes_only_equipped;
        }
        if !typed_text.is_empty() && picked.is_some() {
            self.hero_typed.clear();
        }

        if let Some(h) = clear_from_grid {
            self.clear_hero_items(&h);
        }
        if let Some(h) = picked {
            self.filters.hero = h;
            self.hero_slot = None;
        }
    }

    /// Removes every selected item, style and prismatic gem of `hero` from the active preset.
    fn clear_hero_items(&mut self, hero: &str) {
        let items: Vec<(String, String)> = self
            .catalog
            .skins_for_hero(hero)
            .into_iter()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        let id_set: std::collections::HashSet<&str> = items.iter().map(|(id, _)| id.as_str()).collect();
        let Some(removed) = self.mutate_active_atomic(|profile, _| {
            let before = profile.skins.len();
            profile.skins.retain(|id| !id_set.contains(id.as_str()));
            let removed = before.saturating_sub(profile.skins.len());
            for (id, name) in &items {
                profile.styles.remove(name);
                profile.styles.remove(id);
                profile.gems.remove(name);
                profile.gems.remove(id);
                profile.kinetic_gems.remove(name);
                profile.kinetic_gems.remove(id);
                profile.ethereal_gems.remove(name);
                profile.ethereal_gems.remove(id);
            }
            if hero != NO_HERO {
                profile.gems.remove(hero);
                profile.kinetic_gems.retain(|k, _| {
                    !crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero)
                });
                profile.ethereal_gems.retain(|k, _| {
                    !crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero)
                });
                let prefix = format!("{hero}|");
                profile.ability_effects.retain(|k, _| !k.starts_with(&prefix));
                profile.persona_items.retain(|k, _| !k.starts_with(&prefix));
            }
            (removed, true)
        }) else {
            return;
        };
        self.set_status(
            StatusKind::Ok,
            crate::trf!(
                "С героя {} сняты все предметы ({removed})",
                "Removed all items from {} ({removed})",
                hero_title(hero)
            ),
        );
    }

    // ------------------------------------------------------------ hero slots

    fn hero_slots(&mut self, ctx: &egui::Context, hero: &str, gl: Option<&Arc<eframe::glow::Context>>) {
        let gem_textures = self.ensure_gem_textures(ctx);
        let active_idx = self.active_index();
        let rarity = self.filters.rarity.clone();
        let sort = self.filters.sort;
        let cached_gd = crate::gamedata::cached();
        let gd_id = cached_gd.as_ref().map_or(0, |gd| Arc::as_ptr(gd) as usize);

        // Cache hero/slot bucketing so 60-144 FPS frames do not re-scan or re-sort slots.
        let slots_key = HeroSlotsKey {
            hero: hero.to_string(),
            persona: self.hero_persona,
            catalog_rev: self.catalog_rev,
            gd_id,
        };
        if self.hero_slots_cache.as_ref().map(|(k, _)| k) != Some(&slots_key) {
            let all_indices = self.catalog.hero_skin_indices(hero);
            let has_persona = all_indices
                .iter()
                .filter_map(|&i| self.catalog.skins.get(i))
                .any(|s| is_persona_slot(&s.slot));
            let persona = has_persona && self.hero_persona;
            let skin_indices: Vec<usize> = all_indices
                .iter()
                .copied()
                .filter(|&i| self.catalog.skins.get(i).is_some_and(|s| is_persona_slot(&s.slot) == persona))
                .collect();
            let persona_name = all_indices
                .iter()
                .filter_map(|&i| self.catalog.skins.get(i))
                .find(|s| s.slot == "persona_selector")
                .map(|s| s.name.clone());
            let portrait = skin_indices
                .iter()
                .filter_map(|&i| self.catalog.skins.get(i))
                .find(|s| s.hero_names().len() == 1)
                .or_else(|| {
                    all_indices
                        .iter()
                        .filter_map(|&i| self.catalog.skins.get(i))
                        .find(|s| s.hero_names().len() == 1)
                })
                .and_then(|s| s.preview.clone());

            let persona_rules: std::collections::BTreeMap<String, Vec<crate::gamedata::SlotEquipRule>> =
                if persona && hero != NO_HERO {
                    if let Some(gd) = cached_gd.as_deref() {
                        if let Some(npc) = gd.npcs.get(&crate::schema::norm(hero)) {
                            let npc = npc.to_ascii_lowercase();
                            gd.persona_slot_rules
                                .iter()
                                .filter(|((n, _), _)| *n == npc)
                                .map(|((_, slot), rules)| (slot.clone(), rules.clone()))
                                .collect()
                        } else {
                            Default::default()
                        }
                    } else {
                        Default::default()
                    }
                } else {
                    Default::default()
                };

            let mut slot_indices: std::collections::HashMap<String, Vec<usize>> = Default::default();
            for &i in &skin_indices {
                if let Some(s) = self.catalog.skins.get(i) {
                    if !s.slot.is_empty() {
                        slot_indices.entry(s.slot.clone()).or_default().push(i);
                    }
                }
            }
            for (pslot, rules) in &persona_rules {
                let entry = slot_indices.entry(pslot.clone()).or_default();
                for &i in &all_indices {
                    let Some(s) = self.catalog.skins.get(i) else { continue };
                    if is_persona_slot(&s.slot) {
                        continue;
                    }
                    if rules.iter().any(|r| r.allows(&s.slot, s.index))
                        && !entry.iter().any(|&ei| self.catalog.skins.get(ei).is_some_and(|x| x.id == s.id))
                    {
                        entry.push(i);
                    }
                }
                if entry.is_empty() {
                    slot_indices.remove(pslot);
                }
            }
            let mut slots: Vec<String> = slot_indices.keys().cloned().collect();
            slots.sort_by_key(|s| slot_rank(s));
            self.hero_slots_cache = Some((
                slots_key,
                HeroSlotsCache {
                    all_indices,
                    skin_indices,
                    has_persona,
                    persona_name,
                    portrait,
                    slots,
                    slot_indices,
                },
            ));
        }

        let has_persona = self.hero_slots_cache.as_ref().expect("populated above").1.has_persona;
        let persona = has_persona && self.hero_persona;
        if persona && hero != NO_HERO && gd_id == 0 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        // the hero's sets, shown like items: (card, members); worked out once per
        // hero and look (and again when the sets or the catalog change)
        let sets_key = (hero.to_string(), persona, crate::bundles::version(), self.catalog_rev);
        if self.hero_sets.as_ref().map(|(k, _)| k) != Some(&sets_key) {
            let built = if hero == NO_HERO {
                Vec::new()
            } else {
                crate::bundles::for_hero(&self.catalog, hero, persona)
                    .into_iter()
                    .map(|(b, members)| {
                        let card = Skin {
                            id: format!("set:{}", b.name),
                            name: b.name.clone(),
                            hero: hero.to_string(),
                            slot: "set".into(),
                            rarity: if b.rarity.is_empty() { "common".into() } else { b.rarity.clone() },
                            icon: b.icon.clone(),
                            index: b.index,
                            ..Default::default()
                        };
                        (card, members.iter().map(|s| s.id.clone()).collect())
                    })
                    .collect()
            };
            self.hero_sets = Some((sets_key, built));
        }

        let ab_key = HeroAbilityCardsKey {
            hero: hero.to_string(),
            persona,
            rarity: rarity.clone(),
            sort,
            catalog_rev: self.catalog_rev,
            ability_fx_ver: crate::ability_fx::version(),
        };
        if self.hero_ability_cards_cache.as_ref().map(|(k, _)| k) != Some(&ab_key) {
            let built = if hero != NO_HERO && !persona {
                let all_indices = &self.hero_slots_cache.as_ref().expect("populated above").1.all_indices;
                crate::ability_fx::for_hero(hero)
                    .into_iter()
                    .filter_map(|info| {
                        let has_any = all_indices.iter().any(|&i| {
                            self.catalog
                                .skins
                                .get(i)
                                .is_some_and(|s| s.index.is_some_and(|d| info.defs.contains(&d)))
                        });
                        if !has_any {
                            return None;
                        }
                        let mut list: Vec<(usize, &Skin)> = all_indices
                            .iter()
                            .copied()
                            .filter_map(|i| self.catalog.skins.get(i).map(|s| (i, s)))
                            .filter(|(_, s)| s.index.is_some_and(|d| info.defs.contains(&d)))
                            .filter(|(_, s)| rarity.as_ref().map_or(true, |r| s.rarity == *r))
                            .collect();
                        sort_indexed_skins(&mut list, sort);
                        Some((info, list.into_iter().map(|(i, _)| i).collect()))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            self.hero_ability_cards_cache = Some((ab_key, built));
        }

        let active_slot = {
            let slots = &self.hero_slots_cache.as_ref().expect("populated above").1.slots;
            let has_sets = self.hero_sets.as_ref().is_some_and(|(_, s)| !s.is_empty());
            let has_ab = self.hero_ability_cards_cache.as_ref().is_some_and(|(_, a)| !a.is_empty());
            self.hero_slot
                .clone()
                .filter(|s| {
                    slots.contains(s)
                        || (s == SETS && has_sets)
                        || (s == ABILITY_FX && has_ab)
                })
                .or_else(|| slots.first().cloned())
                .unwrap_or_default()
        };

        let opts_key = HeroOptionsKey {
            hero: hero.to_string(),
            persona,
            slot: active_slot.clone(),
            rarity: rarity.clone(),
            sort,
            catalog_rev: self.catalog_rev,
            gd_id,
        };
        if self.hero_options_cache.as_ref().map(|(k, _)| k) != Some(&opts_key) {
            let base = self
                .hero_slots_cache
                .as_ref()
                .expect("populated above")
                .1
                .slot_indices
                .get(&active_slot)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut filtered: Vec<(usize, &Skin)> = base
                .iter()
                .copied()
                .filter_map(|i| self.catalog.skins.get(i).map(|s| (i, s)))
                .filter(|(_, s)| rarity.as_ref().map_or(true, |r| s.rarity == *r))
                .collect();
            sort_indexed_skins(&mut filtered, sort);
            let indices = filtered.into_iter().map(|(i, _)| i).collect();
            self.hero_options_cache = Some((opts_key, indices));
        }

        // Borrow disjoint fields of `self` with zero per-frame clones of profile maps or caches.
        let has_dota = self.has_dota();
        let cat = &self.catalog;
        let favorites = &self.config.favorites;
        let rarities: &[String] = &self.cached_rarities.1;
        let profile = profile_at(&self.profiles, active_idx);
        let selected: std::collections::HashSet<&str> = profile.skins.iter().map(String::as_str).collect();
        let active_persona_items = &profile.persona_items;
        let active_ability_fx = &profile.ability_effects;
        let active_gems = &profile.gems;
        let active_kinetics = &profile.kinetic_gems;
        let active_ethereals = &profile.ethereal_gems;
        let active_styles = &profile.styles;

        let slots_cache = &self.hero_slots_cache.as_ref().expect("populated above").1;
        let all_indices = &slots_cache.all_indices;
        let skin_indices = &slots_cache.skin_indices;
        let persona_name = slots_cache.persona_name.as_deref();
        let portrait = slots_cache.portrait.as_deref();
        let slots = &slots_cache.slots;
        let slot_indices = &slots_cache.slot_indices;
        let sets: &[(Skin, Vec<String>)] = self.hero_sets.as_ref().map(|(_, s)| s.as_slice()).unwrap_or(&[]);
        let ability_slot_cards: &[(crate::ability_fx::SlotInfo, Vec<usize>)] = self
            .hero_ability_cards_cache
            .as_ref()
            .map(|(_, a)| a.as_slice())
            .unwrap_or(&[]);
        let option_indices: &[usize] = self
            .hero_options_cache
            .as_ref()
            .map(|(_, o)| o.as_slice())
            .unwrap_or(&[]);

        let set_worn = |members: &[String]| members.iter().all(|m| selected.contains(m.as_str()));

        let gem_items_list: Option<&[String]> = cached_gd.as_deref().map(|gd| gd.index.gem_items_slice());
        let gem_palette: &[crate::gems::GemColor] = cached_gd
            .as_deref()
            .map(|gd| gd.gem_palette.as_slice())
            .unwrap_or(&[]);
        let ethereal_list: &[crate::gems::EtherealGem] = cached_gd
            .as_deref()
            .map(|gd| gd.ethereal_gems.as_slice())
            .unwrap_or(&[]);
        let hero_worn_skins: Vec<&Skin> = all_indices
            .iter()
            .filter_map(|&i| cat.skins.get(i))
            .filter(|s| selected.contains(s.id.as_str()))
            .collect();
        let hero_active_kin_count: usize = {
            let mut ids: Vec<u32> = Vec::new();
            for s in &hero_worn_skins {
                if let Some(list) = active_kinetics.get(&s.id).or_else(|| active_kinetics.get(&s.name)) {
                    for &id in list {
                        if !ids.contains(&id) { ids.push(id); }
                    }
                }
            }
            for (k, list) in active_kinetics {
                if crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero) {
                    for &id in list {
                        if !ids.contains(&id) { ids.push(id); }
                    }
                }
            }
            ids.len()
        };
        let hero_active_eth_count = hero_worn_skins
            .iter()
            .filter(|s| active_ethereals.contains_key(&s.id) || active_ethereals.contains_key(&s.name))
            .count()
            + active_ethereals
                .keys()
                .filter(|k| crate::gems::parse_hero_key(k).is_some_and(|(h, _)| h == hero))
                .count();
        let ability_fx_prefix = format!("{hero}|");
        let ability_fx_equipped = active_ability_fx
            .keys()
            .filter(|k| k.starts_with(&ability_fx_prefix))
            .count();

        let set_cards: Vec<&(Skin, Vec<String>)> = if active_slot == SETS {
            sets.iter()
                .filter(|(c, _)| rarity.as_ref().map_or(true, |r| c.rarity == *r))
                .collect()
        } else {
            Vec::new()
        };

        let equipped = |slot: &str| -> Option<&Skin> {
            if persona {
                let key = catalog::persona_item_key(hero, slot);
                if let Some(id) = active_persona_items.get(&key) {
                    if let Some(s) = cat.get(id) {
                        return Some(s);
                    }
                }
            }
            slot_indices
                .get(slot)
                .and_then(|idxs| {
                    idxs.iter()
                        .filter_map(|&i| cat.skins.get(i))
                        .find(|s| s.slot == slot && selected.contains(s.id.as_str()))
                })
        };
        let hero_persona_equipped = active_persona_items
            .keys()
            .filter(|k| k.starts_with(&ability_fx_prefix))
            .count();
        let total_hero_equipped = hero_worn_skins.len()
            + ability_fx_equipped
            + hero_persona_equipped
            + hero_active_kin_count
            + hero_active_eth_count;

        let current = equipped(&active_slot).map(|s| s.id.clone());

        let mut back = false;
        let mut switch_persona: Option<bool> = None;
        let mut clear_hero = false;
        let mut open_gem_req: Option<(String, Option<GemTab>)> = None;
        let mut new_slot: Option<String> = None;
        let mut toggles: Vec<String> = Vec::new();
        let mut persona_toggles: Vec<(String, String)> = Vec::new();
        let mut new_rarity: Option<Option<String>> = None;
        let mut events: Vec<(String, CardAction)> = Vec::new();
        let mut new_sort: Option<SortMode> = None;
        let mut set_events: Vec<(String, Vec<String>)> = Vec::new();
        let mut ability_fx_events: Vec<(u32, Option<String>)> = Vec::new();
        let mut clear_all_ability_fx = false;
        let abilities = if hero == NO_HERO {
            Vec::new()
        } else {
            let persona_extra: Vec<Skin> = if persona {
                catalog::persona_slot_skins(cat, active_persona_items)
                    .into_iter()
                    .filter(|s| s.hero == hero)
                    .collect()
            } else {
                Vec::new()
            };
            let mut worn: Vec<&Skin> = skin_indices
                .iter()
                .filter_map(|&i| cat.skins.get(i))
                .filter(|s| selected.contains(s.id.as_str()) || (persona && s.slot == "persona_selector"))
                .collect();
            worn.extend(persona_extra.iter());
            let mut items = crate::visuals::hero_items(&worn);
            for item in &mut items {
                item.item.style = active_styles.get(&item.item.name).copied().unwrap_or(0);
            }
            let picks: Vec<_> = active_ability_fx
                .iter()
                .filter_map(|(key, id)| {
                    let slot = key.strip_prefix(&ability_fx_prefix)?.parse::<u32>().ok()?;
                    let skin = cat.get(id).or_else(|| cat.get_by_name_ci(id))?;
                    let mut item = crate::visuals::ItemRef::of(skin);
                    item.style = active_styles.get(&item.name).copied().unwrap_or(0);
                    Some(crate::ability_fx::AbilityEffectPick {
                        hero: hero.to_string(),
                        slot,
                        item,
                    })
                })
                .collect();
            crate::ability_fx::loadout_abilities(hero, persona, &items, &picks)
        };

        let assets = &self.assets;
        let icons = &mut self.icons;
        let hero_preview = &mut self.hero_preview;
        let hero_preview_error = self.hero_preview_error.as_deref();

        content_panel(ctx, |ui| {
            // ---- compact unified header
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if theme::button(ui, Some(Icon::Back), "", egui::vec2(34.0, 48.0), Kind::Secondary)
                    .on_hover_text(crate::tr!("Назад ко всем героям", "Back to all heroes"))
                    .clicked()
                {
                    back = true;
                }
                let (rect, _) = ui.allocate_exact_size(egui::vec2(86.0, 48.0), Sense::hover());
                let key = format!("hero:{hero}");
                match icons.get(&key, None, portrait.map(|p| assets.join(p))) {
                    Some(tex) => {
                        let [tw, th] = tex.size();
                        egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
                            .uv(cover_uv(tw as f32 / th.max(1) as f32, rect.aspect_ratio()))
                            .rounding(Rounding::same(theme::R_MD + 1.0))
                            .paint_at(ui, rect);
                    }
                    None => {
                        ui.painter().rect_filled(rect, Rounding::same(theme::R_MD + 1.0), theme::SURFACE_HI);
                        theme::paint_icon(ui.painter(), rect.center(), Icon::Catalog, 20.0, theme::TEXT_FAINT);
                    }
                }
                ui.painter().rect_stroke(rect, Rounding::same(theme::R_MD + 1.0), Stroke::new(1.0_f32, Color32::from_white_alpha(20)));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label(
                        egui::RichText::new(hero_title(hero))
                            .font(bold_font(21.0))
                            .color(theme::TEXT),
                    );
                    ui.label(
                        egui::RichText::new(crate::trf!(
                            "Предметов в каталоге: {}",
                            "Catalog items: {}",
                            skin_indices.len()
                        ))
                        .size(12.0)
                        .color(theme::TEXT_FAINT),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = crate::tr!("Снять всё", "Remove all");
                    if total_hero_equipped > 0
                        && theme::button(ui, Some(Icon::Delete), label, egui::Vec2::ZERO, Kind::Secondary)
                            .on_hover_text(crate::tr!(
                                "Снять с героя все предметы, стили и гемы текущего пресета",
                                "Remove all of this preset's items, styles and gems from the hero"
                            ))
                            .clicked()
                    {
                        clear_hero = true;
                    }
                });
            });
            ui.add_space(10.0);
            if has_persona || !abilities.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    if has_persona {
                        let looks = [
                            crate::tr!("Обычный облик", "Classic look").to_string(),
                            match persona_name {
                                Some(n) => crate::trf!("Персона: {}", "Persona: {}", n),
                                None => crate::tr!("Персона", "Persona").to_string(),
                            },
                        ];
                        let seg_w: f32 = looks
                            .iter()
                            .map(|o| theme::galley(ui, o, FontId::proportional(13.0), theme::TEXT, 360.0).size().x + 30.0)
                            .sum::<f32>()
                            + 6.0;
                        ui.allocate_ui_with_layout(
                            egui::vec2(seg_w.min(ui.max_rect().width()), 56.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                theme::caption(ui, crate::tr!("Облик", "Look"));
                                if let Some(i) = theme::segmented(ui, "persona", &looks, usize::from(persona)) {
                                    switch_persona = Some(i == 1);
                                }
                            },
                        );
                    }
                    if !abilities.is_empty() {
                        draw_ability_group(ui, icons, &abilities, false, crate::tr!("Способности", "Abilities"));
                        draw_ability_group(ui, icons, &abilities, true, crate::tr!("Врождённые", "Innate"));
                    }
                });
                ui.add_space(10.0);
            }

            let mut draw_items = |ui: &mut egui::Ui| {
                    // ---- slot tiles
                    theme::caption(ui, if persona { crate::tr!("Слоты персоны", "Persona slots") } else { crate::tr!("Слоты", "Slots") });
                    ui.add_space(2.0);
                    let avail = ui.available_width() - 8.0;
                    let cols = (((avail + GAP) / (TILE_W + GAP)).floor() as usize).max(1);
                    let w = (avail - GAP * (cols as f32 - 1.0)) / cols as f32;
                    let mut tiles: Vec<String> = Vec::new();
                    if !sets.is_empty() {
                        tiles.push(SETS.to_string());
                    }
                    tiles.extend(slots.iter().cloned());
                    if !ability_slot_cards.is_empty() {
                        tiles.push(ABILITY_FX.to_string());
                    }
                    for row in tiles.chunks(cols) {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for slot in row {
                                let item = if slot == SETS {
                                    sets.iter().find(|(_, m)| set_worn(m)).map(|(c, _)| c)
                                } else if slot == ABILITY_FX {
                                    ability_slot_cards.iter().find_map(|(info, _)| {
                                        let id = active_ability_fx.get(&crate::ability_fx::key(hero, info.slot))?;
                                        cat.get(id)
                                    })
                                } else {
                                    equipped(slot)
                                };
                                let tex = item.and_then(|s| {
                                    icons.get(&s.id, s.icon.as_deref(), s.preview.as_deref().map(|p| assets.join(p)))
                                });
                                let count = if slot == SETS {
                                    sets.len()
                                } else if slot == ABILITY_FX {
                                    ability_slot_cards.len()
                                } else {
                                    slot_indices.get(slot).map_or(0, Vec::len)
                                };
                                let can_clear = slot != SETS && slot != ABILITY_FX && item.is_some();
                                let can_gems = hero != NO_HERO
                                    && slot != SETS
                                    && slot != ABILITY_FX
                                    && (crate::schema::wearable_slot(slot) || (slot == "hero_base" && item.is_some()));
                                let slot_gem_key = item
                                    .map(|s| s.id.clone())
                                    .unwrap_or_else(|| crate::gems::hero_slot_key(hero, slot));
                                let slot_gem_kind: Option<SlotGemKind> = if !can_gems {
                                    None
                                } else {
                                    active_ethereals
                                        .get(&slot_gem_key)
                                        .or_else(|| item.and_then(|s| active_ethereals.get(&s.name)))
                                        .map(|p| {
                                            let rgb = ethereal_list
                                                .iter()
                                                .find(|e| e.id == p.effect)
                                                .and_then(|e| crate::gems::ethereal_rgb(e, p.color.as_deref(), &gem_palette))
                                                .unwrap_or([0x88, 0xD4, 0xFF]);
                                            SlotGemKind::Ethereal(rgb)
                                        })
                                        .or_else(|| {
                                            item.and_then(|s| {
                                                gem_badge_for(s, active_gems, gem_items_list, gem_palette)
                                                    .flatten()
                                                    .map(|(_, rgb)| SlotGemKind::Prismatic(rgb))
                                            })
                                        })
                                        .or_else(|| {
                                            let has_kin = active_kinetics
                                                .get(&slot_gem_key)
                                                .or_else(|| item.and_then(|s| active_kinetics.get(&s.name)))
                                                .is_some_and(|v| !v.is_empty());
                                            has_kin.then_some(SlotGemKind::Kinetic)
                                        })
                                };
                                match slot_tile(ui, w, slot, item, tex.as_ref(), count, *slot == active_slot, can_clear, can_gems, slot_gem_kind, gem_textures.as_ref()) {
                                    SlotAction::Select => new_slot = Some(slot.clone()),
                                    SlotAction::Clear => {
                                        if let Some(s) = item {
                                            if persona && !is_persona_slot(&s.slot) {
                                                persona_toggles.push((slot.clone(), s.id.clone()));
                                            } else {
                                                toggles.push(s.id.clone());
                                            }
                                        }
                                    }
                                    SlotAction::Gems => {
                                        open_gem_req = Some((slot_gem_key, None));
                                    }
                                    SlotAction::None => {}
                                }
                            }
                        });
                        ui.add_space(GAP);
                    }

                    // ---- options for the active slot
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.set_min_height(theme::CONTROL_H);
                        ui.label(
                            egui::RichText::new(tile_label(&active_slot))
                                .font(bold_font(17.0))
                                .color(theme::TEXT),
                        );
                        ui.label(
                            egui::RichText::new(crate::trf!(
                                "вариантов: {}", "variants: {}",
                                if active_slot == SETS {
                                    set_cards.len()
                                } else if active_slot == ABILITY_FX {
                                    ability_slot_cards.iter().map(|(_, list)| list.len()).sum()
                                } else {
                                    option_indices.len()
                                }
                            ))
                            .size(12.5)
                            .color(theme::TEXT_FAINT),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(8.0);
                            if let Some(s) = sort_combo(ui, "hero_sort", sort) {
                                new_sort = Some(s);
                            }
                            if active_slot == ABILITY_FX && ability_fx_equipped > 0 {
                                if theme::button(
                                    ui,
                                    Some(Icon::Revert),
                                    crate::tr!("Сбросить все эффекты", "Reset all effects"),
                                    egui::Vec2::ZERO,
                                    Kind::Secondary,
                                )
                                .on_hover_text(crate::tr!(
                                    "Вернуть эффекты способностей от надетых предметов",
                                    "Use ability effects from worn items again"
                                ))
                                .clicked()
                                {
                                    clear_all_ability_fx = true;
                                }
                            } else if let Some(id) = &current {
                                if theme::button(ui, Some(Icon::Revert), crate::tr!("Вернуть стандартный", "Back to default"), egui::Vec2::ZERO, Kind::Secondary)
                                    .on_hover_text(crate::tr!("Убрать выбранный предмет из этого слота", "Remove the selected item from this slot"))
                                    .clicked()
                                {
                                    let is_cross = persona
                                        && active_persona_items
                                            .get(&catalog::persona_item_key(hero, &active_slot))
                                            .is_some_and(|cur| cur == id);
                                    if is_cross {
                                        persona_toggles.push((active_slot.clone(), id.clone()));
                                    } else {
                                        toggles.push(id.clone());
                                    }
                                }
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if theme::chip(ui, crate::tr!("Все", "All"), rarity.is_none(), None).clicked() {
                            new_rarity = Some(None);
                        }
                        for r in rarities {
                            let active = rarity.as_deref() == Some(r.as_str());
                            let label = catalog::rarity_label(r);
                            if theme::chip(ui, &label, active, Some(catalog::rarity_color(r))).clicked() {
                                new_rarity = Some(if active { None } else { Some(r.clone()) });
                            }
                        }
                    });
                    ui.add_space(14.0);

                    if active_slot == ABILITY_FX {
                        ui.label(
                            egui::RichText::new(crate::tr!(
                                "Выберите эффекты и иконки способностей отдельно от надетых моделей.",
                                "Choose spell effects and ability icons independently from worn models."
                            ))
                            .size(12.5)
                            .color(theme::TEXT_DIM),
                        );
                        ui.add_space(10.0);
                        let (cols, card_w) = card_grid_layout(ui.available_width());
                        let row_h = CARD_H_COMPACT + CARD_GAP;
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
                        };
                        for (info, list) in ability_slot_cards {
                            if list.is_empty() {
                                continue;
                            }
                            let key = crate::ability_fx::key(hero, info.slot);
                            let chosen_id = active_ability_fx.get(&key);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(info.label())
                                        .font(bold_font(14.5))
                                        .color(theme::TEXT),
                                );
                                if chosen_id.is_some() {
                                    ui.add_space(6.0);
                                    if theme::button(
                                        ui,
                                        Some(Icon::Revert),
                                        crate::tr!("От надетого предмета", "From worn item"),
                                        egui::vec2(0.0, 24.0),
                                        Kind::Ghost,
                                    )
                                    .clicked()
                                    {
                                        ability_fx_events.push((info.slot, None));
                                    }
                                } else {
                                    ui.label(
                                        egui::RichText::new(crate::tr!("(от надетого предмета)", "(from worn item)"))
                                            .size(12.0)
                                            .color(theme::TEXT_FAINT),
                                    );
                                }
                            });
                            ui.add_space(6.0);
                            show_virtual_rows(ui, ("ab_fx_grid", info.slot), row_h, list.len().div_ceil(cols), |ui, row_idx| {
                                let start = row_idx * cols;
                                let end = (start + cols).min(list.len());
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = CARD_GAP;
                                    for &skin_idx in &list[start..end] {
                                        let Some(skin) = cat.skins.get(skin_idx) else { continue };
                                        let is_selected = chosen_id.is_some_and(|id| id == &skin.id);
                                        let can_3d = hero == NO_HERO && has_dota && cat.can_preview(skin);
                                        let action = draw_skin_card(ui, &mut card_env, skin, is_selected, card_w, can_3d, false);
                                        match action {
                                            CardAction::Toggle => {
                                                let next = if is_selected { None } else { Some(skin.id.clone()) };
                                                ability_fx_events.push((info.slot, next));
                                            }
                                            CardAction::None => {}
                                            other => events.push((skin.id.clone(), other)),
                                        }
                                    }
                                });
                                ui.add_space(CARD_GAP);
                            });
                            ui.add_space(6.0);
                        }
                        return;
                    }
                    if active_slot == SETS {
                        let (cols, card_w) = card_grid_layout(ui.available_width());
                        let row_h = CARD_H_COMPACT + CARD_GAP;
                        show_virtual_rows(ui, "sets_grid", row_h, set_cards.len().div_ceil(cols), |ui, row_idx| {
                            let start = row_idx * cols;
                            let end = (start + cols).min(set_cards.len());
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = CARD_GAP;
                                for &(card, members) in &set_cards[start..end] {
                                    let tex = icons.get(&card.id, card.icon.as_deref(), None);
                                    let no_gem = CardGemBadge::default();
                                    let action = ui
                                        .push_id(&card.id, |ui| {
                                            draw_card(
                                                ui,
                                                &CardDrawCtx {
                                                    skin: card,
                                                    is_selected: set_worn(members),
                                                    is_fav: false,
                                                    tex: tex.as_ref(),
                                                    w: card_w,
                                                    can_3d: false,
                                                    styles: &[],
                                                    style: 0,
                                                    gem: &no_gem,
                                                    gem_textures: gem_textures.as_ref(),
                                                    show_meta: false,
                                                },
                                            )
                                        })
                                        .inner;
                                    if action == CardAction::Toggle {
                                        set_events.push((card.name.clone(), members.clone()));
                                    }
                                }
                            });
                            ui.add_space(CARD_GAP);
                        });
                        return;
                    }
                    if option_indices.is_empty() {
                        nothing_found(ui, crate::tr!("Нет вариантов под текущие фильтры", "No variants for the current filters"));
                        return;
                    }
                    let (cols, card_w) = card_grid_layout(ui.available_width());
                    let row_h = CARD_H_COMPACT + CARD_GAP;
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
                    };
                    show_virtual_rows(ui, ("slot_grid", &active_slot), row_h, option_indices.len().div_ceil(cols), |ui, row_idx| {
                        let start = row_idx * cols;
                        let end = (start + cols).min(option_indices.len());
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = CARD_GAP;
                            for &skin_idx in &option_indices[start..end] {
                                let Some(skin) = cat.skins.get(skin_idx) else { continue };
                                let is_cross = persona && !is_persona_slot(&skin.slot);
                                let is_selected = if is_cross {
                                    active_persona_items
                                        .get(&catalog::persona_item_key(hero, &active_slot))
                                        .is_some_and(|cur| cur == &skin.id)
                                } else {
                                    selected.contains(skin.id.as_str())
                                };
                                let can_3d = hero == NO_HERO && has_dota && cat.can_preview(skin);
                                let action = draw_skin_card(ui, &mut card_env, skin, is_selected, card_w, can_3d, false);
                                match action {
                                    CardAction::Toggle if is_cross => {
                                        persona_toggles.push((active_slot.clone(), skin.id.clone()));
                                    }
                                    CardAction::None => {}
                                    other => events.push((skin.id.clone(), other)),
                                }
                            }
                        });
                        ui.add_space(CARD_GAP);
                    });
            };
            let width=ui.available_width();
            if hero!=NO_HERO && width>=760.0 {
                let height=(ui.available_height()-8.0).max(1.0);
                let model_width=(width*0.36).clamp(280.0,430.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x=16.0;
                    ui.allocate_ui_with_layout(egui::vec2(model_width,height),egui::Layout::top_down(egui::Align::Min),|ui| {
                        draw_hero_model_pane(ui, hero_preview.as_mut(), hero_preview_error, gl, height);
                    });
                    ui.allocate_ui_with_layout(egui::vec2(width-model_width-16.0,height),egui::Layout::top_down(egui::Align::Min),|ui| {
                        egui::ScrollArea::vertical().id_salt("hero_slots_page").auto_shrink([false,false]).show(ui,&mut draw_items);
                    });
                });
            } else {
                egui::ScrollArea::vertical().id_salt("hero_slots_page").auto_shrink([false,false]).show(ui,|ui| {
                    if hero!=NO_HERO {
                        draw_hero_model_pane(ui, hero_preview.as_mut(), hero_preview_error, gl, 340.0);
                        ui.add_space(16.0);
                    }
                    draw_items(ui);
                });
            }
        });

        self.apply_hero_slot_events(
            hero,
            HeroSlotEvents {
                back,
                switch_persona,
                new_slot,
                new_rarity,
                clear_hero,
                open_gem_req,
                clear_all_ability_fx,
                ability_fx_events,
                toggles,
                persona_toggles,
                set_events,
                events,
                new_sort,
            },
        );
    }

    fn apply_hero_slot_events(&mut self, hero: &str, ev: HeroSlotEvents) {
        if ev.back {
            self.filters.hero.clear();
            self.hero_slot = None;
            self.hero_persona = false;
        }
        if let Some(p) = ev.switch_persona {
            self.hero_persona = p;
            self.hero_slot = None;
        }
        if let Some(s) = ev.new_slot {
            self.hero_slot = Some(s);
        }
        if let Some(r) = ev.new_rarity {
            self.filters.rarity = r;
        }
        if ev.clear_hero {
            self.clear_hero_items(hero);
        }
        if let Some((id, tab)) = ev.open_gem_req {
            self.open_gems_dialog(id, tab);
        }
        if ev.clear_all_ability_fx {
            let prefix = format!("{hero}|");
            if self
                .mutate_active_atomic(|profile, _| {
                    let before = profile.ability_effects.len();
                    profile.ability_effects.retain(|k, _| !k.starts_with(&prefix));
                    ((), profile.ability_effects.len() != before)
                })
                .is_some()
            {
                self.set_status(
                    StatusKind::Ok,
                    crate::trf!(
                        "Эффекты способностей {} сброшены к надетым предметам",
                        "{} ability effects reset to worn items",
                        hero_title(hero)
                    ),
                );
            }
        }
        for (slot, next) in ev.ability_fx_events {
            let key = crate::ability_fx::key(hero, slot);
            match next {
                Some(id) => {
                    let name = self
                        .catalog
                        .get(&id)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| id.clone());
                    if self
                        .mutate_active_atomic(|profile, _| {
                            let changed = profile.ability_effects.get(&key).map(String::as_str) != Some(id.as_str());
                            profile.ability_effects.insert(key, id);
                            ((), changed)
                        })
                        .is_some()
                    {
                        self.set_status(
                            StatusKind::Ok,
                            crate::trf!(
                                "Эффект способности {} ({}): {}",
                                "Ability {} effect ({}): {}",
                                slot,
                                hero_title(hero),
                                name
                            ),
                        );
                    }
                }
                None => {
                    if self
                        .mutate_active_atomic(|profile, _| {
                            let changed = profile.ability_effects.remove(&key).is_some();
                            ((), changed)
                        })
                        .is_some()
                    {
                        self.set_status(
                            StatusKind::Ok,
                            crate::trf!(
                                "Эффект способности {} ({}) возвращён к надетому предмету",
                                "Ability {} effect ({}) reset to worn item",
                                slot,
                                hero_title(hero)
                            ),
                        );
                    }
                }
            }
        }
        for id in ev.toggles {
            self.toggle_skin(&id);
        }
        for (slot, id) in ev.persona_toggles {
            self.toggle_persona_item(hero, &slot, &id);
        }
        for (name, members) in ev.set_events {
            self.wear_set(&name, &members);
        }
        self.handle_card_events(ev.events);
        if let Some(s) = ev.new_sort {
            self.filters.sort = s;
        }
    }
}

struct HeroSlotEvents {
    back: bool,
    switch_persona: Option<bool>,
    new_slot: Option<String>,
    new_rarity: Option<Option<String>>,
    clear_hero: bool,
    open_gem_req: Option<(String, Option<GemTab>)>,
    clear_all_ability_fx: bool,
    ability_fx_events: Vec<(u32, Option<String>)>,
    toggles: Vec<String>,
    persona_toggles: Vec<(String, String)>,
    set_events: Vec<(String, Vec<String>)>,
    events: Vec<(String, CardAction)>,
    new_sort: Option<SortMode>,
}

fn draw_hero_model_pane(
    ui: &mut egui::Ui,
    hero_preview: Option<&mut Preview>,
    hero_preview_error: Option<&str>,
    gl: Option<&Arc<eframe::glow::Context>>,
    height: f32,
) {
    let width = ui.available_width();
    if let Some(preview) = hero_preview {
        preview.show_inline(ui, gl, egui::vec2(width, height));
    } else {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
        ui.painter().rect_filled(rect, Rounding::same(theme::R_MD), theme::BG_DEEP);
        let message = hero_preview_error.unwrap_or(crate::tr!("Модель героя недоступна", "Hero model unavailable"));
        let text = theme::galley(ui, message, egui::FontId::proportional(12.5), theme::TEXT_DIM, (width - 32.0).max(1.0));
        ui.painter().galley(rect.center() - text.size() * 0.5, text, theme::TEXT_DIM);
    }
}

/// A page on the content panel.
fn content_panel(ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default().frame(page_frame()).show(ctx, add);
}

/// A hero in the picker: the picture fills the tile, the name sits on its shaded
/// bottom; the general items' tile has no picture.
#[allow(clippy::too_many_arguments)]
fn hero_tile(
    ui: &mut egui::Ui,
    w: f32,
    name: &str,
    count: usize,
    tex: Option<&egui::TextureHandle>,
    general: bool,
    mark: Option<bool>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, HERO_H), Sense::click());
    if ui.is_rect_visible(rect) {
        // typing: the heroes that fit light up (`Some(true)`), the rest dim
        let lit_t = ui.ctx().animate_bool_with_time(resp.id.with("lit"), mark == Some(true), 0.15);
        let dim_t = ui.ctx().animate_bool_with_time(resp.id.with("dim"), mark == Some(false), 0.2);
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12).max(lit_t);
        let radius = theme::R_LG - 2.0;
        let r = Rounding::same(radius);
        if lit_t > 0.01 {
            // found by typing: an accent glow around the tile
            ui.painter().add(
                egui::Shadow { offset: egui::Vec2::ZERO, blur: 18.0, spread: 1.0, color: theme::ACCENT.gamma_multiply(0.55 * lit_t) }
                    .as_shape(rect, r),
            );
        } else if hover > 0.02 {
            ui.painter().add(
                egui::Shadow { offset: egui::vec2(0.0, 4.0), blur: 14.0, spread: -2.0, color: Color32::from_black_alpha((100.0 * hover) as u8) }
                    .as_shape(rect, r),
            );
        }
        let p = ui.painter();
        match tex {
            Some(tex) => {
                let [tw, th] = tex.size();
                let uv = zoom_uv(cover_uv(tw as f32 / th.max(1) as f32, rect.aspect_ratio()), 1.0 + 0.06 * hover);
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
                    .uv(uv)
                    .rounding(r)
                    .tint(theme::lerp_color(Color32::from_gray(208), Color32::WHITE, hover))
                    .paint_at(ui, rect);
            }
            None => {
                p.rect_filled(rect, r, theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover));
                if general {
                    theme::fade_up(ui, rect, r, theme::VIOLET.gamma_multiply(0.14 + 0.08 * hover));
                }
                let icon = if general { Icon::Catalog } else { Icon::Heroes };
                let icon_c = if general {
                    theme::lerp_color(theme::VIOLET.gamma_multiply(0.75), theme::TEXT, hover)
                } else {
                    theme::TEXT_FAINT
                };
                theme::paint_icon(p, rect.center() - egui::vec2(0.0, 14.0), icon, 24.0, icon_c);
            }
        }
        // shade under the name
        let shade = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - 60.0), rect.max);
        theme::fade_up(ui, shade, Rounding { nw: 0.0, ne: 0.0, sw: radius, se: radius }, Color32::from_black_alpha(235));
        let cg = theme::galley(ui, &count.to_string(), FontId::proportional(11.0), Color32::from_white_alpha(150), 44.0);
        let g = theme::galley(ui, name, bold_font(13.5), Color32::WHITE, w - 28.0 - cg.size().x);
        p.galley(Pos2::new(rect.min.x + 10.0, rect.max.y - 9.5 - g.size().y), g, Color32::WHITE);
        p.galley(
            Pos2::new(rect.max.x - 10.0 - cg.size().x, rect.max.y - 10.0 - cg.size().y),
            cg,
            Color32::WHITE,
        );

        let outline = theme::lerp_color(Color32::from_white_alpha(16), Color32::from_white_alpha(95), hover);
        p.rect_stroke(rect, r, Stroke::new(1.0_f32, theme::lerp_color(outline, theme::ACCENT_HI, lit_t)));
        if lit_t > 0.01 {
            p.rect_stroke(rect, r, Stroke::new(2.0 * lit_t, theme::ACCENT_HI));
        }
        if dim_t > 0.01 {
            p.rect_filled(rect, r, Color32::from_black_alpha((185.0 * dim_t) as u8));
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The letters typed on the hero picker, large in the middle of the page; `fade` 1..0 as they go.
fn typed_overlay(ctx: &egui::Context, panel: Rect, typed: &str, fade: f32) {
    if fade <= 0.0 {
        return;
    }
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("hero_typed")));
    let letters = ctx.fonts(|f| f.layout_no_wrap(typed.to_uppercase(), bold_font(72.0), Color32::WHITE));
    let center = panel.center();
    let lpos = Pos2::new(center.x - letters.size().x / 2.0, center.y - letters.size().y / 2.0);
    // a soft dark cloud behind, so the letters read over any picture
    let cloud = Rect::from_center_size(center, egui::vec2(letters.size().x + 80.0, letters.size().y + 40.0));
    p.add(
        egui::Shadow { offset: egui::Vec2::ZERO, blur: 60.0, spread: 0.0, color: Color32::from_black_alpha((150.0 * fade) as u8) }
            .as_shape(cloud.shrink(30.0), Rounding::same(40.0)),
    );
    p.galley_with_override_text_color(lpos + egui::vec2(0.0, 3.0), letters.clone(), Color32::from_black_alpha((120.0 * fade) as u8));
    p.galley_with_override_text_color(lpos, letters, Color32::WHITE.gamma_multiply(fade));
}

#[derive(Clone, Copy, PartialEq)]
enum SlotAction {
    None,
    Select,
    Clear,
    Gems,
}

/// A slot of the hero: its caption and count, the item chosen for it (or an
/// empty place for the default) and that item's name.
#[allow(clippy::too_many_arguments)]
fn slot_tile(
    ui: &mut egui::Ui,
    w: f32,
    slot: &str,
    item: Option<&Skin>,
    tex: Option<&egui::TextureHandle>,
    count: usize,
    active: bool,
    can_clear: bool,
    can_gems: bool,
    gem_kind: Option<SlotGemKind>,
    gem_textures: Option<&GemTextures>,
) -> SlotAction {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, TILE_H), Sense::click());
    let mut on_clear = false;
    let mut on_gems = false;
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.12);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let r = Rounding::same(theme::R_LG - 2.0);
        let accent = item.map(|s| catalog::rarity_color(&s.rarity)).unwrap_or(theme::BORDER_HI);
        let base_fill = theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover.max(act * 0.8));
        let act_fill = theme::lerp_color(base_fill, theme::ACCENT.gamma_multiply(0.14), 0.35 * act);
        p.rect_filled(rect, r, act_fill);

        // slot caption and how many items it has
        let cap_color = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT, act.max(hover * 0.7));
        let cg = theme::galley(ui, &count.to_string(), FontId::proportional(11.0), theme::TEXT_FAINT, 40.0);
        let g = theme::galley(ui, &tile_label(slot), if active { bold_font(12.0) } else { FontId::proportional(12.0) }, cap_color, w - 30.0 - cg.size().x);
        p.galley(rect.min + egui::vec2(10.0, 7.0), g, cap_color);
        p.galley(Pos2::new(rect.max.x - 10.0 - cg.size().x, rect.min.y + 8.0), cg, theme::TEXT_FAINT);

        // picture
        let pic = Rect::from_min_max(
            rect.min + egui::vec2(8.0, 27.0),
            Pos2::new(rect.max.x - 8.0, rect.max.y - 29.0),
        );
        let pr = Rounding::same(theme::R_SM);
        match (item, tex) {
            (Some(_), Some(tex)) => {
                let [tw, th] = tex.size();
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), pic.size()))
                    .uv(cover_uv(tw as f32 / th.max(1) as f32, pic.aspect_ratio()))
                    .rounding(pr)
                    .paint_at(ui, pic);
                let fade_r = Rect::from_min_max(Pos2::new(pic.min.x, pic.max.y - 18.0), pic.max);
                theme::fade_up(
                    ui,
                    fade_r,
                    Rounding { nw: 0.0, ne: 0.0, sw: theme::R_SM, se: theme::R_SM },
                    accent.gamma_multiply(0.32),
                );
                let bar = Rect::from_min_max(Pos2::new(pic.min.x + 2.0, pic.max.y - 2.0), Pos2::new(pic.max.x - 2.0, pic.max.y));
                p.rect_filled(bar, Rounding::same(1.0), accent.gamma_multiply(0.85));
            }
            (Some(_), None) => {
                p.rect_filled(pic, pr, accent.gamma_multiply(0.15));
            }
            (None, _) => {
                p.rect(pic, pr, theme::BG, Stroke::new(1.0_f32, theme::BORDER));
                let empty_icon = if slot == SETS {
                    Icon::Catalog
                } else if slot == ABILITY_FX {
                    Icon::Bolt
                } else {
                    Icon::Add
                };
                theme::paint_icon(
                    p,
                    pic.center(),
                    empty_icon,
                    13.5,
                    theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, hover.max(act)),
                );
            }
        }

        let pointer = occluded_pointer(ui, &resp);
        // Quick-clear button on hover for equipped normal slots
        if can_clear && hover > 0.05 {
            let cb = Rect::from_min_size(Pos2::new(pic.max.x - 21.0, pic.min.y + 3.0), egui::vec2(18.0, 18.0));
            on_clear = pointer.is_some_and(|pt| cb.contains(pt));
            let fill = if on_clear { theme::DANGER } else { Color32::from_black_alpha(185) };
            p.rect(
                cb,
                Rounding::same(4.0),
                fill.gamma_multiply(hover),
                Stroke::new(1.0_f32, Color32::from_white_alpha((32.0 * hover) as u8)),
            );
            theme::paint_icon(p, cb.center(), Icon::Close, 8.5, Color32::WHITE.gamma_multiply(hover));
        }

        // Dota 2 socket icon (socket_full / socket_empty) in the bottom-right corner of the slot thumbnail
        if can_gems && (gem_kind.is_some() || hover > 0.05) {
            let gb = Rect::from_min_size(Pos2::new(pic.max.x - 23.0, pic.max.y - 23.0), egui::vec2(20.0, 20.0));
            on_gems = pointer.is_some_and(|pt| gb.contains(pt));
            let a = if gem_kind.is_some() { 1.0 } else { hover };
            let accent_col = match gem_kind {
                Some(SlotGemKind::Prismatic([r, g, b])) | Some(SlotGemKind::Ethereal([r, g, b])) => {
                    Color32::from_rgb(r, g, b)
                }
                Some(SlotGemKind::Kinetic) => Color32::from_rgb(0xD4, 0xA8, 0x6A),
                None => Color32::from_white_alpha(60),
            };
            let fill = Color32::from_black_alpha((if on_gems { 235.0 } else { 215.0 } * a) as u8);
            let border = if on_gems {
                theme::ACCENT_HI
            } else if gem_kind.is_some() {
                accent_col.gamma_multiply(0.7)
            } else {
                Color32::from_white_alpha((32.0 * a) as u8)
            };
            p.rect(gb, Rounding::same(3.5), fill, Stroke::new(1.0_f32, border));
            paint_dota_gem_icon(ui, gb.shrink(2.0), gem_kind, gem_textures, a);
        }

        // item name, or default
        match item {
            Some(s) => {
                let y = rect.max.y - 15.0;
                p.circle_filled(Pos2::new(rect.min.x + 13.0, y), 3.0, accent);
                let g = theme::galley(ui, &s.name, bold_font(12.5), theme::TEXT, w - 32.0);
                p.galley(Pos2::new(rect.min.x + 21.0, y - g.size().y / 2.0), g, theme::TEXT);
            }
            None => {
                let empty_lbl = if slot == SETS {
                    crate::tr!("Выбрать набор", "Pick a set")
                } else if slot == ABILITY_FX {
                    crate::tr!("От предметов", "From items")
                } else {
                    crate::tr!("Стандартный", "Default")
                };
                let g = theme::galley(ui, empty_lbl, FontId::proportional(12.0), theme::TEXT_FAINT, w - 20.0);
                p.galley(Pos2::new(rect.min.x + 10.0, rect.max.y - 15.0 - g.size().y / 2.0), g, theme::TEXT_FAINT);
            }
        }

        let rest_border = if item.is_some() {
            accent.gamma_multiply(0.32)
        } else {
            theme::BORDER
        };
        let outline = theme::lerp_color(
            theme::lerp_color(rest_border, theme::BORDER_HI, hover),
            theme::ACCENT,
            act,
        );
        p.rect_stroke(rect, r, Stroke::new(1.0 + 0.5 * act, outline));
        if act > 0.05 {
            let ind = Rect::from_center_size(
                Pos2::new(rect.center().x, rect.max.y - 1.5),
                egui::vec2((w * 0.45) * act, 2.5),
            );
            p.rect_filled(ind, Rounding::same(1.25), theme::ACCENT_HI.gamma_multiply(act));
        }
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let resp = if on_clear {
        resp.on_hover_text(crate::tr!("Снять предмет из этого слота", "Remove item from this slot"))
    } else if on_gems {
        resp.on_hover_text(crate::trf!("Самоцветы: {}", "Gems: {}", tile_label(slot)))
    } else {
        match item {
            Some(s) => resp.on_hover_text(format!("{}: {}", tile_label(slot), s.name)),
            None => resp.on_hover_text(crate::trf!("{}: стандартный предмет", "{}: default item", tile_label(slot))),
        }
    };
    if !resp.clicked() {
        SlotAction::None
    } else if on_clear {
        SlotAction::Clear
    } else if on_gems {
        SlotAction::Gems
    } else {
        SlotAction::Select
    }
}

#[cfg(test)]
mod tests {
    use super::show_virtual_rows;
    use eframe::egui;

    #[test]
    fn show_virtual_rows_keeps_stable_ids_across_scroll() {
        let ctx = egui::Context::default();
        let row_h = 50.0;
        let sample_row4_id = |scroll_y: f32| -> egui::Id {
            let mut found = None;
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 260.0)));
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .vertical_scroll_offset(scroll_y)
                        .show(ui, |ui| {
                            show_virtual_rows(ui, "test_grid", row_h, 20, |ui, row_idx| {
                                let (_, resp) = ui.allocate_exact_size(egui::vec2(100.0, row_h), egui::Sense::click());
                                if row_idx == 4 {
                                    found = Some(resp.id);
                                }
                            });
                        });
                });
            });
            found.expect("row 4 should be rendered in viewport")
        };

        // Cover start=0 (y=0), start=1 (y=100), start=2 (y=150), start=3 (y=200).
        let id_at_0 = sample_row4_id(0.0);
        assert_eq!(sample_row4_id(100.0), id_at_0);
        assert_eq!(sample_row4_id(150.0), id_at_0);
        assert_eq!(sample_row4_id(200.0), id_at_0);
    }
}
