//! Visual theme: palette, fonts, egui style and the launcher's own widgets.
//!
//! Dark and quiet: near-black surfaces a few steps apart, light text and one
//! accent, the icon's neon red (its violet joins in on the launch button). The
//! colour on a page comes from the items' rarities.

use std::collections::HashSet;
use std::sync::OnceLock;

use eframe::egui::{
    self, Color32, FontFamily, FontId, Mesh, Pos2, Rect, Response, RichText, Rounding, Sense,
    Shape, Stroke, TextStyle, Ui, Vec2,
};

// ---------------------------------------------------------------- palette

/// Window background: the sidebar and the status line sit on it.
pub const BG_DEEP: Color32 = Color32::from_rgb(0x0e, 0x12, 0x1a);
/// The content panel.
pub const BG: Color32 = Color32::from_rgb(0x13, 0x18, 0x22);
/// Cards, tiles, buttons.
pub const SURFACE: Color32 = Color32::from_rgb(0x1a, 0x20, 0x2d);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x23, 0x2b, 0x3b);
pub const INPUT: Color32 = Color32::from_rgb(0x16, 0x1c, 0x27);
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x2f, 0x40);
pub const BORDER_HI: Color32 = Color32::from_rgb(0x38, 0x44, 0x59);
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xf0, 0xf7);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x9a, 0xa5, 0xb8);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x64, 0x70, 0x87);
pub const ACCENT: Color32 = Color32::from_rgb(0xd8, 0x36, 0x58);
pub const ACCENT_HI: Color32 = Color32::from_rgb(0xf0, 0x4c, 0x6e);
pub const ACCENT_LO: Color32 = Color32::from_rgb(0xa3, 0x22, 0x3e);
/// The icon's violet: the launch button runs between crimson and violet.
pub const VIOLET: Color32 = Color32::from_rgb(0x73, 0x38, 0xb8);
pub const EQUIPPED: Color32 = Color32::from_rgb(0x3d, 0xd6, 0x8c);
pub const DANGER: Color32 = Color32::from_rgb(0xf2, 0x55, 0x5a);
pub const FAVORITE: Color32 = Color32::from_rgb(0xff, 0xc5, 0x3d);
pub const WARN: Color32 = Color32::from_rgb(0xe8, 0xb3, 0x41);

pub const R_SM: f32 = 6.0;
pub const R_MD: f32 = 8.0;
pub const R_LG: f32 = 12.0;

/// Height of buttons, inputs and dropdowns in a row.
pub const CONTROL_H: f32 = 34.0;

/// Embedded launcher PNG icon shared by the window title bar and sidebar brand mark.
pub const APP_ICON_PNG: &[u8] = include_bytes!("../res/icon.png");

// ---------------------------------------------------------------- fonts

/// Segoe UI Semibold, else Bold: the face of headings and labels.
pub const SEMIBOLD_FILES: [&str; 2] = ["seguisb.ttf", "segoeuib.ttf"];

fn windows_fonts_dir() -> std::path::PathBuf {
    std::env::var_os("WINDIR")
        .filter(|v| !v.is_empty())
        .map(|w| std::path::PathBuf::from(w).join("Fonts"))
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\Fonts"))
}

/// Loads and caches the semibold UI font bytes once as a static slice so egui and ab_glyph share one RAM copy.
pub fn semibold_font_bytes() -> Option<&'static [u8]> {
    static BYTES: OnceLock<Option<Box<[u8]>>> = OnceLock::new();
    BYTES
        .get_or_init(|| {
            let dir = windows_fonts_dir();
            SEMIBOLD_FILES
                .iter()
                .find_map(|name| std::fs::read(dir.join(name)).ok())
                .map(Vec::into_boxed_slice)
        })
        .as_deref()
}

/// Icon fonts: Segoe Fluent Icons (Windows 11), Segoe MDL2 Assets (Windows 10).
const ICON_FONTS: [(&str, &str); 2] = [("fluent", "SegoeIcons.ttf"), ("mdl2", "segmdl2.ttf")];

