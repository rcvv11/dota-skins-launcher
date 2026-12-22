use super::*;

// ---------------------------------------------------------------- control points

pub(super) const MAX_CPS: usize = 64;

#[derive(Clone, Copy)]
pub(super) struct CpValue {
    /// Orthonormal rotation + glTF world position (for attached/spatial CPs).
    pub(super) mat: Mat4,
    /// Raw Source 2 numeric value (for scalar/color/value CPs like CP 10/15/26).
    pub(super) raw: [f32; 3],
    /// Whether this CP is anchored to an entity/attachment (as opposed to a pure scalar value).
    pub(super) spatial: bool,
}

impl Default for CpValue {
    fn default() -> Self {
        Self {
            mat: S2_TO_GLTF_ROT,
            raw: [0.0; 3],
            spatial: false,
        }
    }
}

#[derive(Clone)]
pub(super) struct CpBank {
    pub(super) cps: [Option<CpValue>; MAX_CPS],
    pub(super) snapshots: HashMap<usize, SnapshotData>,
    pub(super) drivers: HashMap<usize, AttachmentDriver>,
}

impl Default for CpBank {
    fn default() -> Self {
        Self {
            cps: [None; MAX_CPS],
            snapshots: HashMap::new(),
            drivers: HashMap::new(),
        }
    }
}

#[derive(Clone)]
pub(super) struct AttachmentDriver {
    pub(super) name: String,
    pub(super) item: Option<String>,
    pub(super) prefer_hero: bool,
    pub(super) root: bool,
    pub(super) initial: Mat4,
    pub(super) offset: Option<Mat4>,
}

pub(super) fn inverse_attachment(m: Mat4) -> Mat4 {
    let a = [m[0], m[1], m[2]];
    let b = [m[4], m[5], m[6]];
    let c = [m[8], m[9], m[10]];
    let rows = [cross(b, c), cross(c, a), cross(a, b)];
    let determinant = dot(a, rows[0]);
    if !determinant.is_finite() || determinant.abs() < 1e-8 {
        return quat_to_mat4([0.0, 0.0, 0.0, 1.0]);
    }
    let mut inverse = [0.0; 16];
    for c in 0..3 {
        for r in 0..3 {
            inverse[c * 4 + r] = rows[r][c] / determinant;
        }
    }
    for r in 0..3 {
        inverse[12 + r] = -(0..3).map(|k| inverse[k * 4 + r] * m[12 + k]).sum::<f32>();
    }
    inverse[15] = 1.0;
    inverse
}

impl CpBank {
    #[inline]
    pub(super) fn get(&self, cp: usize) -> Option<&CpValue> {
        self.cps.get(cp).and_then(Option::as_ref)
    }

    #[inline]
    pub(super) fn set(&mut self, cp: usize, value: CpValue) {
        if let Some(slot) = self.cps.get_mut(cp) {
            *slot = Some(value);
        }
    }

    #[inline]
    pub(super) fn get_or_insert_default(&mut self, cp: usize) -> Option<&mut CpValue> {
        self.cps
            .get_mut(cp)
            .map(|slot| slot.get_or_insert_with(CpValue::default))
    }

    #[inline]
    pub(super) fn pos(&self, cp: usize) -> [f32; 3] {
        self.get(cp)
            .map(|c| [c.mat[12], c.mat[13], c.mat[14]])
            .unwrap_or([0.0; 3])
    }

    #[inline]
    pub(super) fn mat(&self, cp: usize) -> Mat4 {
        self.get(cp).map(|c| c.mat).unwrap_or(S2_TO_GLTF_ROT)
    }

    #[inline]
    pub(super) fn raw(&self, cp: usize) -> [f32; 3] {
        self.get(cp).map(|c| c.raw).unwrap_or([0.0; 3])
    }
}

