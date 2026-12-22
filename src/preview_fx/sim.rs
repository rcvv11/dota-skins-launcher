use super::*;

mod spawn;

struct LockDelta {
    delta: Mat4,
    translation: [f32; 3],
    cp_pos: [f32; 3],
    rotation: bool,
    start: f32,
    end: f32,
    previous_scale: f32,
    jump: bool,
    range: f32,
}

fn remap_unit(value: f32, in_min: f32, in_max: f32) -> f32 {
    let denom = in_max - in_min;
    if denom.abs() < 1e-5 {
        if value >= in_min {
            1.0
        } else {
            0.0
        }
    } else {
        ((value - in_min) / denom).clamp(0.0, 1.0)
    }
}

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
        let lock_deltas = self.compute_lock_deltas();

        // 1. Emit new particles.
        let room = self
            .max_particles
            .saturating_sub(self.particles.len())
            .min(budget);
        let requires_parent = matches!(self.spawn.spawn_shape, SpawnShape::ParentParticles);
        let can_spawn = room > 0 && (!requires_parent || !parent_pts.is_empty());
        let to_spawn = self.compute_emit_count(dt, can_spawn);
        for _ in 0..to_spawn.min(room) {
            if let Some(p) = self.spawn_one(parent_pts, rng) {
                self.particles.push(p);
            }
        }

        // 2. Integrate & update particles.
        // Exact Source 2 `C_OP_BasicMovement` 30 Hz Verlet drag:
        //   drag_factor = exp((ln(1 - drag) / (1/30)) * dt) = (1 - drag)^(30 * dt)
        let drag_factor = (1.0 - self.motion.drag.clamp(0.0, 0.999_999)).powf(30.0 * dt);
        let mut particles = std::mem::take(&mut self.particles);
        particles.retain_mut(|p| self.step_particle(p, dt, time, drag_factor, &lock_deltas, rng));
        self.particles = particles;
    }

    fn compute_lock_deltas(&mut self) -> Vec<LockDelta> {
        if self.position_locks.is_empty() {
            return Vec::new();
        }
        self.position_locks
            .iter_mut()
            .map(|lock| {
                let current = self.cps.mat(lock.cp);
                let previous = lock.previous.replace(current).unwrap_or(current);
                let cp_pos = [current[12], current[13], current[14]];
                let translation = sub(cp_pos, [previous[12], previous[13], previous[14]]);
                LockDelta {
                    delta: mul(&current, &inverse_attachment(previous)),
                    translation,
                    cp_pos,
                    rotation: lock.rotation,
                    start: lock.start,
                    end: lock.end,
                    previous_scale: lock.previous_scale,
                    jump: lock.jump > 0.0 && len3(translation) > lock.jump,
                    range: lock.range,
                }
            })
            .collect()
    }

    fn compute_emit_count(&mut self, dt: f32, can_spawn: bool) -> usize {
        let age = self.elapsed - self.start_delay;
        let current_len = self.particles.len();
        let mut to_spawn = 0usize;
        for em in &mut self.emitters {
            match em {
                EmitMode::Continuous {
                    rate,
                    start,
                    duration,
                    acc,
                } => {
                    let end = if *duration > 0.0 {
                        *start + *duration
                    } else {
                        f32::INFINITY
                    };
                    let active_dt = (age.min(end) - (age - dt).max(*start)).max(0.0);
                    if active_dt > 0.0 {
                        *acc += *rate * active_dt;
                        let n = acc.floor() as usize;
                        *acc -= n as f32;
                        to_spawn += n;
                    }
                }
                EmitMode::Instantaneous {
                    count,
                    start,
                    emitted,
                } => {
                    if !*emitted && age >= *start && (*count == 0 || can_spawn) {
                        *emitted = true;
                        to_spawn += *count;
                    }
                }
                EmitMode::Maintain { target, start } => {
                    if age >= *start {
                        to_spawn += target.saturating_sub(current_len);
                    }
                }
            }
        }
        to_spawn
    }

    fn step_particle(
        &self,
        p: &mut Particle,
        dt: f32,
        time: f32,
        drag_factor: f32,
        lock_deltas: &[LockDelta],
        rng: &mut u64,
    ) -> bool {
        p.age += dt;
        if self.motion.decay && p.age >= p.lifetime {
            return false;
        }
        let frac = (p.age / p.lifetime).clamp(0.0, 1.0);
        p.prev_pos = p.pos;
        apply_lock_deltas(p, frac, lock_deltas);
        self.integrate_motion(p, dt, time, drag_factor, rng);
        if self.is_distance_culled(p.pos) {
            return false;
        }
        p.roll += (p.roll_speed + self.motion.spin_rate) * dt;
        let (noise_alpha, alpha_alt) = self.update_radius_and_noise(p, dt, time, frac);
        if !self.update_alpha(p, dt, time, frac, noise_alpha, alpha_alt) {
            return false;
        }
        self.update_color(p, time, frac);
        true
    }

    fn integrate_motion(
        &self,
        p: &mut Particle,
        dt: f32,
        time: f32,
        drag_factor: f32,
        rng: &mut u64,
    ) {
        if self.motion.rigid_lock_pos {
            if let Some(cp) = self.motion.rigid_attach_cp {
                let mat = self.cps.mat(cp);
                let mut pos = transform_point(&mat, p.local_offset);
                if self.motion.set_to_cp_offset != [0.0; 3] {
                    let off = if self.motion.set_to_cp_local {
                        transform_dir(
                            &mat,
                            [
                                self.motion.set_to_cp_offset[0] * S2_SCALE,
                                self.motion.set_to_cp_offset[1] * S2_SCALE,
                                self.motion.set_to_cp_offset[2] * S2_SCALE,
                            ],
                        )
                    } else {
                        s2_world_to_gltf(self.motion.set_to_cp_offset)
                    };
                    for k in 0..3 {
                        pos[k] += off[k];
                    }
                }
                p.pos = pos;
            }
            return;
        }

        if self.motion.has_basic_movement {
            self.step_basic_movement(p, dt, drag_factor, rng);
        }

        if !self.motion.vector_noises.is_empty() {
            let pos_s2 = [
                p.pos[2] / S2_SCALE,
                p.pos[0] / S2_SCALE,
                p.pos[1] / S2_SCALE,
            ];
            for vn in &self.motion.vector_noises {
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

        for &(amp, freq) in &self.motion.osc_vecs {
            let ph = (time * freq + p.seed) * std::f32::consts::TAU;
            p.pos[0] += ph.sin() * amp[0] * dt * 2.0;
            p.pos[1] += (ph * 0.8 + 1.1).cos() * amp[1] * dt * 2.0;
            p.pos[2] += (ph * 1.2 + 2.3).sin() * amp[2] * dt * 2.0;
        }

        for &(cp, axis, rate) in &self.motion.rotate_arounds {
            let center = self.cps.pos(cp);
            let rel = sub(p.pos, center);
            let rot = rotate_around_axis(rel, axis, rate * dt);
            p.pos = [center[0] + rot[0], center[1] + rot[1], center[2] + rot[2]];
        }

        for &(cp, dmin, dmax) in &self.motion.constrain_dists {
            let center = self.cps.pos(cp);
            let rel = sub(p.pos, center);
            let d = len3(rel);
            if d > 1e-5 && (d > dmax || d < dmin) {
                let s = if d > dmax { dmax / d } else { dmin / d };
                p.pos = [
                    center[0] + rel[0] * s,
                    center[1] + rel[1] * s,
                    center[2] + rel[2] * s,
                ];
            }
        }
    }

    fn step_basic_movement(&self, p: &mut Particle, dt: f32, drag_factor: f32, rng: &mut u64) {
        for k in 0..3 {
            p.vel[k] = (p.vel[k] + (self.motion.gravity[k] + self.motion.local_accel[k]) * dt)
                * drag_factor;
        }
        for &(fmin, fmax) in &self.motion.random_forces {
            for k in 0..3 {
                p.vel[k] += rand_range(rng, fmin[k], fmax[k]) * dt;
            }
        }
        for &(cp, axis, force) in &self.motion.twist_axes {
            let rel = sub(p.pos, self.cps.pos(cp));
            let tang = cross(axis, rel);
            let tlen = len3(tang);
            if tlen > 1e-4 {
                let f = force * dt / tlen;
                for k in 0..3 {
                    p.vel[k] += tang[k] * f;
                }
            }
        }
        for &(cp, force, falloff) in &self.motion.attract_cps {
            let to = sub(self.cps.pos(cp), p.pos);
            let dist = len3(to);
            if dist > 1e-4 {
                let accel = if falloff <= 0.01 {
                    force * dt
                } else {
                    force * dt / (1.0 + dist.powf(falloff))
                };
                for k in 0..3 {
                    p.vel[k] += to[k] / dist * accel;
                }
                if force > 0.0 && dist < 0.08 {
                    for v in &mut p.vel {
                        *v *= 0.65;
                    }
                }
            }
        }
        if let Some(max_v) = self.motion.max_velocity {
            let vlen = len3(p.vel);
            if vlen > max_v {
                let s = max_v / vlen;
                for v in &mut p.vel {
                    *v *= s;
                }
            }
        }
        for k in 0..3 {
            p.pos[k] += p.vel[k] * dt;
        }
    }

    fn is_distance_culled(&self, pos: [f32; 3]) -> bool {
        self.motion
            .distance_culls
            .iter()
            .any(|&(cp, max_d, inside)| {
                let d = len3(sub(pos, self.cps.pos(cp)));
                (inside && d < max_d) || (!inside && d > max_d)
            })
    }

    fn update_radius_and_noise(
        &self,
        p: &mut Particle,
        dt: f32,
        time: f32,
        frac: f32,
    ) -> (Option<f32>, f32) {
        let mut r = p.base_radius;
        for ri in &self.visual.radius_interps {
            if frac >= ri.start_t {
                let u = ((frac - ri.start_t) / (ri.end_t - ri.start_t).max(1e-5)).clamp(0.0, 1.0);
                let shaped = if ri.ease_in_out {
                    u * u * (3.0 - 2.0 * u)
                } else if (ri.bias - 0.5).abs() > 1e-4 {
                    schlick_bias(u, ri.bias)
                } else {
                    u
                };
                r = p.base_radius * (ri.start_s + (ri.end_s - ri.start_s) * shaped);
            }
        }
        for sfc in &self.visual.set_float_curves {
            if sfc.field == 3 {
                let v = sfc.value(p, frac);
                r = if sfc.scale_mode {
                    p.base_radius * v.max(0.0)
                } else {
                    (v * S2_SCALE).max(0.0005)
                };
            } else if sfc.field == 4 {
                p.roll = sfc.value(p, frac).to_radians();
            }
        }
        for rs in &self.visual.ramp_scalars {
            let t_cur = if rs.proportional { frac } else { p.age };
            if t_cur < rs.start_t {
                continue;
            }
            let h = ((p.seed * 37.719 + rs.field as f32).sin() * 43_758.547)
                .fract()
                .abs();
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
        for ls in &self.visual.lerp_scalars {
            if frac >= ls.start_t {
                let u = ((frac - ls.start_t) / (ls.end_t - ls.start_t).max(1e-5)).clamp(0.0, 1.0);
                if ls.field == 3 {
                    r = r + (ls.output - r) * u;
                } else if ls.field == 4 {
                    p.roll = p.base_roll + (ls.output - p.base_roll) * u;
                }
            }
        }
        for &(amp, freq) in &self.visual.osc_radii {
            r *= 1.0 + amp * ((time * freq + p.seed) * std::f32::consts::TAU).sin();
        }

        let mut noise_alpha: Option<f32> = None;
        let mut alpha_alt = 1.0f32;
        if !self.visual.scalar_noises.is_empty() {
            let pos_s2 = [
                p.pos[2] / S2_SCALE,
                p.pos[0] / S2_SCALE,
                p.pos[1] / S2_SCALE,
            ];
            for (ni, sn) in self.visual.scalar_noises.iter().enumerate() {
                let pt = time * (sn.scale * 12.0).clamp(0.4, 3.0) + p.seed * 17.3;
                let n = value_noise4(
                    pos_s2[0] * sn.scale + p.seed * 7.1,
                    pos_s2[1] * sn.scale,
                    pos_s2[2] * sn.scale,
                    pt,
                    101 + ni as u32,
                );
                let val = sn.out_min + (sn.out_max - sn.out_min) * (n * 0.75 + 0.5).clamp(0.0, 1.0);
                match sn.field {
                    3 => r = if sn.additive { r + val } else { val },
                    4 => p.roll = if sn.additive { p.roll + val * dt } else { val },
                    7 => {
                        noise_alpha = Some(if sn.additive {
                            noise_alpha.unwrap_or(p.base_alpha) + val
                        } else {
                            val
                        });
                    }
                    16 => alpha_alt *= val.clamp(0.0, 1.0),
                    _ => {}
                }
            }
        }

        if let Some((lo, hi)) = self.visual.clamp_radius {
            r = r.clamp(lo, hi);
        }
        p.radius = r.max(0.0005);
        (noise_alpha, alpha_alt)
    }

    fn update_alpha(
        &self,
        p: &mut Particle,
        dt: f32,
        time: f32,
        frac: f32,
        noise_alpha: Option<f32>,
        mut alpha_alt: f32,
    ) -> bool {
        let mut a = if let Some(oa) = self.visual.osc_alpha {
            let h1 = ((p.seed * 12.9898).sin() * 43_758.547).fract().abs();
            let h2 = ((p.seed * 78.233).sin() * 43_758.547).fract().abs();
            let rate = oa.rate_min + (oa.rate_max - oa.rate_min) * h1;
            let freq = oa.freq_min + (oa.freq_max - oa.freq_min) * h2;
            let phase = p.seed * std::f32::consts::TAU;
            let wave =
                ((time * freq * oa.osc_mult + oa.osc_add) * std::f32::consts::PI + phase).sin();
            p.osc_alpha += rate * wave * dt;
            if let Some((lo, hi)) = self.visual.clamp_alpha {
                p.osc_alpha = p.osc_alpha.clamp(lo, hi);
            } else {
                p.osc_alpha = p.osc_alpha.clamp(-5.0, 1.0);
            }
            p.osc_alpha.clamp(0.0, 1.0)
        } else {
            noise_alpha.unwrap_or(p.base_alpha)
        };
        for sfc in &self.visual.set_float_curves {
            if sfc.field == 7 {
                let v = sfc.value(p, frac);
                a = if sfc.scale_mode { p.base_alpha * v } else { v };
            } else if sfc.field == 16 {
                alpha_alt *= sfc.value(p, frac).clamp(0.0, 1.0);
            }
        }
        for rs in &self.visual.ramp_scalars {
            let t_cur = if rs.proportional { frac } else { p.age };
            if t_cur >= rs.start_t && (rs.field == 7 || rs.field == 16) {
                let h = ((p.seed * 37.719 + rs.field as f32).sin() * 43_758.547)
                    .fract()
                    .abs();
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
        for ls in &self.visual.lerp_scalars {
            if frac >= ls.start_t && (ls.field == 7 || ls.field == 16) {
                let u = ((frac - ls.start_t) / (ls.end_t - ls.start_t).max(1e-5)).clamp(0.0, 1.0);
                if ls.field == 7 {
                    a = a + (ls.output - a) * u;
                } else {
                    alpha_alt = alpha_alt + (ls.output - alpha_alt) * u;
                }
            }
        }
        if self.visual.fade_in_end > 0.0 && frac < self.visual.fade_in_end {
            a *= (frac / self.visual.fade_in_end).clamp(0.0, 1.0);
        }
        if self.visual.fade_out_start < 1.0 && frac > self.visual.fade_out_start {
            a *= (1.0 - (frac - self.visual.fade_out_start) / (1.0 - self.visual.fade_out_start))
                .clamp(0.0, 1.0);
        }
        for &(cp, in_min, in_max, out_min, out_max, scale) in &self.visual.distance_alphas {
            let d = len3(sub(p.pos, self.cps.pos(cp)));
            let t = remap_unit(d, in_min, in_max);
            let mapped = (out_min + (out_max - out_min) * t).clamp(0.0, 1.0);
            a = if scale { a * mapped } else { a.min(mapped) };
        }
        if self.visual.osc_alpha.is_none() {
            if let Some((lo, hi)) = self.visual.clamp_alpha {
                a = a.clamp(lo, hi);
            }
        }
        p.alpha = (a * alpha_alt).clamp(0.0, 1.0);
        !self
            .visual
            .alpha_decay_min
            .is_some_and(|min_a| p.age > 0.08 && p.alpha < min_a)
    }

    fn update_color(&self, p: &mut Particle, time: f32, frac: f32) {
        if let Some(cg) = &self.visual.color_gradient {
            let t_grad = if cg.use_age_norm {
                frac
            } else {
                1.0 - (2.0 * (time * 0.5).fract() - 1.0).abs()
            };
            let mut col = eval_color_gradient(&cg.stops, t_grad);
            if let Some(gem) = self.spawn.gem_tint {
                let lum = (0.299 * col[0] + 0.587 * col[1] + 0.114 * col[2]).clamp(0.0, 1.0);
                let w = 0.72 + 0.28 * lum;
                col = [gem[0] * w, gem[1] * w, gem[2] * w];
            }
            p.color = col;
        } else if !self.visual.color_fades.is_empty() {
            let mut cur = p.base_color;
            for &(target, st_t, en_t) in &self.visual.color_fades {
                let u = remap_unit(frac, st_t, en_t);
                if let Some(gem) = self.spawn.gem_tint {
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
    }
}

fn apply_lock_deltas(p: &mut Particle, frac: f32, lock_deltas: &[LockDelta]) {
    for lock in lock_deltas {
        if lock.range > 0.0 && !lock.jump && len3(sub(p.pos, lock.cp_pos)) > lock.range {
            continue;
        }
        let weight = if lock.jump || lock.start >= 1.0 {
            1.0
        } else {
            1.0 - ((frac - lock.start) / (lock.end - lock.start).max(0.00001)).clamp(0.0, 1.0)
        };
        let moved = if lock.rotation {
            sub(transform_point(&lock.delta, p.pos), p.pos)
        } else {
            lock.translation
        };
        for k in 0..3 {
            p.pos[k] += moved[k] * weight;
            p.prev_pos[k] += moved[k] * weight * lock.previous_scale;
        }
    }
}
