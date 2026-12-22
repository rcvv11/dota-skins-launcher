//! Schedule the frame, apply ambient occlusion and bloom, then present the result to egui.

use super::hero::HeroDraw;
use super::{as_bytes, current_fbo, Gpu, PostFx};
use crate::math::{dot, Mat4};
use crate::preview_fx::{BlendMode, FxBatch, FxLight};
use eframe::egui;
use eframe::glow::{self, HasContext};

pub(in crate::preview) struct PaintFrame<'a> {
    pub(in crate::preview) info: &'a egui::PaintCallbackInfo,
    pub(in crate::preview) mvp: &'a Mat4,
    pub(in crate::preview) vp_mat: &'a Mat4,
    pub(in crate::preview) inv_vp: &'a Mat4,
    pub(in crate::preview) model: &'a Mat4,
    pub(in crate::preview) light: [f32; 3],
    pub(in crate::preview) view: [f32; 3],
    pub(in crate::preview) fx_batches: &'a [FxBatch],
    pub(in crate::preview) fx_lights: &'a [FxLight],
    pub(in crate::preview) time: f32,
    pub(in crate::preview) worlds: &'a [Vec<Mat4>],
    pub(in crate::preview) worlds_rev: u64,
    pub(in crate::preview) camera_direction: [f32; 3],
    pub(in crate::preview) depth_projection: [f32; 2],
}

pub(super) struct FxDraw<'a> {
    pub(super) mvp: &'a Mat4,
    pub(super) model: &'a Mat4,
    pub(super) view: [f32; 3],
    pub(super) fx_batches: &'a [FxBatch],
    pub(super) hdr: bool,
    pub(super) depth_projection: [f32; 2],
    pub(super) has_scene_depth: bool,
    pub(super) bloom_only_pass: bool,
    pub(super) additive_bloom_gain: f32,
}

