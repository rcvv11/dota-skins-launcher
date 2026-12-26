use super::*;

mod card;
mod gems;
pub(super) use card::*;
pub(super) use gems::*;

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
        .outer_margin(egui::Margin {
            left: 0.0,
            right: PANEL_GAP,
            top: 0.0,
            bottom: 0.0,
        })
        .inner_margin(egui::Margin {
            left: 20.0,
            right: 12.0,
            top: 16.0,
            bottom: 0.0,
        })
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
    ui.label(
        egui::RichText::new(text)
            .font(bold_font(17.0))
            .color(theme::TEXT),
    );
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
        ui.painter()
            .rect_filled(r, Rounding::same(theme::R_LG), theme::SURFACE);
        theme::paint_icon(
            ui.painter(),
            r.center(),
            Icon::Search,
            20.0,
            theme::TEXT_FAINT,
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(crate::tr!("Ничего не найдено", "Nothing found"))
                .font(bold_font(15.0))
                .color(theme::TEXT),
        );
        ui.label(
            egui::RichText::new(hint)
                .size(12.5)
                .color(theme::TEXT_FAINT),
        );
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
    let tex = ui
        .ctx()
        .data(|d| d.get_temp::<egui::TextureHandle>(id))
        .unwrap_or_else(|| {
            let img = image::load_from_memory(theme::APP_ICON_PNG)
                .map(|i| {
                    i.resize_exact(px, px, image::imageops::FilterType::Lanczos3)
                        .into_rgba8()
                })
                .unwrap_or_default();
            let size = [img.width() as usize, img.height() as usize];
            let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
            let tex = ui.ctx().load_texture(
                format!("brand_icon_{px}"),
                color,
                egui::TextureOptions::LINEAR,
            );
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
    static FONT: std::sync::OnceLock<Option<ab_glyph::FontRef<'static>>> =
        std::sync::OnceLock::new();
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

pub(super) fn spaced_label(
    ui: &mut egui::Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    spacing: f32,
) {
    use ab_glyph::Font as _;
    let ppp = ui.ctx().pixels_per_point();
    let cache_id = egui::Id::new((
        "spaced_label",
        text,
        &font,
        spacing.to_bits(),
        ppp.to_bits(),
    ));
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
                    let galley = ui.fonts(|f| {
                        f.layout_no_wrap(c.to_string(), font.clone(), Color32::PLACEHOLDER)
                    });
                    let first = galley.rows.first().and_then(|r| r.glyphs.first()).copied();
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
                        first.filter(|g| g.uv_rect.size.x > 0.0).map(|g| {
                            (
                                g.pos.x + g.uv_rect.offset.x,
                                g.pos.x + g.uv_rect.offset.x + g.uv_rect.size.x,
                            )
                        })
                    });
                    G {
                        ch: c,
                        height: galley.size().y,
                        id,
                        ink,
                        advance,
                    }
                })
                .collect();
            let kern = |a: &G, b: &G| -> f32 {
                match (outlines, a.id, b.id) {
                    (Some(f), Some(x), Some(y)) if a.ink.is_some() && b.ink.is_some() => {
                        let units = f.h_advance_unscaled(x);
                        if units > 0.0 {
                            f.kern_unscaled(x, y) * a.advance / units
                        } else {
                            0.0
                        }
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
            ui.ctx()
                .data_mut(|d| d.insert_temp(cache_id, built.clone()));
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
pub(super) fn mode_pill(
    ui: &mut egui::Ui,
    w: f32,
    icon: Icon,
    label: &str,
    color: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let p = ui.painter();
        let fill = theme::lerp_color(theme::SURFACE, theme::SURFACE_HI, hover);
        let stroke = theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover);
        p.rect(
            rect,
            Rounding::same(theme::R_MD),
            fill,
            Stroke::new(1.0_f32, stroke),
        );
        theme::paint_icon(
            p,
            Pos2::new(rect.min.x + 15.0, rect.center().y),
            icon,
            12.0,
            color,
        );
        let text_c = theme::lerp_color(theme::TEXT_DIM, theme::TEXT, hover);
        let g = theme::galley(ui, label, FontId::proportional(11.5), text_c, w - 38.0);
        p.galley(
            Pos2::new(rect.min.x + 28.0, rect.center().y - g.size().y / 2.0),
            g,
            text_c,
        );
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
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let base_fill = theme::lerp_color(theme::INPUT, theme::SURFACE_HI, hover * 0.55);
        let act_fill =
            theme::lerp_color(theme::SURFACE_HI, theme::ACCENT.gamma_multiply(0.14), 0.35);
        let fill = theme::lerp_color(base_fill, act_fill, act);
        let stroke = theme::lerp_color(
            theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
            theme::ACCENT.gamma_multiply(0.85),
            act,
        );
        p.rect(
            rect,
            Rounding::same(theme::R_MD + 2.0),
            fill,
            Stroke::new(1.0 + 0.5 * act, stroke),
        );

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
        p.circle_stroke(
            rc,
            6.5,
            Stroke::new(
                1.5_f32,
                theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act),
            ),
        );
        if act > 0.05 {
            p.circle_filled(rc, 3.5 * act, theme::ACCENT_HI);
        }

        // Title & wrapped subtitle
        let tg = theme::galley(ui, title, bold_font(13.0), theme::TEXT, w - 74.0);
        p.galley(
            Pos2::new(rect.min.x + 46.0, rect.min.y + 16.0),
            tg,
            theme::TEXT,
        );

        let sub_color = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT_DIM, act.max(hover));
        let mut job = egui::text::LayoutJob::simple(
            subtitle.to_owned(),
            FontId::proportional(11.5),
            sub_color,
            w - 24.0,
        );
        job.wrap.max_rows = 2;
        job.wrap.break_anywhere = false;
        let sg = ui.fonts(|f| f.layout_job(job));
        p.galley(
            Pos2::new(rect.min.x + 12.0, rect.min.y + 44.0),
            sg,
            sub_color,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) struct OnboardingModeCard<'a> {
    pub(super) w: f32,
    pub(super) icon: Icon,
    pub(super) title: &'a str,
    pub(super) tag: &'a str,
    pub(super) tag_color: Color32,
    pub(super) bullets: &'a [&'a str],
    pub(super) active: bool,
}

