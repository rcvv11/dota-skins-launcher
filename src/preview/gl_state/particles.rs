//! Dynamic particle buffer uploads and draw calls shared by the bloom and main passes.

use super::{as_bytes, Gpu};
use crate::preview_fx::{self, BlendMode, FxBatch};
use eframe::glow::{self, HasContext};

impl Gpu {
    /// Packs all FX batch geometry into the shared FX VBO/EBO once per frame so bloom and
    /// main composite passes reuse the same GPU upload without duplicating additive buffers.
    pub(super) unsafe fn upload_fx_batches(&mut self, gl: &glow::Context, fx_batches: &[FxBatch]) {
        self.fx_vert_scratch.clear();
        self.fx_idx_scratch.clear();
        self.fx_ranges.clear();
        if fx_batches.is_empty() || self.fx_textures.is_empty() {
            return;
        }
        self.fx_ranges.reserve(fx_batches.len());
        let stride = preview_fx::FX_VERTEX_FLOATS;
        for b in fx_batches {
            let v_count = b.vertices.len() / stride;
            if b.indices.is_empty() || v_count == 0 {
                self.fx_ranges.push((0, 0));
                continue;
            }
            let base_vert = self.fx_vert_scratch.len() / stride;
            let (Ok(base_u32), Ok(v_u32), Ok(byte_offset), Ok(count)) = (
                u32::try_from(base_vert),
                u32::try_from(v_count),
                i32::try_from(self.fx_idx_scratch.len().saturating_mul(4)),
                i32::try_from(b.indices.len()),
            ) else {
                self.fx_ranges.push((0, 0));
                continue;
            };
            if base_u32.checked_add(v_u32).is_none() || b.indices.iter().any(|&i| i >= v_u32) {
                self.fx_ranges.push((0, 0));
                continue;
            }
            self.fx_vert_scratch
                .extend_from_slice(&b.vertices[..v_count * stride]);
            self.fx_idx_scratch
                .extend(b.indices.iter().map(|&i| base_u32 + i));
            self.fx_ranges.push((byte_offset, count));
        }
        if !self.fx_idx_scratch.is_empty() {
            gl.bind_vertex_array(Some(self.fx_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.fx_vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                as_bytes(&self.fx_vert_scratch),
                glow::STREAM_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.fx_ebo));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                as_bytes(&self.fx_idx_scratch),
                glow::STREAM_DRAW,
            );
            gl.bind_vertex_array(None);
        }
    }

    pub(super) unsafe fn draw_fx(&self, gl: &glow::Context, pass: &super::paint::FxDraw<'_>) {
        let super::paint::FxDraw {
            mvp,
            model,
            view,
            fx_batches,
            hdr,
            depth_projection,
            has_scene_depth,
            bloom_only_pass,
            additive_bloom_gain,
        } = *pass;
        if fx_batches.is_empty() || self.fx_textures.is_empty() {
            return;
        }
        if !fx_batches.iter().any(|b| b.bloom_only == bloom_only_pass) {
            return;
        }
        let hdr_i = if hdr { 1 } else { 0 };
        if has_scene_depth {
            if let Some(post) = &self.post {
                gl.active_texture(glow::TEXTURE4);
                gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
            }
        }
        gl.active_texture(glow::TEXTURE0);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(false);
        gl.enable(glow::BLEND);
        gl.disable(glow::CULL_FACE);
        gl.use_program(Some(self.fx_program));
        let fl = &self.locs.fx;
        gl.uniform_matrix_4_f32_slice(fl.fx_model.as_ref(), false, model);
        gl.uniform_3_f32(fl.fx_eye.as_ref(), view[0], view[1], view[2]);
        gl.uniform_2_f32(
            fl.depth_projection.as_ref(),
            depth_projection[0],
            depth_projection[1],
        );
        gl.uniform_1_i32(fl.scene_depth.as_ref(), 4);
        gl.uniform_1_i32(fl.has_scene_depth.as_ref(), i32::from(has_scene_depth));
        gl.uniform_matrix_4_f32_slice(fl.mvp.as_ref(), false, mvp);
        gl.uniform_1_i32(fl.tex.as_ref(), 0);
        for (i, loc) in fl.layer_tex.iter().enumerate() {
            gl.uniform_1_i32(loc.as_ref(), (i + 1) as i32);
        }
        gl.uniform_1_i32(fl.hdr.as_ref(), hdr_i);
        gl.uniform_1_f32(
            fl.fx_bloom_gain.as_ref(),
            if additive_bloom_gain > 0.0 {
                additive_bloom_gain
            } else {
                1.0
            },
        );
        gl.bind_vertex_array(Some(self.fx_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.fx_vbo));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.fx_ebo));
        let scale = (model[0] * model[0] + model[1] * model[1] + model[2] * model[2]).sqrt();
        for (b, &(byte_offset, count)) in fx_batches.iter().zip(&self.fx_ranges) {
            if count <= 0 {
                continue;
            }
            if additive_bloom_gain > 0.0 {
                if b.bloom_only || b.blend != BlendMode::Add {
                    continue;
                }
            } else if b.bloom_only != bloom_only_pass {
                continue;
            }
            gl.uniform_3_f32(
                fl.depth_offset.as_ref(),
                b.depth_offset[0],
                b.depth_offset[1],
                b.depth_offset[2],
            );
            let [min, max] = b.depth_feather.unwrap_or([0.0; 2]);
            gl.uniform_2_f32(fl.feather.as_ref(), min * scale, max * scale);
            let layer_n = b.texture_layers.len().min(3);
            gl.uniform_1_i32(fl.layer_count.as_ref(), layer_n as i32);
            for (i, layer) in b.texture_layers.iter().take(3).enumerate() {
                gl.active_texture(glow::TEXTURE1 + i as u32);
                gl.bind_texture(
                    glow::TEXTURE_2D,
                    self.fx_textures.get(layer.texture_idx).copied(),
                );
                gl.bind_sampler(i as u32 + 1, Some(self.fx_repeat_sampler));
                gl.uniform_4_f32(
                    fl.layer_uv[i].as_ref(),
                    layer.scale[0],
                    layer.scale[1],
                    layer.offset[0],
                    layer.offset[1],
                );
                gl.uniform_2_f32(
                    fl.layer_rotation[i].as_ref(),
                    layer.rotation.cos(),
                    layer.rotation.sin(),
                );
                gl.uniform_2_i32(
                    fl.layer_mix[i].as_ref(),
                    layer.mix.channels,
                    layer.mix.blend,
                );
                gl.uniform_1_i32(fl.layer_order[i].as_ref(), layer.order as i32);
                gl.uniform_1_f32(fl.layer_blend[i].as_ref(), layer.blend);
                gl.uniform_2_f32(
                    fl.layer_zoom[i].as_ref(),
                    f32::from(layer.zoom.is_some()),
                    layer.zoom.unwrap_or(0.0),
                );
            }
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_2_i32(fl.base_mix.as_ref(), b.base_mix.channels, b.base_mix.blend);
            gl.uniform_1_i32(fl.base_enabled.as_ref(), i32::from(b.base_enabled));
            gl.uniform_1_i32(
                fl.gradient_count.as_ref(),
                b.gradient
                    .as_ref()
                    .map(|g| g.stops.len().min(16) as i32)
                    .unwrap_or(0),
            );
            if let Some(gradient) = &b.gradient {
                gl.uniform_1_i32(fl.gradient_order.as_ref(), gradient.order as i32);
                gl.uniform_2_i32(
                    fl.gradient_mix.as_ref(),
                    gradient.mix.channels,
                    gradient.mix.blend,
                );
                gl.uniform_1_i32(fl.gradient_first.as_ref(), i32::from(gradient.first));
                gl.uniform_1_i32(fl.gradient_lookup.as_ref(), i32::from(gradient.lookup));
                gl.uniform_2_f32(
                    fl.gradient_axis.as_ref(),
                    gradient.rotation.cos(),
                    gradient.rotation.sin(),
                );
                let count = gradient.stops.len().min(16);
                let mut positions = [0.0f32; 16];
                let mut colors = [0.0f32; 64];
                for (i, &(pos, col)) in gradient.stops.iter().take(count).enumerate() {
                    positions[i] = pos;
                    colors[i * 4..i * 4 + 4].copy_from_slice(&col);
                }
                gl.uniform_1_f32_slice(fl.gradient_pos.as_ref(), &positions[..count]);
                gl.uniform_4_f32_slice(fl.gradient_color.as_ref(), &colors[..count * 4]);
            }
            gl.uniform_1_i32(fl.rope_tile.as_ref(), i32::from(b.rope_rect.is_some()));
            if let Some([u0, v0, u1, v1]) = b.rope_rect {
                gl.uniform_4_f32(fl.rope_rect.as_ref(), u0, v0, u1, v1);
            }
            if b.blend == BlendMode::Mod2X {
                gl.blend_func(glow::DST_COLOR, glow::SRC_COLOR);
                gl.uniform_1_i32(fl.is_mod2x.as_ref(), 1);
                gl.uniform_1_f32(fl.blend_ctrl.as_ref(), 0.0);
            } else {
                gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
                gl.uniform_1_i32(fl.is_mod2x.as_ref(), 0);
                gl.uniform_1_f32(fl.blend_ctrl.as_ref(), b.blend.blend_ctrl());
            }
            let tex = self
                .fx_textures
                .get(b.texture_idx)
                .copied()
                .unwrap_or(self.fx_textures[0]);
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, byte_offset);
        }
        gl.depth_mask(true);
        for unit in 1..=3 {
            gl.bind_sampler(unit, None);
        }
        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        gl.disable(glow::BLEND);
    }
}
