use super::*;

pub struct NativeAnimator {
    pub(super) rigs: Vec<AnimatedRig>,
    pub(super) rate: f32,
    pub(super) cycle: f32,
    pub(super) entity_scale: f32,
    pub(super) hero_rot_s2: Mat4,
}

impl Default for NativeAnimator {
    fn default() -> Self {
        Self {
            rigs: Vec::new(),
            rate: 1.0,
            cycle: 0.0,
            entity_scale: 1.0,
            hero_rot_s2: IDENTITY,
        }
    }
}

pub(super) struct AnimatedRig {
    pub(super) model: Option<String>,
    pub(super) skeleton: Skeleton,
    pub(super) clip: Option<AnimationClip>,
    /// Precomputed wearable-bone -> hero-bone index mapping for bone merging without per-frame string lookups.
    pub(super) hero_merge: Vec<Option<usize>>,
    pub(super) posed_world: Vec<Mat4>,
    pub(super) posed_done: Vec<bool>,
    pub(super) skin_mats: Vec<Mat4>,
}

pub(super) struct AnimationFrame {
    pub(super) positions: Vec<[f32; 3]>,
    pub(super) rotations: Vec<[f32; 4]>,
}

pub(super) struct AnimationClip {
    pub(super) fps: f32,
    pub(super) frames: Vec<AnimationFrame>,
    pub(super) matched_activity: bool,
}

pub struct ParticleModelSpec<'a> {
    pub model_path: &'a str,
    pub bone_name: &'a str,
    pub attach_pos_s2: [f32; 3],
    pub attach_rot_s2: [f32; 4],
    pub euler_s2: [f32; 3],
    pub scale: f32,
    pub color: [f32; 3],
}

impl NativeAnimator {
    pub fn set_playback(&mut self, rate: f32, cycle: f32) {
        self.rate = if rate.is_finite() {
            rate.clamp(0.0, 16.0)
        } else {
            1.0
        };
        self.cycle = if cycle.is_finite() {
            cycle.rem_euclid(1.0)
        } else {
            0.0
        };
    }
    pub fn is_animated(&self) -> bool {
        self.rate != 0.0
            && self
                .rigs
                .iter()
                .any(|r| r.clip.as_ref().is_some_and(|c| c.frames.len() > 1))
    }

