use super::snapshot::skin_snapshot;
use super::*;

pub(super) fn parse_initializer(
    init: &Kv3,
    first_wins: bool,
    cps: &CpBank,
    rig: &ModelRig,
    item_key: Option<&str>,
    st: &mut EmitterState,
) {
    let mut rng = 12345u64;
    let class = init.get("_class").and_then(Kv3::as_str).unwrap_or("");
    parse_init_spawn_shape(class, init, cps, rig, item_key, &mut rng, st);
    parse_init_position_and_vel(class, init, st);
    parse_init_scalars_and_vecs(class, init, cps, first_wins, st);
    parse_init_remaps(class, init, cps, &mut rng, st);
}

fn parse_init_spawn_shape(
    class: &str,
    init: &Kv3,
    cps: &CpBank,
    rig: &ModelRig,
    item_key: Option<&str>,
    rng: &mut u64,
    st: &mut EmitterState,
) {
    match class {
        "C_INIT_InitFromCPSnapshot" | "C_INIT_InitSkinnedPositionFromCPSnapshot" => {
            let attr = init
                .get("m_nAttributeToRead")
                .and_then(Kv3::as_i32)
                .unwrap_or(0);
            let cp = init
                .get("m_nSnapshotControlPointNumber")
                .or_else(|| init.get("m_nControlPointNumber"))
                .and_then(Kv3::as_i32)
                .unwrap_or(6)
                .clamp(0, 63) as usize;
            if attr == 3 {
                let write_attr = init
                    .get("m_nAttributeToWrite")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(3);
                if write_attr == 3 && cps.snapshots.get(&cp).is_some_and(|s| !s.radii.is_empty()) {
                    let scale_mode = init
                        .get("m_nSetMethod")
                        .and_then(Kv3::as_str)
                        .is_some_and(|s| s.contains("SCALE"));
                    st.spawn.snapshot_radius_cp = Some((cp, scale_mode));
                }
                return;
            }
            if attr != 0 {
                return;
            }
            let local_cp = init
                .get("m_nLocalSpaceCP")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let skinned = class == "C_INIT_InitSkinnedPositionFromCPSnapshot";
            // Source 2's skinned snapshot defaults factory (FUN_180173560,
            // deserialize FUN_180172e00) initializes m_bRandom at +0x1f0 to 0.
            // Rigid glow/rope snapshots must visit each authored point once.
            let random = init
                .get("m_bRandom")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            if let Some(snap) = cps.snapshots.get(&cp) {
                let (pts, norms) = skin_snapshot(snap, rig, item_key, skinned);
                st.spawn.spawn_shape = SpawnShape::Snapshot {
                    binding: skinned.then(|| {
                        Box::new(SnapshotBinding {
                            source: snap.clone(),
                            item_key: item_key.map(str::to_owned),
                        })
                    }),
                    local_cp,
                    skinned,
                    random,
                    points: pts,
                    normals: norms,
                };
            }
        }
        "C_INIT_CreateWithinSphere" | "C_INIT_CreateWithinSphereTransform" => {
            let cp = transform_cp(init, "m_nControlPointNumber");
            let r_min = init
                .get("m_fRadiusMin")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let r_max = init
                .get("m_fRadiusMax")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let s_min = init
                .get("m_fSpeedMin")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let s_max = init
                .get("m_fSpeedMax")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let lmin_s2 = init
                .get("m_LocalCoordinateSystemSpeedMin")
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let lmax_s2 = init
                .get("m_LocalCoordinateSystemSpeedMax")
                .and_then(Kv3::as_vec3)
                .unwrap_or(lmin_s2);
            let local_vel_min = [
                lmin_s2[0] * S2_SCALE,
                lmin_s2[1] * S2_SCALE,
                lmin_s2[2] * S2_SCALE,
            ];
            let local_vel_max = [
                lmax_s2[0] * S2_SCALE,
                lmax_s2[1] * S2_SCALE,
                lmax_s2[2] * S2_SCALE,
            ];
            let dist_bias = init
                .get("m_vecDistanceBias")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0, 1.0, 1.0]);
            st.spawn.spawn_shape = SpawnShape::Sphere {
                cp,
                r_min: r_min.min(r_max),
                r_max: r_max.max(r_min),
                speed_min: s_min,
                speed_max: s_max,
                local_vel_min,
                local_vel_max,
                dist_bias,
            };
        }
        "C_INIT_RingWave" => {
            let cp = transform_cp(init, "m_nControlPointNumber");
            let r_init = init
                .get("m_flInitialRadius")
                .map(|v| eval_float(v, cps, rng, 10.0))
                .unwrap_or(10.0)
                * S2_SCALE;
            let thick = init
                .get("m_flThickness")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                .abs()
                * S2_SCALE;
            let s_min = init
                .get("m_flInitialSpeedMin")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let s_max = init
                .get("m_flInitialSpeedMax")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let ppo = init
                .get("m_flParticlesPerOrbit")
                .map(|v| eval_float(v, cps, rng, 16.0))
                .unwrap_or(16.0)
                .max(3.0);
            let even_dist = init
                .get("m_bEvenDistribution")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            st.spawn.spawn_shape = SpawnShape::RingWave {
                cp,
                r_min: (r_init - thick * 0.5).max(0.0),
                r_max: (r_init + thick * 0.5).max(0.0),
                speed_min: s_min,
                speed_max: s_max,
                particles_per_orbit: ppo,
                even_dist,
            };
        }
        "C_INIT_CreateWithinBox" => {
            let cp = init
                .get("m_nControlPointNumber")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let min = init
                .get("m_vecMin")
                .and_then(Kv3::as_vec3)
                .unwrap_or([-10.0; 3]);
            let max = init
                .get("m_vecMax")
                .and_then(Kv3::as_vec3)
                .unwrap_or([10.0; 3]);
            let a = s2_world_to_gltf(min);
            let b = s2_world_to_gltf(max);
            st.spawn.spawn_shape = SpawnShape::Box {
                cp,
                min: [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])],
                max: [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])],
            };
        }
        "C_INIT_CreateOnModel" | "C_INIT_CreateOnModelAtHeight" => {
            // If hitbox set names a body part like "hands" or "head", narrow sample points around those bones.
            let set = init
                .get("m_HitboxSetName")
                .and_then(Kv3::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if !set.is_empty() && set != "default" {
                let mut filtered = Vec::new();
                for (bname, mat) in &rig.hero_bones {
                    let hit = (set.contains("hand")
                        && (bname.contains("wrist")
                            || bname.contains("hand")
                            || bname.contains("thumb")
                            || bname.contains("weapon")))
                        || (set.contains("head")
                            && (bname.contains("head") || bname.contains("neck")))
                        || (set.contains("feet")
                            && (bname.contains("ankle")
                                || bname.contains("toe")
                                || bname.contains("foot")
                                || bname.contains("leg3")
                                || bname.contains("leg2")));
                    if hit {
                        filtered.push([mat[12], mat[13], mat[14]]);
                    }
                }
                if filtered.is_empty() && set.contains("feet") {
                    let min_y = rig
                        .hero_bones
                        .values()
                        .map(|m| m[13])
                        .fold(f32::MAX, f32::min);
                    if min_y.is_finite() {
                        for mat in rig.hero_bones.values() {
                            if mat[13] <= min_y + 0.35 {
                                filtered.push([mat[12], mat[13], mat[14]]);
                            }
                        }
                    }
                }
                if !filtered.is_empty() {
                    st.model_points = filtered;
                }
            }
            st.spawn.spawn_shape = SpawnShape::ModelSurface;
        }
        "C_INIT_CreateFromParentParticles" => {
            st.create_from_parent = true;
            st.spawn.spawn_shape = SpawnShape::ParentParticles;
        }
        "C_INIT_CreateSequentialPath" | "C_INIT_CreateSequentialPathV2" => {
            let start_cp = init
                .get("m_PathParams")
                .and_then(|p| p.get("m_nStartControlPointNumber"))
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let end_cp = init
                .get("m_PathParams")
                .and_then(|p| p.get("m_nEndControlPointNumber"))
                .and_then(Kv3::as_i32)
                .unwrap_or(1)
                .clamp(0, 63) as usize;
            let count = init
                .get("m_flNumToAssign")
                .map(|v| eval_float(v, cps, rng, st.max_particles as f32).round() as usize)
                .unwrap_or(st.max_particles)
                .clamp(2, MAX_EMITTER_PARTICLES);
            st.spawn.spawn_shape = SpawnShape::SequentialPath {
                start_cp,
                end_cp,
                count,
            };
        }
        _ => {}
    }
}

