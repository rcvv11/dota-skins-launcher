//! Catmull-Rom ribbon tessellation and continuous texture coordinates across rope segments.

use super::{
    apply_camera_bias, apply_screen_size_controls, shade_color, BatchInput, Camera, FxBatch,
    ScreenSizeOut, FX_VERTEX_FLOATS,
};
use crate::preview_fx::{
    catmull_rom_f32, catmull_rom_vec3, cross, dot, len3, normalize, sub, RopeDef, RopeRawPoint,
    RopeSamplePoint, S2_SCALE,
};

impl BatchInput<'_> {
    pub(super) fn ropes(
        &self,
        batch: &mut FxBatch,
        rp: RopeDef,
        scene_time: f32,
        rope_raw: &mut Vec<RopeRawPoint>,
        rope_samples: &mut Vec<RopeSamplePoint>,
    ) {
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

        let n = emitter.particles.len();
        if n < 2 {
            return;
        }
        // Exact Source 2 `C_OP_RenderRopes` (`decompile_2653.c`):
        // 4-CP Catmull-Rom spline tessellation + cumulative world-space V tiling.
        rope_raw.clear();
        rope_raw.reserve(n);
        for p in &emitter.particles {
            let pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
            let rad = (p.radius * r.radius_scale).clamp(0.001, emitter.max_radius);
            let alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
            rope_raw.push((pos, rad, p.color, alpha, age_norm, p.age, p.normal));
        }
        let tess = rp.tesselation.clamp(1, 6);
        let max_seg_jump = emitter.max_radius * 4.5;
        rope_samples.clear();
        rope_samples.reserve((n - 1) * tess + 1);
        for k in 0..(n - 1) {
            let jump = len3(sub(rope_raw[k + 1].0, rope_raw[k].0)) > max_seg_jump;
            let p0 = rope_raw[k.saturating_sub(1)];
            let p1 = rope_raw[k];
            let p2 = rope_raw[k + 1];
            let p3 = rope_raw[(k + 2).min(n - 1)];
            let steps = if jump { 1 } else { tess };
            for s in 0..steps {
                let t = s as f32 / steps as f32;
                let pos = catmull_rom_vec3(p0.0, p1.0, p2.0, p3.0, t);
                let rad = catmull_rom_f32(p0.1, p1.1, p2.1, p3.1, t).max(0.001);
                let rgb = [
                    (p1.2[0] + (p2.2[0] - p1.2[0]) * t).clamp(0.0, 1.0),
                    (p1.2[1] + (p2.2[1] - p1.2[1]) * t).clamp(0.0, 1.0),
                    (p1.2[2] + (p2.2[2] - p1.2[2]) * t).clamp(0.0, 1.0),
                ];
                let alpha = (p1.3 + (p2.3 - p1.3) * t).clamp(0.0, 1.0);
                let age_norm = (p1.4 + (p2.4 - p1.4) * t).clamp(0.0, 1.0);
                let age = p1.5 + (p2.5 - p1.5) * t;
                let nrm = match (p1.6, p2.6) {
                    (Some(a), Some(b)) => Some(normalize([
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                    ])),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                rope_samples.push((pos, rad, rgb, alpha, jump && s == 0, age_norm, age, nrm));
            }
        }
        let last = rope_raw[n - 1];
        rope_samples.push((
            last.0, last.1, last.2, last.3, false, last.4, last.5, last.6,
        ));

        let m = rope_samples.len();
        let inv_m = 1.0 / (m - 1).max(1) as f32;
        let inv_v_world = 1.0 / rp.tex_v_world_size.max(1.0);
        let (u_l, u_r) = if r.flip_u {
            (1.0f32, 0.0f32)
        } else {
            (0.0f32, 1.0f32)
        };
        let base = (entry.0.len() / FX_VERTEX_FLOATS) as u32;
        let mut cum_dist_s2 = 0.0f32;
        let mut prev_side: Option<[f32; 3]> = None;
        let span = tess.max(2);
        for k in 0..m {
            let (pos, mut rad, rgb, mut alpha, _, age_norm, age, nrm) = rope_samples[k];
            if k > 0 {
                let step_d = len3(sub(pos, rope_samples[k - 1].0));
                if step_d <= max_seg_jump {
                    cum_dist_s2 += step_d / S2_SCALE;
                } else {
                    prev_side = None;
                }
            }
            let mut col_fade = 1.0f32;
            apply_screen_size_controls(
                pos,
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
            let t_end = k as f32 * inv_m;
            let end_fade = (t_end * 12.0).min((1.0 - t_end) * 12.0).clamp(0.0, 1.0);
            alpha *= end_fade;
            let col = shade_color(rgb, alpha, col_fade, age_norm, age, r);

            // Smooth tangent across the local control-point neighborhood without
            // crossing jump breaks so spawn jitter doesn't twist wide ribbons.
            let mut k0 = k;
            while k0 > 0 && k - k0 < span && !rope_samples[k0 - 1].4 {
                k0 -= 1;
            }
            let mut k1 = k;
            while k1 + 1 < m && k1 - k < span && !rope_samples[k1].4 {
                k1 += 1;
            }
            let tang = sub(rope_samples[k1].0, rope_samples[k0].0);
            let tlen = len3(tang);
            let axis = if tlen > 1e-5 {
                [tang[0] / tlen, tang[1] / tlen, tang[2] / tlen]
            } else {
                [0.0, 1.0, 0.0]
            };
            let mut side = if r.align_to_normal {
                let s = nrm.map(|n| cross(axis, n)).unwrap_or([0.0; 3]);
                if len3(s) > 1e-4 {
                    s
                } else {
                    cross(axis, cam_fwd)
                }
            } else {
                cross(axis, cam_fwd)
            };
            let slen = len3(side);
            if slen < 1e-4 {
                side = prev_side.unwrap_or(cam_right);
            } else {
                side = [side[0] / slen, side[1] / slen, side[2] / slen];
            }
            if let Some(ps) = prev_side {
                if dot(side, ps) < 0.0 {
                    side = [-side[0], -side[1], -side[2]];
                }
            }
            prev_side = Some(side);
            let mut v =
                (rp.tex_v_scroll_rate * scene_time + rp.tex_v_offset + cum_dist_s2) * inv_v_world;
            if r.flip_v {
                v = 1.0 - v;
            }
            let mut lp = [
                pos[0] - side[0] * rad,
                pos[1] - side[1] * rad,
                pos[2] - side[2] * rad,
            ];
            let mut rp_pt = [
                pos[0] + side[0] * rad,
                pos[1] + side[1] * rad,
                pos[2] + side[2] * rad,
            ];
            // Prevent inner-edge foldover (bowtie caustics) when a wide ribbon bends
            // tighter than its half-width.
            if k > 0 && !rope_samples[k - 1].4 {
                let pbase = entry.0.len() - 2 * FX_VERTEX_FLOATS;
                let pl = [entry.0[pbase], entry.0[pbase + 1], entry.0[pbase + 2]];
                let pr = [
                    entry.0[pbase + FX_VERTEX_FLOATS],
                    entry.0[pbase + FX_VERTEX_FLOATS + 1],
                    entry.0[pbase + FX_VERTEX_FLOATS + 2],
                ];
                let step_dir = sub(pos, rope_samples[k - 1].0);
                let step_len = len3(step_dir);
                if step_len > 1e-5 && step_len <= max_seg_jump {
                    let sd = [
                        step_dir[0] / step_len,
                        step_dir[1] / step_len,
                        step_dir[2] / step_len,
                    ];
                    let dl = dot(sub(lp, pl), sd);
                    if dl < 0.0 {
                        for c in 0..3 {
                            lp[c] -= sd[c] * dl;
                        }
                    }
                    let dr = dot(sub(rp_pt, pr), sd);
                    if dr < 0.0 {
                        for c in 0..3 {
                            rp_pt[c] -= sd[c] * dr;
                        }
                    }
                }
            }
            let [lx, ly, lz] = lp;
            let [rx, ry, rz] = rp_pt;
            entry.0.extend_from_slice(&[
                lx, ly, lz, u_l, v, col[0], col[1], col[2], col[3], u_l, v, 0.0, 0.0, v,
            ]);
            entry.0.extend_from_slice(&[
                rx, ry, rz, u_r, v, col[0], col[1], col[2], col[3], u_r, v, 0.0, 1.0, v,
            ]);
        }
        for k in 0..(m - 1) {
            if rope_samples[k].4 {
                continue;
            }
            let d = len3(sub(rope_samples[k + 1].0, rope_samples[k].0));
            if d > max_seg_jump {
                continue;
            }
            let i0 = base + (k as u32) * 2;
            entry
                .1
                .extend_from_slice(&[i0, i0 + 1, i0 + 3, i0, i0 + 3, i0 + 2]);
        }
    }
}