/// Rich selectable swap-mode card shown inside the first-run onboarding modal.
pub(super) fn onboarding_mode_card(
    ui: &mut egui::Ui,
    card: &OnboardingModeCard<'_>,
) -> egui::Response {
    let w = card.w;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 196.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("a"), card.active, 0.15);
        let p = ui.painter();
        let base_fill = theme::lerp_color(theme::INPUT, theme::SURFACE_HI, hover * 0.55);
        let act_fill =
            theme::lerp_color(theme::SURFACE_HI, theme::ACCENT.gamma_multiply(0.14), 0.35);
        let fill = theme::lerp_color(base_fill, act_fill, act);
        let stroke = theme::lerp_color(
            theme::lerp_color(theme::BORDER, theme::BORDER_HI, hover),
            theme::ACCENT.gamma_multiply(0.85),
            act,
        );
        p.rect(
            rect,
            Rounding::same(theme::R_MD + 2.0),
            fill,
            Stroke::new(1.0 + 0.5 * act, stroke),
        );

        // Icon badge top-left
        let badge = Rect::from_min_size(rect.min + egui::vec2(14.0, 14.0), egui::vec2(30.0, 30.0));
        let badge_fill = theme::lerp_color(theme::SURFACE, theme::ACCENT.gamma_multiply(0.22), act);
        p.rect_filled(badge, Rounding::same(theme::R_SM + 1.0), badge_fill);
        theme::paint_icon(
            p,
            badge.center(),
            card.icon,
            14.5,
            theme::lerp_color(theme::TEXT_DIM, theme::ACCENT_HI, act),
        );

        // Radio indicator top-right
        let rc = Pos2::new(rect.max.x - 20.0, rect.min.y + 24.0);
        p.circle_stroke(
            rc,
            6.5,
            Stroke::new(
                1.5_f32,
                theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act),
            ),
        );
        if act > 0.05 {
            p.circle_filled(rc, 3.5 * act, theme::ACCENT_HI);
        }

        // Title + compact tag pill
        let tg = theme::galley(ui, card.title, bold_font(13.5), theme::TEXT, w - 82.0);
        p.galley(
            Pos2::new(rect.min.x + 52.0, rect.min.y + 13.0),
            tg,
            theme::TEXT,
        );

        let tag_g = theme::galley(ui, card.tag, bold_font(10.5), card.tag_color, w - 92.0);
        let tag_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 52.0, rect.min.y + 32.0),
            egui::vec2(tag_g.size().x + 12.0, 18.0),
        );
        p.rect_filled(
            tag_rect,
            Rounding::same(9.0),
            card.tag_color.gamma_multiply(0.13),
        );
        p.galley(
            tag_rect.center() - tag_g.size() / 2.0,
            tag_g,
            card.tag_color,
        );

        // Subtle separator
        let sep_y = rect.min.y + 60.0;
        p.hline(
            (rect.min.x + 14.0)..=(rect.max.x - 14.0),
            sep_y,
            Stroke::new(1.0_f32, theme::BORDER.gamma_multiply(0.75)),
        );

        // Bullet points
        let text_color = theme::lerp_color(theme::TEXT_DIM, theme::TEXT, act * 0.55 + hover * 0.25);
        let dot_color = theme::lerp_color(theme::TEXT_FAINT, theme::ACCENT_HI, act);
        let mut y = sep_y + 12.0;
        let wrap_w = (w - 38.0).max(80.0);
        for bullet in card.bullets {
            let job = egui::text::LayoutJob::simple(
                (*bullet).to_owned(),
                FontId::proportional(11.8),
                text_color,
                wrap_w,
            );
            let bg = ui.fonts(|f| f.layout_job(job));
            p.circle_filled(Pos2::new(rect.min.x + 18.0, y + 7.0), 2.3, dot_color);
            p.galley(Pos2::new(rect.min.x + 28.0, y), bg.clone(), text_color);
            y += bg.size().y + 6.0;
        }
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
pub(super) fn preset_menu_item(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    danger: bool,
) -> egui::Response {
    let w = ui.available_width().max(196.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.08);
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
        theme::paint_icon(
            p,
            Pos2::new(rect.min.x + 15.0, rect.center().y),
            icon,
            12.5,
            icon_c,
        );
        let g = theme::galley(ui, label, FontId::proportional(12.5), text_c, w - 36.0);
        p.galley(
            Pos2::new(rect.min.x + 30.0, rect.center().y - g.size().y / 2.0),
            g,
            text_c,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) struct ProfileRow<'a> {
    pub(super) w: f32,
    pub(super) profile_id: u64,
    pub(super) name: &'a str,
    pub(super) count: usize,
    pub(super) can_clear: bool,
    pub(super) active: bool,
    pub(super) can_delete: bool,
}

