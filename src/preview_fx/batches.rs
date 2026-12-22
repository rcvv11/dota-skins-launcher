//! Build renderable batches from the current simulation, recycling the previous frame's buffers.

mod color;
mod ropes;
mod sprites;
mod trails;

use super::{
    len3, sub, BlendMode, EmitterState, FxBatch, FxLight, FxScene, FxTextureData, FxTextureLayer,
    Particle, RendererDef, RendererKind, FX_VERTEX_FLOATS, MAX_FX_LIGHTS,
};
use crate::math::srgb_to_linear;
use crate::s2res::SpriteSample;
use color::{apply_color_scale, shade_color};

impl FxScene {
    /// Builds camera-aligned billboard, trail, and rope geometry grouped by `(texture, blend)`,
    /// reusing existing batch and scratch `Vec` capacities in `out`.
    pub fn build_batches_into(
        &mut self,
        cam_pos: [f32; 3],
        cam_right: [f32; 3],
        cam_up: [f32; 3],
        cam_fwd: [f32; 3],
        tan_half_fov: f32,
        out: &mut Vec<FxBatch>,
    ) {
        let camera = Camera {
            cam_pos,
            cam_right,
            cam_up,
            cam_fwd,
            tan_half_fov,
        };
        // Recycle previous frame's vertex/index buffers so steady-state frames avoid reallocating.
        let mut recycled: Vec<(Vec<f32>, Vec<u32>, Vec<FxTextureLayer>)> = out
            .drain(..)
            .map(|mut b| {
                b.vertices.clear();
                b.indices.clear();
                b.texture_layers.clear();
                (b.vertices, b.indices, b.texture_layers)
            })
            .collect();
        let textures = &self.textures;
        let scene_time = self.time;
        let rope_raw = &mut self.rope_raw_scratch;
        let rope_samples = &mut self.rope_samples_scratch;

        for emitter in &self.emitters {
            if emitter.particles.is_empty() || emitter.renderers.is_empty() {
                continue;
            }
            for r in &emitter.renderers {
                if matches!(r.kind, RendererKind::DeferredLight { .. }) {
                    continue;
                }
                let tex_meta = textures.get(r.texture_idx);
                let rope_rect = if matches!(r.kind, RendererKind::Rope(_)) {
                    tex_meta
                        .and_then(|t| t.sheet.as_ref())
                        .and_then(|s| s.frames.first())
                        .map(|f| f.uv)
                } else {
                    None
                };
                let collection_age = (emitter.elapsed - emitter.start_delay).max(0.0);
                let est_verts = emitter.particles.len().saturating_mul(4 * FX_VERTEX_FLOATS);
                let est_idxs = emitter.particles.len().saturating_mul(6);
                let (mut vertices, mut indices, mut layers) = recycled.pop().unwrap_or_else(|| {
                    (
                        Vec::with_capacity(est_verts),
                        Vec::with_capacity(est_idxs),
                        Vec::with_capacity(r.texture_layers.len()),
                    )
                });
                vertices.reserve(est_verts);
                indices.reserve(est_idxs);
                layers.extend(
                    r.texture_layers
                        .iter()
                        .map(|l| l.at_time(&emitter.cps, collection_age)),
                );
                let mut group = FxBatch {
                    texture_idx: r.texture_idx,
                    blend: r.blend,
                    rope_rect,
                    gradient: r.gradient.clone(),
                    base_mix: r.base_mix,
                    base_enabled: r.base_enabled,
                    texture_layers: layers,
                    depth_feather: r.depth_feather,
                    depth_offset: cam_fwd.map(|v| -r.depth_bias * v),
                    bloom_only: r.bloom_only,
                    vertices,
                    indices,
                };
                let input = BatchInput {
                    emitter,
                    renderer: r,
                    texture: tex_meta,
                    camera: &camera,
                };
                match r.kind {
                    RendererKind::Sprite => input.sprites(&mut group),
                    RendererKind::Trail(tr) => input.trails(&mut group, tr),
                    RendererKind::Rope(rp) => {
                        input.ropes(&mut group, rp, scene_time, rope_raw, rope_samples);
                    }
                    RendererKind::DeferredLight { .. } => {}
                }
                if !group.vertices.is_empty() {
                    out.push(group);
                }
            }
        }

        // Draw MOD2X modulation passes first, then alpha/blend-add layers, then pure additive glows on top.
        for batch in out.iter_mut() {
            if batch.blend != BlendMode::Add && batch.blend != BlendMode::Mod2X {
                sort_transparent_quads(
                    &batch.vertices,
                    &mut batch.indices,
                    cam_fwd,
                    &mut self.quad_sort_scratch,
                );
            }
        }
        out.sort_by_key(|b| match b.blend {
            BlendMode::Mod2X => 0,
            BlendMode::Alpha => 1,
            BlendMode::HalfBlendAdd => 2,
            BlendMode::NegHalfBlendAdd => 3,
            BlendMode::BlendAdd => 4,
            BlendMode::Add => 5,
        });
    }

