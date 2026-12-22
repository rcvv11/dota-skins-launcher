//! Stretch a particle into a trail using the authored vector or its recent motion.

use super::{
    apply_camera_bias, apply_screen_size_controls, shade_color, BatchInput, Camera, FxBatch,
    ScreenSizeOut, FX_VERTEX_FLOATS,
};
use crate::preview_fx::{cross, len3, sub, TrailDef};
use crate::s2res::SpriteSample;

impl BatchInput<'_> {
    pub(super) fn trails(&self, batch: &mut FxBatch, tr: TrailDef) {
        let Camera {
            cam_pos,
            cam_right,
            cam_fwd,
            tan_half_fov,
            ..
        } = *self.camera;
        let r = self.renderer;
        let emitter = self.emitter;
        let entry = &mut (&mut batch.vertices, &mut batch.indices);
        let last_dt = emitter.last_dt.max(1e-3);
        for p in &emitter.particles {
            let mut alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
            if !alpha.is_finite() || alpha < 0.004 {
                continue;
            }
            // Source 2 C_OP_RenderTrails length math:
            //   fade = min(1.0, age / length_fade_in)
            //   len  = clamp(rate_mul * length_scale * field10 * |delta| * fade, min_len, max_len)
            let fade = if tr.length_fade_in > 1e-6 {
                (p.age / tr.length_fade_in).min(1.0)
            } else {
                1.0
            };
            let base_pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
            if !base_pos.iter().all(|v| v.is_finite()) {
                continue;
            }
            let tv_len = len3(p.trail_vec);
            let (head, tail, axis, len) = if tv_len.is_finite() && tv_len > 1e-5 {
                // `C_INIT_InitVec` field 2 (`PREV_XYZ`) sets `prev_pos = pos + trail_vec`,
                // so head = `pos` and tail = `pos + normalize(trail_vec) * len`.
                let rate_mul = if tr.ignore_dt { 1.0 } else { 1.0 / last_dt };
                let l = (tv_len * rate_mul * tr.length_scale * p.trail_len * fade)
                    .clamp(tr.min_length, tr.max_length)
                    .min(emitter.max_radius * 3.0);
                if !l.is_finite() || l < 1e-4 {
                    continue;
                }
                let ax = [
                    p.trail_vec[0] / tv_len,
                    p.trail_vec[1] / tv_len,
                    p.trail_vec[2] / tv_len,
                ];
                let tpos = [
                    base_pos[0] + ax[0] * l,
                    base_pos[1] + ax[1] * l,
                    base_pos[2] + ax[2] * l,
                ];
                (base_pos, tpos, ax, l)
            } else {
                let delta = sub(p.pos, p.prev_pos);
                let dlen = len3(delta);
                let (dir, speed_or_dist) = if dlen > 1e-6 {
                    let mag = if tr.ignore_dt { dlen } else { dlen / last_dt };
                    (delta, mag)
                } else {
                    // Verlet initial velocity without `C_OP_BasicMovement`:
                    // `|pos - prev_pos| / dt == |vel|`.
                    let vlen = len3(p.vel);
                    let mag = if tr.ignore_dt { vlen * last_dt } else { vlen };
                    (p.vel, mag)
                };
                let dir_len = len3(dir);
                if !dir_len.is_finite() || dir_len < 1e-6 {
                    continue;
                }
                let l = (speed_or_dist * tr.length_scale * p.trail_len * fade)
                    .clamp(tr.min_length, tr.max_length)
                    .min(emitter.max_radius * 3.0);
                if !l.is_finite() || l < 1e-4 {
                    continue;
                }
                let ax = [dir[0] / dir_len, dir[1] / dir_len, dir[2] / dir_len];
                let tpos = [
                    base_pos[0] - ax[0] * l,
                    base_pos[1] - ax[1] * l,
                    base_pos[2] - ax[2] * l,
                ];
                (base_pos, tpos, ax, l)
            };
            // Constrain trail width to `constrain_ratio * len` when configured.
            let mut rad = p.radius * r.radius_scale;
            if tr.constrain_ratio > 0.0 {
                rad = rad.min(tr.constrain_ratio * len);
            }
            let mut col_fade = 1.0f32;
            apply_screen_size_controls(
                base_pos,
                cam_pos,
                tan_half_fov,
                r,
                emitter.max_radius,
                ScreenSizeOut {
                    rad: &mut rad,
                    alpha: &mut alpha,
                    col_fade: &mut col_fade,
                },
            );
            if !rad.is_finite() || !alpha.is_finite() || rad < 0.001 || alpha < 0.004 {
                continue;
            }
            let mut side = cross(axis, cam_fwd);
            let slen = len3(side);
            if !slen.is_finite() || slen < 1e-4 {
                side = cam_right;
            } else {
                side = [side[0] / slen, side[1] / slen, side[2] / slen];
            }
            let head_w = rad * tr.head_radius_scale;
            let tail_w = rad * tr.tail_radius_scale;
            let head_hw = [side[0] * head_w, side[1] * head_w, side[2] * head_w];
            let tail_hw = [side[0] * tail_w, side[1] * tail_w, side[2] * tail_w];
            let head_rgb = [
                (p.color[0] * tr.head_color_scale[0]).clamp(0.0, 1.0),
                (p.color[1] * tr.head_color_scale[1]).clamp(0.0, 1.0),
                (p.color[2] * tr.head_color_scale[2]).clamp(0.0, 1.0),
            ];
            let tail_rgb = [
                (p.color[0] * tr.tail_color_scale[0]).clamp(0.0, 1.0),
                (p.color[1] * tr.tail_color_scale[1]).clamp(0.0, 1.0),
                (p.color[2] * tr.tail_color_scale[2]).clamp(0.0, 1.0),
            ];
            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
            let head_col = shade_color(
                head_rgb,
                (alpha * tr.head_alpha_scale).clamp(0.0, 1.0),
                col_fade,
                age_norm,
                p.age,
                r,
            );
            let tail_col = shade_color(
                tail_rgb,
                (alpha * tr.tail_alpha_scale).clamp(0.0, 1.0),
                col_fade,
                age_norm,
                p.age,
                r,
            );
            push_trail_quad(
                entry,
                TrailEnd {
                    pos: head,
                    half_width: head_hw,
                    color: head_col,
                },
                TrailEnd {
                    pos: tail,
                    half_width: tail_hw,
                    color: tail_col,
                },
                self.uv_for(p),
            );
        }
    }
}