    /// Loads a `C_OP_RenderModels` particle mesh and skins it rigidly to `spec.bone_name` on the hero rig.
    pub fn build_particle_model(
        &self,
        pak: &Path,
        spec: &ParticleModelSpec<'_>,
    ) -> (Vec<NativePart>, TexturePool) {
        let ParticleModelSpec {
            model_path,
            bone_name,
            attach_pos_s2,
            attach_rot_s2,
            euler_s2,
            scale,
            color,
        } = *spec;
        let Some(hero_rig) = self.rigs.first() else {
            return (Vec::new(), TexturePool::default());
        };
        let bone_key = bone_name.to_ascii_lowercase();
        let Some(bone_idx) = hero_rig.skeleton.names.iter().position(|n| n == &bone_key) else {
            return (Vec::new(), TexturePool::default());
        };
        let Ok(mut loaded) = load_native_scene(
            pak,
            &[model_path.to_string()],
            &HashMap::new(),
            false,
            None,
            &[],
            &|_| {},
        ) else {
            return (Vec::new(), TexturePool::default());
        };
        let att_mat = trs_mat4(attach_pos_s2, attach_rot_s2);
        let rot_mat = qangle_matrix_s2(euler_s2);
        let scale_mat: Mat4 = [
            scale, 0.0, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let local_s2 = mul_mat4(&mul_mat4(&att_mat, &rot_mat), &scale_mat);
        let palette = SkinPalette {
            rig: 0,
            entity_scale: self.entity_scale,
            hero_rot_s2: self.hero_rot_s2,
            bones: vec![(Some(bone_idx), local_s2)],
        };
        let mut brightened: HashMap<usize, usize> = HashMap::new();
        let mut out = Vec::with_capacity(loaded.parts.len());
        for mut part in loaded.parts {
            let raw_verts = part
                .skin
                .take()
                .map(|s| s.vertices)
                .unwrap_or_else(|| part.vertices.clone());
            let vcount = raw_verts.len() / VERTEX_FLOATS;
            let mut influences = vec![0.0f32; vcount * 8];
            for i in 0..vcount {
                influences[i * 8 + 4] = 1.0;
            }
            part.skin = Some(NativeSkin {
                vertices: raw_verts,
                influences,
                palette: palette.clone(),
            });
            part.mat.additive = true;
            part.mat.render_backfaces = true;
            part.mat.self_illum_blend_to_full = 1.0;
            part.mat.tint_color = color;
            part.mat.bloom_scale = part.mat.bloom_scale.max(1.8);
            part.mat.bloom_color = color;
            if let Some(orig_idx) = part.color_tex {
                let bright_idx = *brightened.entry(orig_idx).or_insert_with(|| {
                    let mut image = loaded.textures.textures[orig_idx].image.clone();
                    for px in image.1.as_chunks_mut::<4>().0 {
                        px[0] = ((px[0] as f32 * 2.1).min(255.0)) as u8;
                        px[1] = ((px[1] as f32 * 2.1).min(255.0)) as u8;
                        px[2] = ((px[2] as f32 * 2.1).min(255.0)) as u8;
                    }
                    loaded
                        .textures
                        .push_unique_texture(TextureKind::Srgb, image)
                });
                part.color_tex = Some(bright_idx);
            }
            if let Some((_, val)) = part
                .mat
                .shader_floats
                .iter_mut()
                .find(|(k, _)| *k == "u_illumination_scale")
            {
                *val = val.max(2.2);
            } else {
                part.mat.shader_floats.push(("u_illumination_scale", 2.2));
            }
            if let Some((_, flag)) = part
                .mat
                .shader_flags
                .iter_mut()
                .find(|(k, _)| *k == "u_tint_self_illum")
            {
                *flag = 1;
            } else {
                part.mat.shader_flags.push(("u_tint_self_illum", 1));
            }
            out.push(part);
        }
        if !brightened.is_empty() {
            loaded.textures.compact_unused(&mut out);
        }
        (out, loaded.textures)
    }

    /// Evaluate only bones on the CPU. The mesh remains on the GPU, including
    /// wearable bone merges, so animation does not reupload all hero vertices.
    pub fn sample(&mut self, time: f32, rig: &mut ModelRig) -> Vec<Vec<Mat4>> {
        let mut hero_cycle: Option<f32> = None;
        let mut worlds: Vec<Vec<Mat4>> = Vec::with_capacity(self.rigs.len());
        for (rig_idx, r) in self.rigs.iter_mut().enumerate() {
            if let Some(clip) = &r.clip {
                let dur = clip.duration();
                if r.model.is_none() {
                    if clip.frames.len() > 1 && dur > 1e-6 {
                        let t = if time.is_finite() {
                            time.max(0.0) * self.rate
                        } else {
                            0.0
                        };
                        let phase = (t / dur + self.cycle).rem_euclid(1.0);
                        hero_cycle = Some(phase);
                        clip.sample_phase(phase, &mut r.skeleton);
                    } else {
                        clip.sample(0.0, &mut r.skeleton);
                    }
                } else if clip.matched_activity && clip.frames.len() > 1 {
                    if let Some(phase) = hero_cycle {
                        // Sync wearable loop cycle to hero's normalized m_flCycle when both match the activity.
                        clip.sample_phase(phase, &mut r.skeleton);
                    } else {
                        clip.sample(time * self.rate + dur * self.cycle, &mut r.skeleton);
                    }
                } else {
                    clip.sample(time * self.rate + dur * self.cycle, &mut r.skeleton);
                }
            }
            let hero_world = (rig_idx > 0).then(|| worlds[0].as_slice());
            compute_skeleton_matrices_indexed(
                &r.skeleton,
                hero_world,
                &r.hero_merge,
                &mut r.posed_world,
                &mut r.posed_done,
                &mut r.skin_mats,
            );
            let (bones_map, skin_map) = if let Some(key) = &r.model {
                let bones = match rig.item_bones.get_mut(key) {
                    Some(m) => m,
                    None => rig
                        .item_bones
                        .entry(key.clone())
                        .or_insert_with(|| HashMap::with_capacity(r.skeleton.names.len())),
                };
                let skins = match rig.item_skin_mats.get_mut(key) {
                    Some(m) => m,
                    None => rig
                        .item_skin_mats
                        .entry(key.clone())
                        .or_insert_with(|| HashMap::with_capacity(r.skeleton.names.len())),
                };
                (bones, skins)
            } else {
                (&mut rig.hero_bones, &mut rig.hero_skin_mats)
            };
            for (i, name) in r.skeleton.names.iter().enumerate() {
                let posed_rot = mul_mat4(&self.hero_rot_s2, &r.posed_world[i]);
                let skin_rot = mul_mat4(&self.hero_rot_s2, &r.skin_mats[i]);
                let bone_m = scale_entity_matrix(
                    mul_mat4(
                        &S2_TO_GLTF_ROT,
                        &scale_mat4_translation(&posed_rot, S2_SCALE),
                    ),
                    self.entity_scale,
                );
                let skin_m = scale_entity_matrix(
                    mul_mat4(
                        &mul_mat4(
                            &S2_TO_GLTF_ROT,
                            &scale_mat4_translation(&skin_rot, S2_SCALE),
                        ),
                        &GLTF_TO_S2_ROT,
                    ),
                    self.entity_scale,
                );
                if let Some(slot) = bones_map.get_mut(name) {
                    *slot = bone_m;
                } else {
                    bones_map.insert(name.clone(), bone_m);
                }
                if let Some(slot) = skin_map.get_mut(name) {
                    *slot = skin_m;
                } else {
                    skin_map.insert(name.clone(), skin_m);
                }
            }
            worlds.push(r.posed_world.clone());
        }
        worlds
    }
}

impl AnimationClip {
    pub(super) fn duration(&self) -> f32 {
        if self.frames.len() <= 1 || self.fps <= 0.0 {
            0.0
        } else {
            self.frames.len().saturating_sub(1) as f32 / self.fps
        }
    }

