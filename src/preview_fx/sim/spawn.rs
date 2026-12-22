use super::*;

struct SpawnAnchor {
    pos: [f32; 3],
    local_offset: [f32; 3],
    normal: Option<[f32; 3]>,
    snapshot_index: Option<usize>,
    inherited_alpha: Option<f32>,
}

struct SpawnScalars {
    lifetime: f32,
    base_radius: f32,
    base_alpha: f32,
    base_color: [f32; 3],
    trail_len_override: Option<f32>,
}

impl EmitterState {
    pub(super) fn spawn_one(
        &mut self,
        parent_pts: &[([f32; 3], f32)],
        rng: &mut u64,
    ) -> Option<Particle> {
        let mut vel = [
            rand_range(rng, self.spawn.vel_min[0], self.spawn.vel_max[0]),
            rand_range(rng, self.spawn.vel_min[1], self.spawn.vel_max[1]),
            rand_range(rng, self.spawn.vel_min[2], self.spawn.vel_max[2]),
        ];
        let mut anchor = self.sample_spawn_shape(parent_pts, &mut vel, rng)?;
        self.apply_position_modifiers(&mut anchor, rng);

        let spawn_idx = self.spawn_count;
        self.spawn_count = self.spawn_count.wrapping_add(1);

        let scalars = self.compute_spawn_scalars(&anchor, spawn_idx, rng);
        let roll = rand_range(rng, self.spawn.roll_range.0, self.spawn.roll_range.1);
        let roll_speed = rand_range(
            rng,
            self.spawn.roll_speed_range.0,
            self.spawn.roll_speed_range.1,
        );
        let trail_len = scalars.trail_len_override.unwrap_or_else(|| {
            rand_range(
                rng,
                self.spawn.trail_len_range.0,
                self.spawn.trail_len_range.1,
            ) * self.spawn.trail_len_scale_init
        });
        let trail_vec = [
            rand_range(
                rng,
                self.spawn.trail_vec_min[0],
                self.spawn.trail_vec_max[0],
            ),
            rand_range(
                rng,
                self.spawn.trail_vec_min[1],
                self.spawn.trail_vec_max[1],
            ),
            rand_range(
                rng,
                self.spawn.trail_vec_min[2],
                self.spawn.trail_vec_max[2],
            ),
        ];

        let sequence = if self.sequence_range.1 > self.sequence_range.0 {
            self.sequence_range.0
                + (rand01(rng)
                    * (self
                        .sequence_range
                        .1
                        .saturating_sub(self.sequence_range.0)
                        .saturating_add(1)) as f32)
                    .floor() as i32
        } else {
            self.sequence_range.0
        };
        self.compute_rigid_local_offset(anchor.pos, &mut anchor.local_offset);

        Some(Particle {
            snapshot_index: anchor.snapshot_index,
            sequence,
            pos: anchor.pos,
            prev_pos: anchor.pos,
            normal: anchor.normal,
            trail_vec,
            local_offset: anchor.local_offset,
            vel,
            age: 0.0,
            lifetime: scalars.lifetime,
            base_radius: scalars.base_radius,
            radius: scalars.base_radius,
            base_color: scalars.base_color,
            color: scalars.base_color,
            base_alpha: scalars.base_alpha,
            osc_alpha: scalars.base_alpha,
            alpha: scalars.base_alpha,
            base_roll: roll,
            roll,
            roll_speed,
            trail_len,
            seed: rand01(rng),
        })
    }

