//! Shadow and visible render passes for the equipped hero.

use super::{Gpu, GpuPart};
use crate::math::{
    dot, mul, srgb_to_linear as srgb_channel_to_linear, transform_dir as transform_direction, Mat4,
};
use crate::preview::{camera::light_shadow_matrix, postfx::SHADOW_SIZE};
use crate::preview_fx::{FxLight, MAX_FX_LIGHTS};
use crate::s2model;
use eframe::glow::{self, HasContext};

pub(super) struct HeroDraw<'a> {
    pub(super) mvp: &'a Mat4,
    pub(super) model: &'a Mat4,
    pub(super) light: [f32; 3],
    pub(super) view: [f32; 3],
    pub(super) fx_lights: &'a [FxLight],
    pub(super) time: f32,
    pub(super) hdr: bool,
}

impl Gpu {
    pub(super) unsafe fn draw_hero(&self, gl: &glow::Context, draw: &HeroDraw<'_>) {
        let HeroDraw {
            mvp,
            model,
            light,
            view,
            fx_lights,
            time,
            hdr,
        } = *draw;
        let hdr_i = if hdr { 1 } else { 0 };
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.clear_depth_f32(1.0);
        gl.clear(glow::DEPTH_BUFFER_BIT);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::BLEND);

        gl.use_program(Some(self.program));
        let hl = &self.locs.hero;
        gl.uniform_matrix_4_f32_slice(hl.mvp.as_ref(), false, mvp);
        gl.uniform_matrix_4_f32_slice(hl.model.as_ref(), false, model);
        gl.uniform_3_f32(hl.light.as_ref(), light[0], light[1], light[2]);
        gl.uniform_3_f32(hl.view.as_ref(), view[0], view[1], view[2]);
        gl.uniform_1_i32(hl.tex.as_ref(), 0);
        gl.uniform_1_i32(hl.norm.as_ref(), 1);
        gl.uniform_1_i32(hl.masks1.as_ref(), 2);
        gl.uniform_1_i32(hl.masks2.as_ref(), 3);
        gl.uniform_1_i32(hl.detail.as_ref(), 4);
        gl.uniform_1_i32(hl.diffuse_warp.as_ref(), 5);
        gl.uniform_1_i32(hl.fresnel_warp.as_ref(), 6);
        gl.uniform_1_i32(hl.env_map.as_ref(), 8);
        gl.uniform_1_i32(hl.specular_warp.as_ref(), 9);
        gl.uniform_1_i32(hl.detail2.as_ref(), 10);
        let shadow_matrix = self
            .wardrobe
            .as_ref()
            .and_then(|preset| light_shadow_matrix(&preset.light, model, &self.light_frame));
        gl.uniform_1_i32(
            hl.has_shadow.as_ref(),
            i32::from(self.shadow.is_some() && shadow_matrix.is_some()),
        );
        gl.uniform_1_i32(hl.shadow_map.as_ref(), 11);
        if let Some(matrix) = shadow_matrix {
            gl.uniform_matrix_4_f32_slice(hl.shadow_matrix.as_ref(), false, &matrix);
        }
        gl.active_texture(glow::TEXTURE11);
        gl.bind_texture(glow::TEXTURE_2D, self.shadow.as_ref().map(|s| s.depth));
        gl.uniform_1_f32(hl.time.as_ref(), time);
        gl.uniform_1_i32(hl.hdr.as_ref(), hdr_i);
        self.set_lights(gl, model, fx_lights);

        let rim_scene = self
            .wardrobe
            .as_ref()
            .map(|p| p.ambient.color.map(srgb_channel_to_linear))
            .unwrap_or([0.16, 0.18, 0.22]);
        for p in &self.parts {
            let m = &p.mat;
            if m.fully_cloaked {
                continue;
            }
            self.set_part_state(gl, p, rim_scene, hdr);
            self.bind_material_textures(gl, p);
            self.set_material_uniforms(gl, p);
            gl.bind_vertex_array(Some(p.vao));
            gl.draw_elements(glow::TRIANGLES, p.count, glow::UNSIGNED_INT, 0);
        }

