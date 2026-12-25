use super::slot_grids::draw_hero_items_pane;
use super::tiles::draw_hero_model_pane;
use super::*;

pub(super) struct HeroSlotsView<'a> {
    pub(super) hero: &'a str,
    pub(super) persona: bool,
    pub(super) has_dota: bool,
    pub(super) active_slot: &'a str,
    pub(super) rarity: Option<&'a str>,
    pub(super) sort: SortMode,
    pub(super) cat: &'a Catalog,
    pub(super) favorites: &'a BTreeSet<String>,
    pub(super) rarities: &'a [String],
    pub(super) profile: &'a Profile,
    pub(super) selected: std::collections::HashSet<&'a str>,
    pub(super) slots_cache: &'a HeroSlotsCache,
    pub(super) sets: &'a [(Skin, Vec<String>)],
    pub(super) ability_slot_cards: &'a [(crate::ability_fx::SlotInfo, Vec<usize>)],
    pub(super) option_indices: &'a [usize],
    pub(super) set_cards: Vec<&'a (Skin, Vec<String>)>,
    pub(super) gem_items_list: Option<&'a [String]>,
    pub(super) gem_palette: &'a [crate::gems::GemColor],
    pub(super) ethereal_list: &'a [crate::gems::EtherealGem],
    pub(super) gem_textures: Option<&'a GemTextures>,
    pub(super) patch_impact: &'a crate::update_impact::UpdateImpactReport,
    pub(super) ability_fx_equipped: usize,
    pub(super) total_hero_equipped: usize,
    pub(super) current: Option<&'a str>,
}

impl<'a> HeroSlotsView<'a> {
    pub(super) fn set_worn(&self, members: &[String]) -> bool {
        members.iter().all(|m| self.selected.contains(m.as_str()))
    }

    pub(super) fn equipped(&self, slot: &str) -> Option<&'a Skin> {
        if self.persona {
            let key = catalog::persona_item_key(self.hero, slot);
            if let Some(id) = self.profile.persona_items.get(&key) {
                if let Some(s) = self.cat.get(id) {
                    return Some(s);
                }
            }
        }
        self.slots_cache.slot_indices.get(slot).and_then(|idxs| {
            idxs.iter()
                .filter_map(|&i| self.cat.skins.get(i))
                .find(|s| s.slot == slot && self.selected.contains(s.id.as_str()))
        })
    }

    pub(super) fn card_env<'b>(
        &'b self,
        assets: &'b Path,
        icons: &'b mut IconLoader,
    ) -> SkinCardEnv<'b> {
        SkinCardEnv {
            icons,
            assets,
            favorites: self.favorites,
            active_styles: &self.profile.styles,
            active_gems: &self.profile.gems,
            active_kinetics: &self.profile.kinetic_gems,
            active_ethereals: &self.profile.ethereal_gems,
            gem_items_list: self.gem_items_list,
            gem_palette: self.gem_palette,
            ethereal_list: self.ethereal_list,
            gem_textures: self.gem_textures,
            patch_impact: self.patch_impact,
        }
    }
}

#[derive(Default)]
pub(super) struct HeroSlotEvents {
    pub(super) back: bool,
    pub(super) switch_persona: Option<bool>,
    pub(super) new_slot: Option<String>,
    pub(super) new_rarity: Option<Option<String>>,
    pub(super) clear_hero: bool,
    pub(super) open_gem_req: Option<(String, Option<GemTab>)>,
    pub(super) clear_all_ability_fx: bool,
    pub(super) ability_fx_events: Vec<(u32, Option<String>)>,
    pub(super) toggles: Vec<String>,
    pub(super) persona_toggles: Vec<(String, String)>,
    pub(super) set_events: Vec<(String, Vec<String>)>,
    pub(super) events: Vec<(String, CardAction)>,
    pub(super) new_sort: Option<SortMode>,
}