/// A preset in the sidebar: a dot (lit when active), its name, item count and a (...) menu.
pub(super) fn profile_row(
    ui: &mut egui::Ui,
    row: &ProfileRow<'_>,
) -> (bool, Option<PresetMenuAction>) {
    let ProfileRow {
        w,
        profile_id,
        name,
        count,
        can_clear,
        active,
        can_delete,
    } = *row;
    ui.push_id(profile_id, |ui| {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0), Sense::click());
        let more_rect = Rect::from_min_size(
            Pos2::new(rect.max.x - 28.0, rect.center().y - 11.0),
            egui::vec2(22.0, 22.0),
        );
        let more_resp = ui
            .interact(
                more_rect,
                resp.id.with(("more", profile_id)),
                Sense::click(),
            )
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
            let more_h = ui.ctx().animate_bool_with_time(
                more_resp.id.with("mh"),
                more_resp.hovered() || popup_open,
                0.1,
            );
            let p = ui.painter();
            let fill =
                theme::lerp_color(theme::SURFACE.gamma_multiply(hover), theme::SURFACE_HI, act);
            let stroke = theme::lerp_color(Color32::TRANSPARENT, theme::BORDER, act);
            p.rect(
                rect,
                Rounding::same(theme::R_MD),
                fill,
                Stroke::new(1.0_f32, stroke),
            );

            let dot = Pos2::new(rect.min.x + 15.0, rect.center().y);
            if act > 0.01 {
                p.circle_filled(dot, 6.5, theme::ACCENT.gamma_multiply(0.22 * act));
            }
            p.circle_filled(
                dot,
                3.2,
                theme::lerp_color(theme::BORDER_HI, theme::ACCENT_HI, act),
            );

            // (...) menu trigger on the right edge
            let show_more = if active || popup_open { 1.0 } else { hover };
            if show_more > 0.02 {
                p.rect_filled(
                    more_rect,
                    Rounding::same(theme::R_SM),
                    theme::BG.gamma_multiply(0.65 * more_h),
                );
                let dot_c = theme::lerp_color(theme::TEXT_FAINT, theme::TEXT, more_h)
                    .gamma_multiply(show_more);
                for dx in [-4.5_f32, 0.0, 4.5] {
                    p.circle_filled(
                        Pos2::new(more_rect.center().x + dx, more_rect.center().y),
                        1.3,
                        dot_c,
                    );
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
            let font = if active {
                bold_font(13.5)
            } else {
                FontId::proportional(13.5)
            };
            let ng = theme::galley(
                ui,
                name,
                font,
                text_color,
                (pill.min.x - rect.min.x - 34.0).max(20.0),
            );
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
                if preset_menu_item(
                    ui,
                    Icon::Edit,
                    crate::tr!("Переименовать…", "Rename…"),
                    false,
                )
                .clicked()
                {
                    chosen = Some(PresetMenuAction::Rename);
                }
                if preset_menu_item(
                    ui,
                    Icon::Copy,
                    crate::tr!("Дублировать", "Duplicate"),
                    false,
                )
                .clicked()
                {
                    chosen = Some(PresetMenuAction::Duplicate);
                }
                ui.separator();
                if preset_menu_item(
                    ui,
                    Icon::Upload,
                    crate::tr!("Экспорт в JSON…", "Export to JSON…"),
                    false,
                )
                .clicked()
                {
                    chosen = Some(PresetMenuAction::ExportFile);
                }
                if preset_menu_item(
                    ui,
                    Icon::Download,
                    crate::tr!("Импорт из JSON…", "Import from JSON…"),
                    false,
                )
                .clicked()
                {
                    chosen = Some(PresetMenuAction::ImportFile);
                }
                if preset_menu_item(
                    ui,
                    Icon::Save,
                    crate::tr!("Копировать код", "Copy JSON"),
                    false,
                )
                .clicked()
                {
                    chosen = Some(PresetMenuAction::CopyClipboard);
                }
                if preset_menu_item(
                    ui,
                    Icon::Paste,
                    crate::tr!("Вставить из буфера", "Paste from clipboard"),
                    false,
                )
                .clicked()
                {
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
                if can_delete
                    && preset_menu_item(
                        ui,
                        Icon::Delete,
                        crate::tr!("Удалить пресет…", "Delete preset…"),
                        true,
                    )
                    .clicked()
                {
                    chosen = Some(PresetMenuAction::Delete);
                }
                if chosen.is_some() {
                    ui.memory_mut(|m| m.close_popup());
                }
            },
        );

        let clicked = resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            && !more_resp.clicked();
        (clicked, chosen)
    })
    .inner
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
                    ui.painter().rect_filled(
                        r,
                        Rounding::same(theme::R_LG),
                        theme::DANGER.gamma_multiply(0.12),
                    );
                    theme::paint_icon(ui.painter(), r.center(), Icon::Warning, 22.0, theme::DANGER);
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(crate::tr!(
                            "Каталог не загружен",
                            "Catalog not loaded"
                        ))
                        .font(bold_font(20.0))
                        .color(theme::TEXT),
                    );
                    ui.add_space(2.0);
                    ui.label(egui::RichText::new(error_text).color(theme::DANGER));
                    ui.add_space(14.0);
                    theme::caption(
                        ui,
                        crate::tr!("Где искали catalog.json", "Where catalog.json was searched"),
                    );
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
                        egui::RichText::new(crate::trf!(
                            "Текущая папка assets: {}",
                            "Current assets folder: {}",
                            assets.display()
                        ))
                        .size(11.5)
                        .color(theme::TEXT_FAINT),
                    );
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        let w = 180.0;
                        let pad = (ui.available_width() - w * 2.0 - 8.0).max(0.0) / 2.0;
                        ui.add_space(pad);
                        if theme::button(
                            ui,
                            Some(Icon::Reload),
                            crate::tr!("Перезагрузить", "Reload"),
                            egui::vec2(w, 0.0),
                            Kind::Secondary,
                        )
                        .clicked()
                        {
                            *want_reload = true;
                        }
                        if theme::button(
                            ui,
                            Some(Icon::Folder),
                            crate::tr!("Открыть папку assets", "Open the assets folder"),
                            egui::vec2(w, 0.0),
                            Kind::Primary,
                        )
                        .clicked()
                        {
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
    const ALL: [SortMode; 4] = [
        SortMode::Default,
        SortMode::Rarity,
        SortMode::Newest,
        SortMode::Name,
    ];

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