fn parse_init_position_and_vel(class: &str, init: &Kv3, st: &mut EmitterState) {
    match class {
        "C_INIT_PositionOffset" => {
            let min = init
                .get("m_OffsetMin")
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let max = init
                .get("m_OffsetMax")
                .and_then(Kv3::as_vec3)
                .unwrap_or(min);
            st.spawn.pos_offset_min = min;
            st.spawn.pos_offset_max = max;
            st.spawn.pos_offset_local = init
                .get("m_bLocalCoords")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            st.spawn.pos_offset_cp = transform_cp(init, "m_nControlPointNumber");
        }
        "C_INIT_PositionWarp" => {
            let cp = init
                .get("m_nControlPointNumber")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let wmin = init
                .get("m_vecWarpMin")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0, 1.0, 1.0]);
            let wmax = init
                .get("m_vecWarpMax")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0, 1.0, 1.0]);
            if wmin != [1.0, 1.0, 1.0] || wmax != [1.0, 1.0, 1.0] {
                st.spawn.pos_warp = Some((cp, wmin, wmax));
            }
        }
        "C_INIT_PositionPlaceOnGround" => {
            let offset_y = init.get("m_flOffset").and_then(Kv3::as_f32).unwrap_or(0.0) * S2_SCALE;
            let set_normal = init
                .get("m_bSetNormal")
                .and_then(Kv3::as_bool)
                .unwrap_or(false);
            st.spawn.place_on_ground = Some((offset_y, set_normal));
        }
        "C_INIT_NormalAlignToCP" => {
            st.spawn.normal_align_cp = Some(transform_cp(init, "m_nControlPointNumber"));
        }
        "C_INIT_InitialVelocityNoise" | "C_INIT_RandomVelocity" | "C_INIT_VelocityRandom" => {
            let min = init
                .get("m_vecOutputMin")
                .or_else(|| init.get("m_LocalCoordinateSystemSpeedMin"))
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let max = init
                .get("m_vecOutputMax")
                .or_else(|| init.get("m_LocalCoordinateSystemSpeedMax"))
                .and_then(Kv3::as_vec3)
                .unwrap_or(min);
            st.spawn.vel_min = s2_world_to_gltf(min);
            st.spawn.vel_max = s2_world_to_gltf(max);
            for k in 0..3 {
                if st.spawn.vel_min[k] > st.spawn.vel_max[k] {
                    std::mem::swap(&mut st.spawn.vel_min[k], &mut st.spawn.vel_max[k]);
                }
            }
        }
        "C_INIT_RandomColor" => {
            let cmin = init.get("m_ColorMin").and_then(Kv3::as_color);
            let cmax = init.get("m_ColorMax").and_then(Kv3::as_color);
            let a = cmin.unwrap_or([
                st.defaults.const_color[0],
                st.defaults.const_color[1],
                st.defaults.const_color[2],
                st.defaults.const_alpha,
            ]);
            let b = cmax.unwrap_or(a);
            // In Source 2, C_INIT_RandomColor writes RGB (field 6) only, never alpha (field 7).
            st.spawn
                .color_ranges
                .push(([a[0], a[1], a[2]], [b[0], b[1], b[2]]));
        }
        "C_INIT_CreationNoise" => {
            let field = init
                .get("m_nFieldOutput")
                .and_then(Kv3::as_i32)
                .unwrap_or(3);
            if field == 3 {
                let lo = init
                    .get("m_flOutputMin")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(8.0)
                    * S2_SCALE;
                let hi = init
                    .get("m_flOutputMax")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(14.0)
                    * S2_SCALE;
                let scale = init
                    .get("m_flNoiseScale")
                    .and_then(Kv3::as_f32)
                    .unwrap_or(0.5)
                    .abs()
                    .max(1e-3);
                st.spawn.creation_noise_radius = Some((lo.min(hi), lo.max(hi), scale));
            }
        }
        _ => {}
    }
}