    fn sample_spawn_shape(
        &mut self,
        parent_pts: &[([f32; 3], f32)],
        vel: &mut [f32; 3],
        rng: &mut u64,
    ) -> Option<SpawnAnchor> {
        let mut local_offset = [0.0; 3];
        let mut normal: Option<[f32; 3]> = None;
        let mut snapshot_index = None;
        let mut inherited_alpha: Option<f32> = None;
        let pos = match &self.spawn.spawn_shape {
            SpawnShape::Point(cp) => self.cps.pos(*cp),
            SpawnShape::Sphere {
                cp,
                r_min,
                r_max,
                speed_min,
                speed_max,
                local_vel_min,
                local_vel_max,
                dist_bias,
            } => {
                let mat = self.cps.mat(*cp);
                let c = [mat[12], mat[13], mat[14]];
                let raw_dir = rand_unit_vec3(rng);
                let (offset, vel_dir) = sphere_spawn_offset(raw_dir, *dist_bias);
                let r = rand_range(rng, *r_min, *r_max);
                let spd = rand_range(rng, *speed_min, *speed_max);
                for k in 0..3 {
                    vel[k] += vel_dir[k] * spd;
                }
                if *local_vel_min != [0.0; 3] || *local_vel_max != [0.0; 3] {
                    let lv = [
                        rand_range(rng, local_vel_min[0], local_vel_max[0]),
                        rand_range(rng, local_vel_min[1], local_vel_max[1]),
                        rand_range(rng, local_vel_min[2], local_vel_max[2]),
                    ];
                    let wv = transform_dir(&mat, lv);
                    for k in 0..3 {
                        vel[k] += wv[k];
                    }
                }
                [
                    c[0] + offset[0] * r,
                    c[1] + offset[1] * r,
                    c[2] + offset[2] * r,
                ]
            }
            SpawnShape::RingWave {
                cp,
                r_min,
                r_max,
                speed_min,
                speed_max,
                particles_per_orbit,
                even_dist,
            } => {
                let mat = self.cps.mat(*cp);
                let ang = if *even_dist {
                    let idx = self.snap_cursor as f32;
                    self.snap_cursor = self.snap_cursor.wrapping_add(1);
                    idx * std::f32::consts::TAU / particles_per_orbit.max(1.0)
                } else {
                    rand_range(rng, 0.0, std::f32::consts::TAU)
                };
                let r = rand_range(rng, *r_min, *r_max);
                let local_dir = [ang.cos(), ang.sin(), 0.0];
                let wdir = normalize(transform_dir(&mat, local_dir));
                let spd = rand_range(rng, *speed_min, *speed_max);
                for k in 0..3 {
                    vel[k] += wdir[k] * spd;
                }
                transform_point(&mat, [local_dir[0] * r, local_dir[1] * r, 0.0])
            }
            SpawnShape::Box { cp, min, max } => {
                let c = self.cps.pos(*cp);
                [
                    c[0] + rand_range(rng, min[0], max[0]),
                    c[1] + rand_range(rng, min[1], max[1]),
                    c[2] + rand_range(rng, min[2], max[2]),
                ]
            }
            SpawnShape::Snapshot {
                local_cp,
                skinned,
                random,
                points,
                normals,
                ..
            } => {
                if points.is_empty() {
                    return None;
                }
                let idx = if *random {
                    (next_u64(rng) as usize) % points.len()
                } else {
                    let i = self.snap_cursor % points.len();
                    self.snap_cursor = self.snap_cursor.wrapping_add(1);
                    i
                };
                let pt = points[idx];
                snapshot_index = Some(idx);
                if *skinned {
                    if let Some(&n) = normals.get(idx) {
                        normal = Some(n);
                    }
                    pt
                } else {
                    local_offset = pt;
                    let mat_cp = self.motion.rigid_attach_cp.unwrap_or(
                        if self.cps.get(*local_cp).is_some_and(|c| c.spatial) {
                            *local_cp
                        } else {
                            0
                        },
                    );
                    let mat = self.cps.mat(mat_cp);
                    if let Some(&n) = normals.get(idx) {
                        normal = Some(normalize(transform_dir(&mat, n)));
                    }
                    transform_point(&mat, pt)
                }
            }
            SpawnShape::ModelSurface => {
                if self.model_points.is_empty() {
                    self.cps.pos(0)
                } else {
                    let i = (next_u64(rng) as usize) % self.model_points.len();
                    self.model_points[i]
                }
            }
            SpawnShape::SequentialPath {
                start_cp,
                end_cp,
                count,
            } => {
                let a = self.cps.pos(*start_cp);
                let b = self.cps.pos(*end_cp);
                let t = (self.snap_cursor % (*count).max(2)) as f32
                    / ((*count).saturating_sub(1).max(1)) as f32;
                self.snap_cursor = self.snap_cursor.wrapping_add(1);
                [
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    a[2] + (b[2] - a[2]) * t,
                ]
            }
            SpawnShape::ParentParticles => {
                if parent_pts.is_empty() {
                    return None;
                }
                let i = (next_u64(rng) as usize) % parent_pts.len();
                let (ppos, pa) = parent_pts[i];
                if self.inherit_parent_alpha {
                    inherited_alpha = Some(pa);
                }
                ppos
            }
        };
        Some(SpawnAnchor {
            pos,
            local_offset,
            normal,
            snapshot_index,
            inherited_alpha,
        })
    }