    pub(super) fn sample_phase(&self, phase: f32, skeleton: &mut Skeleton) {
        if self.frames.is_empty() {
            return;
        }
        let cycle = self.frames.len().saturating_sub(1).max(1) as f32;
        let frame = if phase.is_finite() {
            let f = phase.rem_euclid(1.0) * cycle;
            if f.is_finite() {
                f
            } else {
                0.0
            }
        } else {
            0.0
        };
        let first = (frame.floor() as usize).min(self.frames.len() - 1);
        let second = (first + 1).min(self.frames.len() - 1);
        let t = frame.fract().clamp(0.0, 1.0);
        for i in 0..skeleton.names.len() {
            let a = &self.frames[first];
            let b = &self.frames[second];
            skeleton.pose_pos[i] = std::array::from_fn(|k| {
                a.positions[i][k] + (b.positions[i][k] - a.positions[i][k]) * t
            });
            skeleton.pose_rot[i] = slerp_quat(a.rotations[i], b.rotations[i], t);
        }
    }

    pub(super) fn sample(&self, time: f32, skeleton: &mut Skeleton) {
        if self.frames.is_empty() {
            return;
        }
        // Source clips duplicate their first key at the last frame of a loop.
        let cycle = self.frames.len().saturating_sub(1).max(1);
        let frame = if time.is_finite() && self.fps.is_finite() && self.fps >= 0.0 {
            let f = (time.max(0.0) * self.fps).rem_euclid(cycle as f32);
            if f.is_finite() {
                f
            } else {
                0.0
            }
        } else {
            0.0
        };
        let first = (frame.floor() as usize).min(self.frames.len() - 1);
        let second = (first + 1).min(self.frames.len() - 1);
        let t = frame.fract().clamp(0.0, 1.0);
        for i in 0..skeleton.names.len() {
            let a = &self.frames[first];
            let b = &self.frames[second];
            skeleton.pose_pos[i] = std::array::from_fn(|k| {
                a.positions[i][k] + (b.positions[i][k] - a.positions[i][k]) * t
            });
            skeleton.pose_rot[i] = slerp_quat(a.rotations[i], b.rotations[i], t);
        }
    }
}

pub(super) fn slerp_quat(a: [f32; 4], mut b: [f32; 4], t: f32) -> [f32; 4] {
    let mut dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    if dot < 0.0 {
        b = b.map(|x| -x);
        dot = -dot;
    }
    if dot > 0.9995 {
        return norm_quat(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t));
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let inv = 1.0 / theta.sin();
    let wa = ((1.0 - t) * theta).sin() * inv;
    let wb = (t * theta).sin() * inv;
    norm_quat(std::array::from_fn(|i| a[i] * wa + b[i] * wb))
}