        gl.depth_mask(true);
        gl.disable(glow::BLEND);
        gl.active_texture(glow::TEXTURE0);
    }

    unsafe fn set_lights(&self, gl: &glow::Context, model: &Mat4, fx_lights: &[FxLight]) {
        let hl = &self.locs.hero;
        let rotation = [
            self.light_frame[0],
            self.light_frame[1],
            self.light_frame[2],
            self.light_frame[4],
            self.light_frame[5],
            self.light_frame[6],
            self.light_frame[8],
            self.light_frame[9],
            self.light_frame[10],
        ];
        gl.uniform_matrix_3_f32_slice(hl.light_rotation.as_ref(), false, &rotation);
        let model_scale = dot(
            [model[0], model[1], model[2]],
            [model[0], model[1], model[2]],
        )
        .sqrt();
        let s2_unit_scale = 0.0254 * model_scale;
        gl.uniform_1_f32(hl.s2_unit_scale.as_ref(), s2_unit_scale);
        let light_count = fx_lights.len().min(MAX_FX_LIGHTS);
        gl.uniform_1_i32(hl.point_light_count.as_ref(), light_count as i32);
        if light_count > 0 {
            let mut pos_rad = [0.0f32; MAX_FX_LIGHTS * 4];
            let mut col_fall = [0.0f32; MAX_FX_LIGHTS * 4];
            for (i, fl) in fx_lights.iter().take(MAX_FX_LIGHTS).enumerate() {
                let wp = [
                    model[0] * fl.pos[0] + model[4] * fl.pos[1] + model[8] * fl.pos[2] + model[12],
                    model[1] * fl.pos[0] + model[5] * fl.pos[1] + model[9] * fl.pos[2] + model[13],
                    model[2] * fl.pos[0] + model[6] * fl.pos[1] + model[10] * fl.pos[2] + model[14],
                ];
                pos_rad[i * 4] = wp[0];
                pos_rad[i * 4 + 1] = wp[1];
                pos_rad[i * 4 + 2] = wp[2];
                pos_rad[i * 4 + 3] = (fl.radius * model_scale).max(1e-4);
                col_fall[i * 4] = fl.color[0];
                col_fall[i * 4 + 1] = fl.color[1];
                col_fall[i * 4 + 2] = fl.color[2];
                col_fall[i * 4 + 3] = fl.falloff_width.max(1e-4);
            }
            gl.uniform_4_f32_slice(hl.point_light_pos_rad.as_ref(), &pos_rad[..light_count * 4]);
            gl.uniform_4_f32_slice(
                hl.point_light_col_falloff.as_ref(),
                &col_fall[..light_count * 4],
            );
        }
        if let Some(preset) = &self.wardrobe {
            let sun = preset
                .light
                .color
                .map(|v| srgb_channel_to_linear(v) * preset.light.scale);
            let ambient = preset.ambient.color.map(srgb_channel_to_linear);
            let direction = transform_direction(
                &self.light_frame,
                crate::s2wardrobe::direction_to_gltf(preset.ambient.direction_s2),
            );
            let shadow_fill = preset.shadow_color.map(srgb_channel_to_linear);
            gl.uniform_3_f32(hl.sun_color.as_ref(), sun[0], sun[1], sun[2]);
            gl.uniform_3_f32(
                hl.ambient_direction.as_ref(),
                direction[0],
                direction[1],
                direction[2],
            );
            gl.uniform_3_f32(
                hl.ambient_directional_color.as_ref(),
                ambient[0],
                ambient[1],
                ambient[2],
            );
            gl.uniform_1_f32(
                hl.ambient_directional_strength.as_ref(),
                preset.ambient.scale,
            );
            gl.uniform_3_f32(
                hl.ambient_top_color.as_ref(),
                shadow_fill[0],
                shadow_fill[1],
                shadow_fill[2],
            );
            gl.uniform_3_f32(
                hl.ambient_bottom_color.as_ref(),
                shadow_fill[0],
                shadow_fill[1],
                shadow_fill[2],
            );
            gl.uniform_1_f32(hl.ambient_strength.as_ref(), preset.shadow_scale);
            gl.uniform_1_f32(hl.cloud_occlusion.as_ref(), 0.0);
        } else {
            let fh = crate::s2wardrobe::FALLBACK_HEMISPHERE;
            gl.uniform_3_f32(hl.sun_color.as_ref(), 1.48, 1.41, 1.32);
            gl.uniform_3_f32(hl.ambient_direction.as_ref(), 0.0, 1.0, 0.0);
            gl.uniform_3_f32(hl.ambient_directional_color.as_ref(), 0.0, 0.0, 0.0);
            gl.uniform_1_f32(hl.ambient_directional_strength.as_ref(), 1.0);
            gl.uniform_3_f32(hl.ambient_top_color.as_ref(), fh[0], fh[1], fh[2]);
            gl.uniform_3_f32(hl.ambient_bottom_color.as_ref(), fh[0], fh[1], fh[2]);
            gl.uniform_1_f32(hl.ambient_strength.as_ref(), 1.0);
            gl.uniform_1_f32(hl.cloud_occlusion.as_ref(), 1.0);
        }
    }

    unsafe fn set_part_state(
        &self,
        gl: &glow::Context,
        p: &GpuPart,
        rim_scene: [f32; 3],
        hdr: bool,
    ) {
        let hl = &self.locs.hero;
        let m = &p.mat;
        if m.render_backfaces {
            gl.disable(glow::CULL_FACE);
        } else {
            gl.enable(glow::CULL_FACE);
            gl.cull_face(glow::BACK);
            gl.front_face(glow::CCW);
        }
        let rim = std::array::from_fn::<_, 3, _>(|i| {
            let linear = srgb_channel_to_linear(m.rim_color[i]);
            linear * m.rim_scale * rim_scene[i]
        });
        gl.uniform_3_f32(hl.global_rim_color.as_ref(), rim[0], rim[1], rim[2]);
        gl.uniform_1_i32(hl.has_skin.as_ref(), i32::from(p.skin.is_some()));
        gl.uniform_1_i32(hl.bones.as_ref(), 7);
        gl.active_texture(glow::TEXTURE7);
        gl.bind_texture(
            glow::TEXTURE_2D,
            p.skin.as_ref().map(|s| s.1).or(Some(self.white)),
        );
        if m.additive {
            if hdr {
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1]);
            }
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE);
            gl.depth_mask(false);
        } else if m.translucent {
            if hdr {
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1]);
            }
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            gl.depth_mask(false);
        } else {
            if hdr {
                gl.draw_buffers(&[
                    glow::COLOR_ATTACHMENT0,
                    glow::COLOR_ATTACHMENT1,
                    glow::COLOR_ATTACHMENT2,
                ]);
            }
            gl.disable(glow::BLEND);
            gl.depth_mask(true);
        }
    }

    unsafe fn bind_material_textures(&self, gl: &glow::Context, p: &GpuPart) {
        let hl = &self.locs.hero;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(p.texture));
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(p.normal_tex.unwrap_or(self.white)));
        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(p.masks1_tex.unwrap_or(self.black)));
        gl.active_texture(glow::TEXTURE3);
        gl.bind_texture(glow::TEXTURE_2D, Some(p.masks2_tex.unwrap_or(self.white)));
        gl.active_texture(glow::TEXTURE4);
        gl.bind_texture(glow::TEXTURE_2D, Some(p.detail_tex.unwrap_or(self.black)));
        gl.active_texture(glow::TEXTURE5);
        gl.bind_texture(
            glow::TEXTURE_2D,
            Some(p.diffuse_warp_tex.unwrap_or(self.white)),
        );
        gl.active_texture(glow::TEXTURE6);
        gl.bind_texture(
            glow::TEXTURE_2D,
            Some(p.fresnel_warp_tex.unwrap_or(self.white)),
        );
        gl.active_texture(glow::TEXTURE8);
        gl.bind_texture(glow::TEXTURE_CUBE_MAP, p.env_map);
        gl.uniform_1_i32(hl.has_env_map.as_ref(), i32::from(p.env_map.is_some()));
        gl.active_texture(glow::TEXTURE9);
        gl.bind_texture(
            glow::TEXTURE_2D,
            Some(p.specular_warp_tex.unwrap_or(self.white)),
        );
        gl.active_texture(glow::TEXTURE10);
        gl.bind_texture(glow::TEXTURE_2D, Some(p.detail2_tex.unwrap_or(self.black)));
        gl.uniform_1_i32(
            hl.has_specular_warp.as_ref(),
            i32::from(p.specular_warp_tex.is_some()),
        );
        gl.uniform_1_i32(hl.has_detail2.as_ref(), i32::from(p.detail2_tex.is_some()));
    }

    unsafe fn set_material_uniforms(&self, gl: &glow::Context, p: &GpuPart) {
        let hl = &self.locs.hero;
        let m = &p.mat;
        if !covers_default_uniforms(&m.shader_floats, &s2model::DEFAULT_SHADER_FLOATS) {
            for &(name, value) in &s2model::DEFAULT_SHADER_FLOATS {
                if let Some(loc) = hl.extra.get(name) {
                    gl.uniform_1_f32(Some(loc), value);
                }
            }
        }
        if !covers_default_uniforms(&m.shader_flags, &s2model::DEFAULT_SHADER_FLAGS) {
            for &(name, value) in &s2model::DEFAULT_SHADER_FLAGS {
                if let Some(loc) = hl.extra.get(name) {
                    gl.uniform_1_i32(Some(loc), value);
                }
            }
        }
        if !covers_default_uniforms(&m.shader_vectors, &s2model::DEFAULT_SHADER_VECTORS) {
            for &(name, value) in &s2model::DEFAULT_SHADER_VECTORS {
                if let Some(loc) = hl.extra.get(name) {
                    if matches!(name, "u_detail2_scale" | "u_detail2_scroll") {
                        gl.uniform_2_f32(Some(loc), value[0], value[1]);
                    } else {
                        gl.uniform_3_f32(Some(loc), value[0], value[1], value[2]);
                    }
                }
            }
        }
        for &(name, value) in &m.shader_floats {
            if let Some(loc) = hl.extra.get(name) {
                gl.uniform_1_f32(Some(loc), value);
            }
        }
        for &(name, value) in &m.shader_flags {
            if let Some(loc) = hl.extra.get(name) {
                gl.uniform_1_i32(Some(loc), value);
            }
        }
        for &(name, value) in &m.shader_vectors {
            if let Some(loc) = hl.extra.get(name) {
                if matches!(name, "u_detail2_scale" | "u_detail2_scroll") {
                    gl.uniform_2_f32(Some(loc), value[0], value[1]);
                } else {
                    gl.uniform_3_f32(Some(loc), value[0], value[1], value[2]);
                }
            }
        }

        gl.uniform_1_i32(hl.has_norm.as_ref(), i32::from(p.normal_tex.is_some()));
        gl.uniform_1_i32(hl.has_masks1.as_ref(), i32::from(p.masks1_tex.is_some()));
        gl.uniform_1_i32(hl.has_masks2.as_ref(), i32::from(p.masks2_tex.is_some()));
        gl.uniform_1_i32(hl.has_detail.as_ref(), i32::from(p.detail_tex.is_some()));
        gl.uniform_1_f32(hl.alpha_cutoff.as_ref(), m.alpha_cutoff);
        gl.uniform_1_f32(hl.self_illum_blend.as_ref(), m.self_illum_blend_to_full);
        gl.uniform_1_f32(hl.bloom_scale.as_ref(), m.bloom_scale);
        gl.uniform_1_f32(hl.bloom_shift.as_ref(), m.bloom_shift);
        gl.uniform_3_f32(
            hl.bloom_color.as_ref(),
            m.bloom_color[0],
            m.bloom_color[1],
            m.bloom_color[2],
        );
        gl.uniform_1_f32(hl.spec_scale.as_ref(), m.spec_scale);
        gl.uniform_1_f32(hl.spec_exp.as_ref(), m.spec_exp);
        gl.uniform_3_f32(
            hl.spec_color.as_ref(),
            m.spec_color[0],
            m.spec_color[1],
            m.spec_color[2],
        );
        gl.uniform_2_f32(
            hl.detail_scale.as_ref(),
            m.detail_scale[0],
            m.detail_scale[1],
        );
        gl.uniform_2_f32(
            hl.detail_scroll.as_ref(),
            m.detail_scroll[0],
            m.detail_scroll[1],
        );
        gl.uniform_1_f32(hl.detail_blend.as_ref(), m.detail_blend);
        gl.uniform_1_f32(hl.detail_blend_to_full.as_ref(), m.detail_blend_to_full);
        gl.uniform_1_i32(hl.detail_mode.as_ref(), m.detail_mode);
        gl.uniform_1_f32(hl.metal_blend.as_ref(), m.metal_blend_to_full);
        gl.uniform_1_f32(hl.tint_base_blend.as_ref(), m.tint_by_base_blend);
        gl.uniform_3_f32(
            hl.tint_color.as_ref(),
            m.tint_color[0],
            m.tint_color[1],
            m.tint_color[2],
        );
        gl.uniform_1_f32(hl.opacity_scale.as_ref(), m.opacity_scale);
        gl.uniform_1_f32(hl.shadow_bias.as_ref(), m.shadow_bias);
        gl.uniform_2_f32(
            hl.uv_scale.as_ref(),
            m.tex_coord_scale[0],
            m.tex_coord_scale[1],
        );
        gl.uniform_2_f32(
            hl.uv_offset.as_ref(),
            m.tex_coord_offset[0],
            m.tex_coord_offset[1],
        );
        gl.uniform_1_i32(
            hl.translucent.as_ref(),
            i32::from(m.translucent || m.additive),
        );
        gl.uniform_1_f32(hl.ambient_scale.as_ref(), m.ambient_scale);
        gl.uniform_1_i32(
            hl.has_diffuse_warp.as_ref(),
            i32::from(p.diffuse_warp_tex.is_some()),
        );
        gl.uniform_1_i32(
            hl.has_fresnel_warp.as_ref(),
            i32::from(p.fresnel_warp_tex.is_some()),
        );
    }

    pub(super) unsafe fn draw_shadow(&self, gl: &glow::Context, model: &Mat4) {
        let Some((shadow, matrix)) = self.shadow.as_ref().zip(
            self.wardrobe
                .as_ref()
                .and_then(|p| light_shadow_matrix(&p.light, model, &self.light_frame)),
        ) else {
            return;
        };
        let offset_on = gl.is_enabled(glow::POLYGON_OFFSET_FILL);
        let offset_factor = gl.get_parameter_f32(glow::POLYGON_OFFSET_FACTOR);
        let offset_units = gl.get_parameter_f32(glow::POLYGON_OFFSET_UNITS);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(shadow.fbo));
        gl.viewport(0, 0, SHADOW_SIZE, SHADOW_SIZE);
        gl.disable(glow::SCISSOR_TEST);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.clear_depth_f32(1.0);
        gl.clear(glow::DEPTH_BUFFER_BIT);
        gl.disable(glow::BLEND);
        gl.enable(glow::POLYGON_OFFSET_FILL);
        gl.polygon_offset(1.0, 1.0);
        gl.use_program(Some(self.shadow_program));
        let sl = &self.locs.shadow;
        gl.uniform_matrix_4_f32_slice(sl.mvp.as_ref(), false, &mul(&matrix, model));
        gl.uniform_1_i32(sl.tex.as_ref(), 0);
        gl.uniform_1_i32(sl.bones.as_ref(), 7);
        for part in &self.parts {
            if part.mat.fully_cloaked || part.mat.translucent || part.mat.additive {
                continue;
            }
            if part.mat.render_backfaces {
                gl.disable(glow::CULL_FACE);
            } else {
                gl.enable(glow::CULL_FACE);
                gl.cull_face(glow::BACK);
                gl.front_face(glow::CCW);
            }
            gl.uniform_1_i32(sl.has_skin.as_ref(), i32::from(part.skin.is_some()));
            gl.uniform_1_f32(sl.alpha_cutoff.as_ref(), part.mat.alpha_cutoff);
            gl.uniform_2_f32(
                sl.uv_scale.as_ref(),
                part.mat.tex_coord_scale[0],
                part.mat.tex_coord_scale[1],
            );
            gl.uniform_2_f32(
                sl.uv_offset.as_ref(),
                part.mat.tex_coord_offset[0],
                part.mat.tex_coord_offset[1],
            );
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(part.texture));
            gl.active_texture(glow::TEXTURE7);
            gl.bind_texture(
                glow::TEXTURE_2D,
                part.skin.as_ref().map(|s| s.1).or(Some(self.white)),
            );
            gl.bind_vertex_array(Some(part.vao));
            gl.draw_elements(glow::TRIANGLES, part.count, glow::UNSIGNED_INT, 0);
        }
        gl.polygon_offset(offset_factor, offset_units);
        if !offset_on {
            gl.disable(glow::POLYGON_OFFSET_FILL);
        }
    }
}

fn covers_default_uniforms<T>(list: &[(&str, T)], defaults: &[(&str, T)]) -> bool {
    list.len() == defaults.len() && list.iter().zip(defaults).all(|((a, _), (b, _))| a == b)
}

#[cfg(test)]
mod tests {
    use crate::s2model::HeroMaterialParams;

    #[test]
    fn default_material_populates_all_extra_uniforms() {
        let m = HeroMaterialParams::default();
        assert_eq!(m.shader_floats.len(), 12);
        assert_eq!(m.shader_vectors.len(), 4);
        assert_eq!(m.shader_flags.len(), 6);
    }
}
