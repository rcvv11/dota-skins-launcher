//! Compile the programs, upload static geometry and cache the uniform locations.

use super::textures::{
    upload_cubemap, upload_fx_texture, upload_lookup_texture, upload_srgb_texture, upload_texture,
};
use super::{as_bytes, current_fbo, GlCleanup, Gpu, GpuPart};
use crate::math::{Mat4, IDENTITY};
use crate::preview::shaders::{
    compile_program, BG_FS, BLOOM_FS, COMPOSITE_FS, FS, FX_FS, FX_VS, PRESENT_FS, QUAD_VS,
    SHADOW_FS, SSAO_FS, VS,
};
use crate::preview::{
    loader::ModelData,
    locs::{BloomLocs, CompositeLocs, FxLocs, GpuLocs, HeroLocs, ShadowLocs, SsaoLocs},
    postfx::ShadowMap,
};
use crate::{preview_fx, s2model};
use eframe::glow::{self, HasContext};

impl Gpu {
    pub(in crate::preview) unsafe fn new(
        gl: &glow::Context,
        model: &ModelData,
    ) -> Result<Self, String> {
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

        let parts = upload_parts(
            gl,
            &mut guard,
            model,
            &pooled_textures,
            &pooled_cubemaps,
            white,
        )?;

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
        gl.sampler_parameter_i32(fx_repeat_sampler, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
        gl.sampler_parameter_i32(fx_repeat_sampler, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
        gl.sampler_parameter_i32(
            fx_repeat_sampler,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.sampler_parameter_i32(
            fx_repeat_sampler,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );

        let mut fx_textures = Vec::with_capacity(model.fx.textures.len());
        for t in &model.fx.textures {
            fx_textures.push(guard.texture(upload_fx_texture(
                gl,
                t.size,
                &t.rgba,
                t.repeat_v,
                t.max_mip_level,
            )?));
        }

        let shadow = if model.wardrobe.is_some() {
            match ShadowMap::new(gl) {
                Ok(shadow) => {
                    guard.fbo(shadow.fbo);
                    guard.texture(shadow.depth);
                    Some(shadow)
                }
                Err(error) => {
                    eprintln!("Preview shadows unavailable: {error}");
                    None
                }
            }
        } else {
            None
        };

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

        let max_tex = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE);
        let max_rb = gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE);
        let max_post_dim = match (max_tex > 0, max_rb > 0) {
            (true, true) => max_tex.min(max_rb),
            (true, false) => max_tex,
            (false, true) => max_rb,
            (false, false) => 4096,
        }
        .min(8192);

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
            post_failed_size: None,
            max_post_dim,
            destroyed: false,
        })
    }
}

/// Mesh buffers and optional per-vertex skinning data share the scene's texture pool.
unsafe fn upload_parts(
    gl: &glow::Context,
    guard: &mut GlCleanup<'_>,
    model: &ModelData,
    pooled_textures: &[glow::Texture],
    pooled_cubemaps: &[glow::Texture],
    white: glow::Texture,
) -> Result<Vec<GpuPart>, String> {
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
        gl.buffer_data_u8_slice(
            glow::ELEMENT_ARRAY_BUFFER,
            as_bytes(&p.indices),
            glow::STATIC_DRAW,
        );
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
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                as_bytes(&skin.influences),
                glow::STATIC_DRAW,
            );
            gl.enable_vertex_attrib_array(4);
            gl.vertex_attrib_pointer_f32(4, 4, glow::FLOAT, false, 32, 0);
            gl.enable_vertex_attrib_array(5);
            gl.vertex_attrib_pointer_f32(5, 4, glow::FLOAT, false, 32, 16);
            let texture = guard.texture(gl.create_texture()?);
            gl.active_texture(glow::TEXTURE7);
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            let matrices = skin.palette.matrices(&[]);
            let init_bones: &[Mat4] = if matrices.is_empty() {
                &[IDENTITY]
            } else {
                &matrices
            };
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA32F as i32,
                4,
                init_bones.len() as i32,
                0,
                glow::RGBA,
                glow::FLOAT,
                Some(as_bytes(init_bones)),
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::NEAREST as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            Some((skin.palette.clone(), texture, weights))
        } else {
            None
        };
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
    Ok(parts)
}