    /// Collect active `C_OP_RenderDeferredLight` point lights in glTF model space into `lights`.
    pub fn build_lights_into(&self, lights: &mut Vec<FxLight>) {
        lights.clear();
        for emitter in &self.emitters {
            if emitter.particles.is_empty() || emitter.renderers.is_empty() {
                continue;
            }
            for r in &emitter.renderers {
                let RendererKind::DeferredLight { start_falloff } = r.kind else {
                    continue;
                };
                let falloff_width = (1.0 - start_falloff).clamp(1e-4, 1.0);
                for p in &emitter.particles {
                    let radius = (p.radius * r.radius_scale).clamp(0.0, 20.0);
                    let intensity = (p.alpha * r.alpha_scale).clamp(0.0, 16.0);
                    if radius < 0.02 || intensity < 0.01 {
                        continue;
                    }
                    let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
                    let rgb = apply_color_scale(
                        p.color,
                        r.color_scale.eval(age_norm, p.age),
                        r.color_blend_type,
                    );
                    let lin = if r.gamma_correct {
                        rgb.map(srgb_to_linear)
                    } else {
                        rgb
                    };
                    let color = [lin[0] * intensity, lin[1] * intensity, lin[2] * intensity];
                    if color.iter().all(|&c| c.is_finite()) && p.pos.iter().all(|&v| v.is_finite())
                    {
                        lights.push(FxLight {
                            pos: p.pos,
                            radius,
                            color,
                            falloff_width,
                        });
                    }
                }
            }
        }
        if lights.len() > MAX_FX_LIGHTS {
            lights.sort_by(|a, b| {
                let sa = (a.color[0] + a.color[1] + a.color[2]) * a.radius;
                let sb = (b.color[0] + b.color[1] + b.color[2]) * b.radius;
                sb.total_cmp(&sa)
            });
            lights.truncate(MAX_FX_LIGHTS);
        }
    }
}

struct BatchInput<'a> {
    emitter: &'a EmitterState,
    renderer: &'a RendererDef,
    texture: Option<&'a FxTextureData>,
    camera: &'a Camera,
}

struct Camera {
    cam_pos: [f32; 3],
    cam_right: [f32; 3],
    cam_up: [f32; 3],
    cam_fwd: [f32; 3],
    tan_half_fov: f32,
}

impl BatchInput<'_> {
    fn uv_for(&self, p: &Particle) -> SpriteSample {
        let r = self.renderer;
        let tex_meta = self.texture;
        let mut sample = tex_meta
            .and_then(|t| {
                t.sequences
                    .iter()
                    .find(|(id, _)| *id == p.sequence)
                    .map(|(_, sheet)| sheet)
                    .or(t.sheet.as_ref())
            })
            .map(|sheet| {
                let age = if r.fit_lifetime {
                    p.age / p.lifetime.max(1e-6)
                } else {
                    p.age
                };
                let phase = age * r.anim_rate
                    / if r.animate_fps {
                        sheet.frames.len().max(1) as f32
                    } else {
                        1.0
                    };
                sheet.sample(phase, r.interpolate)
            })
            .unwrap_or_default();
        for uv in [&mut sample.uv, &mut sample.next_uv] {
            if r.flip_u {
                uv.swap(0, 2);
            }
            if r.flip_v {
                uv.swap(1, 3);
            }
        }
        sample
    }
}

fn sort_transparent_quads(
    vertices: &[f32],
    indices: &mut [u32],
    forward: [f32; 3],
    quads: &mut Vec<(f32, [u32; 6])>,
) {
    quads.clear();
    quads.reserve(indices.len() / 6);
    for q in indices.as_chunks::<6>().0 {
        let mut depth = 0.0;
        for &index in q {
            let offset = index as usize * FX_VERTEX_FLOATS;
            if let Some(p) = vertices.get(offset..offset + 3) {
                depth += p[0] * forward[0] + p[1] * forward[1] + p[2] * forward[2];
            }
        }
        quads.push((depth, [q[0], q[1], q[2], q[3], q[4], q[5]]));
    }
    quads.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (out, &(_, q)) in indices.as_chunks_mut::<6>().0.iter_mut().zip(quads.iter()) {
        out.copy_from_slice(&q);
    }
}

fn apply_camera_bias(pos: [f32; 3], cam_fwd: [f32; 3], bias: f32) -> [f32; 3] {
    if bias.abs() < 1e-5 {
        return pos;
    }
    // Positive Source 2 camera bias moves toward the camera (-cam_fwd);
    // negative camera bias moves behind geometry (+cam_fwd).
    [
        pos[0] - cam_fwd[0] * bias,
        pos[1] - cam_fwd[1] * bias,
        pos[2] - cam_fwd[2] * bias,
    ]
}

struct ScreenSizeOut<'a> {
    rad: &'a mut f32,
    alpha: &'a mut f32,
    col_fade: &'a mut f32,
}

/// Exact screen-space size fade & clamp from `spritecard_pc_50_vs` (`vs_camsprite_min.asm` L1197-1217).
fn apply_screen_size_controls(
    pos: [f32; 3],
    cam_pos: [f32; 3],
    tan_half_fov: f32,
    r: &RendererDef,
    max_radius: f32,
    out: ScreenSizeOut<'_>,
) {
    let ScreenSizeOut {
        rad,
        alpha,
        col_fade,
    } = out;
    let dist = len3(sub(cam_pos, pos)).max(0.05);
    let screen_scale = dist * tan_half_fov.max(0.05);
    if r.start_fade_size < r.end_fade_size && r.end_fade_size < 100.0 {
        let start_r = screen_scale * r.start_fade_size;
        let end_r = screen_scale * r.end_fade_size;
        if *rad > start_r {
            let fade = (1.0 - (*rad - start_r) / (end_r - start_r).max(1e-5)).clamp(0.0, 1.0);
            *alpha *= fade;
            *col_fade *= fade;
        }
    }
    if r.min_size > 0.0 {
        *rad = rad.max(screen_scale * r.min_size);
    }
    if r.max_size > 0.0 && r.max_size < 100.0 {
        *rad = rad.min(screen_scale * r.max_size);
    }
    *rad = rad.clamp(0.0, max_radius);
}
