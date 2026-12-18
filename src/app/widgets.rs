use super::*;

// ---------------------------------------------------------------- pieces

/// Filter dropdown; empty `value` means "all".
pub(super) fn combo(
    ui: &mut egui::Ui,
    id: &str,
    all_label: &str,
    width: f32,
    value: &mut String,
    options: &[String],
    label: impl Fn(&str) -> String,
) {
    let shown = if value.is_empty() {
        all_label.to_string()
    } else {
        label(value)
    };
    theme::combo(ui, id, shown, width, |ui| {
        ui.selectable_value(value, String::new(), all_label);
        for opt in options {
            ui.selectable_value(value, opt.clone(), label(opt));
        }
    });
}

/// Frame of a page on the content panel: inside the panel, with its padding.
pub(super) fn page_frame() -> egui::Frame {
    egui::Frame::none()
        .outer_margin(egui::Margin { left: 0.0, right: PANEL_GAP, top: 0.0, bottom: 0.0 })
        .inner_margin(egui::Margin { left: 20.0, right: 12.0, top: 16.0, bottom: 0.0 })
}

/// A coloured dot and a line of text after it.
pub(super) fn status_line(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    ui.horizontal(|ui| {
        let (d, _) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), Sense::hover());
        ui.painter().circle_filled(d.center(), 3.5, color);
        ui.label(egui::RichText::new(text).size(12.5).color(theme::TEXT_DIM));
    })
    .response
}

pub(super) fn dialog_title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(bold_font(17.0)).color(theme::TEXT));
    ui.add_space(4.0);
}

pub(super) fn dialog_text(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.label(egui::RichText::new(text).size(13.0).color(color));
}

/// A dialog's row of buttons, right-aligned (the first one added is rightmost).
pub(super) fn dialog_buttons(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let size = egui::vec2(ui.available_width(), theme::CONTROL_H);
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), add);
}

/// The empty result of a search or filter.
pub(super) fn nothing_found(ui: &mut egui::Ui, hint: &str) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), Sense::hover());
        ui.painter().rect_filled(r, Rounding::same(theme::R_LG), theme::SURFACE);
        theme::paint_icon(ui.painter(), r.center(), Icon::Search, 20.0, theme::TEXT_FAINT);
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found"))
                .font(bold_font(15.0))
                .color(theme::TEXT),
        );
        ui.label(egui::RichText::new(hint).size(12.5).color(theme::TEXT_FAINT));
    });
}

pub(super) fn brand(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        brand_mark(ui, 32.0);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // manual letter spacing: extra_letter_spacing with Segoe UI splits the pair «DO»
            spaced_label(ui, "DOTA SKINS", bold_font(14.5), theme::TEXT, 1.4);
            ui.label(
                egui::RichText::new(crate::tr!("лаунчер косметики", "cosmetics launcher"))
                    .size(11.5)
                    .color(theme::TEXT_FAINT),
            );
        });
    });
}

/// The launcher icon, `size` points square.
pub(super) fn brand_mark(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    // the launcher icon (res/icon.png), scaled once to the screen's pixel size
    let ppp = ui.ctx().pixels_per_point();
    let px = (size * ppp).round().max(1.0) as u32;
    let id = egui::Id::new(("brand_icon", px));
    let tex = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let img = image::load_from_memory(theme::APP_ICON_PNG)
            .map(|i| i.resize_exact(px, px, image::imageops::FilterType::Lanczos3).into_rgba8())
            .unwrap_or_default();
        let size = [img.width() as usize, img.height() as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        let tex = ui.ctx().load_texture(format!("brand_icon_{px}"), color, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
        .rounding(Rounding::same(size * 0.25))
        .paint_at(ui, rect);
}

/// Text with even letter spacing: each glyph laid out on its own and placed by
/// its own width, so no kerning pair can open a gap.
/// Bold face read directly for exact outline metrics (egui only exposes pixel-rounded,
/// padded glyph boxes, which makes optical spacing uneven by up to a pixel).
pub(super) fn bold_outlines() -> Option<&'static ab_glyph::FontRef<'static>> {
    static FONT: std::sync::OnceLock<Option<ab_glyph::FontRef<'static>>> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        let bytes = theme::semibold_font_bytes()?;
        ab_glyph::FontRef::try_from_slice(bytes).ok()
    })
    .as_ref()
}

#[derive(Clone)]
struct CachedSpacedLabel {
    /// `(char, x_offset)` computed from exact `ab_glyph` outlines; galleys are fetched
    /// from `epaint`'s own `GalleyCache` per frame so font atlas rebuilds never leave stale UVs.
    glyphs: std::sync::Arc<[(char, f32)]>,
    size: egui::Vec2,
}

pub(super) fn spaced_label(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: Color32, spacing: f32) {
    use ab_glyph::Font as _;
    let ppp = ui.ctx().pixels_per_point();
    let cache_id = egui::Id::new(("spaced_label", text, &font, spacing.to_bits(), ppp.to_bits()));
    let cached = ui
        .ctx()
        .data(|d| d.get_temp::<CachedSpacedLabel>(cache_id))
        .unwrap_or_else(|| {
            // Optical spacing: an even gap between the exact glyph outlines (from the font file)
            // plus the pair's kerning; the font's advance is not used: with it Segoe UI Bold's «D» drifts apart.
            struct G {
                ch: char,
                height: f32,
                id: Option<ab_glyph::GlyphId>,
                ink: Option<(f32, f32)>,
                advance: f32,
            }
            let outlines = bold_outlines();
            let glyphs: Vec<G> = text
                .chars()
                .map(|c| {
                    let galley = ui.fonts(|f| f.layout_no_wrap(c.to_string(), font.clone(), Color32::PLACEHOLDER));
                    let first = galley.rows.first().and_then(|r| r.glyphs.first()).cloned();
                    let advance = first.as_ref().map_or(galley.size().x, |g| g.advance_width);
                    let id = outlines.map(|f| f.glyph_id(c));
                    let exact = outlines.zip(id).and_then(|(f, id)| {
                        let units = f.h_advance_unscaled(id);
                        let b = f.outline(id)?.bounds;
                        (units > 0.0).then(|| {
                            let k = advance / units;
                            (b.min.x * k, b.max.x * k)
                        })
                    });
                    let ink = exact.or_else(|| {
                        first
                            .filter(|g| g.uv_rect.size.x > 0.0)
                            .map(|g| (g.pos.x + g.uv_rect.offset.x, g.pos.x + g.uv_rect.offset.x + g.uv_rect.size.x))
                    });
                    G { ch: c, height: galley.size().y, id, ink, advance }
                })
                .collect();
            let kern = |a: &G, b: &G| -> f32 {
                match (outlines, a.id, b.id) {
                    (Some(f), Some(x), Some(y)) if a.ink.is_some() && b.ink.is_some() => {
                        let units = f.h_advance_unscaled(x);
                        if units > 0.0 { f.kern_unscaled(x, y) * a.advance / units } else { 0.0 }
                    }
                    _ => 0.0,
                }
            };
            let space_w = font.size * 0.35;
            let mut placed = Vec::with_capacity(glyphs.len());
            let mut x = 0.0f32;
            for (i, g) in glyphs.iter().enumerate() {
                if i > 0 {
                    x += spacing + kern(&glyphs[i - 1], g);
                }
                let (left, w) = match g.ink {
                    Some((l, r)) => (l, r - l),
                    None => (0.0, g.advance.max(space_w)),
                };
                placed.push(x - left);
                x += w;
            }
            let height = glyphs.iter().map(|g| g.height).fold(0.0, f32::max);
            let pairs: Vec<(char, f32)> = glyphs.into_iter().map(|g| g.ch).zip(placed).collect();
            let built = CachedSpacedLabel {
                glyphs: std::sync::Arc::from(pairs),
                size: egui::vec2(x.max(0.0), height),
            };
            ui.ctx().data_mut(|d| d.insert_temp(cache_id, built.clone()));
            built
        });
    let (rect, _) = ui.allocate_exact_size(cached.size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let mut buf = [0u8; 4];
        let painter = ui.painter();
        for &(ch, off) in cached.glyphs.iter() {
            let s = ch.encode_utf8(&mut buf);
            let galley = ui.fonts(|f| f.layout_no_wrap(s.to_owned(), font.clone(), color));
            let px = ((rect.min.x + off) * ppp).round() / ppp;
            painter.galley(egui::pos2(px, rect.min.y), galley, color);
        }
    }
}