impl Gpu {
    pub(in crate::preview) unsafe fn paint(&mut self, gl: &glow::Context, frame: &PaintFrame<'_>) {
        let PaintFrame {
            info,
            mvp,
            vp_mat,
            inv_vp,
            model,
            light,
            view,
            fx_batches,
            fx_lights,
            time,
            worlds,
            worlds_rev,
            camera_direction,
            depth_projection,
        } = *frame;
        if self.destroyed {
            return;
        }
        let vp = info.viewport_in_pixels();
        if vp.width_px <= 0 || vp.height_px <= 0 {
            return;
        }
        let prev_fbo = current_fbo(gl);
        let scissor_on = gl.is_enabled(glow::SCISSOR_TEST);
        let seamless_cubes = gl.is_enabled(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        gl.enable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        gl.use_program(Some(self.program));
        gl.uniform_3_f32(
            self.locs.hero.camera_direction.as_ref(),
            camera_direction[0],
            camera_direction[1],
            camera_direction[2],
        );
        if self.uploaded_worlds_rev != worlds_rev {
            self.uploaded_worlds_rev = worlds_rev;
            gl.active_texture(glow::TEXTURE7);
            for part in &self.parts {
                if let Some((palette, texture, _)) = &part.skin {
                    palette.fill_matrices(worlds, &mut self.bone_scratch);
                    if !self.bone_scratch.is_empty() {
                        gl.bind_texture(glow::TEXTURE_2D, Some(*texture));
                        gl.tex_sub_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            0,
                            0,
                            4,
                            self.bone_scratch.len() as i32,
                            glow::RGBA,
                            glow::FLOAT,
                            glow::PixelUnpackData::Slice(as_bytes(&self.bone_scratch)),
                        );
                    }
                }
            }
        }
        self.upload_fx_batches(gl, fx_batches);

        // Bone palettes are uploaded once and shared by shadow/visible passes.
        self.draw_shadow(gl, model);
        gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
        gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
        if scissor_on {
            gl.enable(glow::SCISSOR_TEST);
        }

        let post_ok = self.ensure_post(gl, vp.width_px, vp.height_px);
        if let Some(post) = self.post.as_ref().filter(|_| post_ok) {
            let srgb_was_on = gl.is_enabled(glow::FRAMEBUFFER_SRGB);
            // 1. Render backdrop + Dota 2 hero model
            //    (MRT: rtOutputColorFP16 + hero self-illum bloom + world normals).
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.hdr_fbo));
            gl.draw_buffers(&[
                glow::COLOR_ATTACHMENT0,
                glow::COLOR_ATTACHMENT1,
                glow::COLOR_ATTACHMENT2,
            ]);
            gl.disable(glow::SCISSOR_TEST);
            gl.viewport(0, 0, post.w, post.h);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.bg_program));
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            self.draw_hero(
                gl,
                &HeroDraw {
                    mvp,
                    model,
                    light,
                    view,
                    fx_lights,
                    time,
                    hdr: true,
                },
            );

            // Snapshot hero depth once for half-res SSAO and depth-feathered particle renderers.
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
            gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 0, 0, post.w, post.h);
            gl.active_texture(glow::TEXTURE0);
            let has_scene_depth = fx_batches.iter().any(|b| b.depth_feather.is_some());

            // 2. EffectsBloom pass (m_bOnlyRenderInEffectsBloomPass + soft bloom from bright
            //    additive HDR particles).
            let has_bloom_only = fx_batches.iter().any(|b| b.bloom_only);
            let has_add_fx = fx_batches
                .iter()
                .any(|b| !b.bloom_only && b.blend == BlendMode::Add);
            if has_bloom_only || has_add_fx {
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT1]);
                if has_bloom_only {
                    self.draw_fx(
                        gl,
                        &FxDraw {
                            mvp,
                            model,
                            view,
                            fx_batches,
                            hdr: true,
                            depth_projection,
                            has_scene_depth,
                            bloom_only_pass: true,
                            additive_bloom_gain: 0.0,
                        },
                    );
                }
                if has_add_fx {
                    self.draw_fx(
                        gl,
                        &FxDraw {
                            mvp,
                            model,
                            view,
                            fx_batches,
                            hdr: true,
                            depth_projection,
                            has_scene_depth,
                            bloom_only_pass: false,
                            additive_bloom_gain: 0.28,
                        },
                    );
                }
                gl.draw_buffers(&[
                    glow::COLOR_ATTACHMENT0,
                    glow::COLOR_ATTACHMENT1,
                    glow::COLOR_ATTACHMENT2,
                ]);
            }
            self.draw_ssao(gl, post, model, vp_mat, inv_vp, depth_projection);
            self.draw_bloom(gl, post);
            self.composite(gl, post);

            self.draw_fx(
                gl,
                &FxDraw {
                    mvp,
                    model,
                    view,
                    fx_batches,
                    hdr: true,
                    depth_projection,
                    has_scene_depth,
                    bloom_only_pass: false,
                    additive_bloom_gain: 0.0,
                },
            );
            if !srgb_was_on {
                gl.disable(glow::FRAMEBUFFER_SRGB);
            }

            gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
            gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
            if scissor_on {
                gl.enable(glow::SCISSOR_TEST);
            }
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.present_program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.post_tex));
            gl.uniform_1_i32(self.locs.present_post.as_ref(), 0);
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        } else {
            self.draw_hero(
                gl,
                &HeroDraw {
                    mvp,
                    model,
                    light,
                    view,
                    fx_lights,
                    time,
                    hdr: false,
                },
            );
            self.draw_fx(
                gl,
                &FxDraw {
                    mvp,
                    model,
                    view,
                    fx_batches,
                    hdr: false,
                    depth_projection,
                    has_scene_depth: false,
                    bloom_only_pass: false,
                    additive_bloom_gain: 0.0,
                },
            );
        }

        gl.bind_vertex_array(None);
        gl.use_program(None);
        gl.active_texture(glow::TEXTURE8);
        gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.depth_mask(true);
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        if !seamless_cubes {
            gl.disable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        }
    }

    unsafe fn ensure_post(&mut self, gl: &glow::Context, w: i32, h: i32) -> bool {
        let w = w.min(self.max_post_dim);
        let h = h.min(self.max_post_dim);
        if w < 4 || h < 4 || self.post_failed_size == Some((w, h)) {
            return false;
        }
        if let Some(p) = &self.post {
            if p.w == w && p.h == h {
                return true;
            }
        }
        if let Some(mut old) = self.post.take() {
            old.destroy(gl);
        }
        match PostFx::new(gl, w, h) {
            Ok(p) => {
                self.post = Some(p);
                self.post_failed_size = None;
                true
            }
            Err(_) => {
                self.post_failed_size = Some((w, h));
                false
            }
        }
    }

    unsafe fn draw_ssao(
        &self,
        gl: &glow::Context,
        post: &PostFx,
        model: &Mat4,
        vp_mat: &Mat4,
        inv_vp: &Mat4,
        depth_projection: [f32; 2],
    ) {
        // 2b. Half-resolution Dota 2 SSAO + 5-tap separable bilateral depth/normal blur (client.dll 0x18263f980).
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::BLEND);
        gl.use_program(Some(self.ssao_program));
        let s2_unit_scale = 0.0254
            * dot(
                [model[0], model[1], model[2]],
                [model[0], model[1], model[2]],
            )
            .sqrt();
        let ssaol = &self.locs.ssao;
        gl.uniform_matrix_4_f32_slice(ssaol.vp.as_ref(), false, vp_mat);
        gl.uniform_matrix_4_f32_slice(ssaol.inv_vp.as_ref(), false, inv_vp);
        gl.uniform_2_f32(
            ssaol.depth_projection.as_ref(),
            depth_projection[0],
            depth_projection[1],
        );
        gl.uniform_1_f32(ssaol.s2_unit_scale.as_ref(), s2_unit_scale);
        gl.uniform_1_i32(ssaol.depth.as_ref(), 0);
        gl.uniform_1_i32(ssaol.normal.as_ref(), 1);
        gl.uniform_1_i32(ssaol.ssao.as_ref(), 2);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(post.normal_tex));
        gl.bind_vertex_array(Some(self.empty_vao));
        gl.viewport(0, 0, post.ssao_w, post.ssao_h);
        let stx = 1.0 / post.ssao_w as f32;
        let sty = 1.0 / post.ssao_h as f32;
        gl.uniform_2_f32(ssaol.texel.as_ref(), stx, sty);

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.ssao_fbo[0]));
        gl.uniform_1_i32(ssaol.pass.as_ref(), 0);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        gl.active_texture(glow::TEXTURE2);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.ssao_fbo[1]));
        gl.bind_texture(glow::TEXTURE_2D, Some(post.ssao_tex[0]));
        gl.uniform_1_i32(ssaol.pass.as_ref(), 1);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.ssao_fbo[0]));
        gl.bind_texture(glow::TEXTURE_2D, Some(post.ssao_tex[1]));
        gl.uniform_1_i32(ssaol.pass.as_ref(), 2);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }

    unsafe fn draw_bloom(&self, gl: &glow::Context, post: &PostFx) {
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::BLEND);
        gl.use_program(Some(self.bloom_program));
        let bl = &self.locs.bloom;
        gl.uniform_1_i32(bl.tex.as_ref(), 0);
        gl.bind_vertex_array(Some(self.empty_vao));
        gl.active_texture(glow::TEXTURE0);
        gl.viewport(0, 0, post.bloom_w, post.bloom_h);

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.bloom_fbo[0]));
        gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_src_tex));
        gl.uniform_1_i32(bl.pass.as_ref(), 0);
        gl.uniform_2_f32(bl.texel.as_ref(), 1.0 / post.w as f32, 1.0 / post.h as f32);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        let tx = 1.0 / post.bloom_w as f32;
        let ty = 1.0 / post.bloom_h as f32;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.bloom_fbo[1]));
        gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_tex[0]));
        gl.uniform_1_i32(bl.pass.as_ref(), 1);
        gl.uniform_2_f32(bl.texel.as_ref(), tx, ty);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.bloom_fbo[0]));
        gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_tex[1]));
        gl.uniform_1_i32(bl.pass.as_ref(), 2);
        gl.uniform_2_f32(bl.texel.as_ref(), tx, ty);
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }

    unsafe fn composite(&self, gl: &glow::Context, post: &PostFx) {
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.post_fbo));
        gl.viewport(0, 0, post.w, post.h);
        gl.enable(glow::FRAMEBUFFER_SRGB);
        gl.disable(glow::DEPTH_TEST);
        gl.depth_mask(false);
        gl.disable(glow::BLEND);
        gl.use_program(Some(self.composite_program));
        let cl = &self.locs.composite;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(post.hdr_tex));
        gl.uniform_1_i32(cl.scene.as_ref(), 0);
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(post.bloom_tex[0]));
        gl.uniform_1_i32(cl.bloom.as_ref(), 1);
        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(post.ssao_tex[0]));
        gl.uniform_1_i32(cl.ssao.as_ref(), 2);
        gl.active_texture(glow::TEXTURE3);
        gl.bind_texture(glow::TEXTURE_2D, Some(post.normal_tex));
        gl.uniform_1_i32(cl.normal.as_ref(), 3);
        gl.uniform_1_i32(cl.has_ssao.as_ref(), 1);
        gl.bind_vertex_array(Some(self.empty_vao));
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
    }
}
