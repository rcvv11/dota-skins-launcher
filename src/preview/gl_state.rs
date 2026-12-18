use eframe::egui;
use eframe::glow::{self, HasContext};

use crate::math::{
    dot, mul, srgb_to_linear as srgb_channel_to_linear,
    transform_dir as transform_direction, Mat4, IDENTITY,
};
use crate::preview_fx::{self, BlendMode, FxBatch, FxLight, MAX_FX_LIGHTS};
use crate::s2model::{self, HeroMaterialParams};
use crate::s2res;

use super::camera::light_shadow_matrix;
use super::loader::ModelData;
use super::locs::{BloomLocs, CompositeLocs, FxLocs, GpuLocs, HeroLocs, ShadowLocs, SsaoLocs};
use super::postfx::{PostFx, ShadowMap, SHADOW_SIZE};
use super::shaders::{
    compile_program, BG_FS, BLOOM_FS, COMPOSITE_FS, FS, FX_FS, FX_VS, PRESENT_FS, QUAD_VS,
    SHADOW_FS, SSAO_FS, VS,
};
struct GpuPart {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: glow::Buffer,
    skin: Option<(s2model::SkinPalette, glow::Texture, glow::Buffer)>,
    count: i32,
    texture: glow::Texture,
    normal_tex: Option<glow::Texture>,
    masks1_tex: Option<glow::Texture>,
    masks2_tex: Option<glow::Texture>,
    detail_tex: Option<glow::Texture>,
    detail2_tex: Option<glow::Texture>,
    specular_warp_tex: Option<glow::Texture>,
    diffuse_warp_tex: Option<glow::Texture>,
    fresnel_warp_tex: Option<glow::Texture>,
    env_map: Option<glow::Texture>,
    mat: HeroMaterialParams,
}

/// Currently bound draw framebuffer (`None` for the default framebuffer).
pub(super) unsafe fn current_fbo(gl: &glow::Context) -> Option<glow::Framebuffer> {
    let raw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
    u32::try_from(raw)
        .ok()
        .and_then(std::num::NonZeroU32::new)
        .map(glow::NativeFramebuffer)
}

/// RAII cleanup guard that destroys any OpenGL objects created during initialization if an error occurs.
pub(super) struct GlCleanup<'a> {
    gl: &'a glow::Context,
    programs: Vec<glow::Program>,
    shaders: Vec<glow::Shader>,
    vaos: Vec<glow::VertexArray>,
    buffers: Vec<glow::Buffer>,
    textures: Vec<glow::Texture>,
    fbos: Vec<glow::Framebuffer>,
    rbos: Vec<glow::Renderbuffer>,
    samplers: Vec<glow::Sampler>,
    prev_fbo: Option<Option<glow::Framebuffer>>,
    committed: bool,
}

impl<'a> GlCleanup<'a> {
    pub(super) fn new(gl: &'a glow::Context) -> Self {
        Self {
            gl,
            programs: Vec::new(),
            shaders: Vec::new(),
            vaos: Vec::new(),
            buffers: Vec::new(),
            textures: Vec::new(),
            fbos: Vec::new(),
            rbos: Vec::new(),
            samplers: Vec::new(),
            prev_fbo: None,
            committed: false,
        }
    }
    pub(super) fn preserve_fbo(&mut self, prev: Option<glow::Framebuffer>) { self.prev_fbo = Some(prev); }
    pub(super) fn program(&mut self, p: glow::Program) -> glow::Program { self.programs.push(p); p }
    pub(super) fn shader(&mut self, s: glow::Shader) -> glow::Shader { self.shaders.push(s); s }
    pub(super) fn vao(&mut self, v: glow::VertexArray) -> glow::VertexArray { self.vaos.push(v); v }
    pub(super) fn buffer(&mut self, b: glow::Buffer) -> glow::Buffer { self.buffers.push(b); b }
    pub(super) fn texture(&mut self, t: glow::Texture) -> glow::Texture { self.textures.push(t); t }
    pub(super) fn fbo(&mut self, f: glow::Framebuffer) -> glow::Framebuffer { self.fbos.push(f); f }
    pub(super) fn rbo(&mut self, r: glow::Renderbuffer) -> glow::Renderbuffer { self.rbos.push(r); r }
    pub(super) fn sampler(&mut self, s: glow::Sampler) -> glow::Sampler { self.samplers.push(s); s }
    pub(super) fn commit(mut self) { self.committed = true; }
}

impl Drop for GlCleanup<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        unsafe {
            if let Some(prev) = self.prev_fbo {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, prev);
            } else if !self.fbos.is_empty() {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            }
            if !self.rbos.is_empty() {
                self.gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            }
            if !self.vaos.is_empty() {
                self.gl.bind_vertex_array(None);
            }
            for &s in &self.samplers { self.gl.delete_sampler(s); }
            for &f in &self.fbos { self.gl.delete_framebuffer(f); }
            for &r in &self.rbos { self.gl.delete_renderbuffer(r); }
            for &t in &self.textures { self.gl.delete_texture(t); }
            for &b in &self.buffers { self.gl.delete_buffer(b); }
            for &v in &self.vaos { self.gl.delete_vertex_array(v); }
            for &s in &self.shaders { self.gl.delete_shader(s); }
            for &p in &self.programs { self.gl.delete_program(p); }
        }
    }
}