pub(crate) fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(egui::RichText::new(text).size(12.0).color(theme::TEXT_DIM));
}

/// Clickable swap-mode summary pill in the sidebar above Launch.
pub(super) fn mode_pill(ui: &mut egui::Ui, w: f32, icon: Icon, label: &str, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let p = ui.painter();
        let fill = theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover);
        let stroke = theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover);
        p.rect(rect, Rounding::same(theme::R_MD), fill, Stroke::new(1.0_f32, stroke));
        theme::paint_icon(p, Pos2::new(rect.min.x + 15.0, rect.center().y), icon, 12.0, color);
        let text_c = theme::lerp_color(theme::TEXT_DIM, theme::TEXT, hover);
        let g = theme::galley(ui, label, FontId::proportional(11.5), text_c, w - 38.0);
        p.galley(Pos2::new(rect.min.x + 28.0, rect.center().y - g.size().y / 2.0), g, text_c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Interactive selectable mode card on the Settings page.
pub(super) fn swap_mode_card(
    ui: &mut egui::Ui,
    w: f32,
    icon: Icon,
    title: &str,
    subtitle: &str,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 84.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let base_fill = theme::lerp_color(theme::INPUT, theme::SURFACE_HI, hover * 0.55);
        let act_fill = theme::lerp_color(theme::SURFACE_HI, theme::ACCENT.gamma_multiply(0.14), 0.35);
        let fill = theme::lerp_color(base_fill, act_fill, act);
        let stroke = theme::lerp_color(
            theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
            theme::ACCENT.gamma_multiply(0.85),
            act,
        );
        p.rect(rect, Rounding::same(theme::R_MD + 2.0), fill, Stroke::new(1.0 + 0.5 * act, stroke));

        // Icon badge top-left
        let badge = Rect::from_min_size(rect.min + egui::vec2(12.0, 12.0), egui::vec2(26.0, 26.0));
        let badge_fill = theme::lerp_color(theme::SURFACE, theme::ACCENT.gamma_multiply(0.22), act);
        p.rect_filled(badge, Rounding::same(theme::R_SM), badge_fill);
        theme::paint_icon(
            p,
            badge.center(),
            icon,
            13.0,
            theme::lerp_color(theme::TEXT_DIM, theme::ACCENT_HI, act),
        );

        // Radio indicator top-right
        let rc = Pos2::new(rect.max.x - 18.0, rect.min.y + 21.0);
        p.circle_stroke(rc, 6.5, Stroke::new(1.5_f32, theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act)));
        if act > 0.05 {
            p.circle_filled(rc, 3.5 * act, theme::ACCENT_HI);
        }

        // Title & wrapped subtitle
        let tg = theme::galley(ui, title, bold_font(13.0), theme::TEXT, w - 74.0);
        p.galley(Pos2::new(rect.min.x + 46.0, rect.min.y + 16.0), tg, theme::TEXT);

        let sub_color = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, act.max(hover));
        let mut job = egui::text::LayoutJob::simple(subtitle.to_owned(), FontId::proportional(11.5), sub_color, w - 24.0);
        job.wrap.max_rows = 2;
        job.wrap.break_anywhere = false;
        let sg = ui.fonts(|f| f.layout_job(job));
        p.galley(Pos2::new(rect.min.x + 12.0, rect.min.y + 44.0), sg, sub_color);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
pub(super) enum PresetMenuAction {
    Rename,
    Duplicate,
    ExportFile,
    ImportFile,
    CopyClipboard,
    PasteClipboard,
    Clear,
    Delete,
}

/// One row inside a preset dropdown menu: leading icon + clear label.
pub(super) fn preset_menu_item(ui: &mut egui::Ui, icon: Icon, label: &str, danger: bool) -> egui::Response {
    let w = ui.available_width().max(196.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.08);
        let p = ui.painter();
        let fill = if danger {
            theme::DANGER.gamma_multiply(0.14 * hover)
        } else {
            theme::SURFACE_HI.gamma_multiply(hover)
        };
        p.rect_filled(rect, Rounding::same(theme::R_SM), fill);
        let icon_c = if danger {
            theme::DANGER
        } else {
            theme::lerp_color(theme::TEXT_DIM, theme::TEXT, hover)
        };
        let text_c = if danger {
            theme::lerp_color(theme::DANGER, theme::ACCENT_HI, hover)
        } else {
            theme::lerp_color(theme::TEXT_DIM, theme::TEXT, 0.7 + 0.3 * hover)
        };
        theme::paint_icon(p, Pos2::new(rect.min.x + 15.0, rect.center().y), icon, 12.5, icon_c);
        let g = theme::galley(ui, label, FontId::proportional(12.5), text_c, w - 36.0);
        p.galley(Pos2::new(rect.min.x + 30.0, rect.center().y - g.size().y / 2.0), g, text_c);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A preset in the sidebar: a dot (lit when active), its name, item count and a (...) menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn profile_row(
    ui: &mut egui::Ui,
    w: f32,
    profile_id: u64,
    name: &str,
    count: usize,
    can_clear: bool,
    active: bool,
    can_delete: bool,
) -> (bool, Option<PresetMenuAction>) {
    ui.push_id(profile_id, |ui| {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0), Sense::click());
    let more_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - 28.0, rect.center().y - 11.0),
        egui::vec2(22.0, 22.0),
    );
    let more_resp = ui
        .interact(more_rect, resp.id.with(("more", profile_id)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(crate::tr!("Действия с пресетом", "Preset actions"));

    let popup_id = ui.make_persistent_id(("preset_menu", profile_id));
    let popup_open = ui.memory(|m| m.is_popup_open(popup_id));

    if more_resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    } else if resp.secondary_clicked() {
        ui.memory_mut(|m| m.open_popup(popup_id));
    }

    if ui.is_rect_visible(rect) {
        let row_hovered = resp.hovered() || more_resp.hovered() || popup_open;
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), row_hovered, 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let more_h = ui
            .ctx()
            .animate_bool_with_time(more_resp.id.with("mh"), more_resp.hovered() || popup_open, 0.1);
        let p = ui.painter();
        let fill = theme::lerp_color(theme::SURFACE.gamma_multiply(hover), theme::SURFACE_HI, act);
        let stroke = theme::lerp_color(Color32::TRANSPARENT, theme::BORDER, act);
        p.rect(rect, Rounding::same(theme::R_MD), fill, Stroke::new(1.0_f32, stroke));

        let dot = Pos2::new(rect.min.x + 15.0, rect.center().y);
        if act > 0.01 {
            p.circle_filled(dot, 6.5, theme::ACCENT.gamma_multiply(0.22 * act));
        }
        p.circle_filled(dot, 3.2, theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act));

        // (...) menu trigger on the right edge
        let show_more = if active || popup_open { 1.0 } else { hover };
        if show_more > 0.02 {
            p.rect_filled(
                more_rect,
                Rounding::same(theme::R_SM),
                theme::BG.gamma_multiply(0.65 * more_h),
            );
            let dot_c = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT, more_h).gamma_multiply(show_more);
            for dx in [-4.5_f32, 0.0, 4.5] {
                p.circle_filled(Pos2::new(more_rect.center().x + dx, more_rect.center().y), 1.3, dot_c);
            }
        }

        // Item count pill to the left of (...)
        let count_txt = count.to_string();
        let count_color = if count > 0 {
            theme::lerp_color(theme::EQUIPPED.gamma_multiply(0.85), theme::EQUIPPED, act)
        } else {
            theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, act)
        };
        let cg = theme::galley(ui, &count_txt, bold_font(11.0), count_color, f32::INFINITY);
        let pill_w = (cg.size().x + 11.0).max(20.0);
        let pill_right = more_rect.min.x - 4.0;
        let pill = Rect::from_min_size(
            Pos2::new(pill_right - pill_w, rect.center().y - 9.5),
            egui::vec2(pill_w, 19.0),
        );
        let pill_bg = if count > 0 {
            theme::EQUIPPED.gamma_multiply(0.11 + 0.05 * act)
        } else {
            theme::BG.gamma_multiply(0.7)
        };
        p.rect_filled(pill, Rounding::same(9.5), pill_bg);
        p.galley(pill.center() - cg.size() / 2.0, cg, count_color);

        let text_color = theme::lerp_color(theme::TEXT_DIM, theme::TEXT, act.max(hover));
        let font = if active { bold_font(13.5) } else { FontId::proportional(13.5) };
        let ng = theme::galley(ui, name, font, text_color, (pill.min.x - rect.min.x - 34.0).max(20.0));
        p.galley(
            Pos2::new(rect.min.x + 28.0, rect.center().y - ng.size().y / 2.0),
            ng,
            text_color,
        );
    }

    let mut chosen: Option<PresetMenuAction> = None;
    egui::popup_below_widget(
        ui,
        popup_id,
        &more_resp,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(204.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            if preset_menu_item(ui, Icon::Edit, crate::tr!("Переименовать…", "Rename…"), false).clicked() {
                chosen = Some(PresetMenuAction::Rename);
            }
            if preset_menu_item(ui, Icon::Copy, crate::tr!("Дублировать", "Duplicate"), false).clicked() {
                chosen = Some(PresetMenuAction::Duplicate);
            }
            ui.separator();
            if preset_menu_item(ui, Icon::Upload, crate::tr!("Экспорт в JSON…", "Export to JSON…"), false).clicked() {
                chosen = Some(PresetMenuAction::ExportFile);
            }
            if preset_menu_item(ui, Icon::Download, crate::tr!("Импорт из JSON…", "Import from JSON…"), false).clicked() {
                chosen = Some(PresetMenuAction::ImportFile);
            }
            if preset_menu_item(ui, Icon::Save, crate::tr!("Копировать код", "Copy JSON"), false).clicked() {
                chosen = Some(PresetMenuAction::CopyClipboard);
            }
            if preset_menu_item(ui, Icon::Paste, crate::tr!("Вставить из буфера", "Paste from clipboard"), false).clicked() {
                chosen = Some(PresetMenuAction::PasteClipboard);
            }
            if can_clear || can_delete {
                ui.separator();
            }
            if can_clear {
                let clear_lbl = if count > 0 {
                    crate::trf!("Очистить пресет ({count})…", "Clear preset ({count})…")
                } else {
                    crate::tr!("Очистить пресет…", "Clear preset…").to_string()
                };
                if preset_menu_item(ui, Icon::Close, &clear_lbl, true).clicked() {
                    chosen = Some(PresetMenuAction::Clear);
                }
            }
            if can_delete {
                if preset_menu_item(ui, Icon::Delete, crate::tr!("Удалить пресет…", "Delete preset…"), true).clicked() {
                    chosen = Some(PresetMenuAction::Delete);
                }
            }
            if chosen.is_some() {
                ui.memory_mut(|m| m.close_popup());
            }
        },
    );

    let clicked = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !more_resp.clicked();
    (clicked, chosen)
    }).inner
}