    fn apply_position_modifiers(&self, anchor: &mut SpawnAnchor, rng: &mut u64) {
        let off_s2 = [
            rand_range(
                rng,
                self.spawn.pos_offset_min[0],
                self.spawn.pos_offset_max[0],
            ),
            rand_range(
                rng,
                self.spawn.pos_offset_min[1],
                self.spawn.pos_offset_max[1],
            ),
            rand_range(
                rng,
                self.spawn.pos_offset_min[2],
                self.spawn.pos_offset_max[2],
            ),
        ];
        if off_s2 != [0.0; 3] {
            let d = if self.spawn.pos_offset_local {
                transform_dir(
                    &self.cps.mat(self.spawn.pos_offset_cp),
                    [
                        off_s2[0] * S2_SCALE,
                        off_s2[1] * S2_SCALE,
                        off_s2[2] * S2_SCALE,
                    ],
                )
            } else {
                s2_world_to_gltf(off_s2)
            };
            for k in 0..3 {
                anchor.pos[k] += d[k];
            }
        }

        if let Some((wcp, wmin, wmax)) = self.spawn.pos_warp {
            let c = self.cps.pos(wcp);
            let rel = sub(anchor.pos, c);
            let s_s2 = [
                rand_range(rng, wmin[0], wmax[0]),
                rand_range(rng, wmin[1], wmax[1]),
                rand_range(rng, wmin[2], wmax[2]),
            ];
            anchor.pos = [
                c[0] + rel[0] * s_s2[1],
                c[1] + rel[1] * s_s2[2],
                c[2] + rel[2] * s_s2[0],
            ];
        }

        if let Some((offset_y, set_normal)) = self.spawn.place_on_ground {
            if set_normal {
                anchor.normal = Some([0.0, 1.0, 0.0]);
            }
            anchor.pos[1] = self.cps.pos(0)[1] + offset_y;
        }

        if anchor.normal.is_none() {
            if let Some(ncp) = self.spawn.normal_align_cp {
                let mat = self.cps.mat(ncp);
                anchor.normal = Some(normalize(transform_dir(&mat, [0.0, 0.0, 1.0])));
            }
        }
    }

