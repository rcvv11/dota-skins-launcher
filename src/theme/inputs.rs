use super::*;

// ---------------------------------------------------------------- inputs

/// Single-line text input with an optional leading icon; a search input (`clear`)
/// gets a button that empties it.
pub fn input(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    icon: Option<Icon>,
    clear: bool,
) -> Response {
    input_ex(ui, text, hint, width, icon, clear, None)
}

/// Like [`input`], with an optional keyboard shortcut badge shown on the right
/// when empty and unfocused.
pub fn input_ex(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    icon: Option<Icon>,
    clear: bool,
    shortcut: Option<&str>,
) -> Response {
    let (rect, frame) = ui.allocate_exact_size(egui::vec2(width, CONTROL_H), Sense::click());
    let background = ui.painter().add(Shape::Noop);
    let left = if icon.is_some() { 34.0 } else { 11.0 };
    let show_shortcut = shortcut.is_some() && text.is_empty();
    let right = if clear && !text.is_empty() {
        30.0
    } else if show_shortcut {
        48.0
    } else {
        10.0
    };
    let text_rect = Rect::from_min_max(
        Pos2::new(rect.min.x + left, rect.min.y),
        Pos2::new(
            (rect.max.x - right).max(rect.min.x + left + 10.0),
            rect.max.y,
        ),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let mut resp = child.add_sized(
        text_rect.size(),
        egui::TextEdit::singleline(text)
            .hint_text(RichText::new(hint).color(TEXT_FAINT))
            .frame(false)
            .margin(egui::Margin::symmetric(0.0, 0.0))
            .vertical_align(egui::Align::Center),
    );
    if frame.clicked() {
        resp.request_focus();
    }
    if clear && !text.is_empty() {
        let r = Rect::from_center_size(
            Pos2::new(rect.max.x - 17.0, rect.center().y),
            egui::vec2(22.0, 22.0),
        );
        let x = ui
            .interact(r, resp.id.with("clear"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let p = ui.painter();
        p.rect_filled(
            r,
            Rounding::same(R_SM),
            SURFACE_HI.gamma_multiply(if x.hovered() { 1.0 } else { 0.0 }),
        );
        paint_icon(
            p,
            r.center(),
            Icon::Close,
            10.0,
            if x.hovered() { TEXT } else { TEXT_FAINT },
        );
        if x.clicked() {
            text.clear();
            resp.mark_changed();
        }
    }
    let focus = resp.has_focus();
    let hover = resp.hovered() || frame.hovered();
    if let Some(sc) = shortcut {
        if text.is_empty() && !focus && width >= 175.0 {
            let g = galley(ui, sc, FontId::proportional(10.5), TEXT_FAINT, 60.0);
            let pad_x = 6.0;
            let kb = Rect::from_min_size(
                Pos2::new(
                    rect.max.x - g.size().x - pad_x * 2.0 - 7.0,
                    rect.center().y - 9.5,
                ),
                egui::vec2(g.size().x + pad_x * 2.0, 19.0),
            );
            let p = ui.painter();
            p.rect(
                kb,
                Rounding::same(4.0),
                SURFACE,
                Stroke::new(1.0_f32, BORDER),
            );
            p.galley(kb.center() - g.size() / 2.0, g, TEXT_FAINT);
        }
    }
    let stroke = if focus {
        ACCENT.gamma_multiply(0.75)
    } else if hover {
        BORDER_HI
    } else {
        BORDER
    };
    ui.painter().set(
        background,
        egui::epaint::RectShape::new(
            rect,
            Rounding::same(R_MD),
            INPUT,
            Stroke::new(1.0_f32, stroke),
        ),
    );
    if focus {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            Rounding::same(R_MD + 2.0),
            Stroke::new(2.0_f32, ACCENT.gamma_multiply(0.16)),
        );
    }
    if let Some(icon) = icon {
        let c = if focus {
            ACCENT_HI
        } else if hover {
            TEXT_DIM
        } else {
            TEXT_FAINT
        };
        paint_icon(
            ui.painter(),
            Pos2::new(rect.min.x + 18.0, rect.center().y),
            icon,
            13.0,
            c,
        );
    }
    resp
}

pub const TOGGLE_HEIGHT: f32 = 24.0;

/// On/off switch with a label to its right. Flips `on` when clicked.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let font = FontId::proportional(13.5);
    let measured = galley(ui, label, font, Color32::PLACEHOLDER, f32::INFINITY);
    let size = egui::vec2(36.0 + 12.0 + measured.size().x, TOGGLE_HEIGHT);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("on"), *on, 0.15);
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let track = Rect::from_min_size(
            Pos2::new(rect.min.x, rect.center().y - 10.0),
            egui::vec2(36.0, 20.0),
        );
        let off = lerp_color(BORDER_HI, Color32::from_rgb(0x46, 0x54, 0x6d), hover);
        let p = ui.painter();
        p.rect_filled(track, Rounding::same(10.0), lerp_color(off, ACCENT, t));
        let x = egui::lerp(track.min.x + 10.0..=track.max.x - 10.0, t);
        p.circle_filled(Pos2::new(x, track.center().y), 7.0, Color32::WHITE);
        let text = lerp_color(TEXT_DIM, TEXT, t.max(hover));
        p.galley(
            Pos2::new(
                track.max.x + 12.0,
                rect.center().y - measured.size().y / 2.0,
            ),
            measured,
            text,
        );
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Dropdown with the launcher's height and a chevron; `add` fills the list.
pub fn combo<R>(
    ui: &mut Ui,
    id_salt: &str,
    selected: impl Into<egui::WidgetText>,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = CONTROL_H;
        ui.spacing_mut().button_padding = egui::vec2(11.0, 7.0);
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .width(width)
            .icon(|ui, rect, visuals, _open, _above| {
                paint_icon(
                    ui.painter(),
                    rect.center(),
                    Icon::ChevronDown,
                    10.0,
                    visuals.fg_stroke.color,
                );
            })
            .show_ui(ui, |ui| {
                // the list is denser than the button
                ui.spacing_mut().interact_size.y = 28.0;
                ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                add(ui)
            })
            .inner
    })
    .inner
}

