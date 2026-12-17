use super::*;

impl EmitterState {
    pub(super) fn step(
        &mut self,
        dt: f32,
        time: f32,
        parent_pts: &[([f32; 3], f32)],
        budget: usize,
        rng: &mut u64,
    ) {
        self.elapsed += dt;
        self.last_dt = dt.max(1e-4);
        if self.elapsed < self.start_delay {
            return;
        }
        let lock_deltas: Vec<_> = self.position_locks.iter_mut().map(|lock| {
            let current=self.cps.mat(lock.cp);
            let previous=lock.previous.replace(current).unwrap_or(current);
            let cp_pos=[current[12],current[13],current[14]];
            let translation=sub(cp_pos,[previous[12],previous[13],previous[14]]);
            (mul(&current,&inverse_attachment(previous)),translation,cp_pos,lock.rotation,lock.start,lock.end,lock.previous_scale,
                lock.jump>0.0 && len3(translation)>lock.jump,lock.range)
        }).collect();

        // 1. Emit new particles.
        let mut to_spawn = 0usize;
        for em in &mut self.emitters {
            match em {
                EmitMode::Continuous { rate, start, duration, acc } => {
                    let age=self.elapsed-self.start_delay;
                    let end=if *duration>0.0 { *start+*duration } else { f32::INFINITY };
                    let active_dt=(age.min(end)-(age-dt).max(*start)).max(0.0);
                    if active_dt>0.0 {
                        *acc += *rate * active_dt;
                        let n = acc.floor() as usize;
                        *acc -= n as f32;
                        to_spawn += n;
                    }
                }
                EmitMode::Instantaneous { count, start, emitted } => {
                    if !*emitted && self.elapsed-self.start_delay>=*start {
                        *emitted = true;
                        to_spawn += *count;
                    }
                }
                EmitMode::Maintain { target, start } => {
                    if self.elapsed-self.start_delay>=*start { to_spawn += target.saturating_sub(self.particles.len()); }
                }
            }
        }
        let room = self.max_particles.saturating_sub(self.particles.len()).min(budget);
        for _ in 0..to_spawn.min(room) {
            if let Some(p) = self.spawn_one(parent_pts, rng) {
                self.particles.push(p);
            }
        }

        // 2. Integrate & update particles.
        // Exact Source 2 `C_OP_BasicMovement` 30 Hz Verlet drag (`decompile_2701.c` L133-147):
        //   drag_factor = exp((ln(1 - drag) / (1/30)) * dt) = (1 - drag)^(30 * dt)
        let drag_factor = (1.0 - self.drag.clamp(0.0, 0.999_999)).powf(30.0 * dt);
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.age += dt;
            if self.decay && p.age >= p.lifetime {
                if self.preserve_order {
                    self.particles.remove(i);
                } else {
                    self.particles.swap_remove(i);
                }
                continue;
            }
            let frac = (p.age / p.lifetime).clamp(0.0, 1.0);
            p.prev_pos = p.pos;
            for &(delta,translation,cp_pos,rotation,start,end,previous_scale,jump,range) in &lock_deltas {
                if range > 0.0 && !jump && len3(sub(p.pos, cp_pos)) > range {
                    continue;
                }
                let weight=if jump || start>=1.0 { 1.0 } else { 1.0-((frac-start)/(end-start).max(0.00001)).clamp(0.0,1.0) };
                let moved=if rotation { sub(transform_point(&delta,p.pos),p.pos) } else { translation };
                for k in 0..3 { p.pos[k]+=moved[k]*weight; p.prev_pos[k]+=moved[k]*weight*previous_scale; }
            }

            if self.rigid_lock_pos {
                if let Some(cp) = self.rigid_attach_cp {
                    let mat = self.cps.mat(cp);
                    let mut pos = transform_point(&mat, p.local_offset);
                    if self.set_to_cp_offset != [0.0; 3] {
                        let off = if self.set_to_cp_local {
                            transform_dir(
                                &mat,
                                [
                                    self.set_to_cp_offset[0] * S2_SCALE,
                                    self.set_to_cp_offset[1] * S2_SCALE,
                                    self.set_to_cp_offset[2] * S2_SCALE,
                                ],
                            )
                        } else {
                            s2_world_to_gltf(self.set_to_cp_offset)
                        };
                        pos[0] += off[0];
                        pos[1] += off[1];
                        pos[2] += off[2];
                    }
                    p.pos = pos;
                }
            } else {
                if self.has_basic_movement {
                    p.vel[0] = (p.vel[0] + (self.gravity[0] + self.local_accel[0]) * dt) * drag_factor;
                    p.vel[1] = (p.vel[1] + (self.gravity[1] + self.local_accel[1]) * dt) * drag_factor;
                    p.vel[2] = (p.vel[2] + (self.gravity[2] + self.local_accel[2]) * dt) * drag_factor;

                    for &(fmin, fmax) in &self.random_forces {
                        p.vel[0] += rand_range(rng, fmin[0], fmax[0]) * dt;
                        p.vel[1] += rand_range(rng, fmin[1], fmax[1]) * dt;
                        p.vel[2] += rand_range(rng, fmin[2], fmax[2]) * dt;
                    }

                    for &(cp, axis, force) in &self.twist_axes {
                        let rel = sub(p.pos, self.cps.pos(cp));
                        let tang = cross(axis, rel);
                        let tlen = len3(tang);
                        if tlen > 1e-4 {
                            let f = force * dt / tlen;
                            p.vel[0] += tang[0] * f;
                            p.vel[1] += tang[1] * f;
                            p.vel[2] += tang[2] * f;
                        }
                    }

                    for &(cp, force, falloff) in &self.attract_cps {
                        let target = self.cps.pos(cp);
                        let to = sub(target, p.pos);
                        let dist = len3(to);
                        if dist > 1e-4 {
                            let accel = if falloff <= 0.01 {
                                force * dt
                            } else {
                                force * dt / (1.0 + dist.powf(falloff))
                            };
                            p.vel[0] += to[0] / dist * accel;
                            p.vel[1] += to[1] / dist * accel;
                            p.vel[2] += to[2] / dist * accel;
                            if force > 0.0 && dist < 0.08 {
                                p.vel[0] *= 0.65;
                                p.vel[1] *= 0.65;
                                p.vel[2] *= 0.65;
                            }
                        }
                    }

                    if let Some(max_v) = self.max_velocity {
                        let vlen = len3(p.vel);
                        if vlen > max_v {
                            let s = max_v / vlen;
                            p.vel[0] *= s;
                            p.vel[1] *= s;
                            p.vel[2] *= s;
                        }
                    }

                    p.pos[0] += p.vel[0] * dt;
                    p.pos[1] += p.vel[1] * dt;
                    p.pos[2] += p.vel[2] * dt;
                }

                // Exact Source 2 `C_OP_VectorNoise` (`0x18019b970`): coherent 4D noise field in S2 coords.
                if !self.vector_noises.is_empty() {
                    let pos_s2 = [p.pos[2] / S2_SCALE, p.pos[0] / S2_SCALE, p.pos[1] / S2_SCALE];
                    for vn in &self.vector_noises {
                        if !vn.additive {
                            continue;
                        }
                        let n = coherent_noise3(pos_s2, time, vn.scale);
                        for k in 0..3 {
                            let mid = 0.5 * (vn.min[k] + vn.max[k]);
                            let half = 0.5 * (vn.max[k] - vn.min[k]);
                            p.pos[k] += (mid + half * n[k]) * dt;
                        }
                    }
                }

                for &(amp, freq) in &self.osc_vecs {
                    let ph = time * freq * std::f32::consts::TAU + p.seed * 6.28;
                    p.pos[0] += ph.sin() * amp[0] * dt * 2.0;
                    p.pos[1] += (ph * 0.8 + 1.1).cos() * amp[1] * dt * 2.0;
                    p.pos[2] += (ph * 1.2 + 2.3).sin() * amp[2] * dt * 2.0;
                }

                for &(cp, axis, rate) in &self.rotate_arounds {
                    let center = self.cps.pos(cp);
                    let rel = sub(p.pos, center);
                    let rot = rotate_around_axis(rel, axis, rate * dt);
                    p.pos = [center[0] + rot[0], center[1] + rot[1], center[2] + rot[2]];
                }

                for &(cp, dmin, dmax) in &self.constrain_dists {
                    let center = self.cps.pos(cp);
                    let rel = sub(p.pos, center);
                    let d = len3(rel);
                    if d > dmax && d > 1e-5 {
                        let s = dmax / d;
                        p.pos = [center[0] + rel[0] * s, center[1] + rel[1] * s, center[2] + rel[2] * s];
                    } else if d < dmin && d > 1e-5 {
                        let s = dmin / d;
                        p.pos = [center[0] + rel[0] * s, center[1] + rel[1] * s, center[2] + rel[2] * s];
                    }
                }
            }

            let mut culled = false;
            for &(cp, max_d, cull_inside) in &self.distance_culls {
                let d = len3(sub(p.pos, self.cps.pos(cp)));
                if (cull_inside && d < max_d) || (!cull_inside && d > max_d) {
                    culled = true;
                    break;
                }
            }
            if culled {
                if self.preserve_order {
                    self.particles.remove(i);
                } else {
                    self.particles.swap_remove(i);
                }
                continue;
            }

            p.roll += (p.roll_speed + self.spin_rate) * dt;

            // Exact Source 2 `C_OP_InterpolateRadius` (`decompile_2699.c` L101-235):
            // evaluates each active operator in order against `p.base_radius` using Schlick bias.
            let mut r = p.base_radius;
            for ri in &self.radius_interps {
                if frac >= ri.start_t {
                    let u = ((frac - ri.start_t) / (ri.end_t - ri.start_t).max(1e-5)).clamp(0.0, 1.0);
                    let shaped = if ri.ease_in_out {
                        u * u * (3.0 - 2.0 * u)
                    } else if (ri.bias - 0.5).abs() > 1e-4 {
                        schlick_bias(u, ri.bias)
                    } else {
                        u
                    };
                    let scale = ri.start_s + (ri.end_s - ri.start_s) * shaped;
                    r = p.base_radius * scale;
                }
            }
            for sfc in &self.set_float_curves {
                if sfc.field == 3 {
                    let v = sfc.value(p,frac);
                    if sfc.scale_mode {
                        r = p.base_radius * v.max(0.0);
                    } else {
                        r = (v * S2_SCALE).max(0.0005);
                    }
                } else if sfc.field == 4 {
                    p.roll = sfc.value(p,frac).to_radians();
                }
            }
            for rs in &self.ramp_scalars {
                let t_cur = if rs.proportional { frac } else { p.age };
                if t_cur >= rs.start_t {
                    let h = (p.seed * 37.719 + rs.field as f32).sin().fract().abs();
                    let rate = rs.rate_min + (rs.rate_max - rs.rate_min) * h;
                    match rs.field {
                        3 => {
                            let elapsed_t = (t_cur.min(rs.end_t) - rs.start_t).max(0.0)
                                * if rs.proportional { p.lifetime } else { 1.0 };
                            r = (r + rate * elapsed_t).max(0.0005);
                        }
                        4 if t_cur <= rs.end_t => p.roll += rate * dt,
                        5 if t_cur <= rs.end_t => p.roll_speed += rate * dt,
                        _ => {}
                    }
                }
            }
            for ls in &self.lerp_scalars {
                if frac >= ls.start_t {
                    let u = ((frac - ls.start_t) / (ls.end_t - ls.start_t).max(1e-5)).clamp(0.0, 1.0);
                    if ls.field == 3 {
                        r = r + (ls.output - r) * u;
                    } else if ls.field == 4 {
                        p.roll = p.base_roll + (ls.output - p.base_roll) * u;
                    }
                }
            }
            for &(amp, freq) in &self.osc_radii {
                r *= 1.0 + amp * (time * freq * std::f32::consts::TAU + p.seed * 6.28).sin();
            }

            // `C_OP_Noise` scalar modulation (field 3=radius, 4=rotation, 7=alpha, 16=alpha_alt).
            let mut noise_alpha: Option<f32> = None;
            let mut alpha_alt = 1.0f32;
            if !self.scalar_noises.is_empty() {
                let pos_s2 = [p.pos[2] / S2_SCALE, p.pos[0] / S2_SCALE, p.pos[1] / S2_SCALE];
                for (ni, sn) in self.scalar_noises.iter().enumerate() {
                    let pt = time * (sn.scale * 12.0).clamp(0.4, 3.0) + p.seed * 17.3;
                    let n = value_noise4(
                        pos_s2[0] * sn.scale + p.seed * 7.1,
                        pos_s2[1] * sn.scale,
                        pos_s2[2] * sn.scale,
                        pt,
                        101 + ni as u32,
                    );
                    let n01 = (n * 0.75 + 0.5).clamp(0.0, 1.0);
                    let val = sn.out_min + (sn.out_max - sn.out_min) * n01;
                    match sn.field {
                        3 => {
                            if sn.additive {
                                r += val;
                            } else {
                                r = val;
                            }
                        }
                        4 => {
                            if sn.additive {
                                p.roll += val * dt;
                            } else {
                                p.roll = val;
                            }
                        }
                        7 => {
                            if sn.additive {
                                noise_alpha = Some(noise_alpha.unwrap_or(p.base_alpha) + val);
                            } else {
                                noise_alpha = Some(val);
                            }
                        }
                        16 => {
                            alpha_alt *= val.clamp(0.0, 1.0);
                        }
                        _ => {}
                    }
                }
            }

            if let Some((lo, hi)) = self.clamp_radius {
                r = r.clamp(lo, hi);
            }
            p.radius = r.max(0.0005);

            // Alpha: `C_OP_OscillateScalar` (with negative-capable clamp), `C_OP_SetFloat` curves,
            // fade in/out, distance-from-CP, and `alpha_alt` (field 16).
            let mut a = if let Some(oa) = self.osc_alpha {
                let h1 = (p.seed * 12.9898).sin().fract().abs();
                let h2 = (p.seed * 78.233).sin().fract().abs();
                let rate = oa.rate_min + (oa.rate_max - oa.rate_min) * h1;
                let freq = oa.freq_min + (oa.freq_max - oa.freq_min) * h2;
                let phase = p.seed * std::f32::consts::TAU;
                let wave = ((time * freq * oa.osc_mult + oa.osc_add) * std::f32::consts::PI + phase).sin();
                p.osc_alpha += rate * wave * dt;
                if let Some((lo, hi)) = self.clamp_alpha {
                    p.osc_alpha = p.osc_alpha.clamp(lo, hi);
                } else {
                    p.osc_alpha = p.osc_alpha.clamp(-5.0, 1.0);
                }
                p.osc_alpha.clamp(0.0, 1.0)
            } else {
                noise_alpha.unwrap_or(p.base_alpha)
            };
            for sfc in &self.set_float_curves {
                if sfc.field == 7 {
                    let v = sfc.value(p,frac);
                    if sfc.scale_mode {
                        a = p.base_alpha * v;
                    } else {
                        a = v;
                    }
                } else if sfc.field == 16 {
                    alpha_alt *= sfc.value(p,frac).clamp(0.0, 1.0);
                }
            }
            for rs in &self.ramp_scalars {
                let t_cur = if rs.proportional { frac } else { p.age };
                if t_cur >= rs.start_t && (rs.field == 7 || rs.field == 16) {
                    let h = (p.seed * 37.719 + rs.field as f32).sin().fract().abs();
                    let rate = rs.rate_min + (rs.rate_max - rs.rate_min) * h;
                    let elapsed_t = (t_cur.min(rs.end_t) - rs.start_t).max(0.0)
                        * if rs.proportional { p.lifetime } else { 1.0 };
                    if rs.field == 7 {
                        a = (a + rate * elapsed_t).clamp(0.0, 1.0);
                    } else {
                        alpha_alt = (alpha_alt + rate * elapsed_t).clamp(0.0, 1.0);
                    }
                }
            }
            for ls in &self.lerp_scalars {
                if frac >= ls.start_t && (ls.field == 7 || ls.field == 16) {
                    let u = ((frac - ls.start_t) / (ls.end_t - ls.start_t).max(1e-5)).clamp(0.0, 1.0);
                    if ls.field == 7 {
                        a = a + (ls.output - a) * u;
                    } else {
                        alpha_alt = alpha_alt + (ls.output - alpha_alt) * u;
                    }
                }
            }
            if self.fade_in_end > 0.0 && frac < self.fade_in_end {
                a *= (frac / self.fade_in_end).clamp(0.0, 1.0);
            }
            if self.fade_out_start < 1.0 && frac > self.fade_out_start {
                a *= (1.0 - (frac - self.fade_out_start) / (1.0 - self.fade_out_start)).clamp(0.0, 1.0);
            }
            for &(cp, in_min, in_max, out_min, out_max, scale) in &self.distance_alphas {
                let d = len3(sub(p.pos, self.cps.pos(cp)));
                let t = if (in_max - in_min).abs() < 1e-5 {
                    if d >= in_min { 1.0 } else { 0.0 }
                } else {
                    ((d - in_min) / (in_max - in_min)).clamp(0.0, 1.0)
                };
                let mapped = (out_min + (out_max - out_min) * t).clamp(0.0, 1.0);
                if scale {
                    a *= mapped;
                } else {
                    a = a.min(mapped);
                }
            }
            if self.osc_alpha.is_none() {
                if let Some((lo, hi)) = self.clamp_alpha {
                    a = a.clamp(lo, hi);
                }
            }
            p.alpha = (a * alpha_alt).clamp(0.0, 1.0);
            if let Some(min_a) = self.alpha_decay_min {
                if p.age > 0.08 && p.alpha < min_a {
                    if self.preserve_order {
                        self.particles.remove(i);
                    } else {
                        self.particles.swap_remove(i);
                    }
                    continue;
                }
            }

            // Color interpolation (supports `C_OP_SetVec` gradient and `C_OP_ColorInterpolate`).
            if let Some(cg) = &self.color_gradient {
                let t_grad = if cg.use_age_norm {
                    frac
                } else {
                    1.0 - (2.0 * (time * 0.5).fract() - 1.0).abs()
                };
                let mut col = eval_color_gradient(&cg.stops, t_grad);
                if let Some(gem) = self.gem_tint {
                    let lum = (0.299 * col[0] + 0.587 * col[1] + 0.114 * col[2]).clamp(0.0, 1.0);
                    let w = 0.72 + 0.28 * lum;
                    col = [gem[0] * w, gem[1] * w, gem[2] * w];
                }
                p.color = col;
            } else if !self.color_fades.is_empty() {
                let mut cur = p.base_color;
                for &(target, st_t, en_t) in &self.color_fades {
                    let denom = en_t - st_t;
                    let u = if denom.abs() < 1e-5 {
                        if frac >= st_t { 1.0 } else { 0.0 }
                    } else {
                        ((frac - st_t) / denom).clamp(0.0, 1.0)
                    };
                    if let Some(gem) = self.gem_tint {
                        let t_peak = target[0].max(target[1]).max(target[2]);
                        let end_scale = if t_peak < 0.08 { 0.0 } else { 1.0 };
                        let s = 1.0 + (end_scale - 1.0) * u;
                        cur = [gem[0] * s, gem[1] * s, gem[2] * s];
                    } else {
                        for k in 0..3 {
                            cur[k] = (cur[k] + (target[k] - cur[k]) * u).clamp(0.0, 1.0);
                        }
                    }
                }
                p.color = cur;
            }
            i += 1;
        }
    }

    pub(super) fn spawn_one(&mut self, parent_pts: &[([f32; 3], f32)], rng: &mut u64) -> Option<Particle> {
        let mut vel = [
            rand_range(rng, self.vel_min[0], self.vel_max[0]),
            rand_range(rng, self.vel_min[1], self.vel_max[1]),
            rand_range(rng, self.vel_min[2], self.vel_max[2]),
        ];
        let mut local_offset = [0.0; 3];
        let mut normal: Option<[f32; 3]> = None;
        let mut snapshot_index = None;
        let mut inherited_alpha: Option<f32> = None;
        let pos = match &self.spawn_shape {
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
                vel[0] += vel_dir[0] * spd;
                vel[1] += vel_dir[1] * spd;
                vel[2] += vel_dir[2] * spd;
                if *local_vel_min != [0.0; 3] || *local_vel_max != [0.0; 3] {
                    let lv = [
                        rand_range(rng, local_vel_min[0], local_vel_max[0]),
                        rand_range(rng, local_vel_min[1], local_vel_max[1]),
                        rand_range(rng, local_vel_min[2], local_vel_max[2]),
                    ];
                    let wv = transform_dir(&mat, lv);
                    vel[0] += wv[0];
                    vel[1] += wv[1];
                    vel[2] += wv[2];
                }
                [c[0] + offset[0] * r, c[1] + offset[1] * r, c[2] + offset[2] * r]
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
                vel[0] += wdir[0] * spd;
                vel[1] += wdir[1] * spd;
                vel[2] += wdir[2] * spd;
                transform_point(&mat, [local_dir[0] * r, local_dir[1] * r, 0.0])
            }
            SpawnShape::Box { cp, min, max } => {
                let c = self.cps.pos(*cp);
                let off = [
                    rand_range(rng, min[0], max[0]),
                    rand_range(rng, min[1], max[1]),
                    rand_range(rng, min[2], max[2]),
                ];
                [c[0] + off[0], c[1] + off[1], c[2] + off[2]]
            }
            SpawnShape::Snapshot { local_cp, skinned, random, points, normals, .. } => {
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
                    let mat_cp = self.rigid_attach_cp.unwrap_or(if self.cps.cps.get(local_cp).is_some_and(|c| c.spatial) {
                        *local_cp
                    } else {
                        0
                    });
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
            SpawnShape::SequentialPath { start_cp, end_cp, count } => {
                let a = self.cps.pos(*start_cp);
                let b = self.cps.pos(*end_cp);
                let t = (self.snap_cursor % (*count).max(2)) as f32 / ((*count).saturating_sub(1).max(1)) as f32;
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

        // Optional C_INIT_PositionOffset
        let off_s2 = [
            rand_range(rng, self.pos_offset_min[0], self.pos_offset_max[0]),
            rand_range(rng, self.pos_offset_min[1], self.pos_offset_max[1]),
            rand_range(rng, self.pos_offset_min[2], self.pos_offset_max[2]),
        ];
        let pos = if off_s2 != [0.0; 3] {
            let d = if self.pos_offset_local {
                transform_dir(
                    &self.cps.mat(self.pos_offset_cp),
                    [off_s2[0] * S2_SCALE, off_s2[1] * S2_SCALE, off_s2[2] * S2_SCALE],
                )
            } else {
                s2_world_to_gltf(off_s2)
            };
            [pos[0] + d[0], pos[1] + d[1], pos[2] + d[2]]
        } else {
            pos
        };

        // Optional C_INIT_PositionWarp
        let pos = if let Some((wcp, wmin, wmax)) = self.pos_warp {
            let c = self.cps.pos(wcp);
            let rel = sub(pos, c);
            let s_s2 = [
                rand_range(rng, wmin[0], wmax[0]),
                rand_range(rng, wmin[1], wmax[1]),
                rand_range(rng, wmin[2], wmax[2]),
            ];
            [c[0] + rel[0] * s_s2[1], c[1] + rel[1] * s_s2[2], c[2] + rel[2] * s_s2[0]]
        } else {
            pos
        };

        // Optional C_INIT_PositionPlaceOnGround (snaps particle to hero ground plane)
        let pos = if let Some((offset_y, set_normal)) = self.place_on_ground {
            if set_normal {
                normal = Some([0.0, 1.0, 0.0]);
            }
            [pos[0], self.cps.pos(0)[1] + offset_y, pos[2]]
        } else {
            pos
        };

        // Optional C_INIT_NormalAlignToCP
        if normal.is_none() {
            if let Some(ncp) = self.normal_align_cp {
                let mat = self.cps.mat(ncp);
                normal = Some(normalize(transform_dir(&mat, [0.0, 0.0, 1.0])));
            }
        }

        let spawn_idx = self.spawn_count;
        self.spawn_count = self.spawn_count.wrapping_add(1);

        let mut lifetime = self
            .life_range
            .map(|(a, b)| rand_range(rng, a, b))
            .unwrap_or(self.const_life)
            .max(0.05);
        let mut base_radius = (self
            .creation_noise_radius
            .map(|(a, b, sc)| {
                let n = 0.5 + 0.5 * value_noise4(self.elapsed * sc, 0.0, 0.0, 0.0, 17);
                a + (b - a) * n.clamp(0.0, 1.0)
            })
            .or_else(|| self.radius_range.map(|(a, b)| rand_range(rng, a, b)))
            .unwrap_or(self.const_radius)
            * self.radius_scale_init)
            .max(0.001);
        let mut base_alpha = inherited_alpha.unwrap_or_else(|| {
            self.alpha_range
                .map(|(a, b)| rand_range(rng, a, b))
                .unwrap_or(self.const_alpha)
        }) * self.alpha_scale_init;

        if let Some((cp, scale_mode)) = self.snapshot_radius_cp {
            if let Some(snap) = self.cps.snapshots.get(&cp) {
                if !snap.radii.is_empty() {
                    let idx = snapshot_index.unwrap_or(spawn_idx) % snap.radii.len();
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
        // These initializers sample the particle's creation index or an earlier
        // particle attribute (e.g. snapshot radius), not the inactive literal field.
        for (field, scale_mode, input) in &self.init_float_inputs {
            let raw = match input.source {
                FloatInputSource::ParticleNumberNormalized => {
                    (spawn_idx as f32 / self.emit_norm_count.saturating_sub(1).max(1) as f32).clamp(0.0, 1.0)
                }
                FloatInputSource::ParticleNumber => spawn_idx as f32,
                FloatInputSource::ParticleFloat(attr) => match attr {
                    1 => lifetime,
                    3 => base_radius / S2_SCALE,
                    7 => base_alpha,
                    10 => trail_len_override.unwrap_or(self.trail_len_range.0),
                    _ => 1.0,
                },
                _ => (self.elapsed - self.start_delay).max(0.0),
            };
            let value = input.map.apply(raw);
            match field {
                1 => lifetime = if *scale_mode { lifetime * value } else { value }.max(0.05),
                3 => base_radius = if *scale_mode { base_radius * value } else { value * S2_SCALE }.max(0.001),
                7 => base_alpha = if *scale_mode { base_alpha * value } else { value },
                10 => {
                    let cur = trail_len_override.unwrap_or(self.trail_len_range.0);
                    trail_len_override = Some(if *scale_mode { cur * value } else { value }.clamp(0.01, 10.0));
                }
                _ => {}
            }
        }

        let mut base_color = if let Some((c0, c1)) = self.color_ranges.last() {
            let t = rand01(rng);
            [
                c0[0] + (c1[0] - c0[0]) * t,
                c0[1] + (c1[1] - c0[1]) * t,
                c0[2] + (c1[2] - c0[2]) * t,
            ]
        } else {
            self.const_color
        };

        // `C_INIT_DistanceToCPInit` (writes temp scalar field 18, alpha field 7, or radius field 3).
        let mut field18 = 0.0f32;
        for op in &self.init_dist_ops {
            let d = len3(sub(pos, self.cps.pos(op.cp)));
            let t = if (op.in_max - op.in_min).abs() < 1e-5 {
                if d >= op.in_min { 1.0 } else { 0.0 }
            } else {
                ((d - op.in_min) / (op.in_max - op.in_min)).clamp(0.0, 1.0)
            };
            let val = op.out_min + (op.out_max - op.out_min) * t;
            match op.field {
                18 => field18 = if op.scale_mode { field18 * val } else { val },
                7 => base_alpha = if op.scale_mode { base_alpha * val } else { val },
                3 => base_radius = if op.scale_mode { base_radius * val } else { val * S2_SCALE },
                _ => {}
            }
        }

        // `C_INIT_RemapScalarToVector` (e.g. PA Arcana blade gradient field 18 -> RGB field 6).
        for op in &self.init_remap_vec_ops {
            if op.field_out == 6 {
                let src = match op.field_in {
                    18 => field18,
                    7 => base_alpha,
                    3 => base_radius / S2_SCALE,
                    _ => field18,
                };
                let t = if (op.in_max - op.in_min).abs() < 1e-5 {
                    if src >= op.in_min { 1.0 } else { 0.0 }
                } else {
                    ((src - op.in_min) / (op.in_max - op.in_min)).clamp(0.0, 1.0)
                };
                for k in 0..3 {
                    let mapped = op.out_min[k] + (op.out_max[k] - op.out_min[k]) * t;
                    base_color[k] = if op.scale_mode {
                        base_color[k] * mapped
                    } else {
                        mapped
                    };
                }
            }
        }

        // `C_INIT_RemapParticleCountToScalar` (e.g. `pa_arcana_elder_rope_fume` ramp).
        for op in &self.init_count_ops {
            let t = if op.in_max <= op.in_min {
                if spawn_idx >= op.in_min { 1.0 } else { 0.0 }
            } else {
                ((spawn_idx.saturating_sub(op.in_min)) as f32 / (op.in_max - op.in_min) as f32).clamp(0.0, 1.0)
            };
            let val = op.out_min + (op.out_max - op.out_min) * t;
            match op.field {
                3 => base_radius = if op.scale_mode { base_radius * val } else { val * S2_SCALE },
                7 => base_alpha = if op.scale_mode { base_alpha * val } else { val },
                _ => {}
            }
        }

        // Source 2 packs vertex RGBA into RGBA8 UNORM (`decompile_2726.c` & `decompile_2652.c`),
        // clamping color channels to `[0.0, 1.0]` before sRGB -> Linear in the vertex shader.
        base_color = [
            base_color[0].clamp(0.0, 1.0),
            base_color[1].clamp(0.0, 1.0),
            base_color[2].clamp(0.0, 1.0),
        ];
        base_alpha = base_alpha.clamp(0.0, 1.0);
        base_radius = base_radius.max(0.001);

        if let Some(gem) = self.gem_tint {
            // Source 2 C_INIT/C_OP_RemapCPtoVector(CP 15 -> field 6) replaces particle RGB
            // directly with the prismatic gem colour at full intensity.
            base_color = gem;
        }

        let roll = rand_range(rng, self.roll_range.0, self.roll_range.1);
        let roll_speed = rand_range(rng, self.roll_speed_range.0, self.roll_speed_range.1);
        let trail_len = trail_len_override.unwrap_or_else(|| {
            rand_range(rng, self.trail_len_range.0, self.trail_len_range.1) * self.trail_len_scale_init
        });
        let trail_vec = [
            rand_range(rng, self.trail_vec_min[0], self.trail_vec_max[0]),
            rand_range(rng, self.trail_vec_min[1], self.trail_vec_max[1]),
            rand_range(rng, self.trail_vec_min[2], self.trail_vec_max[2]),
        ];

        let sequence = if self.sequence_range.1 > self.sequence_range.0 {
            self.sequence_range.0 + (rand01(rng) * (self.sequence_range.1.saturating_sub(self.sequence_range.0).saturating_add(1)) as f32).floor() as i32
        } else { self.sequence_range.0 };
        if self.rigid_lock_pos && !matches!(self.spawn_shape, SpawnShape::Snapshot { skinned: false, .. }) {
            if let Some(cp) = self.rigid_attach_cp {
                let mat = self.cps.mat(cp);
                let d = [pos[0] - mat[12], pos[1] - mat[13], pos[2] - mat[14]];
                let c0 = [mat[0], mat[1], mat[2]];
                let c1 = [mat[4], mat[5], mat[6]];
                let c2 = [mat[8], mat[9], mat[10]];
                let l0 = (c0[0] * c0[0] + c0[1] * c0[1] + c0[2] * c0[2]).max(1e-8);
                let l1 = (c1[0] * c1[0] + c1[1] * c1[1] + c1[2] * c1[2]).max(1e-8);
                let l2 = (c2[0] * c2[0] + c2[1] * c2[1] + c2[2] * c2[2]).max(1e-8);
                local_offset = [
                    (d[0] * c0[0] + d[1] * c0[1] + d[2] * c0[2]) / l0,
                    (d[0] * c1[0] + d[1] * c1[1] + d[2] * c1[2]) / l1,
                    (d[0] * c2[0] + d[1] * c2[1] + d[2] * c2[2]) / l2,
                ];
            }
        }

        Some(Particle {
            snapshot_index,
            sequence,
            pos,
            prev_pos: pos,
            normal,
            trail_vec,
            local_offset,
            vel,
            age: 0.0,
            lifetime,
            base_radius,
            radius: base_radius,
            base_color,
            color: base_color,
            base_alpha,
            osc_alpha: base_alpha,
            alpha: base_alpha,
            base_roll: roll,
            roll,
            roll_speed,
            trail_len,
            seed: rand01(rng),
        })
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