/// Custom family holding the semibold face.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, bold())
}

/// egui's built-in fonts only (no Segoe), so emoji glyphs render correctly.
pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

fn fluent() -> FontFamily {
    FontFamily::Name("fluent".into())
}

/// The icon glyphs the icon fonts on this system have.
static GLYPHS: OnceLock<HashSet<char>> = OnceLock::new();

// ---------------------------------------------------------------- setup

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    install_style(ctx);
}

fn install_fonts(ctx: &egui::Context) {
    use ab_glyph::Font as _;
    let mut fonts = egui::FontDefinitions::default();
    let fonts_dir = windows_fonts_dir();
    let read = |name: &str| std::fs::read(fonts_dir.join(name)).ok();

    let base: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    fonts
        .families
        .insert(FontFamily::Name("icons".into()), base.clone());

    let mut regular = base.clone();
    if let Some(bytes) = read("segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe".into(), egui::FontData::from_owned(bytes));
        regular.insert(0, "segoe".into());
    }

    let mut bold_list = base.clone();
    if let Some(bytes) = semibold_font_bytes() {
        fonts
            .font_data
            .insert("segoe-bold".into(), egui::FontData::from_static(bytes));
        bold_list.insert(0, "segoe-bold".into());
    } else if regular.first().map(String::as_str) == Some("segoe") {
        bold_list.insert(0, "segoe".into());
    }

    let mut icon_list = Vec::new();
    let mut present = HashSet::new();
    for (key, file) in ICON_FONTS {
        let Some(bytes) = read(file) else { continue };
        if let Ok(face) = ab_glyph::FontRef::try_from_slice(&bytes) {
            for icon in Icon::ALL {
                let c = icon.glyph().0;
                if face.glyph_id(c).0 != 0 {
                    present.insert(c);
                }
            }
        }
        fonts
            .font_data
            .insert(key.into(), egui::FontData::from_owned(bytes));
        icon_list.push(key.to_string());
    }
    let _ = GLYPHS.set(present);
    icon_list.extend(base);

    fonts.families.insert(FontFamily::Proportional, regular);
    fonts.families.insert(bold(), bold_list);
    fonts.families.insert(fluent(), icon_list);
    ctx.set_fonts(fonts);
}

fn install_style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG_DEEP;
    v.window_fill = SURFACE;
    v.extreme_bg_color = INPUT;
    v.faint_bg_color = SURFACE;
    v.code_bg_color = INPUT;
    v.window_rounding = Rounding::same(R_LG);
    v.menu_rounding = Rounding::same(R_MD + 2.0);
    v.window_stroke = Stroke::new(1.0_f32, BORDER_HI);
    v.hyperlink_color = ACCENT_HI;
    v.selection.bg_fill = Color32::from_rgb(0x2c, 0x36, 0x4a);
    v.selection.stroke = Stroke::new(1.0_f32, TEXT);
    v.text_cursor.stroke = Stroke::new(1.5_f32, TEXT);
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.window_shadow = egui::Shadow {
        offset: egui::vec2(0.0, 14.0),
        blur: 36.0,
        spread: 0.0,
        color: Color32::from_black_alpha(170),
    };
    v.popup_shadow = egui::Shadow {
        offset: egui::vec2(0.0, 8.0),
        blur: 24.0,
        spread: 0.0,
        color: Color32::from_black_alpha(150),
    };

    let rounding = Rounding::same(R_MD);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_DIM);
    w.noninteractive.rounding = rounding;

    w.inactive.bg_fill = SURFACE_HI;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.inactive.rounding = rounding;

    w.hovered.bg_fill = Color32::from_rgb(0x2a, 0x34, 0x47);
    w.hovered.weak_bg_fill = SURFACE_HI;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_HI);
    w.hovered.fg_stroke = Stroke::new(1.5_f32, TEXT);
    w.hovered.rounding = rounding;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = Color32::from_rgb(0x31, 0x3c, 0x52);
    w.active.weak_bg_fill = Color32::from_rgb(0x27, 0x30, 0x42);
    w.active.bg_stroke = Stroke::new(1.0_f32, BORDER_HI);
    w.active.fg_stroke = Stroke::new(1.5_f32, TEXT);
    w.active.rounding = rounding;
    w.active.expansion = 0.0;

    w.open = w.hovered;

    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(12.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.combo_height = 420.0;
        s.spacing.menu_margin = egui::Margin::same(6.0);
        s.spacing.window_margin = egui::Margin::same(14.0);
        s.spacing.icon_spacing = 6.0;
        let mut scroll = egui::style::ScrollStyle::floating();
        scroll.bar_width = 6.0;
        scroll.floating_width = 3.0;
        scroll.floating_allocated_width = 0.0;
        scroll.bar_inner_margin = 4.0;
        scroll.bar_outer_margin = 3.0;
        scroll.handle_min_length = 28.0;
        s.spacing.scroll = scroll;
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Button, FontId::proportional(13.5)),
            (TextStyle::Heading, bold_font(20.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
    });
}