struct TrailEnd {
    pos: [f32; 3],
    half_width: [f32; 3],
    color: [f32; 4],
}

fn push_trail_quad(
    dst: &mut (&mut Vec<f32>, &mut Vec<u32>),
    head: TrailEnd,
    tail: TrailEnd,
    uv: SpriteSample,
) {
    let base = (dst.0.len() / FX_VERTEX_FLOATS) as u32;
    let [u0, v0, u1, v1] = uv.uv;
    let [nu0, nv0, nu1, nv1] = uv.next_uv;
    let (head, head_hw, head_col) = (head.pos, head.half_width, head.color);
    let (tail, tail_hw, tail_col) = (tail.pos, tail.half_width, tail.color);
    let verts = [
        (
            [
                head[0] - head_hw[0],
                head[1] - head_hw[1],
                head[2] - head_hw[2],
            ],
            [u0, v0],
            head_col,
        ),
        (
            [
                head[0] + head_hw[0],
                head[1] + head_hw[1],
                head[2] + head_hw[2],
            ],
            [u1, v0],
            head_col,
        ),
        (
            [
                tail[0] + tail_hw[0],
                tail[1] + tail_hw[1],
                tail[2] + tail_hw[2],
            ],
            [u1, v1],
            tail_col,
        ),
        (
            [
                tail[0] - tail_hw[0],
                tail[1] - tail_hw[1],
                tail[2] - tail_hw[2],
            ],
            [u0, v1],
            tail_col,
        ),
    ];
    let next = [[nu0, nv0], [nu1, nv0], [nu1, nv1], [nu0, nv1]];
    let local = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    for (((p, [u, v], col), [nu, nv]), [lu, lv]) in verts.into_iter().zip(next).zip(local) {
        dst.0.extend_from_slice(&[
            p[0], p[1], p[2], u, v, col[0], col[1], col[2], col[3], nu, nv, uv.blend, lu, lv,
        ]);
    }
    dst.1
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}