pub(super) fn empty_state(
    ui: &mut egui::Ui,
    error_text: &str,
    assets: &Path,
    want_reload: &mut bool,
    want_open: &mut bool,
) {
    let searched: Vec<String> = config::assets_candidates()
        .iter()
        .map(|p| p.display().to_string())
        .collect();

    ui.add_space(50.0);
    ui.vertical_centered(|ui| {
        egui::Frame::none()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .rounding(Rounding::same(theme::R_LG + 2.0))
            .inner_margin(egui::Margin::same(28.0))
            .show(ui, |ui| {
                ui.set_max_width(520.0);
                ui.vertical_centered(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(52.0, 52.0), Sense::hover());
                    ui.painter().rect_filled(r, Rounding::same(theme::R_LG), theme::DANGER.gamma_multiply(0.12));
                    theme::paint_icon(ui.painter(), r.center(), Icon::Warning, 22.0, theme::DANGER);
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(crate::tr!("Каталог не загружен", "Catalog not loaded"))
                            .font(bold_font(20.0))
                            .color(theme::TEXT),
                    );
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(error_text).color(theme::DANGER));
                    ui.add_space(14.0);
                    theme::caption(ui, crate::tr!("Где искали catalog.json", "Where catalog.json was searched"));
                    for path in &searched {
                        ui.label(
                            egui::RichText::new(path)
                                .monospace()
                                .size(11.5)
                                .color(theme::TEXT_DIM),
                        );
                    }
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(crate::trf!("Текущая папка assets: {}", "Current assets folder: {}", assets.display()))
                            .size(11.5)
                            .color(theme::TEXT_FAINT),
                    );
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        let w = 180.0;
                        let pad = (ui.available_width() - w * 2.0 - 8.0).max(0.0) / 2.0;
                        ui.add_space(pad);
                        if theme::button(ui, Some(Icon::Reload), crate::tr!("Перезагрузить", "Reload"), egui::vec2(w, 0.0), Kind::Secondary).clicked() {
                            *want_reload = true;
                        }
                        if theme::button(ui, Some(Icon::Folder), crate::tr!("Открыть папку assets", "Open the assets folder"), egui::vec2(w, 0.0), Kind::Primary).clicked() {
                            *want_open = true;
                        }
                    });
                });
            });
    });
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum CardAction {
    None,
    Toggle,
    Preview,
    Favorite,
    Files,
    /// Next style of the item (`Profile::styles`).
    Style(u32),
    /// Open prismatic gem colour picker (`Profile::gems`).
    Gem,
}

/// Catalog sort orders.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SortMode {
    Default,
    Rarity,
    Name,
    Newest,
}

impl SortMode {
    const ALL: [SortMode; 4] = [SortMode::Default, SortMode::Rarity, SortMode::Newest, SortMode::Name];

    pub(super) fn label(self) -> &'static str {
        match self {
            SortMode::Default => crate::tr!("По герою и слоту", "By hero and slot"),
            SortMode::Rarity => crate::tr!("Сначала редкие", "Rarest first"),
            SortMode::Name => crate::tr!("По названию", "By name"),
            SortMode::Newest => crate::tr!("Сначала новые", "Newest first"),
        }
    }
}

pub(super) fn rarity_rank(r: &str) -> usize {
    RARITY_ORDER.iter().position(|x| *x == r).unwrap_or(0)
}

pub(super) fn sort_indexed_skins(list: &mut [(usize, &Skin)], mode: SortMode) {
    match mode {
        SortMode::Default => {}
        SortMode::Rarity => list.sort_by_key(|(_, s)| std::cmp::Reverse(rarity_rank(&s.rarity))),
        SortMode::Name => list.sort_by_cached_key(|(_, s)| s.name.to_lowercase()),
        SortMode::Newest => list.sort_by_key(|(_, s)| std::cmp::Reverse(s.index.unwrap_or(0))),
    }
}

pub(super) fn sort_combo(ui: &mut egui::Ui, id: &str, current: SortMode) -> Option<SortMode> {
    let mut picked = current;
    theme::combo(ui, id, current.label(), 160.0, |ui| {
        for m in SortMode::ALL {
            ui.selectable_value(&mut picked, m, m.label());
        }
    });
    (picked != current).then_some(picked)
}