// ---------------------------------------------------------------- painting helpers

/// Vertical gradient over a rectangle (square corners).
pub fn vgradient(rect: Rect, top: Color32, bottom: Color32) -> Shape {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    Shape::mesh(mesh)
}

/// A small texture holding a gradient (horizontal, or vertical when `vertical`),
/// made once per key. Painted as an image it keeps rounded corners smooth, which a
/// coloured mesh can't.
fn gradient_texture(ctx: &egui::Context, key: &str, stops: &[Color32], vertical: bool) -> egui::TextureHandle {
    let stops = if stops.is_empty() { &[Color32::TRANSPARENT][..] } else { stops };
    let id = egui::Id::new(("gradient", key, vertical, stops));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return tex;
    }
    const N: usize = 128;
    let pixels: Vec<Color32> = (0..N)
        .map(|i| {
            let t = i as f32 / (N - 1) as f32 * (stops.len() - 1) as f32;
            let k = (t.floor() as usize).min(stops.len().saturating_sub(2));
            lerp_color(stops[k], stops[(k + 1).min(stops.len() - 1)], t - k as f32)
        })
        .collect();
    let size = if vertical { [1, N] } else { [N, 1] };
    let image = egui::ColorImage { size, pixels };
    let tex = ctx.load_texture(format!("gradient-{key}"), image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

/// Paints a vertical fade, clear at the top and `color` at the bottom, with the
/// given corners rounded.
pub fn fade_up(ui: &Ui, rect: Rect, rounding: Rounding, color: Color32) {
    let tex = gradient_texture(ui.ctx(), "fade", &[Color32::TRANSPARENT, Color32::WHITE], true);
    egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
        .rounding(rounding)
        .tint(color)
        .paint_at(ui, rect);
}

/// Lays out single-line text truncated with an ellipsis to `max_w`.
pub fn galley(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
    ui.fonts(|f| f.layout_job(job))
}

/// Blend of two colours (premultiplied, so it works for translucent ones too).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

/// Section caption: small and faint.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(bold_font(12.0)).color(TEXT_FAINT));
}

/// A status dot with a soft halo.
pub fn dot(p: &egui::Painter, center: Pos2, color: Color32) {
    p.circle_filled(center, 7.0, color.gamma_multiply(0.16));
    p.circle_filled(center, 3.5, color);
}

// ---------------------------------------------------------------- icons

/// Icons: Segoe Fluent Icons glyphs, with a plain character where the system's
/// icon fonts don't have one.
#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Heroes,
    Catalog,
    Settings,
    Search,
    Play,
    Reload,
    Save,
    Folder,
    Download,
    Add,
    Delete,
    Star,
    StarFill,
    Check,
    Back,
    Close,
    ChevronDown,
    Cube,
    Warning,
    Revert,
    Palette,
    Copy,
    Paste,
    Upload,
    Bolt,
    Info,
    Edit,
}