pub(super) fn build_root_cps(
    kv: &Kv3,
    eff: &EffectSpec,
    rig: &ModelRig,
    attachments: &HashMap<String, HashMap<String, AttachmentDef>>,
) -> Option<CpBank> {
    let mut bank = CpBank::default();
    let item_key = eff.item_model.as_deref().map(norm_res);
    let mut named_att_total = 0usize;
    let mut named_att_resolved = 0usize;

    // Default CP 0 at the entity's origin (or wearable centroid / attachment for item-targeted ethereals).
    let mut origin_mat = S2_TO_GLTF_ROT;
    let scale = item_key
        .as_ref()
        .and_then(|key| rig.item_bones.get(key))
        .and_then(|bones| {
            bones
                .get("root")
                .or_else(|| bones.get("root_0"))
                .or_else(|| bones.values().next())
        })
        .map(|m| len3([m[0], m[1], m[2]]))
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(if rig.entity_scale > 0.0 {
            rig.entity_scale
        } else {
            1.0
        });
    for c in 0..3 {
        for r in 0..3 {
            origin_mat[c * 4 + r] *= scale;
        }
    }
    let mut item_cp0_att: Option<String> = None;
    let anchored_to_item = eff.anchor_slot.is_some();
    if let Some(ref slot) = eff.anchor_slot {
        let slot_low = slot.trim().to_ascii_lowercase();
        let preferred_att: Option<&str> = match slot_low.as_str() {
            "weapon" | "weapon_persona_1" => Some("attach_attack1"),
            "offhand_weapon" | "offhand_weapon_persona_1" => Some("attach_attack2"),
            "head" | "head_persona_1" | "neck" => Some("attach_head"),
            _ => None,
        };
        let mut placed = false;
        if let Some(att) = preferred_att {
            if let Some(m) = resolve_attachment(att, item_key.as_deref(), false, rig, attachments) {
                origin_mat = m;
                item_cp0_att = Some(att.to_string());
                placed = true;
            }
        }
        // For arbitrary wearables (shoulders, back, armor, arms, belt, legs, mount, etc.),
        // center CP 0 right on the wearable's own mesh vertices.
        if !placed {
            if let Some(pts) = item_key
                .as_deref()
                .and_then(|k| rig.item_points.get(k))
                .filter(|p| !p.is_empty())
            {
                let inv = 1.0 / pts.len() as f32;
                let mut c = [0.0f32; 3];
                for p in pts {
                    c[0] += p[0] * inv;
                    c[1] += p[1] * inv;
                    c[2] += p[2] * inv;
                }
                origin_mat[12] = c[0];
                origin_mat[13] = c[1];
                origin_mat[14] = c[2];
                placed = true;
            }
        }
        if !placed {
            let fb = crate::gems::slot_attachment_point(&slot_low);
            if let Some(m) = resolve_attachment(fb, item_key.as_deref(), false, rig, attachments) {
                origin_mat = m;
                item_cp0_att = Some(fb.to_string());
            }
        }
    }
    bank.set(
        0,
        CpValue {
            mat: origin_mat,
            raw: [0.0; 3],
            spatial: true,
        },
    );
    if let Some(att) = item_cp0_att.clone() {
        bank.drivers.insert(
            0,
            AttachmentDriver {
                name: att,
                item: item_key.clone(),
                prefer_hero: false,
                root: false,
                initial: origin_mat,
                offset: None,
            },
        );
    }

    if let Some(configs) = kv.get("m_controlPointConfigurations").and_then(Kv3::as_arr) {
        if let Some(drivers) = configs
            .first()
            .and_then(|c| c.get("m_drivers"))
            .and_then(Kv3::as_arr)
        {
            for d in drivers {
                let cp = d
                    .get("m_iControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                let attach_type = d
                    .get("m_iAttachType")
                    .and_then(Kv3::as_str)
                    .unwrap_or("PATTACH_ABSORIGIN_FOLLOW");
                let entity = d
                    .get("m_entityName")
                    .and_then(Kv3::as_str)
                    .unwrap_or("self");
                let att_name = d
                    .get("m_attachmentName")
                    .and_then(Kv3::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();

                if attach_type == "PATTACH_WORLDORIGIN" {
                    let off = d
                        .get("m_vecOffset")
                        .and_then(Kv3::as_vec3)
                        .unwrap_or([0.0; 3]);
                    // CP 0 at world origin in preview configs is still placed on the hero/item.
                    if cp == 0 {
                        bank.set(
                            0,
                            CpValue {
                                mat: origin_mat,
                                raw: off,
                                spatial: true,
                            },
                        );
                    } else {
                        let mut m = S2_TO_GLTF_ROT;
                        let p = s2_world_to_gltf(off);
                        m[12] = p[0];
                        m[13] = p[1];
                        m[14] = p[2];
                        bank.set(
                            cp,
                            CpValue {
                                mat: m,
                                raw: off,
                                spatial: false,
                            },
                        );
                    }
                    continue;
                }

                let att_name = if anchored_to_item && att_name.contains("attach_eye") {
                    item_cp0_att.clone().unwrap_or_default()
                } else {
                    att_name
                };
                let prefer_hero = entity.eq_ignore_ascii_case("parent") && !anchored_to_item;
                let mat = if !att_name.is_empty() {
                    named_att_total += 1;
                    if let Some(m) = resolve_attachment(
                        &att_name,
                        item_key.as_deref(),
                        prefer_hero,
                        rig,
                        attachments,
                    ) {
                        named_att_resolved += 1;
                        m
                    } else {
                        origin_mat
                    }
                } else if attach_type == "PATTACH_ROOTBONE_FOLLOW" && !anchored_to_item {
                    rig.hero_bones
                        .get("root")
                        .or_else(|| rig.hero_bones.get("root_0"))
                        .copied()
                        .unwrap_or(origin_mat)
                } else {
                    origin_mat
                };
                if !att_name.is_empty()
                    || (attach_type == "PATTACH_ROOTBONE_FOLLOW" && !anchored_to_item)
                {
                    bank.drivers.insert(
                        cp,
                        AttachmentDriver {
                            name: att_name,
                            item: item_key.clone(),
                            prefer_hero,
                            root: attach_type == "PATTACH_ROOTBONE_FOLLOW" && !anchored_to_item,
                            initial: mat,
                            offset: None,
                        },
                    );
                } else if cp == 0 && item_cp0_att.is_some() {
                    // Keep the animated wearable attachment driver on CP 0.
                }
                bank.set(
                    cp,
                    CpValue {
                        mat,
                        raw: [0.0; 3],
                        spatial: true,
                    },
                );
            }
        }
    }

    // If a root effect requires named model attachments (e.g. a swapped weapon ambient
    // expecting crossbow attachments) and none exist on any loaded model, skip it rather
    // than collapsing all its control points to the hero's feet at (0, 0, 0).
    if named_att_total > 0 && named_att_resolved == 0 {
        return None;
    }

    // Apply style/item `particle_control_point` overrides (e.g. PA Arcana style CP 26).
    for &(cp, val) in &eff.cp_overrides {
        bank.drivers.remove(&(cp as usize));
        let mut m = S2_TO_GLTF_ROT;
        let p = s2_world_to_gltf(val);
        m[12] = p[0];
        m[13] = p[1];
        m[14] = p[2];
        bank.set(
            cp as usize,
            CpValue {
                mat: m,
                raw: val,
                spatial: false,
            },
        );
    }

    // Apply prismatic gem color on CP 15 (RGB 0..255) & CP 16 (enable = 1).
    if let Some(rgb) = eff.gem_rgb {
        bank.set(
            15,
            CpValue {
                mat: S2_TO_GLTF_ROT,
                raw: rgb,
                spatial: false,
            },
        );
        bank.set(
            16,
            CpValue {
                mat: S2_TO_GLTF_ROT,
                raw: [1.0, 0.0, 0.0],
                spatial: false,
            },
        );
    }

    Some(bank)
}

/// Deterministic lookup order for model attachments: hero body first, then item models alphabetically.
pub(super) fn ordered_attachment_models(
    attachments: &HashMap<String, HashMap<String, AttachmentDef>>,
    rig: &ModelRig,
) -> Vec<String> {
    let mut keys: Vec<String> = attachments.keys().cloned().collect();
    keys.sort_by(|a, b| {
        let a_is_item = rig.item_bones.contains_key(a);
        let b_is_item = rig.item_bones.contains_key(b);
        a_is_item.cmp(&b_is_item).then_with(|| a.cmp(b))
    });
    keys
}

pub(super) fn resolve_attachment(
    att_name: &str,
    item_model: Option<&str>,
    prefer_hero: bool,
    rig: &ModelRig,
    attachments: &HashMap<String, HashMap<String, AttachmentDef>>,
) -> Option<Mat4> {
    let keys = ordered_attachment_models(attachments, rig);
    resolve_attachment_ordered(att_name, item_model, prefer_hero, rig, attachments, &keys)
}

pub(super) fn resolve_attachment_ordered(
    att_name: &str,
    item_model: Option<&str>,
    prefer_hero: bool,
    rig: &ModelRig,
    attachments: &HashMap<String, HashMap<String, AttachmentDef>>,
    ordered_models: &[String],
) -> Option<Mat4> {
    let try_model = |model_key: &str, bones: &HashMap<String, Mat4>| -> Option<Mat4> {
        let a = attachments.get(model_key)?.get(att_name)?;
        Some(attachment_matrix(a, bones, &rig.hero_bones))
    };

    if !prefer_hero {
        if let Some(im) = item_model {
            let bones = rig.item_bones.get(im).unwrap_or(&rig.hero_bones);
            if let Some(m) = try_model(im, bones) {
                return Some(m);
            }
        }
    }
    for mkey in ordered_models {
        if let Some(a) = attachments.get(mkey).and_then(|amap| amap.get(att_name)) {
            let bones = rig.item_bones.get(mkey).unwrap_or(&rig.hero_bones);
            return Some(attachment_matrix(a, bones, &rig.hero_bones));
        }
    }
    // Fallback: strip `attach_` and look for a similarly named bone on item/hero.
    let stripped = att_name.strip_prefix("attach_").unwrap_or(att_name);
    if let Some(m) = lookup_bone(&rig.hero_bones, stripped) {
        return Some(m);
    }
    // Common Dota attachment aliases (head, hitloc, hand_r/l, eye_r/l, weapon).
    let alias: &[&str] = if stripped.contains("head")
        || stripped.contains("eye")
        || stripped.contains("face")
    {
        &["head", "neck1", "neck"]
    } else if stripped.contains("hitloc") || stripped.contains("chest") || stripped.contains("body")
    {
        &["spine2", "spine1", "spine_1", "root"]
    } else if stripped.contains("attack1")
        || stripped.contains("weapon_r")
        || stripped.contains("hand_r")
    {
        &["weapon0_0", "weapon_r", "wrist_r", "hand_r"]
    } else if stripped.contains("attack2")
        || stripped.contains("weapon_l")
        || stripped.contains("hand_l")
    {
        &["weapon_l", "wrist_l", "hand_l"]
    } else if stripped.contains("leg_r") || stripped.contains("foot_r") {
        &["ankle_r", "foot_r", "knee_r"]
    } else if stripped.contains("leg_l") || stripped.contains("foot_l") {
        &["ankle_l", "foot_l", "knee_l"]
    } else {
        &[]
    };
    for cand in alias {
        if let Some(m) = lookup_bone(&rig.hero_bones, cand) {
            return Some(m);
        }
    }
    None
}

pub(super) fn lookup_bone(bones: &HashMap<String, Mat4>, name: &str) -> Option<Mat4> {
    if name.is_empty() {
        return None;
    }
    if let Some(&m) = bones.get(name) {
        return Some(m);
    }
    let clean = name.strip_suffix("_duplicate").unwrap_or(name);
    if let Some(&m) = bones.get(clean) {
        return Some(m);
    }
    let mut best: Option<(&str, Mat4)> = None;
    for (k, &m) in bones {
        let matched = k.as_str() == clean
            || (k.len() > clean.len()
                && k.ends_with(clean)
                && k.as_bytes()[k.len() - clean.len() - 1] == b'_');
        if matched && best.is_none_or(|(bk, _)| k.as_str() < bk) {
            best = Some((k.as_str(), m));
        }
    }
    best.map(|(_, m)| m)
}

pub(super) fn attachment_matrix(
    a: &AttachmentDef,
    primary_bones: &HashMap<String, Mat4>,
    hero_bones: &HashMap<String, Mat4>,
) -> Mat4 {
    let bone_mat = lookup_bone(primary_bones, &a.bone)
        .or_else(|| lookup_bone(hero_bones, &a.bone))
        .unwrap_or(S2_TO_GLTF_ROT);
    let mut local = quat_to_mat4(a.rot);
    local[12] = a.offset[0] * S2_SCALE;
    local[13] = a.offset[1] * S2_SCALE;
    local[14] = a.offset[2] * S2_SCALE;
    mul(&bone_mat, &local)
}

pub(super) fn apply_pre_emission(kv: &Kv3, bank: &mut CpBank, entity_scale: f32) {
    let Some(ops) = kv.get("m_PreEmissionOperators").and_then(Kv3::as_arr) else {
        return;
    };
    let obj_scale = if entity_scale > 0.0 && entity_scale.is_finite() {
        entity_scale
    } else {
        1.0
    };
    for op in ops {
        if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
            continue;
        }
        let strength = eval_op_strength(op, bank);
        if strength <= 0.01 {
            continue;
        }
        let class = op.get("_class").and_then(Kv3::as_str).unwrap_or("");
        match class {
            "C_OP_SetControlPointFromObjectScale" => {
                let cp = op
                    .get("m_nCPOutput")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                bank.set(
                    cp,
                    CpValue {
                        mat: S2_TO_GLTF_ROT,
                        raw: [obj_scale, obj_scale, obj_scale],
                        spatial: false,
                    },
                );
            }
            "C_OP_SetSingleControlPointPosition" => {
                let cp = op
                    .get("m_nCP1")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(1)
                    .clamp(0, 63) as usize;
                let pos = op
                    .get("m_vecCP1Pos")
                    .and_then(Kv3::as_vec3)
                    .unwrap_or([0.0; 3]);
                let world = op
                    .get("m_bUseWorldLocation")
                    .and_then(Kv3::as_bool)
                    .unwrap_or(false);
                let head_cp = op
                    .get("m_nHeadLocation")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                set_cp_offset(bank, cp, pos, world, head_cp);
            }
            "C_OP_SetControlPointPositions" => {
                let world = op
                    .get("m_bUseWorldLocation")
                    .and_then(Kv3::as_bool)
                    .unwrap_or(false);
                let head_cp = op
                    .get("m_nHeadLocation")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                for (cp_k, pos_k, def_cp) in [
                    ("m_nCP1", "m_vecCP1Pos", 1i32),
                    ("m_nCP2", "m_vecCP2Pos", 2),
                    ("m_nCP3", "m_vecCP3Pos", 3),
                    ("m_nCP4", "m_vecCP4Pos", 4),
                ] {
                    if let Some(pos) = op.get(pos_k).and_then(Kv3::as_vec3) {
                        let cp = op.get(cp_k).and_then(Kv3::as_i32).unwrap_or(def_cp);
                        if (0..64).contains(&cp) {
                            set_cp_offset(bank, cp as usize, pos, world, head_cp);
                        }
                    }
                }
            }
            "C_OP_RemapCPtoCP" => {
                let in_cp = op
                    .get("m_nInputControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                let out_cp = op
                    .get("m_nOutputControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(1)
                    .clamp(0, 63) as usize;
                let in_field = op
                    .get("m_nInputField")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 2) as usize;
                let out_field = op
                    .get("m_nOutputField")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 2) as usize;
                let in_min = op.get("m_flInputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let in_max = op.get("m_flInputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let out_min = op.get("m_flOutputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let out_max = op.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let val = bank.raw(in_cp)[in_field];
                let t = if (in_max - in_min).abs() < 1e-6 {
                    if val >= in_min {
                        1.0
                    } else {
                        0.0
                    }
                } else {
                    ((val - in_min) / (in_max - in_min)).clamp(0.0, 1.0)
                };
                let mapped = out_min + (out_max - out_min) * t;
                if let Some(entry) = bank.get_or_insert_default(out_cp) {
                    entry.raw[out_field] = mapped;
                }
            }
            "C_OP_RemapSpeedtoCP" => {
                let out_cp = op
                    .get("m_nOutControlPointNumber")
                    .or_else(|| op.get("m_nOutputControlPoint"))
                    .and_then(Kv3::as_i32)
                    .unwrap_or(1)
                    .clamp(0, 63) as usize;
                let out_field = op
                    .get("m_nField")
                    .or_else(|| op.get("m_nFieldOutput"))
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 2) as usize;
                let in_min = op.get("m_flInputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let in_max = op.get("m_flInputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let out_min = op.get("m_flOutputMin").and_then(Kv3::as_f32).unwrap_or(0.0);
                let out_max = op.get("m_flOutputMax").and_then(Kv3::as_f32).unwrap_or(1.0);
                let t = if (in_max - in_min).abs() < 1e-6 {
                    if 0.0 >= in_min {
                        1.0
                    } else {
                        0.0
                    }
                } else {
                    ((0.0 - in_min) / (in_max - in_min)).clamp(0.0, 1.0)
                };
                let mapped = out_min + (out_max - out_min) * t;
                if let Some(entry) = bank.get_or_insert_default(out_cp) {
                    entry.raw[out_field] = mapped;
                }
            }
            _ => {}
        }
    }
}

pub(super) fn set_cp_offset(
    bank: &mut CpBank,
    cp: usize,
    pos: [f32; 3],
    world: bool,
    head_cp: usize,
) {
    if world {
        bank.drivers.remove(&cp);
    } else if let Some(driver) = bank.drivers.get(&head_cp).cloned() {
        bank.drivers.insert(cp, driver);
    } else {
        bank.drivers.remove(&cp);
    }
    let mut mat = if world {
        S2_TO_GLTF_ROT
    } else {
        bank.mat(head_cp)
    };
    let world_p = if world {
        s2_world_to_gltf(pos)
    } else {
        transform_point(
            &mat,
            [pos[0] * S2_SCALE, pos[1] * S2_SCALE, pos[2] * S2_SCALE],
        )
    };
    mat[12] = world_p[0];
    mat[13] = world_p[1];
    mat[14] = world_p[2];
    bank.set(
        cp,
        CpValue {
            mat,
            raw: pos,
            spatial: !world,
        },
    );
}

pub(super) fn transform_cp(node: &Kv3, fallback_key: &str) -> usize {
    node.get("m_TransformInput")
        .or_else(|| node.get("m_TransformStart"))
        .and_then(|t| t.get("m_nControlPoint"))
        .and_then(Kv3::as_i32)
        .or_else(|| node.get(fallback_key).and_then(Kv3::as_i32))
        .unwrap_or(0)
        .clamp(0, 63) as usize
}

pub(super) fn remap_child_cps(kv: &Kv3, parent_bank: &CpBank, child_index: usize) -> CpBank {
    let mut child = parent_bank.clone();
    if let Some(ops) = kv.get("m_PreEmissionOperators").and_then(Kv3::as_arr) {
        for op in ops {
            if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if op.get("_class").and_then(Kv3::as_str)
                == Some("C_OP_SetParentControlPointsToChildCP")
            {
                let num_cps = op
                    .get("m_nNumControlPoints")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(1)
                    .max(1) as usize;
                if child_index < num_cps {
                    let child_cp = op
                        .get("m_nChildControlPoint")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(0)
                        .clamp(0, 63) as usize;
                    let first_src = op
                        .get("m_nFirstSourcePoint")
                        .and_then(Kv3::as_i32)
                        .unwrap_or(0)
                        .clamp(0, 63) as usize;
                    let src_cp = (first_src + child_index).min(63);
                    if let Some(&v) = parent_bank.get(src_cp) {
                        child.set(child_cp, v);
                        if let Some(driver) = parent_bank.drivers.get(&src_cp) {
                            child.drivers.insert(child_cp, driver.clone());
                        } else {
                            child.drivers.remove(&child_cp);
                        }
                    }
                }
            }
        }
    }
    // `C_OP_SetChildControlPoints` (e.g. PA Arcana hand/leg controllers) routes the parent
    // particle's anchor CP into the child's `m_nFirstControlPoint` (often CP 4).
    if let Some(ops) = kv.get("m_Operators").and_then(Kv3::as_arr) {
        for op in ops {
            if op.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if op.get("_class").and_then(Kv3::as_str) == Some("C_OP_SetChildControlPoints") {
                let dst_cp = op
                    .get("m_nFirstControlPoint")
                    .and_then(Kv3::as_i32)
                    .unwrap_or(0)
                    .clamp(0, 63) as usize;
                let src_cp = parent_anchor_cp(kv);
                if let Some(&v) = parent_bank.get(src_cp) {
                    child.set(dst_cp, v);
                    if let Some(driver) = parent_bank.drivers.get(&src_cp) {
                        child.drivers.insert(dst_cp, driver.clone());
                    } else {
                        child.drivers.remove(&dst_cp);
                    }
                }
            }
        }
    }
    child
}

pub(super) fn parent_anchor_cp(kv: &Kv3) -> usize {
    if let Some(inits) = kv.get("m_Initializers").and_then(Kv3::as_arr) {
        for init in inits {
            if init.get("m_bDisableOperator").and_then(Kv3::as_bool) == Some(true) {
                continue;
            }
            if matches!(
                init.get("_class").and_then(Kv3::as_str),
                Some(
                    "C_INIT_CreateWithinSphere"
                        | "C_INIT_CreateWithinSphereTransform"
                        | "C_INIT_CreateWithinBox"
                        | "C_INIT_RingWave"
                )
            ) {
                return transform_cp(init, "m_nControlPointNumber");
            }
        }
    }
    if let Some(ops) = kv.get("m_Operators").and_then(Kv3::as_arr) {
        for op in ops {
            if op.get("_class").and_then(Kv3::as_str) == Some("C_OP_PositionLock") {
                return transform_cp(op, "m_nControlPointNumber");
            }
        }
    }
    0
}

pub(super) fn eval_op_strength(op: &Kv3, bank: &CpBank) -> f32 {
    let Some(s) = op.get("m_flOpStrength") else {
        return 1.0;
    };
    let mut dummy_rng = 1u64;
    eval_float(s, bank, &mut dummy_rng, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_child_cps_removes_stale_driver_when_source_is_undriven() {
        let mut parent = CpBank::default();
        parent.set(
            1,
            CpValue {
                raw: [10.0, 20.0, 30.0],
                ..Default::default()
            },
        );
        parent.set(
            4,
            CpValue {
                raw: [1.0, 2.0, 3.0],
                ..Default::default()
            },
        );
        parent.drivers.insert(
            4,
            AttachmentDriver {
                name: "attach_hitloc".into(),
                item: None,
                prefer_hero: false,
                root: false,
                initial: S2_TO_GLTF_ROT,
                offset: None,
            },
        );
        let kv = Kv3::parse(
            r#"{ m_PreEmissionOperators = [ { _class = "C_OP_SetParentControlPointsToChildCP" m_nNumControlPoints = 1 m_nFirstSourcePoint = 1 m_nChildControlPoint = 4 } ] }"#,
        )
        .unwrap();
        let child = remap_child_cps(&kv, &parent, 0);
        assert_eq!(child.raw(4), [10.0, 20.0, 30.0]);
        assert!(!child.drivers.contains_key(&4));

        let mut offset_bank = parent.clone();
        set_cp_offset(&mut offset_bank, 4, [5.0, 0.0, 0.0], false, 1);
        assert!(!offset_bank.drivers.contains_key(&4));
    }

    #[test]
    fn flat_cp_bank_handles_bounds_safely() {
        let mut bank = CpBank::default();
        bank.set(
            0,
            CpValue {
                raw: [1.0, 2.0, 3.0],
                ..Default::default()
            },
        );
        bank.set(
            63,
            CpValue {
                raw: [4.0, 5.0, 6.0],
                ..Default::default()
            },
        );
        bank.set(
            64,
            CpValue {
                raw: [9.0, 9.0, 9.0],
                ..Default::default()
            },
        );
        assert_eq!(bank.raw(0), [1.0, 2.0, 3.0]);
        assert_eq!(bank.raw(63), [4.0, 5.0, 6.0]);
        assert!(bank.get(64).is_none());
        assert_eq!(bank.raw(64), [0.0, 0.0, 0.0]);
    }
}