pub(super) struct Gpu {
    wardrobe: Option<crate::s2wardrobe::WardrobePreset>,
    pub(super) light_frame: Mat4,
    program: glow::Program,
    shadow_program: glow::Program,
    shadow: Option<ShadowMap>,
    white: glow::Texture,
    black: glow::Texture,
    pooled_textures: Vec<glow::Texture>,
    pooled_cubemaps: Vec<glow::Texture>,
    parts: Vec<GpuPart>,
    uploaded_worlds_rev: u64,
    bone_scratch: Vec<Mat4>,
    fx_program: glow::Program,
    fx_vao: glow::VertexArray,
    fx_repeat_sampler: glow::Sampler,
    fx_vbo: glow::Buffer,
    fx_ebo: glow::Buffer,
    fx_vert_scratch: Vec<f32>,
    fx_idx_scratch: Vec<u32>,
    fx_ranges: Vec<(i32, i32)>,
    fx_textures: Vec<glow::Texture>,
    bg_program: glow::Program,
    ssao_program: glow::Program,
    bloom_program: glow::Program,
    composite_program: glow::Program,
    present_program: glow::Program,
    empty_vao: glow::VertexArray,
    locs: GpuLocs,
    post: Option<PostFx>,
    post_failed: bool,
    destroyed: bool,
}