impl Icon {
    const ALL: [Icon; 27] = [
        Icon::Heroes,
        Icon::Catalog,
        Icon::Settings,
        Icon::Search,
        Icon::Play,
        Icon::Reload,
        Icon::Save,
        Icon::Folder,
        Icon::Download,
        Icon::Add,
        Icon::Delete,
        Icon::Star,
        Icon::StarFill,
        Icon::Check,
        Icon::Back,
        Icon::Close,
        Icon::ChevronDown,
        Icon::Cube,
        Icon::Warning,
        Icon::Revert,
        Icon::Palette,
        Icon::Copy,
        Icon::Paste,
        Icon::Upload,
        Icon::Bolt,
        Icon::Info,
        Icon::Edit,
    ];

    /// The icon font's glyph, and the stand-in from egui's own fonts.
    fn glyph(self) -> (char, &'static str) {
        match self {
            Icon::Heroes => ('\u{E77B}', "👤"),
            Icon::Catalog => ('\u{E8A9}', "▦"),
            Icon::Settings => ('\u{E713}', "⚙"),
            Icon::Search => ('\u{E721}', "🔍"),
            Icon::Play => ('\u{E768}', "▶"),
            Icon::Reload => ('\u{E72C}', "⟳"),
            Icon::Save => ('\u{E74E}', "💾"),
            Icon::Folder => ('\u{E8B7}', "📁"),
            Icon::Download => ('\u{E896}', "⬇"),
            Icon::Add => ('\u{E710}', "+"),
            Icon::Delete => ('\u{E74D}', "🗑"),
            Icon::Star => ('\u{E734}', "☆"),
            Icon::StarFill => ('\u{E735}', "★"),
            Icon::Check => ('\u{E73E}', "✔"),
            Icon::Back => ('\u{E72B}', "←"),
            Icon::Close => ('\u{E711}', "✕"),
            Icon::ChevronDown => ('\u{E70D}', "⏷"),
            Icon::Cube => ('\u{F158}', "◈"),
            Icon::Warning => ('\u{E7BA}', "⚠"),
            Icon::Revert => ('\u{E7A7}', "↺"),
            Icon::Palette => ('\u{E790}', "◆"),
            Icon::Copy => ('\u{E8C8}', "⧉"),
            Icon::Paste => ('\u{E77F}', "📋"),
            Icon::Upload => ('\u{E898}', "⬆"),
            Icon::Bolt => ('\u{E945}', "⚡"),
            Icon::Info => ('\u{E946}', "ⓘ"),
            Icon::Edit => ('\u{E70F}', "✎"),
        }
    }
}

/// Paints an icon centred on `center`, `size` points tall.
pub fn paint_icon(p: &egui::Painter, center: Pos2, icon: Icon, size: f32, color: Color32) {
    let (glyph, stand_in) = icon.glyph();
    if GLYPHS.get().is_some_and(|g| g.contains(&glyph)) {
        p.text(center, egui::Align2::CENTER_CENTER, glyph, FontId::new(size, fluent()), color);
    } else {
        p.text(center, egui::Align2::CENTER_CENTER, stand_in, icon_font(size), color);
    }
}

// ---------------------------------------------------------------- buttons

/// Look of a [`button`].
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Filled with the accent.
    Primary,
    /// A surface with an outline.
    Secondary,
    /// Text only until hovered.
    Ghost,
    /// Red outline: takes something away.
    Danger,
    /// Solid plum-violet midpoint of the launcher crimson-to-violet palette.
    Brand,
}

