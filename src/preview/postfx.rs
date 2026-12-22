use eframe::glow::{self, HasContext};

use super::gl_state::{current_fbo, GlCleanup};
pub(super) struct PostFx {
    pub(super) w: i32,
    pub(super) h: i32,
    pub(super) hdr_fbo: glow::Framebuffer,
    pub(super) hdr_tex: glow::Texture,
    pub(super) bloom_src_tex: glow::Texture,
    pub(super) normal_tex: glow::Texture,
    pub(super) hdr_depth: glow::Renderbuffer,
    pub(super) post_fbo: glow::Framebuffer,
    pub(super) post_tex: glow::Texture,
    pub(super) particle_depth: glow::Texture,
    pub(super) ssao_fbo: [glow::Framebuffer; 2],
    pub(super) ssao_tex: [glow::Texture; 2],
    pub(super) ssao_w: i32,
    pub(super) ssao_h: i32,
    pub(super) bloom_fbo: [glow::Framebuffer; 2],
    pub(super) bloom_tex: [glow::Texture; 2],
    pub(super) bloom_w: i32,
    pub(super) bloom_h: i32,
    destroyed: bool,
}

pub(super) struct ShadowMap {
    pub(super) fbo: glow::Framebuffer,
    pub(super) depth: glow::Texture,
    destroyed: bool,
}

pub(super) const SHADOW_SIZE: i32 = 1024;

impl ShadowMap {
    pub(super) unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let depth = gl.create_texture()?;
        let fbo = match gl.create_framebuffer() {
            Ok(fbo) => fbo,
            Err(error) => {
                gl.delete_texture(depth);
                return Err(error);
            }
        };
        let previous = current_fbo(gl);
        gl.bind_texture(glow::TEXTURE_2D, Some(depth));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::DEPTH_COMPONENT24 as i32,
            SHADOW_SIZE,
            SHADOW_SIZE,
            0,
            glow::DEPTH_COMPONENT,
            glow::UNSIGNED_INT,
            None,
        );
        for filter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, filter, glow::LINEAR as i32);
        }
        for axis in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, axis, glow::CLAMP_TO_BORDER as i32);
        }
        gl.tex_parameter_f32_slice(glow::TEXTURE_2D, glow::TEXTURE_BORDER_COLOR, &[1.0; 4]);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_COMPARE_MODE,
            glow::COMPARE_REF_TO_TEXTURE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_COMPARE_FUNC,
            glow::LEQUAL as i32,
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::DEPTH_ATTACHMENT,
            glow::TEXTURE_2D,
            Some(depth),
            0,
        );
        gl.draw_buffer(glow::NONE);
        gl.read_buffer(glow::NONE);
        let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(glow::FRAMEBUFFER, previous);
        gl.bind_texture(glow::TEXTURE_2D, None);
        if !complete {
            gl.delete_texture(depth);
            gl.delete_framebuffer(fbo);
            return Err("Shadow framebuffer incomplete".into());
        }
        Ok(Self {
            fbo,
            depth,
            destroyed: false,
        })
    }

    pub(super) unsafe fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        gl.delete_framebuffer(self.fbo);
        gl.delete_texture(self.depth);
    }
}

#[cfg(debug_assertions)]
impl Drop for ShadowMap {
    fn drop(&mut self) {
        debug_assert!(
            self.destroyed || std::thread::panicking(),
            "ShadowMap dropped without calling destroy()"
        );
    }
}