impl LauncherApp {
    fn ensure_hero_slots_cache(
        &mut self,
        hero: &str,
        gd_id: usize,
        cached_gd: Option<&Arc<crate::gamedata::GameData>>,
    ) {
        // Cache hero/slot bucketing so 60-144 FPS frames do not re-scan or re-sort slots.
        let slots_key = HeroSlotsKey {
            hero: hero.to_string(),
            persona: self.hero.persona,
            catalog_rev: self.catalog_state.rev,
            gd_id,
        };
        if self.hero.slots_cache.as_ref().map(|(k, _)| k) != Some(&slots_key) {
            let all_indices = self.catalog.hero_skin_indices(hero);
            let has_persona = all_indices
                .iter()
                .filter_map(|&i| self.catalog.skins.get(i))
                .any(|s| is_persona_slot(&s.slot));
            let persona = has_persona && self.hero.persona;
            let skin_indices: Vec<usize> = all_indices
                .iter()
                .copied()
                .filter(|&i| {
                    self.catalog
                        .skins
                        .get(i)
                        .is_some_and(|s| is_persona_slot(&s.slot) == persona)
                })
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

            let persona_rules: std::collections::BTreeMap<
                String,
                Vec<crate::gamedata::SlotEquipRule>,
            > = if persona && hero != NO_HERO {
                if let Some(gd) = cached_gd {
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

            let mut slot_indices: std::collections::HashMap<String, Vec<usize>> =
                Default::default();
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
                    let Some(s) = self.catalog.skins.get(i) else {
                        continue;
                    };
                    if is_persona_slot(&s.slot) {
                        continue;
                    }
                    if rules.iter().any(|r| r.allows(&s.slot, s.index))
                        && !entry
                            .iter()
                            .any(|&ei| self.catalog.skins.get(ei).is_some_and(|x| x.id == s.id))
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
            self.hero.slots_cache = Some((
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
    }

    fn ensure_hero_sets_cache(&mut self, hero: &str, persona: bool) {
        // the hero's sets, shown like items: (card, members); worked out once per
        // hero and look (and again when the sets or the catalog change)
        let sets_key = (
            hero.to_string(),
            persona,
            crate::bundles::version(),
            self.catalog_state.rev,
        );
        if self.hero.sets.as_ref().map(|(k, _)| k) != Some(&sets_key) {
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
                            rarity: if b.rarity.is_empty() {
                                "common".into()
                            } else {
                                b.rarity.clone()
                            },
                            icon: b.icon.clone(),
                            index: b.index,
                            ..Default::default()
                        };
                        (card, members.iter().map(|s| s.id.clone()).collect())
                    })
                    .collect()
            };
            self.hero.sets = Some((sets_key, built));
        }
    }

    fn ensure_hero_ability_cards_cache(
        &mut self,
        hero: &str,
        persona: bool,
        rarity: &Option<String>,
        sort: SortMode,
    ) {
        let ab_key = HeroAbilityCardsKey {
            hero: hero.to_string(),
            persona,
            rarity: rarity.clone(),
            sort,
            catalog_rev: self.catalog_state.rev,
            ability_fx_ver: crate::ability_fx::version(),
        };
        if self.hero.ability_cards_cache.as_ref().map(|(k, _)| k) != Some(&ab_key) {
            let built = if hero != NO_HERO && !persona {
                let all_indices = self
                    .hero
                    .slots_cache
                    .as_ref()
                    .map(|(_, c)| c.all_indices.as_slice())
                    .unwrap_or(&[]);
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
                            .filter(|(_, s)| rarity.as_ref().is_none_or(|r| s.rarity == *r))
                            .collect();
                        sort_indexed_skins(&mut list, sort);
                        Some((info, list.into_iter().map(|(i, _)| i).collect()))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            self.hero.ability_cards_cache = Some((ab_key, built));
        }
    }

    fn ensure_hero_options_cache(
        &mut self,
        hero: &str,
        persona: bool,
        active_slot: &str,
        rarity: &Option<String>,
        sort: SortMode,
        gd_id: usize,
    ) {
        let active_slot = active_slot.to_string();
        let opts_key = HeroOptionsKey {
            hero: hero.to_string(),
            persona,
            slot: active_slot.clone(),
            rarity: rarity.clone(),
            sort,
            catalog_rev: self.catalog_state.rev,
            gd_id,
        };
        if self.hero.options_cache.as_ref().map(|(k, _)| k) != Some(&opts_key) {
            let base = self
                .hero
                .slots_cache
                .as_ref()
                .and_then(|(_, c)| c.slot_indices.get(&active_slot))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut filtered: Vec<(usize, &Skin)> = base
                .iter()
                .copied()
                .filter_map(|i| self.catalog.skins.get(i).map(|s| (i, s)))
                .filter(|(_, s)| rarity.as_ref().is_none_or(|r| s.rarity == *r))
                .collect();
            sort_indexed_skins(&mut filtered, sort);
            let indices = filtered.into_iter().map(|(i, _)| i).collect();
            self.hero.options_cache = Some((opts_key, indices));
        }
    }

    pub(super) fn hero_slots(
        &mut self,
        ctx: &egui::Context,
        hero: &str,
        gl: Option<&Arc<eframe::glow::Context>>,
    ) {
        let gem_textures = self.ensure_gem_textures(ctx);
        let active_idx = self.active_index();
        let rarity = self.filters.rarity.clone();
        let sort = self.filters.sort;
        let cached_gd = crate::gamedata::cached();
        let gd_id = cached_gd.as_ref().map_or(0, |gd| Arc::as_ptr(gd) as usize);

        self.ensure_hero_slots_cache(hero, gd_id, cached_gd.as_ref());
        let has_persona = self
            .hero
            .slots_cache
            .as_ref()
            .is_some_and(|(_, c)| c.has_persona);
        let persona = has_persona && self.hero.persona;
        if persona && hero != NO_HERO && gd_id == 0 && self.has_dota() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        self.ensure_hero_sets_cache(hero, persona);
        self.ensure_hero_ability_cards_cache(hero, persona, &rarity, sort);

        let active_slot = {
            let slots = self
                .hero
                .slots_cache
                .as_ref()
                .map(|(_, c)| c.slots.as_slice())
                .unwrap_or(&[]);
            let has_sets = self.hero.sets.as_ref().is_some_and(|(_, s)| !s.is_empty());
            let has_ab = self
                .hero
                .ability_cards_cache
                .as_ref()
                .is_some_and(|(_, a)| !a.is_empty());
            self.hero
                .slot
                .clone()
                .filter(|s| {
                    slots.contains(s) || (s == SETS && has_sets) || (s == ABILITY_FX && has_ab)
                })
                .or_else(|| slots.first().cloned())
                .unwrap_or_default()
        };
        self.ensure_hero_options_cache(hero, persona, &active_slot, &rarity, sort, gd_id);

        // Borrow disjoint fields of `self` with zero per-frame clones of profile maps or caches.
        let has_dota = self.has_dota();
        let cat = &self.catalog;
        let profile = profile_at(&self.profiles, active_idx);
        let selected: std::collections::HashSet<&str> =
            profile.skins.iter().map(String::as_str).collect();
        let Some((_, slots_cache)) = self.hero.slots_cache.as_ref() else {
            return;
        };
        let sets: &[(Skin, Vec<String>)] = self
            .hero
            .sets
            .as_ref()
            .map(|(_, s)| s.as_slice())
            .unwrap_or(&[]);
        let ability_slot_cards: &[(crate::ability_fx::SlotInfo, Vec<usize>)] = self
            .hero
            .ability_cards_cache
            .as_ref()
            .map(|(_, a)| a.as_slice())
            .unwrap_or(&[]);
        let option_indices: &[usize] = self
            .hero
            .options_cache
            .as_ref()
            .map(|(_, o)| o.as_slice())
            .unwrap_or(&[]);

        let hero_worn_skins: Vec<&Skin> = slots_cache
            .all_indices
            .iter()
            .filter_map(|&i| cat.skins.get(i))
            .filter(|s| selected.contains(s.id.as_str()))
            .collect();
        let ability_fx_prefix = format!("{hero}|");
        let mut gem_counted_skins = hero_worn_skins.clone();
        for (k, id) in &profile.persona_items {
            if k.starts_with(&ability_fx_prefix) {
                if let Some(skin) = cat.get(id) {
                    if !gem_counted_skins.iter().any(|s| s.id == skin.id) {
                        gem_counted_skins.push(skin);
                    }
                }
            }
        }
        let (hero_active_kin_count, hero_active_eth_count) = count_hero_active_gems(
            hero,
            &gem_counted_skins,
            &profile.kinetic_gems,
            &profile.ethereal_gems,
        );
        let ability_fx_equipped = profile
            .ability_effects
            .keys()
            .filter(|k| k.starts_with(&ability_fx_prefix))
            .count();
        let hero_persona_equipped = profile
            .persona_items
            .keys()
            .filter(|k| k.starts_with(&ability_fx_prefix))
            .count();
        let total_hero_equipped = hero_worn_skins.len()
            + ability_fx_equipped
            + hero_persona_equipped
            + hero_active_kin_count
            + hero_active_eth_count;
        let set_cards: Vec<&(Skin, Vec<String>)> = if active_slot == SETS {
            sets.iter()
                .filter(|(c, _)| rarity.as_ref().is_none_or(|r| c.rarity == *r))
                .collect()
        } else {
            Vec::new()
        };
        let abilities = resolve_hero_abilities(
            hero,
            persona,
            cat,
            &slots_cache.skin_indices,
            &selected,
            profile,
            &ability_fx_prefix,
        );

        let mut view = HeroSlotsView {
            hero,
            persona,
            has_dota,
            active_slot: &active_slot,
            rarity: rarity.as_deref(),
            sort,
            cat,
            favorites: &self.config.favorites,
            rarities: &self.catalog_state.cached_rarities.1,
            profile,
            selected,
            slots_cache,
            sets,
            ability_slot_cards,
            option_indices,
            set_cards,
            gem_items_list: cached_gd.as_deref().map(|gd| gd.index.gem_items_slice()),
            gem_palette: cached_gd
                .as_deref()
                .map(|gd| gd.gem_palette.as_slice())
                .unwrap_or(&[]),
            ethereal_list: cached_gd
                .as_deref()
                .map(|gd| gd.ethereal_gems.as_slice())
                .unwrap_or(&[]),
            gem_textures: gem_textures.as_ref(),
            patch_impact: &self.runtime.patch.impact,
            ability_fx_equipped,
            total_hero_equipped,
            current: None,
        };
        view.current = view.equipped(&active_slot).map(|s| s.id.as_str());

        let assets = &self.assets;
        let icons = &mut self.icons;
        let hero_preview = &mut self.previews.hero;
        let hero_preview_error = self.previews.hero_error.as_deref();
        let mut ev = HeroSlotEvents::default();

        content_panel(ctx, |ui| {
            draw_hero_header(ui, &view, assets, icons, &abilities, &mut ev);
            let width = ui.available_width();
            if hero != NO_HERO && width >= 760.0 {
                let height = (ui.available_height() - 8.0).max(1.0);
                let model_width = (width * 0.36).clamp(280.0, 430.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    ui.allocate_ui_with_layout(
                        egui::vec2(model_width, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            draw_hero_model_pane(
                                ui,
                                hero_preview.as_mut(),
                                hero_preview_error,
                                gl,
                                height,
                            );
                        },
                    );
                    ui.allocate_ui_with_layout(
                        egui::vec2(width - model_width - 16.0, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("hero_slots_page")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    draw_hero_items_pane(ui, &view, assets, icons, &mut ev);
                                });
                        },
                    );
                });
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("hero_slots_page")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if hero != NO_HERO {
                            draw_hero_model_pane(
                                ui,
                                hero_preview.as_mut(),
                                hero_preview_error,
                                gl,
                                340.0,
                            );
                            ui.add_space(16.0);
                        }
                        draw_hero_items_pane(ui, &view, assets, icons, &mut ev);
                    });
            }
        });

        self.apply_hero_slot_events(hero, ev);
    }

    fn apply_hero_slot_events(&mut self, hero: &str, ev: HeroSlotEvents) {
        if ev.back {
            self.filters.hero.clear();
            self.hero.slot = None;
            self.hero.persona = false;
        }
        if let Some(p) = ev.switch_persona {
            self.hero.persona = p;
            self.hero.slot = None;
        }
        if let Some(s) = ev.new_slot {
            self.hero.slot = Some(s);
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
                    profile
                        .ability_effects
                        .retain(|k, _| !k.starts_with(&prefix));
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
                            let changed = profile.ability_effects.get(&key).map(String::as_str)
                                != Some(id.as_str());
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

fn count_hero_active_gems(
    hero: &str,
    hero_worn_skins: &[&Skin],
    active_kinetics: &std::collections::BTreeMap<String, Vec<u32>>,
    active_ethereals: &std::collections::BTreeMap<String, crate::config::EtherealPick>,
) -> (usize, usize) {
    let mut ids: Vec<u32> = Vec::new();
    for s in hero_worn_skins {
        if let Some(list) = active_kinetics
            .get(&s.id)
            .or_else(|| active_kinetics.get(&s.name))
        {
            for &id in list {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    let hero_norm = crate::schema::norm(hero);
    for (k, list) in active_kinetics {
        if crate::gems::parse_hero_key(k).is_some_and(|(h, _)| crate::schema::norm(h) == hero_norm)
        {
            for &id in list {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    let eth = hero_worn_skins
        .iter()
        .filter(|s| active_ethereals.contains_key(&s.id) || active_ethereals.contains_key(&s.name))
        .count()
        + active_ethereals
            .keys()
            .filter(|k| {
                crate::gems::parse_hero_key(k)
                    .is_some_and(|(h, _)| crate::schema::norm(h) == hero_norm)
            })
            .count();
    (ids.len(), eth)
}

fn resolve_hero_abilities(
    hero: &str,
    persona: bool,
    cat: &Catalog,
    skin_indices: &[usize],
    selected: &std::collections::HashSet<&str>,
    profile: &Profile,
    ability_fx_prefix: &str,
) -> Vec<crate::ability_fx::HeroAbility> {
    if hero == NO_HERO {
        return Vec::new();
    }
    let persona_extra: Vec<Skin> = if persona {
        catalog::persona_slot_skins(cat, &profile.persona_items)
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
        item.item.style = profile.styles.get(&item.item.name).copied().unwrap_or(0);
    }
    let picks: Vec<_> = profile
        .ability_effects
        .iter()
        .filter_map(|(key, id)| {
            let slot = key.strip_prefix(ability_fx_prefix)?.parse::<u32>().ok()?;
            let skin = cat.get(id).or_else(|| cat.get_by_name_ci(id))?;
            let mut item = crate::visuals::ItemRef::of(skin);
            item.style = profile.styles.get(&item.name).copied().unwrap_or(0);
            Some(crate::ability_fx::AbilityEffectPick {
                hero: hero.to_string(),
                slot,
                item,
            })
        })
        .collect();
    crate::ability_fx::loadout_abilities(hero, persona, &items, &picks)
}

fn draw_hero_header(
    ui: &mut egui::Ui,
    v: &HeroSlotsView<'_>,
    assets: &Path,
    icons: &mut IconLoader,
    abilities: &[crate::ability_fx::HeroAbility],
    ev: &mut HeroSlotEvents,
) {
    let hero = v.hero;
    let portrait = v.slots_cache.portrait.as_deref();
    let skin_indices = &v.slots_cache.skin_indices;
    let total_hero_equipped = v.total_hero_equipped;
    let has_persona = v.slots_cache.has_persona;
    let persona_name = v.slots_cache.persona_name.as_deref();
    let persona = v.persona;
    let mut back = false;
    let mut clear_hero = false;
    let mut switch_persona = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if theme::button(
            ui,
            Some(Icon::Back),
            "",
            egui::vec2(34.0, 48.0),
            Kind::Secondary,
        )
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
                ui.painter().rect_filled(
                    rect,
                    Rounding::same(theme::R_MD + 1.0),
                    theme::SURFACE_HI,
                );
                theme::paint_icon(
                    ui.painter(),
                    rect.center(),
                    Icon::Catalog,
                    20.0,
                    theme::TEXT_FAINT,
                );
            }
        }
        ui.painter().rect_stroke(
            rect,
            Rounding::same(theme::R_MD + 1.0),
            Stroke::new(1.0_f32, Color32::from_white_alpha(20)),
        );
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
                && theme::button(
                    ui,
                    Some(Icon::Delete),
                    label,
                    egui::Vec2::ZERO,
                    Kind::Secondary,
                )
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
                    .map(|o| {
                        theme::galley(ui, o, FontId::proportional(13.0), theme::TEXT, 360.0)
                            .size()
                            .x
                            + 30.0
                    })
                    .sum::<f32>()
                    + 6.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(seg_w.min(ui.max_rect().width()), 56.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        theme::caption(ui, crate::tr!("Облик", "Look"));
                        if let Some(i) =
                            theme::segmented(ui, "persona", &looks, usize::from(persona))
                        {
                            switch_persona = Some(i == 1);
                        }
                    },
                );
            }
            if !abilities.is_empty() {
                draw_ability_group(
                    ui,
                    icons,
                    abilities,
                    false,
                    crate::tr!("Способности", "Abilities"),
                );
                draw_ability_group(
                    ui,
                    icons,
                    abilities,
                    true,
                    crate::tr!("Врождённые", "Innate"),
                );
            }
        });
        ui.add_space(10.0);
    }
    ev.back |= back;
    ev.clear_hero |= clear_hero;
    if switch_persona.is_some() {
        ev.switch_persona = switch_persona;
    }
}