/// A button with an optional icon. `size.x` 0: as wide as its text;
/// `size.y` 0: [`CONTROL_H`].
pub fn button(ui: &mut Ui, icon: Option<Icon>, label: &str, size: Vec2, kind: Kind) -> Response {
    let font = bold_font(13.0);
    let measured = galley(ui, label, font.clone(), Color32::PLACEHOLDER, f32::INFINITY);
    let icon_w = match (icon, label.is_empty()) {
        (None, _) => 0.0,
        (Some(_), true) => 16.0,
        (Some(_), false) => 22.0,
    };
    let h = if size.y > 0.0 { size.y } else { CONTROL_H };
    let w = if size.x > 0.0 { size.x } else { measured.size().x + icon_w + 28.0 };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let press = resp.is_pointer_button_down_on();
        let (fill, stroke, text) = match kind {
            Kind::Primary => {
                let fill = if press { ACCENT_LO } else { lerp_color(ACCENT, ACCENT_HI, hover) };
                (fill, Color32::TRANSPARENT, Color32::WHITE)
            }
            Kind::Secondary => {
                let fill = if press { INPUT } else { lerp_color(SURFACE, SURFACE_HI, hover) };
                (fill, lerp_color(BORDER, BORDER_HI, hover), TEXT)
            }
            Kind::Ghost => {
                let fill = if press {
                    SURFACE
                } else {
                    SURFACE_HI.gamma_multiply(hover)
                };
                (fill, Color32::TRANSPARENT, lerp_color(TEXT_DIM, TEXT, hover))
            }
            Kind::Danger => {
                let mult = if press { 0.18 } else { 0.06 + 0.09 * hover };
                (
                    DANGER.gamma_multiply(mult),
                    DANGER.gamma_multiply(0.35 + 0.35 * hover),
                    lerp_color(DANGER, ACCENT_HI, hover),
                )
            }
            Kind::Brand => {
                let hover_fill = Color32::from_rgb(0x1c, 0x6b, 0x48);
                let press_fill = Color32::from_rgb(0x16, 0x54, 0x38);
                let hover_border = Color32::from_rgb(0x2d, 0x99, 0x68);
                let fill = if press { press_fill } else { lerp_color(SURFACE, hover_fill, hover) };
                let stroke = lerp_color(BORDER, hover_border, hover);
                let text = lerp_color(TEXT, Color32::WHITE, hover);
                (fill, stroke, text)
            }
        };
        let p = ui.painter();
        let border = if stroke == Color32::TRANSPARENT {
            Stroke::NONE
        } else {
            Stroke::new(1.0_f32, stroke)
        };
        p.rect(rect, Rounding::same(R_MD), fill, border);
        let max_w = (rect.width() - icon_w - 16.0).max(0.0);
        let g = if measured.size().x <= max_w {
            measured
        } else {
            galley(ui, label, font, Color32::PLACEHOLDER, max_w)
        };
        let total = icon_w + g.size().x;
        let x0 = rect.center().x - total / 2.0;
        if let Some(icon) = icon {
            paint_icon(p, Pos2::new(x0 + 8.0, rect.center().y), icon, 14.0, text);
        }
        p.galley(Pos2::new(x0 + icon_w, rect.center().y - g.size().y / 2.0), g, text);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The launch button: the icon's violet running into the accent.
pub fn cta_button(ui: &mut Ui, icon: Option<Icon>, label: &str, size: Vec2, busy: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() && !busy, 0.12);
        let press = resp.is_pointer_button_down_on() && !busy;
        let r = Rounding::same(R_MD + 2.0);
        let p = ui.painter();
        p.add(
            egui::Shadow {
                offset: egui::vec2(0.0, 8.0),
                blur: 28.0,
                spread: -5.0,
                color: ACCENT.gamma_multiply(0.22 + 0.28 * hover),
            }
            .as_shape(rect, r),
        );
        let tex = gradient_texture(ui.ctx(), "cta", &[Color32::from_rgb(0xa8, 0x22, 0x44), VIOLET], false);
        let tint = if busy {
            Color32::from_gray(195)
        } else if press {
            Color32::from_gray(205)
        } else {
            lerp_color(Color32::from_gray(232), Color32::WHITE, hover)
        };
        egui::Image::new(egui::load::SizedTexture::new(tex.id(), rect.size()))
            .rounding(r)
            .tint(tint)
            .paint_at(ui, rect);

        let g = galley(ui, label, bold_font(14.5), Color32::WHITE, rect.width() - 48.0);
        let lead_w = if busy || icon.is_some() { 24.0 } else { 0.0 };
        let x0 = rect.center().x - (lead_w + g.size().x) / 2.0;
        if busy {
            let t = ui.input(|i| i.time) as f32;
            let c = Pos2::new(x0 + 8.0, rect.center().y);
            for k in 0..8 {
                let a = t * 5.0 + k as f32 * std::f32::consts::TAU / 8.0;
                let alpha = 0.2 + 0.8 * (k as f32 / 7.0);
                p.circle_filled(c + egui::vec2(a.cos(), a.sin()) * 6.0, 1.5, Color32::WHITE.gamma_multiply(alpha));
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(32));
        } else if let Some(icon) = icon {
            paint_icon(p, Pos2::new(x0 + 8.0, rect.center().y), icon, 14.0, Color32::WHITE);
        }
        p.galley(Pos2::new(x0 + lead_w, rect.center().y - g.size().y / 2.0), g, Color32::WHITE);
    }
    resp.on_hover_cursor(if busy { egui::CursorIcon::Progress } else { egui::CursorIcon::PointingHand })
}

