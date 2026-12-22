//! "Heroes" tab: pick a hero, see its slots like the in-game armory, and choose
//! an item per slot for the active preset.

use super::*;

mod picker;
mod slot_grids;
mod slots;
mod tiles;

const TILE_W: f32 = 128.0;
const TILE_H: f32 = 104.0;
const HERO_W: f32 = 150.0;
const HERO_H: f32 = 100.0;
const GAP: f32 = 12.0;

fn draw_ability_group(
    ui: &mut egui::Ui,
    icons: &mut crate::icons::IconLoader,
    abilities: &[crate::ability_fx::HeroAbility],
    innate: bool,
    title: &str,
) {
    let list: Vec<_> = abilities.iter().filter(|a| a.innate == innate).collect();
    if list.is_empty() {
        return;
    }
    let width = (list.len() as f32 * 44.0 - 6.0)
        .max(96.0)
        .min(ui.max_rect().width());
    ui.allocate_ui_with_layout(
        egui::vec2(width, 56.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            theme::caption(ui, title);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for ability in list {
                    let key = format!("ability:{}", ability.icon);
                    let texture = icons.get(&key, Some(&ability.icon), None);
                    let (rect, response) =
                        ui.allocate_exact_size(egui::vec2(38.0, 38.0), Sense::hover());
                    let h = ui.ctx().animate_bool_with_time(
                        response.id.with("h"),
                        response.hovered(),
                        0.1,
                    );
                    let r = Rounding::same(6.0);
                    ui.painter().rect_filled(rect, r, theme::SURFACE_HI);
                    if let Some(texture) = texture {
                        egui::Image::new(egui::load::SizedTexture::new(texture.id(), rect.size()))
                            .rounding(r)
                            .tint(theme::lerp_color(
                                Color32::from_gray(232),
                                Color32::WHITE,
                                h,
                            ))
                            .paint_at(ui, rect);
                    }
                    let border = theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, h);
                    ui.painter()
                        .rect_stroke(rect, r, Stroke::new(1.0 + 0.5 * h, border));
                    response.on_hover_text(ability.label());
                }
            });
        },
    );
}

/// Display order of slots; unknown slots go last, persona variants after their base.
const SLOT_ORDER: &[&str] = &[
    "weapon",
    "offhand_weapon",
    "weapon2",
    "head",
    "shoulder",
    "arms",
    "armor",
    "back",
    "belt",
    "neck",
    "legs",
    "tail",
    "gloves",
    "mount",
    "summon",
    "misc",
    "body_head",
    "costume",
    "shapeshift",
    "hero_base",
    "ability1",
    "ability2",
    "ability3",
    "ability4",
    "ability_ultimate",
    "ambient_effects",
    "taunt",
    "voice",
    "persona_selector",
    // general (not hero) slots
    "courier",
    "ward",
    "terrain",
    "weather",
    "river_vial",
    "emblem",
    "hud_skin",
    "cursor_pack",
    "announcer",
    "mega_kills",
    "music",
    "loading_screen",
    "versus_screen",
    "teleport_effect",
    "streak_effect",
    "map_effect",
    "multikill_banner",
    "heroic_statue",
    "pet_effigy",
    "radiant_creeps",
    "dire_creeps",
    "radiant_siege_creeps",
    "dire_siege_creeps",
    "radiant_towers",
    "dire_towers",
    "roshan",
    "tormentor",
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
    let pos = SLOT_ORDER
        .iter()
        .position(|s| *s == base)
        .unwrap_or(SLOT_ORDER.len());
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
            ui.allocate_space(egui::vec2(
                ui.available_width().max(0.0),
                start as f32 * row_h,
            ));
            ui.skip_ahead_auto_ids(start - 1);
        }
        for row_idx in start..end {
            ui.push_id(row_idx, |ui| add_row(ui, row_idx));
        }
        if end < total_rows {
            ui.allocate_space(egui::vec2(
                ui.available_width().max(0.0),
                (total_rows - end) as f32 * row_h,
            ));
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
    pub(super) fn heroes_central(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
    ) {
        self.icons.begin_frame(ctx);
        if self.filters.hero.is_empty() {
            self.hero_picker(ctx);
        } else {
            let hero = self.filters.hero.clone();
            self.hero_slots(ctx, &hero, gl);
        }
    }
}

/// A page on the content panel.
fn content_panel(ctx: &egui::Context, add: impl FnOnce(&mut egui::Ui)) {
    egui::CentralPanel::default()
        .frame(page_frame())
        .show(ctx, add);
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
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    egui::vec2(400.0, 260.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .vertical_scroll_offset(scroll_y)
                        .show(ui, |ui| {
                            show_virtual_rows(ui, "test_grid", row_h, 20, |ui, row_idx| {
                                let (_, resp) = ui.allocate_exact_size(
                                    egui::vec2(100.0, row_h),
                                    egui::Sense::click(),
                                );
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