    fn compute_spawn_scalars(
        &self,
        anchor: &SpawnAnchor,
        spawn_idx: usize,
        rng: &mut u64,
    ) -> SpawnScalars {
        let mut lifetime = self
            .spawn
            .life_range
            .map(|(a, b)| rand_range(rng, a, b))
            .unwrap_or(self.defaults.const_life)
            .max(0.05);
        let mut base_radius = (self
            .spawn
            .creation_noise_radius
            .map(|(a, b, sc)| {
                let n = 0.5 + 0.5 * value_noise4(self.elapsed * sc, 0.0, 0.0, 0.0, 17);
                a + (b - a) * n.clamp(0.0, 1.0)
            })
            .or_else(|| self.spawn.radius_range.map(|(a, b)| rand_range(rng, a, b)))
            .unwrap_or(self.defaults.const_radius)
            * self.spawn.radius_scale_init)
            .max(0.001);
        let mut base_alpha = anchor.inherited_alpha.unwrap_or_else(|| {
            self.spawn
                .alpha_range
                .map(|(a, b)| rand_range(rng, a, b))
                .unwrap_or(self.defaults.const_alpha)
        }) * self.spawn.alpha_scale_init;

        if let Some((cp, scale_mode)) = self.spawn.snapshot_radius_cp {
            if let Some(snap) = self.cps.snapshots.get(&cp) {
                if !snap.radii.is_empty() {
                    let idx = anchor.snapshot_index.unwrap_or(spawn_idx) % snap.radii.len();
                    let sr = snap.radii[idx];
                    if sr.is_finite() {
                        base_radius = if scale_mode {
                            (base_radius * sr).max(0.001)
                        } else {
                            (sr * S2_SCALE).max(0.001)
                        };
                    }
                }
            }
        }

        let mut trail_len_override: Option<f32> = None;
        for (field, scale_mode, input) in &self.spawn.init_float_inputs {
            let raw = match input.source {
                FloatInputSource::ParticleNumberNormalized => (spawn_idx as f32
                    / self.spawn.emit_norm_count.saturating_sub(1).max(1) as f32)
                    .clamp(0.0, 1.0),
                FloatInputSource::ParticleNumber => spawn_idx as f32,
                FloatInputSource::ParticleFloat(attr) => match attr {
                    1 => lifetime,
                    3 => base_radius / S2_SCALE,
                    7 => base_alpha,
                    10 => trail_len_override.unwrap_or(self.spawn.trail_len_range.0),
                    _ => 1.0,
                },
                _ => (self.elapsed - self.start_delay).max(0.0),
            };
            let value = input.map.apply(raw);
            match field {
                1 => lifetime = if *scale_mode { lifetime * value } else { value }.max(0.05),
                3 => {
                    base_radius = if *scale_mode {
                        base_radius * value
                    } else {
                        value * S2_SCALE
                    }
                    .max(0.001);
                }
                7 => {
                    base_alpha = if *scale_mode {
                        base_alpha * value
                    } else {
                        value
                    };
                }
                10 => {
                    let cur = trail_len_override.unwrap_or(self.spawn.trail_len_range.0);
                    trail_len_override =
                        Some(if *scale_mode { cur * value } else { value }.clamp(0.01, 10.0));
                }
                _ => {}
            }
        }

        let mut base_color = if let Some((c0, c1)) = self.spawn.color_ranges.last() {
            let t = rand01(rng);
            [
                c0[0] + (c1[0] - c0[0]) * t,
                c0[1] + (c1[1] - c0[1]) * t,
                c0[2] + (c1[2] - c0[2]) * t,
            ]
        } else {
            self.defaults.const_color
        };

        self.apply_init_remaps(
            anchor.pos,
            spawn_idx,
            &mut base_radius,
            &mut base_alpha,
            &mut base_color,
        );

        base_color = [
            base_color[0].clamp(0.0, 1.0),
            base_color[1].clamp(0.0, 1.0),
            base_color[2].clamp(0.0, 1.0),
        ];
        base_alpha = base_alpha.clamp(0.0, 1.0);
        base_radius = base_radius.max(0.001);
        if let Some(gem) = self.spawn.gem_tint {
            base_color = gem;
        }

        SpawnScalars {
            lifetime,
            base_radius,
            base_alpha,
            base_color,
            trail_len_override,
        }
    }