fn parse_init_scalars_and_vecs(
    class: &str,
    init: &Kv3,
    cps: &CpBank,
    first_wins: bool,
    st: &mut EmitterState,
) {
    match class {
        "C_INIT_InitVec" => {
            let field = init
                .get("m_nOutputField")
                .and_then(Kv3::as_i32)
                .unwrap_or(6);
            if field == 6 {
                if let Some(value) = init.get("m_InputValue") {
                    let (lo, hi) = match value.get("m_nType").and_then(Kv3::as_str).unwrap_or("") {
                        "PVEC_TYPE_CP_VALUE" => {
                            let cp = value
                                .get("m_nControlPoint")
                                .and_then(Kv3::as_i32)
                                .unwrap_or(0)
                                .clamp(0, 63) as usize;
                            let scale = value
                                .get("m_vCPValueScale")
                                .and_then(Kv3::as_vec3)
                                .unwrap_or([1.0; 3]);
                            let rgb = normalize_cp_rgb(std::array::from_fn(|i| {
                                cps.raw(cp)[i] * scale[i]
                            }));
                            (rgb, rgb)
                        }
                        "PVEC_TYPE_RANDOM_UNIFORM" | "PVEC_TYPE_RANDOM_UNIFORM_OFFSET" => {
                            let lo = value
                                .get("m_vRandomMin")
                                .and_then(Kv3::as_vec3)
                                .unwrap_or([0.0; 3]);
                            let hi = value
                                .get("m_vRandomMax")
                                .and_then(Kv3::as_vec3)
                                .unwrap_or(lo);
                            (lo, hi)
                        }
                        _ => {
                            let rgb = eval_vec3(value, [1.0; 3]);
                            (rgb, rgb)
                        }
                    };
                    st.spawn.color_ranges.push((lo, hi));
                }
            } else if field == 2 {
                if let Some(val) = init.get("m_InputValue") {
                    let lo = val
                        .get("m_vRandomMin")
                        .or_else(|| val.get("m_vLiteralValue"))
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([0.0; 3]);
                    let hi = val.get("m_vRandomMax").and_then(Kv3::as_vec3).unwrap_or(lo);
                    st.spawn.trail_vec_min = s2_world_to_gltf(lo);
                    st.spawn.trail_vec_max = s2_world_to_gltf(hi);
                    for k in 0..3 {
                        if st.spawn.trail_vec_min[k] > st.spawn.trail_vec_max[k] {
                            std::mem::swap(
                                &mut st.spawn.trail_vec_min[k],
                                &mut st.spawn.trail_vec_max[k],
                            );
                        }
                    }
                }
            }
        }
        "C_INIT_RandomLifeTime" => {
            let lo = init
                .get("m_fLifetimeMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(st.defaults.const_life);
            let hi = init
                .get("m_fLifetimeMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(lo);
            st.spawn.life_range = Some((lo.max(0.08), hi.max(lo).max(0.08)));
        }
        "C_INIT_RandomRadius" => {
            let lo = init
                .get("m_flRadiusMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(10.0)
                * S2_SCALE;
            let hi = init
                .get("m_flRadiusMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(lo / S2_SCALE)
                * S2_SCALE;
            st.spawn.radius_range = Some((lo.min(hi), lo.max(hi)));
        }
        "C_INIT_RandomAlpha" => {
            let lo = init
                .get("m_nAlphaMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(255.0)
                / 255.0;
            let hi = init
                .get("m_nAlphaMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(255.0)
                / 255.0;
            st.spawn.alpha_range = Some((lo.min(hi), lo.max(hi)));
        }
        "C_INIT_RandomRotation" => {
            let lo = init
                .get("m_flDegreesMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0)
                .to_radians();
            let hi = init
                .get("m_flDegreesMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(360.0)
                .to_radians();
            st.spawn.roll_range = (lo.min(hi), lo.max(hi));
        }
        "C_INIT_RandomRotationSpeed" => {
            let lo = init
                .get("m_flDegreesMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(-90.0)
                .to_radians();
            let hi = init
                .get("m_flDegreesMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(90.0)
                .to_radians();
            st.spawn.roll_speed_range = (lo.min(hi), lo.max(hi));
        }
        "C_INIT_InitFloat" => {
            let field = init
                .get("m_nOutputField")
                .and_then(Kv3::as_i32)
                .unwrap_or(3);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            let Some(val) = init.get("m_InputValue") else {
                return;
            };
            if matches!(
                val.get("m_nType").and_then(Kv3::as_str),
                Some(
                    "PF_TYPE_PARTICLE_NUMBER"
                        | "PF_TYPE_PARTICLE_NUMBER_NORMALIZED"
                        | "PF_TYPE_COLLECTION_AGE"
                        | "PF_TYPE_PARTICLE_FLOAT"
                )
            ) {
                if !first_wins
                    || !st
                        .spawn
                        .init_float_inputs
                        .iter()
                        .any(|(f, _, _)| *f == field)
                {
                    st.spawn.init_float_inputs.push((
                        field,
                        scale_mode,
                        CompiledFloatInput::from_kv(val, 1.0),
                    ));
                }
                return;
            }
            let allow_sign_flip = matches!(field, 4 | 5);
            let (lo, hi) = float_range(val, cps, allow_sign_flip);
            match field {
                1 => {
                    if !scale_mode && (!first_wins || st.spawn.life_range.is_none()) {
                        st.spawn.life_range = Some((lo.max(0.08), hi.max(lo).max(0.08)));
                    }
                }
                3 => {
                    if scale_mode {
                        st.spawn.radius_scale_init *= 0.5 * (lo + hi);
                    } else if !first_wins || st.spawn.radius_range.is_none() {
                        st.spawn.radius_range = Some((lo * S2_SCALE, hi * S2_SCALE));
                    }
                }
                4 => {
                    if !scale_mode {
                        st.spawn.roll_range = (lo.to_radians(), hi.to_radians());
                    }
                }
                5 => {
                    if !scale_mode {
                        st.spawn.roll_speed_range = (lo.to_radians(), hi.to_radians());
                    }
                }
                7 => {
                    if scale_mode {
                        st.spawn.alpha_scale_init *= 0.5 * (lo + hi);
                    } else if !first_wins || st.spawn.alpha_range.is_none() {
                        st.spawn.alpha_range = Some((lo.clamp(0.0, 1.0), hi.clamp(0.0, 1.0)));
                    }
                }
                10 => {
                    if scale_mode {
                        st.spawn.trail_len_scale_init *= 0.5 * (lo + hi);
                    } else {
                        st.spawn.trail_len_range =
                            (lo.clamp(0.01, 10.0), hi.max(lo).clamp(0.01, 10.0));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn parse_init_remaps(class: &str, init: &Kv3, cps: &CpBank, rng: &mut u64, st: &mut EmitterState) {
    match class {
        "C_INIT_InheritFromParentParticles" => {
            let field = init
                .get("m_nFieldOutput")
                .and_then(Kv3::as_i32)
                .unwrap_or(0);
            if field == 7 {
                st.inherit_parent_alpha = true;
            }
        }
        "C_INIT_DistanceToCPInit" => {
            let cp = init
                .get("m_nStartCP")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let field = init
                .get("m_nFieldOutput")
                .and_then(Kv3::as_i32)
                .unwrap_or(3);
            let in_min = init
                .get("m_flInputMin")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0)
                * S2_SCALE;
            let in_max = init
                .get("m_flInputMax")
                .map(|v| eval_float(v, cps, rng, 128.0))
                .unwrap_or(128.0)
                * S2_SCALE;
            let out_min = init
                .get("m_flOutputMin")
                .map(|v| eval_float(v, cps, rng, 0.0))
                .unwrap_or(0.0);
            let out_max = init
                .get("m_flOutputMax")
                .map(|v| eval_float(v, cps, rng, 1.0))
                .unwrap_or(1.0);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            st.spawn.init_dist_ops.push(InitDistOp {
                cp,
                in_min,
                in_max,
                out_min,
                out_max,
                field,
                scale_mode,
            });
        }
        "C_INIT_RemapScalarToVector" => {
            let field_in = init
                .get("m_nFieldInput")
                .and_then(Kv3::as_i32)
                .unwrap_or(18);
            let field_out = init
                .get("m_nFieldOutput")
                .and_then(Kv3::as_i32)
                .unwrap_or(6);
            let in_min = init
                .get("m_flInputMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0);
            let in_max = init
                .get("m_flInputMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0);
            let out_min = init
                .get("m_vecOutputMin")
                .and_then(Kv3::as_vec3)
                .unwrap_or([0.0; 3]);
            let out_max = init
                .get("m_vecOutputMax")
                .and_then(Kv3::as_vec3)
                .unwrap_or([1.0; 3]);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            if field_out == 6 {
                st.spawn.init_remap_vec_ops.push(InitRemapVecOp {
                    field_in,
                    field_out,
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                    scale_mode,
                });
            }
        }
        "C_INIT_RemapCPtoVector" => {
            let cp = init
                .get("m_nCPInput")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .clamp(0, 63) as usize;
            let field_out = init
                .get("m_nFieldOutput")
                .and_then(Kv3::as_i32)
                .unwrap_or(6);
            if field_out == 6 {
                let raw = cps.raw(cp);
                // Prismatic gem CP 15 only applies when CP 16.x is enabled (1.0), matching Dota's
                // m_flOpStrength predicate so default white [255,255,255] does not wash out items.
                let gem_enabled =
                    cp != 15 || (cps.raw(16)[0] > 0.5 && (raw[0] + raw[1] + raw[2]) > 0.5);
                if gem_enabled {
                    let in_min = init
                        .get("m_vInputMin")
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([0.0; 3]);
                    let in_max = init
                        .get("m_vInputMax")
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([1.0; 3]);
                    let out_min = init
                        .get("m_vOutputMin")
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([0.0; 3]);
                    let out_max = init
                        .get("m_vOutputMax")
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([1.0; 3]);
                    let mut col = [0.0f32; 3];
                    for k in 0..3 {
                        let t = if (in_max[k] - in_min[k]).abs() < 1e-6 {
                            if raw[k] >= in_min[k] {
                                1.0
                            } else {
                                0.0
                            }
                        } else {
                            ((raw[k] - in_min[k]) / (in_max[k] - in_min[k])).clamp(0.0, 1.0)
                        };
                        col[k] = (out_min[k] + (out_max[k] - out_min[k]) * t).clamp(0.0, 1.0);
                    }
                    if col[0] + col[1] + col[2] > 0.01 {
                        if cp == 15 {
                            st.spawn.gem_tint = Some(col);
                        } else {
                            st.spawn.color_ranges.push((col, col));
                        }
                    }
                }
            }
        }
        "C_INIT_RemapParticleCountToScalar" => {
            let field = init
                .get("m_nFieldOutput")
                .and_then(Kv3::as_i32)
                .unwrap_or(3);
            let in_min = init
                .get("m_nInputMin")
                .and_then(Kv3::as_i32)
                .unwrap_or(0)
                .max(0) as usize;
            let in_max = init
                .get("m_nInputMax")
                .and_then(Kv3::as_i32)
                .unwrap_or(10)
                .max(0) as usize;
            let out_min = init
                .get("m_flOutputMin")
                .and_then(Kv3::as_f32)
                .unwrap_or(0.0);
            let out_max = init
                .get("m_flOutputMax")
                .and_then(Kv3::as_f32)
                .unwrap_or(1.0);
            let scale_mode = init
                .get("m_nSetMethod")
                .and_then(Kv3::as_str)
                .is_some_and(|s| s.contains("SCALE"));
            if field == 3 || field == 7 {
                st.spawn.init_count_ops.push(InitCountOp {
                    field,
                    in_min,
                    in_max,
                    out_min,
                    out_max,
                    scale_mode,
                });
            }
        }
        _ => {}
    }
}