impl Gpu {
    pub(super) unsafe fn new(gl: &glow::Context, model: &ModelData) -> Result<Self, String> {
        let mut guard = GlCleanup::new(gl);
        guard.preserve_fbo(current_fbo(gl));
        let program = guard.program(compile_program(gl, VS, FS)?);
        let shadow_program = guard.program(compile_program(gl, VS, SHADOW_FS)?);
        let fx_program = guard.program(compile_program(gl, FX_VS, FX_FS)?);
        let bg_program = guard.program(compile_program(gl, QUAD_VS, BG_FS)?);
        let ssao_program = guard.program(compile_program(gl, QUAD_VS, SSAO_FS)?);
        let bloom_program = guard.program(compile_program(gl, QUAD_VS, BLOOM_FS)?);
        let composite_program = guard.program(compile_program(gl, QUAD_VS, COMPOSITE_FS)?);
        let present_program = guard.program(compile_program(gl, QUAD_VS, PRESENT_FS)?);
        let empty_vao = guard.vao(gl.create_vertex_array()?);

        let white = guard.texture(upload_texture(gl, [1, 1], &[255, 255, 255, 255])?);
        let black = guard.texture(upload_texture(gl, [1, 1], &[0, 0, 0, 255])?);

        // Upload each unique scene texture and cubemap once into VRAM and share handles across draw calls.
        let mut pooled_textures = Vec::with_capacity(model.textures.textures.len());
        for entry in &model.textures.textures {
            let (size, px) = &entry.image;
            let tex = match entry.kind {
                s2model::TextureKind::Srgb => upload_srgb_texture(gl, *size, px)?,
                s2model::TextureKind::Linear => upload_texture(gl, *size, px)?,
                s2model::TextureKind::Lookup => upload_lookup_texture(gl, *size, px)?,
            };
            pooled_textures.push(guard.texture(tex));
        }
        let mut pooled_cubemaps = Vec::with_capacity(model.textures.cubemaps.len());
        for cube in &model.textures.cubemaps {
            pooled_cubemaps.push(guard.texture(upload_cubemap(gl, cube)?));
        }

        let mut parts = Vec::with_capacity(model.parts.len());
        for p in &model.parts {
            let vao = guard.vao(gl.create_vertex_array()?);
            gl.bind_vertex_array(Some(vao));
            let vbo = guard.buffer(gl.create_buffer()?);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let vertices = p.skin.as_ref().map(|s| &s.vertices).unwrap_or(&p.vertices);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(vertices), glow::STATIC_DRAW);
            let ebo = guard.buffer(gl.create_buffer()?);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, as_bytes(&p.indices), glow::STATIC_DRAW);
            let stride = (s2model::VERTEX_FLOATS * 4) as i32;
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, stride, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 3, glow::FLOAT, false, stride, 12);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 2, glow::FLOAT, false, stride, 24);
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 4, glow::FLOAT, false, stride, 32);
            let skin = if let Some(skin) = &p.skin {
                let weights = guard.buffer(gl.create_buffer()?);
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(weights));
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&skin.influences), glow::STATIC_DRAW);
                gl.enable_vertex_attrib_array(4);
                gl.vertex_attrib_pointer_f32(4,4,glow::FLOAT,false,32,0);
                gl.enable_vertex_attrib_array(5);
                gl.vertex_attrib_pointer_f32(5,4,glow::FLOAT,false,32,16);
                let texture = guard.texture(gl.create_texture()?);
                gl.active_texture(glow::TEXTURE7);
                gl.bind_texture(glow::TEXTURE_2D,Some(texture));
                let matrices = skin.palette.matrices(&[]);
                let init_bones: &[Mat4] = if matrices.is_empty() { &[IDENTITY] } else { &matrices };
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, 4, init_bones.len() as i32, 0, glow::RGBA, glow::FLOAT, Some(as_bytes(init_bones)));
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::NEAREST as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MAG_FILTER,glow::NEAREST as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_WRAP_S,glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_WRAP_T,glow::CLAMP_TO_EDGE as i32);
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.active_texture(glow::TEXTURE0);
                Some((skin.palette.clone(),texture,weights))
            } else { None };
            gl.bind_vertex_array(None);

            let tex_of = |idx: Option<usize>| idx.and_then(|i| pooled_textures.get(i).copied());
            let texture = tex_of(p.color_tex).unwrap_or(white);
            parts.push(GpuPart {
                vao,
                vbo,
                ebo,
                skin,
                count: p.indices.len() as i32,
                texture,
                normal_tex: tex_of(p.normal_tex),
                masks1_tex: tex_of(p.masks1_tex),
                masks2_tex: tex_of(p.masks2_tex),
                detail_tex: tex_of(p.detail_tex),
                detail2_tex: tex_of(p.detail2_tex),
                specular_warp_tex: tex_of(p.specular_warp_tex),
                diffuse_warp_tex: tex_of(p.diffuse_warp_tex),
                fresnel_warp_tex: tex_of(p.fresnel_warp_tex),
                env_map: p.env_map.and_then(|i| pooled_cubemaps.get(i).copied()),
                mat: p.mat.clone(),
            });
        }

        let fx_vao = guard.vao(gl.create_vertex_array()?);
        let fx_vbo = guard.buffer(gl.create_buffer()?);
        let fx_ebo = guard.buffer(gl.create_buffer()?);
        gl.bind_vertex_array(Some(fx_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(fx_vbo));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(fx_ebo));
        let fx_stride = (preview_fx::FX_VERTEX_FLOATS * 4) as i32;
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, fx_stride, 0);
        gl.enable_vertex_attrib_array(1);
        gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, fx_stride, 12);
        gl.enable_vertex_attrib_array(2);
        gl.vertex_attrib_pointer_f32(2, 4, glow::FLOAT, false, fx_stride, 20);
        gl.enable_vertex_attrib_array(3);
        gl.vertex_attrib_pointer_f32(3, 3, glow::FLOAT, false, fx_stride, 36);
        gl.enable_vertex_attrib_array(4);
        gl.vertex_attrib_pointer_f32(4, 2, glow::FLOAT, false, fx_stride, 48);
        gl.bind_vertex_array(None);

        let fx_repeat_sampler = guard.sampler(gl.create_sampler()?);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_WRAP_S,glow::REPEAT as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_WRAP_T,glow::REPEAT as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_MIN_FILTER,glow::LINEAR as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler,glow::TEXTURE_MAG_FILTER,glow::LINEAR as i32);

        let mut fx_textures = Vec::with_capacity(model.fx.textures.len());
        for t in &model.fx.textures {
            fx_textures.push(guard.texture(upload_fx_texture(gl, t.size, &t.rgba, t.repeat_v, t.max_mip_level)?));
        }

        let shadow = if model.wardrobe.is_some() {
            match ShadowMap::new(gl) {
                Ok(shadow) => {
                    guard.fbo(shadow.fbo);
                    guard.texture(shadow.depth);
                    Some(shadow)
                }
                Err(error) => { eprintln!("Preview shadows unavailable: {error}"); None }
            }
        } else { None };

        let locs = GpuLocs {
            hero: HeroLocs::load(gl, program),
            fx: FxLocs::load(gl, fx_program),
            shadow: ShadowLocs {
                mvp: gl.get_uniform_location(shadow_program, "u_mvp"),
                tex: gl.get_uniform_location(shadow_program, "u_tex"),
                bones: gl.get_uniform_location(shadow_program, "u_bones"),
                has_skin: gl.get_uniform_location(shadow_program, "u_has_skin"),
                alpha_cutoff: gl.get_uniform_location(shadow_program, "u_alpha_cutoff"),
                uv_scale: gl.get_uniform_location(shadow_program, "u_uv_scale"),
                uv_offset: gl.get_uniform_location(shadow_program, "u_uv_offset"),
            },
            ssao: SsaoLocs {
                vp: gl.get_uniform_location(ssao_program, "u_vp"),
                inv_vp: gl.get_uniform_location(ssao_program, "u_inv_vp"),
                depth_projection: gl.get_uniform_location(ssao_program, "u_depth_projection"),
                s2_unit_scale: gl.get_uniform_location(ssao_program, "u_s2_unit_scale"),
                depth: gl.get_uniform_location(ssao_program, "u_depth"),
                normal: gl.get_uniform_location(ssao_program, "u_normal"),
                ssao: gl.get_uniform_location(ssao_program, "u_ssao"),
                pass: gl.get_uniform_location(ssao_program, "u_pass"),
                texel: gl.get_uniform_location(ssao_program, "u_texel"),
            },
            bloom: BloomLocs {
                tex: gl.get_uniform_location(bloom_program, "u_tex"),
                pass: gl.get_uniform_location(bloom_program, "u_pass"),
                texel: gl.get_uniform_location(bloom_program, "u_texel"),
            },
            composite: CompositeLocs {
                scene: gl.get_uniform_location(composite_program, "u_scene"),
                bloom: gl.get_uniform_location(composite_program, "u_bloom"),
                ssao: gl.get_uniform_location(composite_program, "u_ssao"),
                normal: gl.get_uniform_location(composite_program, "u_normal"),
                has_ssao: gl.get_uniform_location(composite_program, "u_has_ssao"),
            },
            present_post: gl.get_uniform_location(present_program, "u_post"),
        };

        guard.commit();
        Ok(Self {
            program,
            shadow_program,
            shadow,
            wardrobe: model.wardrobe.clone(),
            light_frame: IDENTITY,
            white,
            black,
            pooled_textures,
            pooled_cubemaps,
            parts,
            uploaded_worlds_rev: 0,
            bone_scratch: Vec::new(),
            fx_program,
            fx_vao,
            fx_repeat_sampler,
            fx_vbo,
            fx_ebo,
            fx_vert_scratch: Vec::new(),
            fx_idx_scratch: Vec::new(),
            fx_ranges: Vec::new(),
            fx_textures,
            bg_program,
            ssao_program,
            bloom_program,
            composite_program,
            present_program,
            empty_vao,
            locs,
            post: None,
            post_failed: false,
            destroyed: false,
        })
    }

    unsafe fn ensure_post(&mut self, gl: &glow::Context, w: i32, h: i32) -> bool {
        if self.post_failed || w < 4 || h < 4 {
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
                true
            }
            Err(_) => {
                self.post_failed = true;
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_hero(
        &self,
        gl: &glow::Context,
        mvp: &Mat4,
        model: &Mat4,
        light: [f32; 3],
        view: [f32; 3],
        fx_lights: &[FxLight],
        time: f32,
        hdr: bool,
    ) {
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
        let shadow_matrix = self.wardrobe.as_ref().and_then(|preset| light_shadow_matrix(&preset.light, model, &self.light_frame));
        gl.uniform_1_i32(hl.has_shadow.as_ref(), i32::from(self.shadow.is_some() && shadow_matrix.is_some()));
        gl.uniform_1_i32(hl.shadow_map.as_ref(), 11);
        if let Some(matrix) = shadow_matrix {
            gl.uniform_matrix_4_f32_slice(hl.shadow_matrix.as_ref(), false, &matrix);
        }
        gl.active_texture(glow::TEXTURE11);
        gl.bind_texture(glow::TEXTURE_2D, self.shadow.as_ref().map(|s| s.depth));
        gl.uniform_1_f32(hl.time.as_ref(), time);
        gl.uniform_1_i32(hl.hdr.as_ref(), hdr_i);
        let rotation = [
            self.light_frame[0], self.light_frame[1], self.light_frame[2],
            self.light_frame[4], self.light_frame[5], self.light_frame[6],
            self.light_frame[8], self.light_frame[9], self.light_frame[10],
        ];
        gl.uniform_matrix_3_f32_slice(hl.light_rotation.as_ref(), false, &rotation);
        let model_scale = dot([model[0], model[1], model[2]], [model[0], model[1], model[2]]).sqrt();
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
            gl.uniform_4_f32_slice(hl.point_light_col_falloff.as_ref(), &col_fall[..light_count * 4]);
        }
        if let Some(preset) = &self.wardrobe {
            let sun = preset.light.color.map(|v| srgb_channel_to_linear(v) * preset.light.scale);
            let ambient = preset.ambient.color.map(srgb_channel_to_linear);
            let direction = transform_direction(&self.light_frame, crate::s2wardrobe::direction_to_gltf(preset.ambient.direction_s2));
            let shadow_fill = preset.shadow_color.map(srgb_channel_to_linear);
            gl.uniform_3_f32(hl.sun_color.as_ref(), sun[0], sun[1], sun[2]);
            gl.uniform_3_f32(hl.ambient_direction.as_ref(), direction[0], direction[1], direction[2]);
            gl.uniform_3_f32(hl.ambient_directional_color.as_ref(), ambient[0], ambient[1], ambient[2]);
            gl.uniform_1_f32(hl.ambient_directional_strength.as_ref(), preset.ambient.scale);
            gl.uniform_3_f32(hl.ambient_top_color.as_ref(), shadow_fill[0], shadow_fill[1], shadow_fill[2]);
            gl.uniform_3_f32(hl.ambient_bottom_color.as_ref(), shadow_fill[0], shadow_fill[1], shadow_fill[2]);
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

        let rim_scene = self.wardrobe.as_ref().map(|p| p.ambient.color.map(srgb_channel_to_linear)).unwrap_or([0.16, 0.18, 0.22]);
        for p in &self.parts {
            let m = &p.mat;
            if m.fully_cloaked { continue; }
            if m.render_backfaces { gl.disable(glow::CULL_FACE); }
            else { gl.enable(glow::CULL_FACE); gl.cull_face(glow::BACK); gl.front_face(glow::CCW); }
            let rim = std::array::from_fn::<_, 3, _>(|i| {
                let linear = srgb_channel_to_linear(m.rim_color[i]);
                linear * m.rim_scale * rim_scene[i]
            });
            gl.uniform_3_f32(hl.global_rim_color.as_ref(), rim[0], rim[1], rim[2]);
            gl.uniform_1_i32(hl.has_skin.as_ref(), i32::from(p.skin.is_some()));
            gl.uniform_1_i32(hl.bones.as_ref(), 7);
            gl.active_texture(glow::TEXTURE7);
            gl.bind_texture(glow::TEXTURE_2D, p.skin.as_ref().map(|s| s.1).or(Some(self.white)));
            if m.additive {
                if hdr { gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1]); }
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE);
                gl.depth_mask(false);
            } else if m.translucent {
                if hdr { gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1]); }
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.depth_mask(false);
            } else {
                if hdr { gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]); }
                gl.disable(glow::BLEND);
                gl.depth_mask(true);
            }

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
            gl.bind_texture(glow::TEXTURE_2D, Some(p.diffuse_warp_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE6);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.fresnel_warp_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE8);
            gl.bind_texture(glow::TEXTURE_CUBE_MAP, p.env_map);
            gl.uniform_1_i32(hl.has_env_map.as_ref(), i32::from(p.env_map.is_some()));
            gl.active_texture(glow::TEXTURE9);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.specular_warp_tex.unwrap_or(self.white)));
            gl.active_texture(glow::TEXTURE10);
            gl.bind_texture(glow::TEXTURE_2D, Some(p.detail2_tex.unwrap_or(self.black)));
            gl.uniform_1_i32(hl.has_specular_warp.as_ref(), i32::from(p.specular_warp_tex.is_some()));
            gl.uniform_1_i32(hl.has_detail2.as_ref(), i32::from(p.detail2_tex.is_some()));
            if !covers_default_uniforms(&m.shader_floats, &s2model::DEFAULT_SHADER_FLOATS) {
                for &(name, value) in &s2model::DEFAULT_SHADER_FLOATS {
                    if let Some(loc) = hl.extra.get(name) { gl.uniform_1_f32(Some(loc), value); }
                }
            }
            if !covers_default_uniforms(&m.shader_flags, &s2model::DEFAULT_SHADER_FLAGS) {
                for &(name, value) in &s2model::DEFAULT_SHADER_FLAGS {
                    if let Some(loc) = hl.extra.get(name) { gl.uniform_1_i32(Some(loc), value); }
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
            gl.uniform_3_f32(hl.bloom_color.as_ref(), m.bloom_color[0], m.bloom_color[1], m.bloom_color[2]);
            gl.uniform_1_f32(hl.spec_scale.as_ref(), m.spec_scale);
            gl.uniform_1_f32(hl.spec_exp.as_ref(), m.spec_exp);
            gl.uniform_3_f32(hl.spec_color.as_ref(), m.spec_color[0], m.spec_color[1], m.spec_color[2]);
            gl.uniform_2_f32(hl.detail_scale.as_ref(), m.detail_scale[0], m.detail_scale[1]);
            gl.uniform_2_f32(hl.detail_scroll.as_ref(), m.detail_scroll[0], m.detail_scroll[1]);
            gl.uniform_1_f32(hl.detail_blend.as_ref(), m.detail_blend);
            gl.uniform_1_f32(hl.detail_blend_to_full.as_ref(), m.detail_blend_to_full);
            gl.uniform_1_i32(hl.detail_mode.as_ref(), m.detail_mode);
            gl.uniform_1_f32(hl.metal_blend.as_ref(), m.metal_blend_to_full);
            gl.uniform_1_f32(hl.tint_base_blend.as_ref(), m.tint_by_base_blend);
            gl.uniform_3_f32(hl.tint_color.as_ref(), m.tint_color[0], m.tint_color[1], m.tint_color[2]);
            gl.uniform_1_f32(hl.opacity_scale.as_ref(), m.opacity_scale);
            gl.uniform_1_f32(hl.shadow_bias.as_ref(), m.shadow_bias);
            gl.uniform_2_f32(hl.uv_scale.as_ref(), m.tex_coord_scale[0], m.tex_coord_scale[1]);
            gl.uniform_2_f32(hl.uv_offset.as_ref(), m.tex_coord_offset[0], m.tex_coord_offset[1]);
            gl.uniform_1_i32(hl.translucent.as_ref(), i32::from(m.translucent || m.additive));
            gl.uniform_1_f32(hl.ambient_scale.as_ref(), m.ambient_scale);
            gl.uniform_1_i32(hl.has_diffuse_warp.as_ref(), i32::from(p.diffuse_warp_tex.is_some()));
            gl.uniform_1_i32(hl.has_fresnel_warp.as_ref(), i32::from(p.fresnel_warp_tex.is_some()));

            gl.bind_vertex_array(Some(p.vao));
            gl.draw_elements(glow::TRIANGLES, p.count, glow::UNSIGNED_INT, 0);
        }

        gl.depth_mask(true);
        gl.disable(glow::BLEND);
        gl.active_texture(glow::TEXTURE0);
    }

    /// Packs all FX batch geometry into the shared FX VBO/EBO once per frame so bloom and
    /// main composite passes reuse the same GPU upload without duplicating additive buffers.
    unsafe fn upload_fx_batches(&mut self, gl: &glow::Context, fx_batches: &[FxBatch]) {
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
            self.fx_vert_scratch.extend_from_slice(&b.vertices[..v_count * stride]);
            self.fx_idx_scratch.extend(b.indices.iter().map(|&i| base_u32 + i));
            self.fx_ranges.push((byte_offset, count));
        }
        if !self.fx_idx_scratch.is_empty() {
            gl.bind_vertex_array(Some(self.fx_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.fx_vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(&self.fx_vert_scratch), glow::STREAM_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.fx_ebo));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, as_bytes(&self.fx_idx_scratch), glow::STREAM_DRAW);
            gl.bind_vertex_array(None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_fx(
        &self,
        gl: &glow::Context,
        mvp: &Mat4,
        model: &Mat4,
        view: [f32; 3],
        fx_batches: &[FxBatch],
        hdr: bool,
        depth_projection: [f32; 2],
        has_scene_depth: bool,
        bloom_only_pass: bool,
        additive_bloom_gain: f32,
    ) {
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
        gl.uniform_2_f32(fl.depth_projection.as_ref(), depth_projection[0], depth_projection[1]);
        gl.uniform_1_i32(fl.scene_depth.as_ref(), 4);
        gl.uniform_1_i32(fl.has_scene_depth.as_ref(), i32::from(has_scene_depth));
        gl.uniform_matrix_4_f32_slice(fl.mvp.as_ref(), false, mvp);
        gl.uniform_1_i32(fl.tex.as_ref(), 0);
        for (i, loc) in fl.layer_tex.iter().enumerate() {
            gl.uniform_1_i32(loc.as_ref(), (i + 1) as i32);
        }
        gl.uniform_1_i32(fl.hdr.as_ref(), hdr_i);
        gl.uniform_1_f32(fl.fx_bloom_gain.as_ref(), if additive_bloom_gain > 0.0 { additive_bloom_gain } else { 1.0 });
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
            gl.uniform_3_f32(fl.depth_offset.as_ref(), b.depth_offset[0], b.depth_offset[1], b.depth_offset[2]);
            let [min, max] = b.depth_feather.unwrap_or([0.0; 2]);
            gl.uniform_2_f32(fl.feather.as_ref(), min * scale, max * scale);
            let layer_n = b.texture_layers.len().min(3);
            gl.uniform_1_i32(fl.layer_count.as_ref(), layer_n as i32);
            for (i, layer) in b.texture_layers.iter().take(3).enumerate() {
                gl.active_texture(glow::TEXTURE1 + i as u32);
                gl.bind_texture(glow::TEXTURE_2D, self.fx_textures.get(layer.texture_idx).copied());
                gl.bind_sampler(i as u32 + 1, Some(self.fx_repeat_sampler));
                gl.uniform_4_f32(fl.layer_uv[i].as_ref(), layer.scale[0], layer.scale[1], layer.offset[0], layer.offset[1]);
                gl.uniform_2_f32(fl.layer_rotation[i].as_ref(), layer.rotation.cos(), layer.rotation.sin());
                gl.uniform_2_i32(fl.layer_mix[i].as_ref(), layer.mix.channels, layer.mix.blend);
                gl.uniform_1_i32(fl.layer_order[i].as_ref(), layer.order as i32);
                gl.uniform_1_f32(fl.layer_blend[i].as_ref(), layer.blend);
                gl.uniform_2_f32(fl.layer_zoom[i].as_ref(), f32::from(layer.zoom.is_some()), layer.zoom.unwrap_or(0.0));
            }
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_2_i32(fl.base_mix.as_ref(), b.base_mix.channels, b.base_mix.blend);
            gl.uniform_1_i32(fl.base_enabled.as_ref(), i32::from(b.base_enabled));
            gl.uniform_1_i32(fl.gradient_count.as_ref(), b.gradient.as_ref().map(|g| g.stops.len().min(16) as i32).unwrap_or(0));
            if let Some(gradient) = &b.gradient {
                gl.uniform_1_i32(fl.gradient_order.as_ref(), gradient.order as i32);
                gl.uniform_2_i32(fl.gradient_mix.as_ref(), gradient.mix.channels, gradient.mix.blend);
                gl.uniform_1_i32(fl.gradient_first.as_ref(), i32::from(gradient.first));
                gl.uniform_1_i32(fl.gradient_lookup.as_ref(), i32::from(gradient.lookup));
                gl.uniform_2_f32(fl.gradient_axis.as_ref(), gradient.rotation.cos(), gradient.rotation.sin());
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
            let tex = self.fx_textures.get(b.texture_idx).copied().unwrap_or(self.fx_textures[0]);
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, byte_offset);
        }
        gl.depth_mask(true);
        for unit in 1..=3 { gl.bind_sampler(unit,None); }
        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        gl.disable(glow::BLEND);
    }

    unsafe fn draw_shadow(&self, gl: &glow::Context, model: &Mat4) {
        let Some((shadow,matrix))=self.shadow.as_ref().zip(self.wardrobe.as_ref().and_then(|p|light_shadow_matrix(&p.light,model,&self.light_frame))) else {return};
        let offset_on=gl.is_enabled(glow::POLYGON_OFFSET_FILL);
        let offset_factor=gl.get_parameter_f32(glow::POLYGON_OFFSET_FACTOR);
        let offset_units=gl.get_parameter_f32(glow::POLYGON_OFFSET_UNITS);
        gl.bind_framebuffer(glow::FRAMEBUFFER,Some(shadow.fbo));
        gl.viewport(0,0,SHADOW_SIZE,SHADOW_SIZE);
        gl.disable(glow::SCISSOR_TEST);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.clear_depth_f32(1.0);
        gl.clear(glow::DEPTH_BUFFER_BIT);
        gl.disable(glow::BLEND);
        gl.enable(glow::POLYGON_OFFSET_FILL);
        gl.polygon_offset(1.0,1.0);
        gl.use_program(Some(self.shadow_program));
        let sl = &self.locs.shadow;
        gl.uniform_matrix_4_f32_slice(sl.mvp.as_ref(), false, &mul(&matrix, model));
        gl.uniform_1_i32(sl.tex.as_ref(), 0);
        gl.uniform_1_i32(sl.bones.as_ref(), 7);
        for part in &self.parts {
            if part.mat.fully_cloaked || part.mat.translucent || part.mat.additive { continue; }
            if part.mat.render_backfaces { gl.disable(glow::CULL_FACE); }
            else { gl.enable(glow::CULL_FACE); gl.cull_face(glow::BACK); gl.front_face(glow::CCW); }
            gl.uniform_1_i32(sl.has_skin.as_ref(), i32::from(part.skin.is_some()));
            gl.uniform_1_f32(sl.alpha_cutoff.as_ref(), part.mat.alpha_cutoff);
            gl.uniform_2_f32(sl.uv_scale.as_ref(), part.mat.tex_coord_scale[0], part.mat.tex_coord_scale[1]);
            gl.uniform_2_f32(sl.uv_offset.as_ref(), part.mat.tex_coord_offset[0], part.mat.tex_coord_offset[1]);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D,Some(part.texture));
            gl.active_texture(glow::TEXTURE7);
            gl.bind_texture(glow::TEXTURE_2D,part.skin.as_ref().map(|s|s.1).or(Some(self.white)));
            gl.bind_vertex_array(Some(part.vao));
            gl.draw_elements(glow::TRIANGLES,part.count,glow::UNSIGNED_INT,0);
        }
        gl.polygon_offset(offset_factor,offset_units);
        if !offset_on {gl.disable(glow::POLYGON_OFFSET_FILL);}
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn paint(
        &mut self,
        gl: &glow::Context,
        info: &egui::PaintCallbackInfo,
        mvp: &Mat4,
        vp_mat: &Mat4,
        inv_vp: &Mat4,
        model: &Mat4,
        light: [f32; 3],
        view: [f32; 3],
        fx_batches: &[FxBatch],
        fx_lights: &[FxLight],
        time: f32,
        worlds: &[Vec<Mat4>],
        worlds_rev: u64,
        camera_direction: [f32;3],
        depth_projection: [f32;2],
    ) {
        if self.destroyed {
            return;
        }
        let vp = info.viewport_in_pixels();
        let prev_fbo = current_fbo(gl);
        let scissor_on = gl.is_enabled(glow::SCISSOR_TEST);
        let seamless_cubes = gl.is_enabled(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        gl.enable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        gl.use_program(Some(self.program));
        gl.uniform_3_f32(self.locs.hero.camera_direction.as_ref(), camera_direction[0], camera_direction[1], camera_direction[2]);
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
        self.draw_shadow(gl,model);
        gl.bind_framebuffer(glow::FRAMEBUFFER,prev_fbo);
        gl.viewport(vp.left_px,vp.from_bottom_px,vp.width_px,vp.height_px);
        if scissor_on {gl.enable(glow::SCISSOR_TEST);}

        if self.ensure_post(gl, vp.width_px, vp.height_px) {
            let post = self.post.as_ref().unwrap();
            let srgb_was_on = gl.is_enabled(glow::FRAMEBUFFER_SRGB);
            // 1. Render backdrop + Dota 2 hero model
            //    (MRT: rtOutputColorFP16 + hero self-illum bloom + world normals).
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post.hdr_fbo));
            gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]);
            gl.disable(glow::SCISSOR_TEST);
            gl.viewport(0, 0, post.w, post.h);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.bg_program));
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);

            self.draw_hero(gl, mvp, model, light, view, fx_lights, time, true);

            // Snapshot hero depth once for half-res SSAO and depth-feathered particle renderers.
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(post.particle_depth));
            gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 0, 0, post.w, post.h);
            gl.active_texture(glow::TEXTURE0);
            let has_scene_depth = fx_batches.iter().any(|b| b.depth_feather.is_some());

            // 2. EffectsBloom pass (m_bOnlyRenderInEffectsBloomPass + soft bloom from bright
            //    additive HDR particles like wing orbs, chest heart, and foot flames).
            let has_bloom_only = fx_batches.iter().any(|b| b.bloom_only);
            let has_add_fx = fx_batches.iter().any(|b| !b.bloom_only && b.blend == BlendMode::Add);
            if has_bloom_only || has_add_fx {
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT1]);
                if has_bloom_only {
                    self.draw_fx(gl, mvp, model, view, fx_batches, true, depth_projection, has_scene_depth, true, 0.0);
                }
                if has_add_fx {
                    self.draw_fx(gl, mvp, model, view, fx_batches, true, depth_projection, has_scene_depth, false, 0.28);
                }
                gl.draw_buffers(&[glow::COLOR_ATTACHMENT0, glow::COLOR_ATTACHMENT1, glow::COLOR_ATTACHMENT2]);
            }

            // 2b. Half-resolution Dota 2 SSAO + 5-tap separable bilateral depth/normal blur (client.dll 0x18263f980).
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.ssao_program));
            let s2_unit_scale = 0.0254 * dot([model[0], model[1], model[2]], [model[0], model[1], model[2]]).sqrt();
            let ssaol = &self.locs.ssao;
            gl.uniform_matrix_4_f32_slice(ssaol.vp.as_ref(), false, vp_mat);
            gl.uniform_matrix_4_f32_slice(ssaol.inv_vp.as_ref(), false, inv_vp);
            gl.uniform_2_f32(ssaol.depth_projection.as_ref(), depth_projection[0], depth_projection[1]);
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

            self.draw_fx(gl, mvp, model, view, fx_batches, true, depth_projection, has_scene_depth, false, 0.0);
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
            self.draw_hero(gl, mvp, model, light, view, fx_lights, time, false);
            self.draw_fx(gl, mvp, model, view, fx_batches, false, depth_projection, false, false, 0.0);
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
        if !seamless_cubes { gl.disable(glow::TEXTURE_CUBE_MAP_SEAMLESS); }
    }

    pub(super) unsafe fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        if let Some(mut shadow) = self.shadow.take() { shadow.destroy(gl); }
        if let Some(mut p) = self.post.take() {
            p.destroy(gl);
        }
        for p in &self.parts {
            gl.delete_vertex_array(p.vao);
            gl.delete_buffer(p.vbo);
            gl.delete_buffer(p.ebo);
            if let Some((_, texture, weights)) = &p.skin {
                gl.delete_texture(*texture);
                gl.delete_buffer(*weights);
            }
        }
        for &t in &self.pooled_textures {
            gl.delete_texture(t);
        }
        for &c in &self.pooled_cubemaps {
            gl.delete_texture(c);
        }
        for &t in &self.fx_textures {
            gl.delete_texture(t);
        }
        gl.delete_vertex_array(self.fx_vao);
        gl.delete_sampler(self.fx_repeat_sampler);
        gl.delete_buffer(self.fx_vbo);
        gl.delete_buffer(self.fx_ebo);
        gl.delete_vertex_array(self.empty_vao);
        gl.delete_program(self.fx_program);
        gl.delete_program(self.bg_program);
        gl.delete_program(self.ssao_program);
        gl.delete_program(self.bloom_program);
        gl.delete_program(self.composite_program);
        gl.delete_program(self.present_program);
        gl.delete_texture(self.white);
        gl.delete_texture(self.black);
        gl.delete_program(self.program);
        gl.delete_program(self.shadow_program);
    }
}