impl PostFx {
    pub(super) unsafe fn new(gl: &glow::Context, w: i32, h: i32) -> Result<Self, String> {
        let w = w.max(4);
        let h = h.max(4);
        let prev_fbo = current_fbo(gl);
        let mut guard = GlCleanup::new(gl);
        guard.preserve_fbo(prev_fbo);
        let hdr_fbo = guard.fbo(gl.create_framebuffer()?);
        let hdr_tex = guard.texture(create_rt_tex(gl, w, h, glow::RGBA16F, glow::HALF_FLOAT)?);
        let bloom_src_tex =
            guard.texture(create_rt_tex(gl, w, h, glow::RGBA16F, glow::HALF_FLOAT)?);
        let normal_tex = guard.texture(create_rt_tex(gl, w, h, glow::RGBA8, glow::UNSIGNED_BYTE)?);
        let hdr_depth = guard.rbo(gl.create_renderbuffer()?);
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(hdr_depth));
        gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, w, h);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(hdr_fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(hdr_tex),
            0,
        );
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT1,
            glow::TEXTURE_2D,
            Some(bloom_src_tex),
            0,
        );
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT2,
            glow::TEXTURE_2D,
            Some(normal_tex),
            0,
        );
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::DEPTH_ATTACHMENT,
            glow::RENDERBUFFER,
            Some(hdr_depth),
        );
        gl.draw_buffers(&[
            glow::COLOR_ATTACHMENT0,
            glow::COLOR_ATTACHMENT1,
            glow::COLOR_ATTACHMENT2,
        ]);
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("HDR framebuffer incomplete".into());
        }

        let post_fbo = guard.fbo(gl.create_framebuffer()?);
        let post_tex = guard.texture(create_rt_tex(
            gl,
            w,
            h,
            glow::SRGB8_ALPHA8,
            glow::UNSIGNED_BYTE,
        )?);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(post_fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(post_tex),
            0,
        );
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::DEPTH_ATTACHMENT,
            glow::RENDERBUFFER,
            Some(hdr_depth),
        );
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("Post-process framebuffer incomplete".into());
        }

        let ssao_w = (w / 2).max(4);
        let ssao_h = (h / 2).max(4);
        let mut ssao_fbo = Vec::with_capacity(2);
        let mut ssao_tex = Vec::with_capacity(2);
        for _ in 0..2 {
            let f = guard.fbo(gl.create_framebuffer()?);
            let t = guard.texture(create_rt_tex(
                gl,
                ssao_w,
                ssao_h,
                glow::RGBA16F,
                glow::HALF_FLOAT,
            )?);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(t),
                0,
            );
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                return Err("SSAO framebuffer incomplete".into());
            }
            ssao_fbo.push(f);
            ssao_tex.push(t);
        }

        let bloom_w = (w / 4).max(4);
        let bloom_h = (h / 4).max(4);
        let mut bloom_fbo = Vec::with_capacity(2);
        let mut bloom_tex = Vec::with_capacity(2);
        for _ in 0..2 {
            let f = guard.fbo(gl.create_framebuffer()?);
            let t = guard.texture(create_rt_tex(
                gl,
                bloom_w,
                bloom_h,
                glow::RGBA16F,
                glow::HALF_FLOAT,
            )?);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(t),
                0,
            );
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                return Err("Bloom framebuffer incomplete".into());
            }
            bloom_fbo.push(f);
            bloom_tex.push(t);
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        let particle_depth = guard.texture(gl.create_texture()?);
        gl.bind_texture(glow::TEXTURE_2D, Some(particle_depth));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::DEPTH_COMPONENT24 as i32,
            w,
            h,
            0,
            glow::DEPTH_COMPONENT,
            glow::UNSIGNED_INT,
            None,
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
        guard.commit();
        Ok(Self {
            w,
            h,
            hdr_fbo,
            hdr_tex,
            bloom_src_tex,
            normal_tex,
            hdr_depth,
            post_fbo,
            post_tex,
            particle_depth,
            ssao_fbo: [ssao_fbo[0], ssao_fbo[1]],
            ssao_tex: [ssao_tex[0], ssao_tex[1]],
            ssao_w,
            ssao_h,
            bloom_fbo: [bloom_fbo[0], bloom_fbo[1]],
            bloom_tex: [bloom_tex[0], bloom_tex[1]],
            bloom_w,
            bloom_h,
            destroyed: false,
        })
    }

    pub(super) unsafe fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        gl.delete_framebuffer(self.hdr_fbo);
        gl.delete_texture(self.hdr_tex);
        gl.delete_texture(self.bloom_src_tex);
        gl.delete_texture(self.normal_tex);
        gl.delete_framebuffer(self.post_fbo);
        gl.delete_texture(self.post_tex);
        gl.delete_renderbuffer(self.hdr_depth);
        gl.delete_texture(self.particle_depth);
        for i in 0..2 {
            gl.delete_framebuffer(self.ssao_fbo[i]);
            gl.delete_texture(self.ssao_tex[i]);
            gl.delete_framebuffer(self.bloom_fbo[i]);
            gl.delete_texture(self.bloom_tex[i]);
        }
    }
}

#[cfg(debug_assertions)]
impl Drop for PostFx {
    fn drop(&mut self) {
        debug_assert!(
            self.destroyed || std::thread::panicking(),
            "PostFx dropped without calling destroy()"
        );
    }
}

unsafe fn create_rt_tex(
    gl: &glow::Context,
    w: i32,
    h: i32,
    internal_format: u32,
    pixel_type: u32,
) -> Result<glow::Texture, String> {
    let tex = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        internal_format as i32,
        w,
        h,
        0,
        glow::RGBA,
        pixel_type,
        None,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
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
    Ok(tex)
}