    fn apply_init_remaps(
        &self,
        pos: [f32; 3],
        spawn_idx: usize,
        base_radius: &mut f32,
        base_alpha: &mut f32,
        base_color: &mut [f32; 3],
    ) {
        let mut field18 = 0.0f32;
        for op in &self.spawn.init_dist_ops {
            let d = len3(sub(pos, self.cps.pos(op.cp)));
            let t = super::remap_unit(d, op.in_min, op.in_max);
            let val = op.out_min + (op.out_max - op.out_min) * t;
            match op.field {
                18 => field18 = if op.scale_mode { field18 * val } else { val },
                7 => {
                    *base_alpha = if op.scale_mode {
                        *base_alpha * val
                    } else {
                        val
                    }
                }
                3 => {
                    *base_radius = if op.scale_mode {
                        *base_radius * val
                    } else {
                        val * S2_SCALE
                    };
                }
                _ => {}
            }
        }

        // `C_INIT_RemapScalarToVector` (scalar attribute -> RGB field 6).
        for op in &self.spawn.init_remap_vec_ops {
            if op.field_out != 6 {
                continue;
            }
            let src = match op.field_in {
                18 => field18,
                7 => *base_alpha,
                3 => *base_radius / S2_SCALE,
                _ => field18,
            };
            let t = super::remap_unit(src, op.in_min, op.in_max);
            for k in 0..3 {
                let mapped = op.out_min[k] + (op.out_max[k] - op.out_min[k]) * t;
                base_color[k] = if op.scale_mode {
                    base_color[k] * mapped
                } else {
                    mapped
                };
            }
        }

        // `C_INIT_RemapParticleCountToScalar`.
        for op in &self.spawn.init_count_ops {
            let t = if op.in_max <= op.in_min {
                if spawn_idx >= op.in_min {
                    1.0
                } else {
                    0.0
                }
            } else {
                ((spawn_idx.saturating_sub(op.in_min)) as f32 / (op.in_max - op.in_min) as f32)
                    .clamp(0.0, 1.0)
            };
            let val = op.out_min + (op.out_max - op.out_min) * t;
            match op.field {
                3 => {
                    *base_radius = if op.scale_mode {
                        *base_radius * val
                    } else {
                        val * S2_SCALE
                    };
                }
                7 => {
                    *base_alpha = if op.scale_mode {
                        *base_alpha * val
                    } else {
                        val
                    }
                }
                _ => {}
            }
        }
    }

    fn compute_rigid_local_offset(&self, pos: [f32; 3], local_offset: &mut [f32; 3]) {
        if !self.motion.rigid_lock_pos
            || matches!(
                self.spawn.spawn_shape,
                SpawnShape::Snapshot { skinned: false, .. }
            )
        {
            return;
        }
        let Some(cp) = self.motion.rigid_attach_cp else {
            return;
        };
        let mat = self.cps.mat(cp);
        let d = [pos[0] - mat[12], pos[1] - mat[13], pos[2] - mat[14]];
        let c0 = [mat[0], mat[1], mat[2]];
        let c1 = [mat[4], mat[5], mat[6]];
        let c2 = [mat[8], mat[9], mat[10]];
        let l0 = (c0[0] * c0[0] + c0[1] * c0[1] + c0[2] * c0[2]).max(1e-8);
        let l1 = (c1[0] * c1[0] + c1[1] * c1[1] + c1[2] * c1[2]).max(1e-8);
        let l2 = (c2[0] * c2[0] + c2[1] * c2[1] + c2[2] * c2[2]).max(1e-8);
        *local_offset = [
            (d[0] * c0[0] + d[1] * c0[1] + d[2] * c0[2]) / l0,
            (d[0] * c1[0] + d[1] * c1[1] + d[2] * c1[2]) / l1,
            (d[0] * c2[0] + d[1] * c2[1] + d[2] * c2[2]) / l2,
        ];
    }
}

/// Applies `m_vecDistanceBias` as an ellipsoid axis scale in Source 2 local coordinates
/// `(x=fwd, y=left, z=up)` and returns `(offset, normalized_vel_dir)` in glTF `(y, z, x)`.
fn sphere_spawn_offset(raw_dir: [f32; 3], dist_bias: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let biased_s2 = [
        raw_dir[2] * dist_bias[0],
        raw_dir[0] * dist_bias[1],
        raw_dir[1] * dist_bias[2],
    ];
    let offset = [biased_s2[1], biased_s2[2], biased_s2[0]];
    let blen = len3(offset);
    let vel_dir = if blen > 1e-5 {
        [offset[0] / blen, offset[1] / blen, offset[2] / blen]
    } else {
        [0.0; 3]
    };
    (offset, vel_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sphere_spawn_offset_scales_ellipsoid_without_renormalizing() {
        let (off, vel) = sphere_spawn_offset([0.0, 0.0, 1.0], [2.5, 1.0, 0.0]);
        assert!((off[2] - 2.5).abs() < 1e-5);
        assert!((vel[2] - 1.0).abs() < 1e-5);

        let (flat_off, flat_vel) = sphere_spawn_offset([0.0, 1.0, 0.0], [1.0, 1.0, 0.0]);
        assert_eq!(flat_off, [0.0, 0.0, 0.0]);
        assert_eq!(flat_vel, [0.0, 0.0, 0.0]);
    }
}