#[cfg(debug_assertions)]
impl Drop for Gpu {
    fn drop(&mut self) {
        debug_assert!(self.destroyed || std::thread::panicking(), "Gpu dropped without calling destroy()");
    }
}

fn covers_default_uniforms<T>(list: &[(&str, T)], defaults: &[(&str, T)]) -> bool {
    list.len() == defaults.len() && list.iter().zip(defaults).all(|((a, _), (b, _))| a == b)
}

fn validate_rgba(size: [usize; 2], rgba: &[u8]) -> Result<(i32, i32, usize), String> {
    let [w, h] = size;
    if w == 0 || h == 0 {
        return Err(format!("empty texture dimensions {w}x{h}"));
    }
    let wi = i32::try_from(w).map_err(|_| format!("texture width overflow: {w}"))?;
    let hi = i32::try_from(h).map_err(|_| format!("texture height overflow: {h}"))?;
    let need = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| format!("texture byte size overflow: {w}x{h}"))?;
    if rgba.len() < need {
        return Err(format!("texture buffer too small: {} < {need} for {w}x{h}", rgba.len()));
    }
    Ok((wi, hi, need))
}

unsafe fn upload_fx_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
    repeat_v: bool,
    max_mip_level: Option<u32>,
) -> Result<glow::Texture, String> {
    let (w, h, need) = validate_rgba(size, rgba)?;
    let tex = gl.create_texture()?;
    let prev_align = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    // Exact Source 2 `g_tBaseTexture` sampling: hardware sRGB -> Linear RGB decoding, linear Alpha.
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::SRGB8_ALPHA8 as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        Some(&rgba[..need]),
    );
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, prev_align);
    if let Some(level) = max_mip_level {
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MAX_LEVEL,level as i32);
    }
    if max_mip_level != Some(0) {
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::LINEAR_MIPMAP_LINEAR as i32);
    } else {
        gl.tex_parameter_i32(glow::TEXTURE_2D,glow::TEXTURE_MIN_FILTER,glow::LINEAR as i32);
    }
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        if repeat_v { glow::REPEAT } else { glow::CLAMP_TO_EDGE } as i32,
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

