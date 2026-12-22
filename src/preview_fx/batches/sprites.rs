//! Billboard and surface-aligned sprite geometry.

use super::{
    apply_camera_bias, apply_screen_size_controls, shade_color, BatchInput, Camera, FxBatch,
    ScreenSizeOut, FX_VERTEX_FLOATS,
};
use crate::preview_fx::{cross, normalize};
use crate::s2res::SpriteSample;

impl BatchInput<'_> {
    pub(super) fn sprites(&self, batch: &mut FxBatch) {
        let Camera {
            cam_pos,
            cam_right,
            cam_fwd,
            tan_half_fov,
            cam_up,
        } = *self.camera;
        let r = self.renderer;
        let emitter = self.emitter;
        let entry = &mut (&mut batch.vertices, &mut batch.indices);

        for p in &emitter.particles {
            let pos = apply_camera_bias(p.pos, cam_fwd, r.camera_bias);
            if !pos.iter().all(|v| v.is_finite()) {
                continue;
            }
            let mut rad = p.radius * r.radius_scale;
            let mut alpha = (p.alpha * r.alpha_scale).clamp(0.0, 1.0);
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
            if !rad.is_finite() || !alpha.is_finite() || rad < 0.001 || alpha < 0.004 {
                continue;
            }
            let (basis_x, basis_y) = if r.world_z_aligned {
                ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0])
            } else if r.align_to_normal {
                if let Some(n) = p.normal.filter(|n| n.iter().all(|v| v.is_finite())) {
                    let up_ref = if n[1].abs() < 0.9 {
                        [0.0, 1.0, 0.0]
                    } else {
                        [1.0, 0.0, 0.0]
                    };
                    let tx = normalize(cross(up_ref, n));
                    let ty = normalize(cross(n, tx));
                    (tx, ty)
                } else {
                    (cam_right, cam_up)
                }
            } else {
                (cam_right, cam_up)
            };
            let roll = if p.roll.is_finite() { p.roll } else { 0.0 };
            let (c, s) = (roll.cos(), roll.sin());
            let rx = [
                (basis_x[0] * c + basis_y[0] * s) * rad,
                (basis_x[1] * c + basis_y[1] * s) * rad,
                (basis_x[2] * c + basis_y[2] * s) * rad,
            ];
            let ry = [
                (-basis_x[0] * s + basis_y[0] * c) * rad,
                (-basis_x[1] * s + basis_y[1] * c) * rad,
                (-basis_x[2] * s + basis_y[2] * c) * rad,
            ];
            let age_norm = (p.age / p.lifetime.max(1e-6)).clamp(0.0, 1.0);
            let col = shade_color(p.color, alpha, col_fade, age_norm, p.age, r);
            push_quad(entry, pos, rx, ry, self.uv_for(p), col);
        }
    }
}

fn push_quad(
    dst: &mut (&mut Vec<f32>, &mut Vec<u32>),
    center: [f32; 3],
    rx: [f32; 3],
    ry: [f32; 3],
    uv: SpriteSample,
    col: [f32; 4],
) {
    let base = (dst.0.len() / FX_VERTEX_FLOATS) as u32;
    let [u0, v0, u1, v1] = uv.uv;
    let [nu0, nv0, nu1, nv1] = uv.next_uv;
    let corners = [
        ([-1.0f32, -1.0f32], [u0, v1], [nu0, nv1]),
        ([1.0, -1.0], [u1, v1], [nu1, nv1]),
        ([1.0, 1.0], [u1, v0], [nu1, nv0]),
        ([-1.0, 1.0], [u0, v0], [nu0, nv0]),
    ];
    for ([sx, sy], [u, v], [nu, nv]) in corners {
        dst.0.extend_from_slice(&[
            center[0] + rx[0] * sx + ry[0] * sy,
            center[1] + rx[1] * sx + ry[1] * sy,
            center[2] + rx[2] * sx + ry[2] * sy,
            u,
            v,
            col[0],
            col[1],
            col[2],
            col[3],
            nu,
            nv,
            uv.blend,
            (sx + 1.0) * 0.5,
            (1.0 - sy) * 0.5,
        ]);
    }
    dst.1
        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}