pub(super) fn gem_badge_for(
    skin: &Skin,
    active_gems: &std::collections::BTreeMap<String, String>,
    gem_items: Option<&[String]>,
    palette: &[crate::gems::GemColor],
) -> Option<Option<(String, [u8; 3])>> {
    if !crate::gems::supports_gem(skin, gem_items) {
        return None;
    }
    let picked = active_gems
        .get(&skin.id)
        .or_else(|| active_gems.get(&skin.name));
    let Some(color_name) = picked else {
        return Some(None);
    };
    if let Some(gc) = palette.iter().find(|c| c.name.eq_ignore_ascii_case(color_name.trim())) {
        Some(Some((gc.label.clone(), gc.rgb)))
    } else {
        Some(Some((crate::gems::pretty_name(color_name), [0xA0, 0xD0, 0xFF])))
    }
}

pub(crate) fn card_gem_badge_for(
    skin: &Skin,
    active_gems: &std::collections::BTreeMap<String, String>,
    active_kinetics: &std::collections::BTreeMap<String, Vec<u32>>,
    active_ethereals: &std::collections::BTreeMap<String, config::EtherealPick>,
    gem_items: Option<&[String]>,
    palette: &[crate::gems::GemColor],
    ethereals: &[crate::gems::EtherealGem],
) -> CardGemBadge {
    let can_open = !skin.is_general() && skin.slot != "set";
    if !can_open {
        return CardGemBadge::default();
    }
    let prism = gem_badge_for(skin, active_gems, gem_items, palette);
    let kin_count = active_kinetics
        .get(&skin.id)
        .or_else(|| active_kinetics.get(&skin.name))
        .map_or(0, Vec::len);
    let eth_pick = active_ethereals
        .get(&skin.id)
        .or_else(|| active_ethereals.get(&skin.name));
    let eth_info = eth_pick.map(|p| {
        if let Some(e) = ethereals.iter().find(|e| e.id == p.effect) {
            let rgb = crate::gems::ethereal_rgb(e, p.color.as_deref(), palette)
                .unwrap_or([0x88, 0xD4, 0xFF]);
            (e.label().to_string(), rgb)
        } else {
            (crate::tr!("Эфирный", "Ethereal").to_string(), [0x88, 0xD4, 0xFF])
        }
    });

    let mut parts: Vec<String> = Vec::new();
    if let Some(Some((ref lbl, _))) = prism {
        parts.push(lbl.clone());
    }
    if kin_count > 0 {
        parts.push(crate::trf!("Кин. ×{kin_count}", "Kin. ×{kin_count}"));
    }
    if let Some((ref lbl, _)) = eth_info {
        parts.push(lbl.clone());
    }
    let summary = (!parts.is_empty()).then(|| parts.join(" · "));

    let (pill, kind) = if let Some(Some((lbl, rgb))) = prism {
        let txt = if parts.len() > 1 { parts.join(" · ") } else { lbl };
        (Some((txt, Some(rgb))), Some(SlotGemKind::Prismatic(rgb)))
    } else if let Some((lbl, rgb)) = eth_info {
        let txt = if kin_count > 0 {
            crate::trf!("{lbl} · Кин. ×{kin_count}", "{lbl} · Kin. ×{kin_count}")
        } else {
            lbl
        };
        (Some((txt, Some(rgb))), Some(SlotGemKind::Ethereal(rgb)))
    } else if kin_count > 0 {
        (
            Some((
                crate::trf!("Кин. ×{kin_count}", "Kin. ×{kin_count}"),
                Some([0xD4, 0xA8, 0x6A]),
            )),
            Some(SlotGemKind::Kinetic),
        )
    } else if prism.is_some() {
        (Some((crate::tr!("Призм. гем", "Prismatic gem").to_string(), None)), None)
    } else {
        (None, None)
    };

    CardGemBadge { can_open, pill, kind, summary }
}

/// Paints Dota 2's native socket indicator (`socket_full` when socketed, `socket_empty` when empty).
pub(crate) fn paint_dota_gem_icon(
    ui: &egui::Ui,
    rect: Rect,
    kind: Option<SlotGemKind>,
    textures: Option<&GemTextures>,
    alpha: f32,
) {
    let side = rect.width().min(rect.height());
    let sq = Rect::from_center_size(rect.center(), egui::vec2(side, side));
    let uv = Rect::from_min_max(Pos2::new(0.14, 0.14), Pos2::new(0.86, 0.86));
    match (kind, textures) {
        (Some(k), Some(t)) if t.socket_full.is_some() => {
            let tex = t.socket_full.as_ref().unwrap();
            let base = Color32::from_rgb(225, 232, 240);
            let tint = match k {
                SlotGemKind::Prismatic([r, g, b]) | SlotGemKind::Ethereal([r, g, b]) => {
                    theme::lerp_color(base, Color32::from_rgb(r, g, b), 0.35)
                }
                SlotGemKind::Kinetic => base,
            };
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), sq.size()))
                .uv(uv)
                .tint(tint.gamma_multiply(alpha))
                .paint_at(ui, sq);
        }
        (None, Some(t)) if t.socket_empty.is_some() => {
            let tex = t.socket_empty.as_ref().unwrap();
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), sq.size()))
                .uv(uv)
                .tint(Color32::from_rgb(212, 220, 228).gamma_multiply(alpha))
                .paint_at(ui, sq);
        }
        _ => {
            let base = Color32::from_rgb(212, 220, 228);
            let col = match kind {
                Some(SlotGemKind::Prismatic([r, g, b])) | Some(SlotGemKind::Ethereal([r, g, b])) => {
                    theme::lerp_color(base, Color32::from_rgb(r, g, b), 0.35)
                }
                Some(SlotGemKind::Kinetic) | None => base,
            }
            .gamma_multiply(alpha);
            let c = sq.center();
            let hex_pts = |r: f32| -> Vec<Pos2> {
                (0..6)
                    .map(|i| {
                        let ang = (i as f32) * std::f32::consts::FRAC_PI_3;
                        Pos2::new(c.x + r * ang.cos(), c.y + r * ang.sin())
                    })
                    .collect()
            };
            let outer = hex_pts(side * 0.42);
            ui.painter().add(egui::Shape::closed_line(outer, Stroke::new((side * 0.12).max(1.4), col)));
            if kind.is_some() {
                ui.painter().add(egui::Shape::convex_polygon(hex_pts(side * 0.22), col, Stroke::NONE));
            }
        }
    }
}

pub(super) enum SocketCardIcon<'a> {
    Prismatic(Option<(&'a egui::TextureHandle, &'a egui::TextureHandle)>, Option<[u8; 3]>),
    Plain(Option<&'a egui::TextureHandle>),
}