// ---------------------------------------------------------------- containers

/// A titled block of settings on a surface with an optional icon badge.
pub fn section_ex(
    ui: &mut Ui,
    icon: Option<Icon>,
    title: &str,
    subtitle: &str,
    add: impl FnOnce(&mut Ui),
) {
    egui::Frame::none()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .rounding(Rounding::same(R_LG))
        .inner_margin(egui::Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                if let Some(ic) = icon {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), Sense::hover());
                    ui.painter().rect(
                        r,
                        Rounding::same(R_MD),
                        SURFACE_HI,
                        Stroke::new(1.0_f32, BORDER_HI),
                    );
                    paint_icon(ui.painter(), r.center(), ic, 13.5, TEXT_DIM);
                    ui.add_space(2.0);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(title).font(bold_font(14.5)).color(TEXT));
                    if !subtitle.is_empty() {
                        ui.label(RichText::new(subtitle).size(12.0).color(TEXT_FAINT));
                    }
                });
            });
            ui.add_space(8.0);
            add(ui);
        });
}

/// Compact rounded badge pill with an optional leading dot.
pub fn badge(ui: &mut Ui, text: &str, color: Color32, with_dot: bool) -> Response {
    let font = bold_font(11.5);
    let g = galley(ui, text, font, color, f32::INFINITY);
    let lead = if with_dot { 12.0 } else { 0.0 };
    let size = egui::vec2(g.size().x + lead + 18.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            Rounding::same(rect.height() / 2.0),
            color.gamma_multiply(0.13),
            Stroke::new(1.0_f32, color.gamma_multiply(0.35)),
        );
        let mut x = rect.min.x + 9.0;
        if with_dot {
            p.circle_filled(Pos2::new(x + 3.0, rect.center().y), 3.0, color);
            x += lead;
        }
        p.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, color);
    }
    resp
}

/// A dialog over the dimmed window (the rest can't be clicked meanwhile).
pub fn modal<R>(
    ctx: &egui::Context,
    id: &str,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let screen = ctx.screen_rect();
    let win_id = egui::Id::new(id);
    let backdrop_id = win_id.with("backdrop");
    let backdrop_layer = egui::LayerId::new(egui::Order::Foreground, backdrop_id);
    let win_layer = egui::LayerId::new(egui::Order::Foreground, win_id);
    egui::Area::new(backdrop_id)
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click_and_drag());
        });
    // Pin the modal window above its backdrop without stealing z-order from popups/menus.
    ctx.set_sublayer(backdrop_layer, win_layer);
    egui::Window::new(id)
        .id(win_id)
        .order(egui::Order::Foreground)
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(
            egui::Frame::window(&ctx.style())
                .inner_margin(egui::Margin::same(22.0))
                .rounding(Rounding::same(14.0)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            add(ui)
        })
        .and_then(|r| r.inner)
}
