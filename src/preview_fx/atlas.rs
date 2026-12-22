//! Pad packed sprite sheets to keep neighboring frames out of the generated mipmaps.

use crate::s2res::SpriteSheet;
use std::collections::HashMap;

/// Loaded sprite texture (or packed animated spritesheet atlas) ready for OpenGL upload.
pub struct FxTextureData {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
    pub sheet: Option<SpriteSheet>,
    pub sequences: Vec<(i32, SpriteSheet)>,
    /// True for single-frame textures so ropes with `m_flTextureVWorldSize` tile smoothly along V.
    pub repeat_v: bool,
    /// Packed atlases stop before mip levels can combine different frames.
    pub max_mip_level: Option<u32>,
}

impl FxTextureData {
    /// Generated whole-image mips would mix neighboring sprites in a packed
    /// sheet. A full-image sequence with half-texel insets is not a packed atlas.
    pub fn has_packed_frames(&self) -> bool {
        let full = self.size.map(|n| 1.0 - 1.0 / n.max(1) as f32);
        self.sheet
            .iter()
            .chain(self.sequences.iter().map(|(_, s)| s))
            .flat_map(|s| &s.frames)
            .any(|f| f.uv[2] - f.uv[0] + 1e-6 < full[0] || f.uv[3] - f.uv[1] + 1e-6 < full[1])
    }

    /// Give every authored frame its own aligned, edge-padded cell. Mip
    /// generation then filters each frame independently, including its alpha.
    /// Sampling and animation still use the original pixel coordinates/durations.
    pub(super) fn prepare_mipmapped_atlas(
        &mut self,
        secondary_texture: bool,
        remaining_bytes: &mut usize,
    ) {
        if !self.has_packed_frames() {
            return;
        }
        self.max_mip_level = Some(0);
        // Secondary layers address the original image with independent UVs.
        if secondary_texture {
            return;
        }
        let [w, h] = self.size;
        if w == 0 || h == 0 || self.rgba.len() != w * h * 4 {
            return;
        }
        let mut frames = Vec::new();
        let mut indices = HashMap::new();
        for frame in self
            .sheet
            .iter()
            .chain(self.sequences.iter().map(|(_, s)| s))
            .flat_map(|s| &s.frames)
        {
            let key = frame.uv.map(f32::to_bits);
            if indices.contains_key(&key) {
                continue;
            }
            let [u0, v0, u1, v1] = frame.uv;
            if !frame
                .uv
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                return;
            }
            let rect = [
                (u0 * w as f32).floor() as usize,
                (v0 * h as f32).floor() as usize,
                (u1 * w as f32).ceil() as usize,
                (v1 * h as f32).ceil() as usize,
            ];
            if rect[2] <= rect[0] || rect[3] <= rect[1] {
                return;
            }
            indices.insert(key, frames.len());
            frames.push(rect);
        }
        if frames.is_empty() {
            return;
        }
        let cw = (frames
            .iter()
            .map(|r| r[2] - r[0])
            .max()
            .unwrap_or(0)
            .next_power_of_two()
            * 2)
        .max(4);
        let ch = (frames
            .iter()
            .map(|r| r[3] - r[1])
            .max()
            .unwrap_or(0)
            .next_power_of_two()
            * 2)
        .max(4);
        let columns = ((frames.len() as f32).sqrt().ceil() as usize).next_power_of_two();
        let rows = frames.len().div_ceil(columns).next_power_of_two();
        let size = [cw * columns, ch * rows];
        // Leave unusually large/sparse sheets on the existing safe base-level
        // path instead of expanding a small source into an enormous allocation.
        if size.iter().any(|n| *n > 4096) || size[0] * size[1] > w * h * 8 {
            return;
        }
        let extra_bytes = (size[0] * size[1]).saturating_sub(w * h) * 4;
        if extra_bytes > *remaining_bytes {
            return;
        }
        let mut rgba = vec![0; size[0] * size[1] * 4];
        let mut origins = Vec::with_capacity(frames.len());
        for (i, &[x0, y0, x1, y1]) in frames.iter().enumerate() {
            let cell = [(i % columns) * cw, (i / columns) * ch];
            let pad = [(cw - (x1 - x0)) / 2, (ch - (y1 - y0)) / 2];
            origins.push([cell[0] + pad[0], cell[1] + pad[1]]);
            for y in 0..ch {
                let sy = y0 + y.saturating_sub(pad[1]).min(y1 - y0 - 1);
                for x in 0..cw {
                    let sx = x0 + x.saturating_sub(pad[0]).min(x1 - x0 - 1);
                    let src = (sy * w + sx) * 4;
                    let dst = ((cell[1] + y) * size[0] + cell[0] + x) * 4;
                    rgba[dst..dst + 4].copy_from_slice(&self.rgba[src..src + 4]);
                }
            }
        }
        for sheet in self
            .sheet
            .iter_mut()
            .chain(self.sequences.iter_mut().map(|(_, s)| s))
        {
            for frame in &mut sheet.frames {
                let i = indices[&frame.uv.map(f32::to_bits)];
                let [x0, y0, _, _] = frames[i];
                let [x, y] = origins[i];
                frame.uv = [
                    (x as f32 + frame.uv[0] * w as f32 - x0 as f32) / size[0] as f32,
                    (y as f32 + frame.uv[1] * h as f32 - y0 as f32) / size[1] as f32,
                    (x as f32 + frame.uv[2] * w as f32 - x0 as f32) / size[0] as f32,
                    (y as f32 + frame.uv[3] * h as f32 - y0 as f32) / size[1] as f32,
                ];
            }
        }
        self.size = size;
        self.rgba = rgba;
        *remaining_bytes -= extra_bytes;
        // At the last permitted level every cell still spans at least 2x2
        // texels. Its padded quarter-cell margins contain the bilinear footprint.
        self.max_mip_level = Some(cw.min(ch).ilog2().saturating_sub(1));
    }
}
