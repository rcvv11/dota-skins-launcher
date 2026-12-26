use super::*;

// ---------------------------------------------------------------- icons

// Lucide icons (https://lucide.dev, ISC License), rasterized as pure-white RGBA
// alpha masks so `Painter::image` tints them cleanly in any UI colour.
const ICON_REVERT_PNG: &[u8] = include_bytes!("../../res/icons/rotate_ccw.png");
const ICON_SWAP_PNG: &[u8] = include_bytes!("../../res/icons/arrow_left_right.png");
const ICON_SHIELD_PNG: &[u8] = include_bytes!("../../res/icons/shield_check.png");

/// Icons: embedded Lucide icons where crisp custom vectors shine, and Segoe Fluent Icons
/// glyphs (with a plain Unicode fallback) for the rest.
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
    Swap,
    Shield,
    Palette,
    Copy,
    Paste,
    Upload,
    Bolt,
    Info,
    Edit,
}

impl Icon {
    pub(super) const ALL: [Icon; 29] = [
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
        Icon::Swap,
        Icon::Shield,
        Icon::Palette,
        Icon::Copy,
        Icon::Paste,
        Icon::Upload,
        Icon::Bolt,
        Icon::Info,
        Icon::Edit,
    ];

    /// Optional embedded Lucide PNG asset `(cache_key, png_bytes)`.
    pub(super) fn png_asset(self) -> Option<(&'static str, &'static [u8])> {
        match self {
            Icon::Revert => Some(("rotate_ccw", ICON_REVERT_PNG)),
            Icon::Swap => Some(("arrow_left_right", ICON_SWAP_PNG)),
            Icon::Shield => Some(("shield_check", ICON_SHIELD_PNG)),
            _ => None,
        }
    }

    /// The icon font's glyph, and the stand-in from egui's own fonts.
    pub(super) fn glyph(self) -> (char, &'static str) {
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
            Icon::Revert => ('\u{E72C}', "↺"),
            Icon::Swap => ('\u{E8AB}', "⇄"),
            Icon::Shield => ('\u{EA18}', "🛡"),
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

fn cached_png_icon(
    ctx: &egui::Context,
    key: &'static str,
    bytes: &'static [u8],
    px: u32,
) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(("ui_icon_png", key, px));
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(tex);
    }
    let img = image::load_from_memory(bytes)
        .ok()?
        .resize_exact(px, px, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    );
    let tex = ctx.load_texture(
        format!("ui_icon_{key}_{px}"),
        color,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}

/// Paints an icon centred on `center`, `size` points tall.
pub fn paint_icon(p: &egui::Painter, center: Pos2, icon: Icon, size: f32, color: Color32) {
    if let Some((key, bytes)) = icon.png_asset() {
        let ppp = p.ctx().pixels_per_point();
        // Lucide 24x24 viewBox has 3px padding around art (~75% fill); scaling by 1.15
        // aligns optical weight with Segoe Fluent Icons glyphs.
        let px = (size * 1.15 * ppp).round().max(1.0) as u32;
        if let Some(tex) = cached_png_icon(p.ctx(), key, bytes, px) {
            let logical = px as f32 / ppp;
            let min_x = ((center.x - logical * 0.5) * ppp).round() / ppp;
            let min_y = ((center.y - logical * 0.5) * ppp).round() / ppp;
            let rect = Rect::from_min_size(Pos2::new(min_x, min_y), Vec2::splat(logical));
            p.image(
                tex.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                color,
            );
            return;
        }
    }
    let (glyph, stand_in) = icon.glyph();
    if GLYPHS.get().is_some_and(|g| g.contains(&glyph)) {
        p.text(
            center,
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::new(size, fluent()),
            color,
        );
    } else {
        p.text(
            center,
            egui::Align2::CENTER_CENTER,
            stand_in,
            icon_font(size),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_lucide_icons_decode_as_pure_white_alpha_masks() {
        for icon in [Icon::Revert, Icon::Swap, Icon::Shield] {
            let (key, bytes) = icon.png_asset().expect("expected embedded png");
            let img = image::load_from_memory(bytes)
                .unwrap_or_else(|e| panic!("failed to decode {key}: {e}"))
                .into_rgba8();
            assert_eq!(img.width(), 128, "{key} width");
            assert_eq!(img.height(), 128, "{key} height");
            assert!(
                img.pixels().any(|p| p[3] > 200),
                "{key} must have visible opaque pixels"
            );
            assert!(
                img.pixels()
                    .all(|p| p[0] == 255 && p[1] == 255 && p[2] == 255),
                "{key} must keep pure white RGB so downscaling never adds dark fringes"
            );
        }
    }
}