unsafe fn upload_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8]) -> Result<glow::Texture, String> {
    upload_material_texture(gl, size, rgba, false)
}

unsafe fn upload_cubemap(gl: &glow::Context, cube: &s2res::NativeCubemap) -> Result<glow::Texture, String> {
    if cube.mips.is_empty() {
        return Err("cubemap has no mip levels".into());
    }
    for (level, mip) in cube.mips.iter().enumerate() {
        if mip.faces.len() != 6 {
            return Err(format!("cubemap mip {level} has {} faces (expected 6)", mip.faces.len()));
        }
        for pixels in &mip.faces {
            validate_rgba([mip.size, mip.size], pixels)?;
        }
    }
    let texture = gl.create_texture()?;
    let prev_align = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
    gl.active_texture(glow::TEXTURE8);
    gl.bind_texture(glow::TEXTURE_CUBE_MAP, Some(texture));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    for (level, mip) in cube.mips.iter().enumerate() {
        let need = mip.size * mip.size * 4;
        for (face, pixels) in mip.faces.iter().enumerate() {
            gl.tex_image_2d(
                glow::TEXTURE_CUBE_MAP_POSITIVE_X + face as u32,
                level as i32,
                glow::SRGB8_ALPHA8 as i32,
                mip.size as i32,
                mip.size as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                Some(&pixels[..need]),
            );
        }
    }
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, prev_align);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_BASE_LEVEL,0);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_MAX_LEVEL,cube.mips.len() as i32-1);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_MIN_FILTER,glow::LINEAR_MIPMAP_LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,glow::TEXTURE_MAG_FILTER,glow::LINEAR as i32);
    for axis in [glow::TEXTURE_WRAP_S,glow::TEXTURE_WRAP_T,glow::TEXTURE_WRAP_R] {
        gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP,axis,glow::CLAMP_TO_EDGE as i32);
    }
    gl.bind_texture(glow::TEXTURE_CUBE_MAP,None);
    gl.active_texture(glow::TEXTURE0);
    Ok(texture)
}