/// Square, frameless icon button.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    icon_button_ex(ui, icon, 32.0, TEXT_DIM, tooltip)
}

/// Icon button of a given side and resting colour.
pub fn icon_button_ex(ui: &mut Ui, icon: Icon, side: f32, color: Color32, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let p = ui.painter();
        p.rect_filled(rect, Rounding::same(R_MD), SURFACE_HI.gamma_multiply(hover));
        let size = (side * 0.45).round().clamp(11.0, 16.0);
        paint_icon(p, rect.center(), icon, size, lerp_color(color, TEXT, hover));
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

// ---------------------------------------------------------------- pills

/// Filter pill. A `dot` colour (a rarity) goes before the label.
pub fn chip(ui: &mut Ui, label: &str, active: bool, dot: Option<Color32>) -> Response {
    let measured = galley(ui, label, bold_font(12.5), Color32::PLACEHOLDER, f32::INFINITY);
    let lead = if dot.is_some() { 13.0 } else { 0.0 };
    let size = egui::vec2(measured.size().x + lead + 24.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.12);
        let (act_fill, act_stroke) = match dot {
            Some(c) => (c.gamma_multiply(0.16), c.gamma_multiply(0.55)),
            None => (SURFACE_HI, BORDER_HI),
        };
        let fill = lerp_color(SURFACE.gamma_multiply(hover), act_fill, act);
        let stroke = lerp_color(lerp_color(BORDER, BORDER_HI, hover), act_stroke, act);
        let text = lerp_color(lerp_color(TEXT_DIM, TEXT, hover), TEXT, act);
        let p = ui.painter();
        p.rect(rect, Rounding::same(rect.height() / 2.0), fill, Stroke::new(1.0_f32, stroke));
        let mut x = rect.min.x + 12.0;
        if let Some(c) = dot {
            let dc = Pos2::new(x + 3.0, rect.center().y);
            if act > 0.05 {
                p.circle_filled(dc, 6.0, c.gamma_multiply(0.24 * act));
            }
            p.circle_filled(dc, 3.5, c);
            x += lead;
        }
        let g = if active {
            measured
        } else {
            galley(ui, label, FontId::proportional(12.5), Color32::PLACEHOLDER, f32::INFINITY)
        };
        p.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, text);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// On/off pill with an icon and a count ("Favourites 3").
pub fn toggle_chip(ui: &mut Ui, icon: Icon, label: &str, count: usize, active: bool, color: Color32) -> Response {
    let font = FontId::proportional(12.5);
    let count = count.to_string();
    let label_g = galley(ui, label, font, Color32::PLACEHOLDER, f32::INFINITY);
    let count_g = galley(ui, &count, bold_font(11.5), Color32::PLACEHOLDER, f32::INFINITY);
    let lw = label_g.size().x;
    let cw = count_g.size().x;
    let size = egui::vec2(12.0 + 14.0 + 7.0 + lw + 8.0 + cw + 12.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.12);
        let fill = lerp_color(SURFACE.gamma_multiply(hover), color.gamma_multiply(0.13), act);
        let stroke = lerp_color(lerp_color(BORDER, BORDER_HI, hover), color.gamma_multiply(0.55), act);
        let text = lerp_color(lerp_color(TEXT_DIM, TEXT, hover), TEXT, act);
        let p = ui.painter();
        p.rect(rect, Rounding::same(rect.height() / 2.0), fill, Stroke::new(1.0_f32, stroke));
        let icon_c = lerp_color(lerp_color(TEXT_FAINT, TEXT_DIM, hover), color, act);
        paint_icon(p, Pos2::new(rect.min.x + 19.0, rect.center().y), icon, 12.5, icon_c);
        let x = rect.min.x + 33.0;
        p.galley(Pos2::new(x, rect.center().y - label_g.size().y / 2.0), label_g, text);
        let cc = lerp_color(TEXT_FAINT, TEXT_DIM, act.max(hover));
        p.galley(Pos2::new(x + lw + 8.0, rect.center().y - count_g.size().y / 2.0), count_g, cc);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Options side by side, one chosen; the highlight slides between them.
/// Returns the option clicked.
pub fn segmented(ui: &mut Ui, id_salt: &str, options: &[String], selected: usize) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    let selected = selected.min(options.len() - 1);
    let font = FontId::proportional(13.0);
    let pad = 3.0;
    let h = CONTROL_H;
    let galleys: Vec<std::sync::Arc<egui::Galley>> = options
        .iter()
        .map(|o| galley(ui, o, font.clone(), Color32::PLACEHOLDER, 360.0))
        .collect();
    let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 30.0).collect();
    let total = widths.iter().sum::<f32>() + pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, h), Sense::hover());
    let id = ui.id().with(id_salt);
    let mut segs = Vec::with_capacity(widths.len());
    let mut x = rect.min.x + pad;
    for w in &widths {
        segs.push(Rect::from_min_size(Pos2::new(x, rect.min.y + pad), egui::vec2(*w, h - pad * 2.0)));
        x += w;
    }
    let target = segs[selected];
    let rel_x = target.min.x - rect.min.x;
    let ax = rect.min.x + ui.ctx().animate_value_with_time(id.with("x"), rel_x, 0.16);
    let aw = ui.ctx().animate_value_with_time(id.with("w"), target.width(), 0.16);
    let p = ui.painter();
    p.rect(rect, Rounding::same(R_MD + 1.0), SURFACE, Stroke::new(1.0_f32, BORDER));
    let hi = Rect::from_min_size(Pos2::new(ax, target.min.y), egui::vec2(aw, target.height()));
    p.rect(hi, Rounding::same(R_MD - 1.0), SURFACE_HI, Stroke::new(1.0_f32, BORDER_HI));
    let mut clicked = None;
    for (i, (seg, g)) in segs.iter().zip(galleys).enumerate() {
        let resp = ui
            .interact(*seg, id.with(i), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let color = if i == selected || resp.hovered() { TEXT } else { TEXT_DIM };
        ui.painter().galley(seg.center() - g.size() / 2.0, g, color);
        if resp.clicked() && i != selected {
            clicked = Some(i);
        }
    }
    clicked
}