/// Visual Dota-style socket slot card shown in the Gems modal header.
/// Returns `(card_clicked, clear_clicked)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn gem_socket_card(
    ui: &mut egui::Ui,
    title: &str,
    value: &str,
    icon: SocketCardIcon<'_>,
    accent_rgb: Option<[u8; 3]>,
    selected: bool,
    can_clear: bool,
    w: f32,
) -> (bool, bool) {
    let h = 56.0f32;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let pointer = occluded_pointer(ui, &resp);
    let clear_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - 26.0, rect.center().y - 10.0),
        egui::vec2(20.0, 20.0),
    );
    let on_clear = can_clear && pointer.is_some_and(|p| clear_rect.contains(p));

    let p = ui.painter();
    let fill = if selected {
        theme::SURFACE_HI
    } else if resp.hovered() {
        theme::SURFACE_HI.gamma_multiply(0.82)
    } else {
        theme::SURFACE
    };
    let border = if selected {
        accent_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI)
    } else if resp.hovered() {
        theme::BORDER_HI
    } else {
        theme::BORDER
    };
    p.rect(rect, Rounding::same(theme::R_MD), fill, Stroke::new(if selected { 1.6_f32 } else { 1.0_f32 }, border));

    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
        egui::vec2(48.0, 32.0),
    );
    let round = Rounding::same(5.0);
    let text_x = match icon {
        SocketCardIcon::Prismatic(Some((base, mask)), rgb) => {
            egui::Image::new(egui::load::SizedTexture::new(base.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let tint = rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(Color32::from_rgb(0xC2, 0xCC, 0xDA));
            egui::Image::new(egui::load::SizedTexture::new(mask.id(), icon_rect.size()))
                .rounding(round)
                .tint(tint)
                .paint_at(ui, icon_rect);
            p.rect_stroke(icon_rect, round, Stroke::new(1.0_f32, Color32::from_white_alpha(32)));
            icon_rect.max.x + 10.0
        }
        SocketCardIcon::Plain(Some(tex)) => {
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let bcol = accent_rgb
                .map(|[r, g, b]| Color32::from_rgba_unmultiplied(r, g, b, 160))
                .unwrap_or(Color32::from_white_alpha(28));
            p.rect_stroke(icon_rect, round, Stroke::new(1.1_f32, bcol));
            icon_rect.max.x + 10.0
        }
        _ => {
            let sc = Pos2::new(rect.min.x + 18.0, rect.center().y);
            let col = accent_rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(theme::TEXT_DIM);
            p.circle_filled(sc, 7.0, col);
            rect.min.x + 34.0
        }
    };

    let max_tw = (rect.max.x - text_x - if can_clear { 30.0 } else { 10.0 }).max(20.0);
    let tg = theme::galley(ui, title, FontId::proportional(11.0), theme::TEXT_FAINT, max_tw);
    let vg = theme::galley(
        ui,
        value,
        bold_font(12.5),
        if can_clear { theme::TEXT } else { theme::TEXT_DIM },
        max_tw,
    );
    let total_h = tg.size().y + vg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), tg, theme::TEXT_FAINT);
    p.galley(Pos2::new(text_x, top_y + total_h - vg.size().y), vg, if can_clear { theme::TEXT } else { theme::TEXT_DIM });

    if can_clear {
        if on_clear {
            p.circle_filled(clear_rect.center(), 9.0, Color32::from_white_alpha(24));
        }
        theme::paint_icon(
            p,
            clear_rect.center(),
            Icon::Close,
            9.5,
            if on_clear { theme::TEXT } else { theme::TEXT_FAINT },
        );
    }

    let clicked = resp.clicked();
    (clicked && !on_clear, clicked && on_clear)
}

pub(super) fn color_swatch_dot(ui: &mut egui::Ui, rgb: [u8; 3], active: bool, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let p = ui.painter();
    let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let r = if active || resp.hovered() { 8.5 } else { 7.5 };
    if active {
        p.circle_stroke(rect.center(), 10.5, Stroke::new(1.8_f32, Color32::WHITE));
    } else if resp.hovered() {
        p.circle_stroke(rect.center(), 10.0, Stroke::new(1.2_f32, Color32::from_white_alpha(170)));
    }
    p.circle_filled(rect.center(), r, col);
    resp
}

#[allow(clippy::too_many_arguments)]
fn gem_tile_shell(
    ui: &mut egui::Ui,
    label: &str,
    sub: &str,
    active: bool,
    w: f32,
    h: f32,
    paint_left: impl FnOnce(&mut egui::Ui, Rect, bool) -> f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let hovered = resp.hovered();
    let fill = if active {
        theme::SURFACE_HI
    } else if hovered {
        theme::SURFACE_HI.gamma_multiply(0.85)
    } else {
        theme::SURFACE
    };
    let stroke = if active {
        Stroke::new(1.5_f32, theme::EQUIPPED)
    } else if hovered {
        Stroke::new(1.0_f32, theme::BORDER_HI)
    } else {
        Stroke::new(1.0_f32, theme::BORDER)
    };
    ui.painter().rect(rect, Rounding::same(theme::R_MD), fill, stroke);

    let text_x = paint_left(ui, rect, hovered);

    let p = ui.painter();
    let max_tw = (rect.max.x - text_x - if active { 26.0 } else { 10.0 }).max(20.0);
    let lg = theme::galley(ui, label, bold_font(12.0), theme::TEXT, max_tw);
    let sg = theme::galley(ui, sub, FontId::proportional(10.5), theme::TEXT_FAINT, max_tw);
    let total_h = lg.size().y + sg.size().y + 1.0;
    let top_y = rect.center().y - total_h * 0.5;
    p.galley(Pos2::new(text_x, top_y), lg, theme::TEXT);
    p.galley(Pos2::new(text_x, top_y + total_h - sg.size().y), sg, theme::TEXT_FAINT);

    if active {
        let ck = Pos2::new(rect.max.x - 14.0, rect.center().y);
        p.circle_filled(ck, 8.0, theme::EQUIPPED);
        theme::paint_icon(p, ck, Icon::Check, 8.5, Color32::from_rgb(0x04, 0x1c, 0x10));
    }
    resp
}