unsafe fn upload_srgb_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8]) -> Result<glow::Texture, String> {
    upload_material_texture(gl, size, rgba, true)
}

unsafe fn upload_lookup_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8]) -> Result<glow::Texture, String> {
    let texture = upload_texture(gl, size, rgba)?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(texture)
}

unsafe fn upload_material_texture(gl: &glow::Context, size: [usize; 2], rgba: &[u8], srgb: bool) -> Result<glow::Texture, String> {
    let (w, h, need) = validate_rgba(size, rgba)?;
    let tex = gl.create_texture()?;
    let prev_align = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        if srgb { glow::SRGB8_ALPHA8 } else { glow::RGBA8 } as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        Some(&rgba[..need]),
    );
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, prev_align);
    gl.generate_mipmap(glow::TEXTURE_2D);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

/// Sealed marker for tightly-packed GPU scalar/matrix types with no padding bytes.
unsafe trait GlPod: Copy {}
unsafe impl GlPod for f32 {}
unsafe impl GlPod for u32 {}
unsafe impl GlPod for [f32; 16] {}

fn as_bytes<T: GlPod>(v: &[T]) -> &[u8] {
    // SAFETY: `GlPod` is only implemented for zero-padding primitive/array types (`f32`, `u32`, `[f32; 16]`).
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rgba_rejects_empty_short_and_overflow() {
        assert!(validate_rgba([0, 4], &[0; 16]).is_err());
        assert!(validate_rgba([4, 0], &[0; 16]).is_err());
        assert!(validate_rgba([2, 2], &[0; 15]).is_err());
        assert!(validate_rgba([usize::MAX, 2], &[]).is_err());
        assert_eq!(validate_rgba([2, 2], &[0; 16]).unwrap(), (2, 2, 16));
        assert_eq!(validate_rgba([2, 2], &[0; 20]).unwrap(), (2, 2, 16));
    }

    #[test]
    fn default_material_populates_all_extra_uniforms() {
        let m = HeroMaterialParams::default();
        assert_eq!(m.shader_floats.len(), 12);
        assert_eq!(m.shader_vectors.len(), 4);
        assert_eq!(m.shader_flags.len(), 6);
    }
}
