//! Preview GPU resource ownership and cleanup.

mod hero;
mod init;
mod paint;
mod particles;
#[cfg(all(test, windows))]
mod smoke;
mod textures;

use super::locs::GpuLocs;
use super::postfx::{PostFx, ShadowMap};
use crate::math::Mat4;
use crate::s2model::{self, HeroMaterialParams};
use eframe::glow::{self, HasContext};

pub(in crate::preview) use paint::PaintFrame;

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
    pub(super) fn preserve_fbo(&mut self, prev: Option<glow::Framebuffer>) {
        self.prev_fbo = Some(prev);
    }
    pub(super) fn program(&mut self, p: glow::Program) -> glow::Program {
        self.programs.push(p);
        p
    }
    pub(super) fn shader(&mut self, s: glow::Shader) -> glow::Shader {
        self.shaders.push(s);
        s
    }
    pub(super) fn vao(&mut self, v: glow::VertexArray) -> glow::VertexArray {
        self.vaos.push(v);
        v
    }
    pub(super) fn buffer(&mut self, b: glow::Buffer) -> glow::Buffer {
        self.buffers.push(b);
        b
    }
    pub(super) fn texture(&mut self, t: glow::Texture) -> glow::Texture {
        self.textures.push(t);
        t
    }
    pub(super) fn fbo(&mut self, f: glow::Framebuffer) -> glow::Framebuffer {
        self.fbos.push(f);
        f
    }
    pub(super) fn rbo(&mut self, r: glow::Renderbuffer) -> glow::Renderbuffer {
        self.rbos.push(r);
        r
    }
    pub(super) fn sampler(&mut self, s: glow::Sampler) -> glow::Sampler {
        self.samplers.push(s);
        s
    }
    pub(super) fn commit(mut self) {
        self.committed = true;
    }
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
            for &s in &self.samplers {
                self.gl.delete_sampler(s);
            }
            for &f in &self.fbos {
                self.gl.delete_framebuffer(f);
            }
            for &r in &self.rbos {
                self.gl.delete_renderbuffer(r);
            }
            for &t in &self.textures {
                self.gl.delete_texture(t);
            }
            for &b in &self.buffers {
                self.gl.delete_buffer(b);
            }
            for &v in &self.vaos {
                self.gl.delete_vertex_array(v);
            }
            for &s in &self.shaders {
                self.gl.delete_shader(s);
            }
            for &p in &self.programs {
                self.gl.delete_program(p);
            }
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
    post_failed_size: Option<(i32, i32)>,
    max_post_dim: i32,
    destroyed: bool,
}

impl Gpu {
    pub(super) unsafe fn destroy(&mut self, gl: &glow::Context) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        if let Some(mut shadow) = self.shadow.take() {
            shadow.destroy(gl);
        }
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
        debug_assert!(
            self.destroyed || std::thread::panicking(),
            "Gpu dropped without calling destroy()"
        );
    }
}

/// Sealed marker for tightly-packed GPU scalar/matrix types with no padding bytes.
///
/// # Safety
/// Implementors must contain no uninitialized padding bytes so any initialized
/// `&[Self]` can be soundly reinterpreted as `&[u8]`.
unsafe trait GlPod: Copy {}
unsafe impl GlPod for f32 {}
unsafe impl GlPod for u32 {}
unsafe impl GlPod for [f32; 16] {}

fn as_bytes<T: GlPod>(v: &[T]) -> &[u8] {
    // SAFETY: `GlPod` is only implemented for zero-padding primitive/array types (`f32`, `u32`, `[f32; 16]`).
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}