#[allow(clippy::too_many_arguments)]
pub(super) fn gem_socket_tile(
    ui: &mut egui::Ui,
    label: &str,
    sub: &str,
    icon_tex: Option<&egui::TextureHandle>,
    accent_rgb: Option<[u8; 3]>,
    active: bool,
    w: f32,
    h: f32,
) -> egui::Response {
    gem_tile_shell(ui, label, sub, active, w, h, |ui, rect, hovered| {
        if let Some(tex) = icon_tex {
            let icon_rect = Rect::from_min_size(
                Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
                egui::vec2(48.0, 32.0),
            );
            let round = Rounding::same(5.0);
            egui::Image::new(egui::load::SizedTexture::new(tex.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let p = ui.painter();
            if let Some([r, g, b]) = accent_rgb {
                let border_col = Color32::from_rgba_unmultiplied(r, g, b, if active || hovered { 180 } else { 95 });
                p.rect_stroke(icon_rect, round, Stroke::new(1.2_f32, border_col));
                let dot = Pos2::new(icon_rect.max.x - 5.5, icon_rect.max.y - 5.5);
                p.circle_filled(dot, 4.0, Color32::from_black_alpha(190));
                p.circle_filled(dot, 2.8, Color32::from_rgb(r, g, b));
            } else {
                p.rect_stroke(icon_rect, round, Stroke::new(1.0_f32, Color32::from_white_alpha(28)));
            }
            icon_rect.max.x + 10.0
        } else {
            let p = ui.painter();
            let sc = Pos2::new(rect.min.x + 20.0, rect.center().y);
            let col = accent_rgb
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(theme::ACCENT_HI);
            p.circle_filled(sc, 10.0, col.gamma_multiply(0.25));
            p.circle_filled(sc, 6.5, col);
            rect.min.x + 36.0
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn gem_color_tile(
    ui: &mut egui::Ui,
    label: &str,
    sub: &str,
    rgb: Option<[u8; 3]>,
    gem_tex: Option<(&egui::TextureHandle, &egui::TextureHandle)>,
    active: bool,
    w: f32,
    h: f32,
) -> egui::Response {
    gem_tile_shell(ui, label, sub, active, w, h, |ui, rect, hovered| {
        if let Some((base_tex, mask_tex)) = gem_tex {
            let icon_rect = Rect::from_min_size(
                Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
                egui::vec2(48.0, 32.0),
            );
            let round = Rounding::same(5.0);
            egui::Image::new(egui::load::SizedTexture::new(base_tex.id(), icon_rect.size()))
                .rounding(round)
                .paint_at(ui, icon_rect);
            let stone_tint = match rgb {
                Some([r, g, b]) => Color32::from_rgb(r, g, b),
                None => Color32::from_rgb(0xC2, 0xCC, 0xDA),
            };
            egui::Image::new(egui::load::SizedTexture::new(mask_tex.id(), icon_rect.size()))
                .rounding(round)
                .tint(stone_tint)
                .paint_at(ui, icon_rect);
            let border_col = match rgb {
                Some([r, g, b]) if active || hovered => Color32::from_rgba_unmultiplied(r, g, b, 140),
                _ => Color32::from_white_alpha(28),
            };
            ui.painter().rect_stroke(icon_rect, round, Stroke::new(1.0_f32, border_col));
            icon_rect.max.x + 10.0
        } else {
            let p = ui.painter();
            let sc = Pos2::new(rect.min.x + 20.0, rect.center().y);
            if let Some([r, g, b]) = rgb {
                let col = Color32::from_rgb(r, g, b);
                p.circle_filled(sc, 11.5, col.gamma_multiply(0.28));
                p.circle_filled(sc, 8.0, col);
                p.circle_stroke(sc, 8.0, Stroke::new(1.0_f32, Color32::from_white_alpha(90)));
            } else {
                p.circle_stroke(sc, 8.0, Stroke::new(1.5_f32, theme::TEXT_DIM));
                p.circle_filled(sc, 3.0, theme::TEXT_DIM);
            }
            rect.min.x + 38.0
        }
    })
}

/// Computes `(columns, card_width)` for a responsive card grid within `avail_w`.
pub(super) fn card_grid_layout(avail_w: f32) -> (usize, f32) {
    let avail = avail_w - 8.0;
    let cols = (((avail + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).floor() as usize).max(1);
    let card_w = (avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;
    (cols, card_w)
}

/// Shared read-only context used by all skin card grids to build and draw a single card.
pub(super) struct SkinCardEnv<'a> {
    pub(super) icons: &'a mut crate::icons::IconLoader,
    pub(super) assets: &'a Path,
    pub(super) favorites: &'a std::collections::BTreeSet<String>,
    pub(super) active_styles: &'a std::collections::BTreeMap<String, u32>,
    pub(super) active_gems: &'a std::collections::BTreeMap<String, String>,
    pub(super) active_kinetics: &'a std::collections::BTreeMap<String, Vec<u32>>,
    pub(super) active_ethereals: &'a std::collections::BTreeMap<String, config::EtherealPick>,
    pub(super) gem_items_list: Option<&'a [String]>,
    pub(super) gem_palette: &'a [crate::gems::GemColor],
    pub(super) ethereal_list: &'a [crate::gems::EtherealGem],
    pub(super) gem_textures: Option<&'a GemTextures>,
}

/// Draws one catalog item card inside a stable `ui.push_id(&skin.id, ...)` scope.
pub(super) fn draw_skin_card(
    ui: &mut egui::Ui,
    env: &mut SkinCardEnv<'_>,
    skin: &Skin,
    is_selected: bool,
    w: f32,
    can_3d: bool,
    show_meta: bool,
) -> CardAction {
    let tex = env.icons.get(
        &skin.id,
        skin.icon.as_deref(),
        skin.preview.as_deref().map(|p| env.assets.join(p)),
    );
    let is_fav = env.favorites.contains(&skin.id);
    let styles = crate::styles::of(&skin.name);
    let style = env.active_styles.get(&skin.name).copied().unwrap_or(0);
    let gem_badge = card_gem_badge_for(
        skin,
        env.active_gems,
        env.active_kinetics,
        env.active_ethereals,
        env.gem_items_list,
        env.gem_palette,
        env.ethereal_list,
    );
    ui.push_id(&skin.id, |ui| {
        draw_card(
            ui,
            &CardDrawCtx {
                skin,
                is_selected,
                is_fav,
                tex: tex.as_ref(),
                w,
                can_3d,
                styles: &styles,
                style,
                gem: &gem_badge,
                gem_textures: env.gem_textures,
                show_meta,
            },
        )
    })
    .inner
}

pub(super) struct CardDrawCtx<'a> {
    pub(super) skin: &'a Skin,
    pub(super) is_selected: bool,
    pub(super) is_fav: bool,
    pub(super) tex: Option<&'a egui::TextureHandle>,
    pub(super) w: f32,
    pub(super) can_3d: bool,
    pub(super) styles: &'a [String],
    pub(super) style: u32,
    pub(super) gem: &'a CardGemBadge,
    pub(super) gem_textures: Option<&'a GemTextures>,
    pub(super) show_meta: bool,
}

/// One item card. Clicking the card toggles it; the "3D" badge opens the preview,
/// the star toggles favourite, right click opens a menu.
pub(super) fn draw_card(ui: &mut egui::Ui, c: &CardDrawCtx<'_>) -> CardAction {
    let CardDrawCtx {
        skin,
        is_selected,
        is_fav,
        tex,
        w,
        can_3d,
        styles,
        style,
        gem,
        gem_textures,
        show_meta,
    } = *c;
    let card_h = if show_meta { CARD_H } else { CARD_H_COMPACT };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, card_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return CardAction::None;
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let ctx = ui.ctx().clone();
    let hover = ctx.animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
    let sel = ctx.animate_bool_with_time(resp.id.with("sel"), is_selected, 0.15);
    let accent = catalog::rarity_color(&skin.rarity);
    let round = theme::R_LG;
    let p = ui.painter();

    if hover > 0.02 {
        p.add(
            egui::Shadow {
                offset: egui::vec2(0.0, 4.0),
                blur: 14.0,
                spread: -2.0,
                color: Color32::from_black_alpha((90.0 * hover) as u8),
            }
            .as_shape(rect, Rounding::same(round)),
        );
    }

    p.rect_filled(rect, Rounding::same(round), theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover));

    // picture, inset into the card (cover-cropped, a little closer on hover)
    let pic = Rect::from_min_size(
        rect.min + egui::vec2(CARD_PAD, CARD_PAD),
        egui::vec2(w - CARD_PAD * 2.0, PREVIEW_H),
    );
    let pr = round - CARD_PAD + 2.0;
    p.rect_filled(pic, Rounding::same(pr), theme::BG);
    if let Some(tex) = tex {
        let [tw, th] = tex.size();
        let uv = zoom_uv(cover_uv(tw as f32 / th.max(1) as f32, pic.aspect_ratio()), 1.0 + 0.045 * hover);
        let tint = theme::lerp_color(Color32::from_gray(224), Color32::WHITE, hover.max(sel * 0.5));
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), pic.size()))
            .uv(uv)
            .rounding(Rounding::same(pr))
            .tint(tint)
            .paint_at(ui, pic);
    } else {
        let label = skin
            .hero_names()
            .first()
            .map(|h| h.to_string())
            .unwrap_or_else(|| catalog::slot_label(&skin.slot));
        let initials: String = label
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .take(2)
            .collect();
        p.text(
            pic.center(),
            egui::Align2::CENTER_CENTER,
            if initials.is_empty() { "?".to_string() } else { initials },
            bold_font(30.0),
            accent.gamma_multiply(0.4),
        );
    }
    // the rarity's colour rising from the picture's bottom edge
    let glow = Rect::from_min_max(Pos2::new(pic.min.x, pic.max.y - 48.0), pic.max);
    theme::fade_up(
        ui,
        glow,
        Rounding { nw: 0.0, ne: 0.0, sw: pr, se: pr },
        accent.gamma_multiply(0.28 + 0.16 * hover),
    );
    // crisp rarity accent bar along the bottom edge of the picture
    let bar = Rect::from_min_max(Pos2::new(pic.min.x + 2.0, pic.max.y - 2.5), Pos2::new(pic.max.x - 2.0, pic.max.y));
    p.rect_filled(bar, Rounding::same(1.5), accent.gamma_multiply(0.75 + 0.25 * hover));

    // rarity pill
    let tag_txt = catalog::rarity_label(&skin.rarity);
    if !tag_txt.is_empty() {
        let g = theme::galley(ui, &tag_txt, bold_font(10.5), theme::TEXT, w * 0.6);
        let tag = Rect::from_min_size(pic.min + egui::vec2(8.0, 8.0), egui::vec2(g.size().x + 25.0, 20.0));
        p.rect(
            tag,
            Rounding::same(10.0),
            Color32::from_black_alpha(168),
            Stroke::new(1.0_f32, Color32::from_white_alpha(22)),
        );
        p.circle_filled(Pos2::new(tag.min.x + 10.5, tag.center().y), 3.0, accent);
        p.galley(Pos2::new(tag.min.x + 18.0, tag.center().y - g.size().y / 2.0), g, theme::TEXT);
    }

    // selected check
    if sel > 0.01 {
        let c = Pos2::new(pic.max.x - 17.0, pic.min.y + 17.0);
        p.circle_filled(c, 11.0 * sel, theme::EQUIPPED);
        theme::paint_icon(p, c, Icon::Check, 11.0 * sel, Color32::from_rgb(0x04, 0x1c, 0x10));
    }

    // texts
    let text_x = rect.min.x + 12.0;
    let text_w = w - 24.0;
    let files_w = if skin.files.is_empty() { 0.0 } else { 14.0 };
    let show_hint = is_selected || hover > 0.05;
    let (hint, hint_color) = if is_selected {
        (crate::tr!("Выбрано", "Selected"), theme::EQUIPPED)
    } else {
        (crate::tr!("Выбрать", "Select"), theme::TEXT_DIM.gamma_multiply(hover))
    };
    let hg = theme::galley(ui, hint, bold_font(11.5), hint_color, 90.0);
    let hint_w = if show_hint { hg.size().x + 10.0 } else { 0.0 };

    if show_meta {
        let name_y = pic.max.y + 9.0;
        let name = theme::galley(ui, &skin.name, bold_font(13.5), theme::TEXT, text_w - files_w);
        let name_h = name.size().y;
        p.galley(Pos2::new(text_x, name_y), name, theme::TEXT);
        if files_w > 0.0 {
            // has files to apply (catalog or attached by the user)
            p.circle_filled(Pos2::new(rect.max.x - 15.0, name_y + name_h / 2.0), 3.0, theme::EQUIPPED.gamma_multiply(0.85));
        }

        let meta_y = name_y + name_h + 1.0;
        let meta = format!(
            "{} · {}",
            if skin.hero.is_empty() || skin.hero == "—" { crate::tr!("Общее", "General") } else { &skin.hero },
            catalog::slot_label(&skin.slot)
        );
        let mg = theme::galley(ui, &meta, FontId::proportional(12.0), theme::TEXT_FAINT, text_w - hint_w);
        let meta_h = mg.size().y;
        p.galley(Pos2::new(text_x, meta_y), mg, theme::TEXT_FAINT);
        if show_hint {
            p.galley(
                Pos2::new(rect.max.x - 12.0 - hg.size().x, meta_y + (meta_h - hg.size().y) / 2.0),
                hg,
                hint_color,
            );
        }
    } else {
        let footer_cy = (pic.max.y + rect.max.y) * 0.5;
        let right_reserve = hint_w + files_w;
        let name = theme::galley(ui, &skin.name, bold_font(13.5), theme::TEXT, (text_w - right_reserve).max(20.0));
        p.galley(Pos2::new(text_x, footer_cy - name.size().y / 2.0), name, theme::TEXT);
        let mut right_x = rect.max.x - 12.0;
        if show_hint {
            right_x -= hg.size().x;
            p.galley(Pos2::new(right_x, footer_cy - hg.size().y / 2.0), hg, hint_color);
            right_x -= 8.0;
        }
        if files_w > 0.0 {
            p.circle_filled(Pos2::new(right_x - 3.0, footer_cy), 3.0, theme::EQUIPPED.gamma_multiply(0.85));
        }
    }

    // outline
    let outline = theme::lerp_color(
        theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
        theme::EQUIPPED.gamma_multiply(0.9),
        sel,
    );
    p.rect_stroke(rect, Rounding::same(round), Stroke::new(1.0 + 0.5 * sel, outline));

    // "3D" in the picture's bottom-right corner
    let badge = Rect::from_min_size(Pos2::new(pic.max.x - 52.0, pic.max.y - 31.0), egui::vec2(44.0, 22.0));
    let pointer = occluded_pointer(ui, &resp);
    let on_badge = can_3d && hover > 0.05 && pointer.is_some_and(|p| badge.contains(p));
    if can_3d && hover > 0.05 {
        let p = ui.painter();
        let fill = if on_badge { theme::ACCENT } else { Color32::from_black_alpha(180) };
        let stroke = if on_badge { theme::ACCENT_HI } else { Color32::from_white_alpha(28) };
        p.rect(
            badge,
            Rounding::same(theme::R_SM),
            fill.gamma_multiply(hover),
            Stroke::new(1.0_f32, stroke.gamma_multiply(hover)),
        );
        theme::paint_icon(
            p,
            Pos2::new(badge.min.x + 12.0, badge.center().y),
            Icon::Cube,
            11.0,
            Color32::WHITE.gamma_multiply(hover),
        );
        p.text(
            Pos2::new(badge.min.x + 29.0, badge.center().y),
            egui::Align2::CENTER_CENTER,
            "3D",
            bold_font(11.0),
            Color32::WHITE.gamma_multiply(hover),
        );
    }

    // "Гемы / Gems" quick button in the bottom-right corner on hover for every hero item card
    let mut on_gem_btn = false;
    if gem.can_open && hover > 0.05 {
        let gtxt = crate::tr!("Гемы", "Gems");
        let gg = theme::galley(ui, gtxt, bold_font(10.5), Color32::WHITE, 60.0);
        let icon_w = 14.0;
        let gw = gg.size().x + icon_w + 13.0;
        let gx = if can_3d { badge.min.x - gw - 5.0 } else { pic.max.x - gw - 8.0 };
        let gbtn = Rect::from_min_size(Pos2::new(gx, pic.max.y - 31.0), egui::vec2(gw, 22.0));
        on_gem_btn = pointer.is_some_and(|p| gbtn.contains(p));
        let p = ui.painter();
        let fill = if on_gem_btn { theme::ACCENT } else { Color32::from_black_alpha(185) };
        let stroke = if on_gem_btn { theme::ACCENT_HI } else { Color32::from_white_alpha(32) };
        p.rect(
            gbtn,
            Rounding::same(theme::R_SM),
            fill.gamma_multiply(hover),
            Stroke::new(1.0_f32, stroke.gamma_multiply(hover)),
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(gbtn.min.x + 5.0, gbtn.center().y - 7.0),
            egui::vec2(icon_w, 14.0),
        );
        paint_dota_gem_icon(ui, icon_rect, gem.kind, gem_textures, hover);
        p.galley(
            Pos2::new(icon_rect.max.x + 4.0, gbtn.center().y - gg.size().y * 0.5),
            gg,
            Color32::WHITE.gamma_multiply(hover),
        );
    }

    // favourite star in the picture's bottom-left corner
    let star = Rect::from_min_size(Pos2::new(pic.min.x + 8.0, pic.max.y - 31.0), egui::vec2(26.0, 22.0));
    let on_star = (is_fav || hover > 0.05) && pointer.is_some_and(|p| star.contains(p));
    if is_fav || hover > 0.05 {
        let p = ui.painter();
        let a = if is_fav { 1.0 } else { hover };
        p.rect(
            star,
            Rounding::same(theme::R_SM),
            Color32::from_black_alpha((180.0 * a) as u8),
            Stroke::new(1.0_f32, Color32::from_white_alpha((26.0 * a) as u8)),
        );
        let (icon, color) = if is_fav {
            (Icon::StarFill, theme::FAVORITE)
        } else if on_star {
            (Icon::StarFill, theme::FAVORITE.gamma_multiply(0.85))
        } else {
            (Icon::Star, Color32::from_gray(200).gamma_multiply(a))
        };
        theme::paint_icon(p, star.center(), icon, 12.0, color);
    }

    // style switcher (items with styles): a pill under the rarity pill, a click
    // takes the next style
    let mut on_style = false;
    if styles.len() > 1 {
        let cur = (style as usize).min(styles.len() - 1);
        let txt = format!("{}/{}  {}", cur + 1, styles.len(), styles[cur]);
        let g = theme::galley(ui, &txt, bold_font(10.5), theme::TEXT, w - 50.0);
        let pill = Rect::from_min_size(pic.min + egui::vec2(8.0, 32.0), egui::vec2(g.size().x + 30.0, 20.0));
        on_style = pointer.is_some_and(|p| pill.contains(p));
        let p = ui.painter();
        p.rect(
            pill,
            Rounding::same(10.0),
            Color32::from_black_alpha(if on_style { 220 } else { 168 }),
            Stroke::new(1.0_f32, if on_style { theme::ACCENT_HI } else { Color32::from_white_alpha(24) }),
        );
        theme::paint_icon(p, Pos2::new(pill.min.x + 12.0, pill.center().y), Icon::Palette, 10.5, theme::TEXT_DIM);
        p.galley(Pos2::new(pill.min.x + 22.0, pill.center().y - g.size().y / 2.0), g, theme::TEXT);
    }

    // gem badge pill (Prismatic, Kinetic, or Ethereal gems on this item)
    let mut on_gem = false;
    if let Some((ref txt, dot_rgb)) = gem.pill {
        let g = theme::galley(ui, txt, bold_font(10.5), theme::TEXT, w - 58.0);
        let y_off = if styles.len() > 1 { 56.0 } else { 32.0 };
        let icon_w = 14.0;
        let pill = Rect::from_min_size(pic.min + egui::vec2(8.0, y_off), egui::vec2(g.size().x + icon_w + 15.0, 20.0));
        on_gem = pointer.is_some_and(|p| pill.contains(p));
        let p = ui.painter();
        let dot_col = dot_rgb
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(theme::ACCENT_HI);
        p.rect(
            pill,
            Rounding::same(10.0),
            Color32::from_black_alpha(if on_gem { 225 } else { 176 }),
            Stroke::new(1.0_f32, if on_gem { dot_col } else { Color32::from_white_alpha(28) }),
        );
        let icon_rect = Rect::from_min_size(
            Pos2::new(pill.min.x + 5.0, pill.center().y - 7.0),
            egui::vec2(icon_w, 14.0),
        );
        paint_dota_gem_icon(ui, icon_rect, gem.kind, gem_textures, 1.0);
        p.galley(Pos2::new(icon_rect.max.x + 5.0, pill.center().y - g.size().y / 2.0), g, theme::TEXT);
    }

    if on_gem_btn {
        on_gem = true;
    }

    let mut action = CardAction::None;
    let resp = if on_gem {
        resp.on_hover_text(crate::tr!(
            "Самоцветы — нажмите, чтобы настроить призматический, кинетический или потусторонний гем",
            "Gems — click to configure prismatic, kinetic, or ethereal gems"
        ))
    } else if on_style {
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(egui::RichText::new(crate::tr!("Стиль предмета — нажмите, чтобы сменить", "Item style — click to change")).strong());
            for (i, n) in styles.iter().enumerate() {
                let mark = if i as u32 == style { "▶ " } else { "    " };
                ui.label(format!("{mark}{}. {n}", i + 1));
            }
        })
    } else if on_badge {
        resp.on_hover_text(crate::tr!("Открыть 3D-превью", "Open 3D preview"))
    } else if on_star {
        resp.on_hover_text(if is_fav { crate::tr!("Убрать из избранного", "Remove from favorites") } else { crate::tr!("В избранное", "Add to favorites") })
    } else {
        resp.on_hover_ui_at_pointer(|ui| card_tooltip(ui, skin, accent))
    };
    resp.context_menu(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
        ui.spacing_mut().interact_size.y = 28.0;
        let fav = if is_fav { crate::tr!("Убрать из избранного", "Remove from favorites") } else { crate::tr!("В избранное", "Add to favorites") };
        if ui.button(fav).clicked() {
            action = CardAction::Favorite;
            ui.close_menu();
        }
        let files = if skin.files.is_empty() {
            crate::tr!("Свои файлы…", "Own files…").to_string()
        } else {
            crate::trf!("Свои файлы ({})…", "Own files ({})…", skin.files.len())
        };
        if ui.button(files).clicked() {
            action = CardAction::Files;
            ui.close_menu();
        }
        if can_3d && ui.button(crate::tr!("3D-превью", "3D preview")).clicked() {
            action = CardAction::Preview;
            ui.close_menu();
        }
        if gem.can_open {
            let glbl = match gem.summary.as_deref() {
                Some(sum) => crate::trf!("Самоцветы ({sum})…", "Gems ({sum})…"),
                None => crate::tr!("Самоцветы…", "Gems…").to_string(),
            };
            if ui.button(glbl).clicked() {
                action = CardAction::Gem;
                ui.close_menu();
            }
        }
        if styles.len() > 1 {
            ui.separator();
            for (i, n) in styles.iter().enumerate() {
                let label = format!("{}  {n}", if i as u32 == style { "◆" } else { "◇" });
                if ui.button(label).clicked() {
                    action = CardAction::Style(i as u32);
                    ui.close_menu();
                }
            }
        }
    });
    if action != CardAction::None {
        return action;
    }
    if !resp.clicked() {
        CardAction::None
    } else if on_gem {
        CardAction::Gem
    } else if on_style {
        CardAction::Style((style + 1) % styles.len() as u32)
    } else if on_badge {
        CardAction::Preview
    } else if on_star {
        CardAction::Favorite
    } else {
        CardAction::Toggle
    }
}