/// Sidebar navigation entry.
pub fn nav_item(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 36.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let act = ui.ctx().animate_bool_with_time(resp.id.with("a"), active, 0.15);
        let p = ui.painter();
        let fill = lerp_color(SURFACE.gamma_multiply(hover), SURFACE_HI, act);
        let stroke = lerp_color(Color32::TRANSPARENT, BORDER, act);
        p.rect(rect, Rounding::same(R_MD), fill, Stroke::new(1.0_f32, stroke));
        if act > 0.02 {
            let bar_h = 16.0 * act;
            let bar = Rect::from_center_size(
                Pos2::new(rect.min.x + 2.5, rect.center().y),
                egui::vec2(3.0, bar_h),
            );
            p.rect_filled(bar, Rounding::same(1.5), ACCENT_HI.gamma_multiply(act));
        }
        let icon_c = lerp_color(lerp_color(TEXT_FAINT, TEXT_DIM, hover), ACCENT_HI, act);
        paint_icon(p, Pos2::new(rect.min.x + 20.0, rect.center().y), icon, 15.0, icon_c);
        let text = lerp_color(TEXT_DIM, TEXT, act.max(hover));
        let font = if active { bold_font(13.5) } else { FontId::proportional(13.5) };
        let g = galley(ui, label, font, text, rect.width() - 50.0);
        p.galley(Pos2::new(rect.min.x + 40.0, rect.center().y - g.size().y / 2.0), g, text);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ---------------------------------------------------------------- inputs

/// Single-line text input with an optional leading icon; a search input (`clear`)
/// gets a button that empties it.
pub fn input(ui: &mut Ui, text: &mut String, hint: &str, width: f32, icon: Option<Icon>, clear: bool) -> Response {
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
        Pos2::new((rect.max.x - right).max(rect.min.x + left + 10.0), rect.max.y),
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
        let r = Rect::from_center_size(Pos2::new(rect.max.x - 17.0, rect.center().y), egui::vec2(22.0, 22.0));
        let x = ui
            .interact(r, resp.id.with("clear"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let p = ui.painter();
        p.rect_filled(r, Rounding::same(R_SM), SURFACE_HI.gamma_multiply(if x.hovered() { 1.0 } else { 0.0 }));
        paint_icon(p, r.center(), Icon::Close, 10.0, if x.hovered() { TEXT } else { TEXT_FAINT });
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
                Pos2::new(rect.max.x - g.size().x - pad_x * 2.0 - 7.0, rect.center().y - 9.5),
                egui::vec2(g.size().x + pad_x * 2.0, 19.0),
            );
            let p = ui.painter();
            p.rect(kb, Rounding::same(4.0), SURFACE, Stroke::new(1.0_f32, BORDER));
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
        egui::epaint::RectShape::new(rect, Rounding::same(R_MD), INPUT, Stroke::new(1.0_f32, stroke)),
    );
    if focus {
        ui.painter().rect_stroke(rect.expand(2.0), Rounding::same(R_MD + 2.0), Stroke::new(2.0_f32, ACCENT.gamma_multiply(0.16)));
    }
    if let Some(icon) = icon {
        let c = if focus { ACCENT_HI } else if hover { TEXT_DIM } else { TEXT_FAINT };
        paint_icon(ui.painter(), Pos2::new(rect.min.x + 18.0, rect.center().y), icon, 13.0, c);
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
        let t = ui.ctx().animate_bool_with_time(resp.id.with("on"), *on, 0.15);
        let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.1);
        let track = Rect::from_min_size(Pos2::new(rect.min.x, rect.center().y - 10.0), egui::vec2(36.0, 20.0));
        let off = lerp_color(BORDER_HI, Color32::from_rgb(0x46, 0x54, 0x6d), hover);
        let p = ui.painter();
        p.rect_filled(track, Rounding::same(10.0), lerp_color(off, ACCENT, t));
        let x = egui::lerp(track.min.x + 10.0..=track.max.x - 10.0, t);
        p.circle_filled(Pos2::new(x, track.center().y), 7.0, Color32::WHITE);
        let text = lerp_color(TEXT_DIM, TEXT, t.max(hover));
        p.galley(Pos2::new(track.max.x + 12.0, rect.center().y - measured.size().y / 2.0), measured, text);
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
                paint_icon(ui.painter(), rect.center(), Icon::ChevronDown, 10.0, visuals.fg_stroke.color);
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
pub fn section_ex(ui: &mut Ui, icon: Option<Icon>, title: &str, subtitle: &str, add: impl FnOnce(&mut Ui)) {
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
pub fn modal<R>(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let screen = ctx.screen_rect();
    let win_id = egui::Id::new(id);
    let backdrop_id = win_id.with("backdrop");
    let backdrop_layer = egui::LayerId::new(egui::Order::Foreground, backdrop_id);
    let win_layer = egui::LayerId::new(egui::Order::Foreground, win_id);
    egui::Area::new(backdrop_id)
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(150));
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