/// Returns the pointer position only when `resp` is not occluded by an upper layer.
pub(super) fn occluded_pointer(ui: &egui::Ui, resp: &egui::Response) -> Option<Pos2> {
    if resp.hovered() {
        ui.ctx().pointer_hover_pos()
    } else if resp.clicked() {
        resp.interact_pointer_pos()
    } else {
        None
    }
}

pub(super) fn card_tooltip(ui: &mut egui::Ui, skin: &Skin, accent: Color32) {
    ui.set_max_width(300.0);
    ui.spacing_mut().item_spacing.y = 3.0;
    ui.label(
        egui::RichText::new(&skin.name)
            .font(bold_font(14.0))
            .color(theme::TEXT),
    );
    let rarity_lbl = catalog::rarity_label(&skin.rarity);
    if !rarity_lbl.is_empty() {
        theme::badge(ui, &rarity_lbl, accent, true);
    }
    ui.add_space(3.0);
    ui.separator();
    ui.add_space(2.0);
    let heroes = skin.hero_names();
    let heroes = if heroes.is_empty() {
        crate::tr!("общий предмет, не для героя", "general item, not for a hero").to_string()
    } else {
        heroes.join(", ")
    };
    let row = |ui: &mut egui::Ui, k: &str, v: &str| {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(k).size(12.0).color(theme::TEXT_FAINT));
            ui.label(egui::RichText::new(v).size(12.0).color(theme::TEXT_DIM));
        });
    };
    row(ui, crate::tr!("Герой:", "Hero:"), &heroes);
    row(ui, crate::tr!("Слот:", "Slot:"), &catalog::slot_label(&skin.slot));
    let files = if skin.files.is_empty() {
        crate::tr!("нет (нечего применять)", "none (nothing to apply)").to_string()
    } else {
        skin.files.len().to_string()
    };
    row(ui, crate::tr!("Файлов:", "Files:"), &files);
    row(ui, "ID:", &skin.id);
}

/// UV rect that crops an image of `img_aspect` to fill a box of `box_aspect`.
pub(super) fn cover_uv(img_aspect: f32, box_aspect: f32) -> Rect {
    if img_aspect > box_aspect {
        let u = box_aspect / img_aspect;
        let off = (1.0 - u) / 2.0;
        Rect::from_min_max(Pos2::new(off, 0.0), Pos2::new(off + u, 1.0))
    } else {
        let v = img_aspect / box_aspect;
        let off = (1.0 - v) * 0.4;
        Rect::from_min_max(Pos2::new(0.0, off), Pos2::new(1.0, off + v))
    }
}

/// The middle of a UV rect, `k` times closer.
pub(super) fn zoom_uv(uv: Rect, k: f32) -> Rect {
    Rect::from_center_size(uv.center(), uv.size() / k.max(0.01))
}
