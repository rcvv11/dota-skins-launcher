use super::*;

pub(in crate::preview_fx) fn skin_snapshot(
    snap: &SnapshotData,
    rig: &ModelRig,
    item_key: Option<&str>,
    skinned: bool,
) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let mut item_skin_keys: Vec<String> = rig.item_skin_mats.keys().cloned().collect();
    item_skin_keys.sort();
    let mut pts = Vec::with_capacity(snap.positions.len());
    let mut norms = Vec::new();
    skin_snapshot_into(
        snap,
        rig,
        item_key,
        skinned,
        &item_skin_keys,
        &mut pts,
        &mut norms,
    );
    (pts, norms)
}

pub(in crate::preview_fx) fn skin_snapshot_into<'a>(
    snap: &'a SnapshotData,
    rig: &ModelRig,
    item_key: Option<&str>,
    skinned: bool,
    item_skin_keys: &[String],
    pts: &mut Vec<[f32; 3]>,
    norms: &mut Vec<[f32; 3]>,
) {
    pts.clear();
    pts.reserve(snap.positions.len());
    let has_normals = snap.normals.len() == snap.positions.len();
    norms.clear();
    if has_normals {
        norms.reserve(snap.normals.len());
    }
    let bones = item_key
        .and_then(|k| rig.item_bones.get(k))
        .unwrap_or(&rig.hero_bones);
    let primary_skin = item_key.and_then(|k| rig.item_skin_mats.get(k));
    let mut skin_cache: HashMap<&'a str, Option<Mat4>> = HashMap::new();
    let mut bone_cache: HashMap<&'a str, Option<Mat4>> = HashMap::new();
    let mut lookup_skin_mat = |bname: &'a str| -> Option<Mat4> {
        if let Some(&cached) = skin_cache.get(bname) {
            return cached;
        }
        let found = primary_skin
            .and_then(|sm| lookup_bone(sm, bname))
            .or_else(|| lookup_bone(&rig.hero_skin_mats, bname))
            .or_else(|| {
                for k in item_skin_keys {
                    if let Some(m) = rig
                        .item_skin_mats
                        .get(k)
                        .and_then(|sm| lookup_bone(sm, bname))
                    {
                        return Some(m);
                    }
                }
                None
            });
        skin_cache.insert(bname, found);
        found
    };
    let mut lookup_rigid_bone = |bname: &'a str| -> Option<Mat4> {
        if let Some(&cached) = bone_cache.get(bname) {
            return cached;
        }
        let found = lookup_bone(bones, bname).or_else(|| lookup_bone(&rig.hero_bones, bname));
        bone_cache.insert(bname, found);
        found
    };
    for (i, &p) in snap.positions.iter().enumerate() {
        if skinned {
            // 1. Standard Source 2 `skinning` stream (`bone_index_and_weight`):
            // `p` is in bind-pose Source 2 inches, so `s2_world_to_gltf(p)` matches glTF
            // bind-pose vertex space and deforms via `world * inverse_bind`.
            if let Some(influences) = snap.skinning.get(i).filter(|v| !v.is_empty()) {
                let p_bind = s2_world_to_gltf(p);
                let mut acc = [0.0f32; 3];
                let mut n_acc = [0.0f32; 3];
                let mut total_w = 0.0f32;
                let n_bind = has_normals.then(|| s2_world_to_gltf(snap.normals[i]));
                for (bname, w) in influences {
                    if let Some(sm) = lookup_skin_mat(bname.as_str()) {
                        let tp = transform_point(&sm, p_bind);
                        acc[0] += tp[0] * *w;
                        acc[1] += tp[1] * *w;
                        acc[2] += tp[2] * *w;
                        if let Some(nb) = n_bind {
                            let tn = transform_dir(&sm, nb);
                            n_acc[0] += tn[0] * *w;
                            n_acc[1] += tn[1] * *w;
                            n_acc[2] += tn[2] * *w;
                        }
                        total_w += *w;
                    }
                }
                if total_w > 1e-5 {
                    pts.push([acc[0] / total_w, acc[1] / total_w, acc[2] / total_w]);
                    if has_normals {
                        norms.push(normalize(n_acc));
                    }
                    continue;
                }
            }
            // 2. Hitbox + hitbox_offset (bone-local offset).
            if let (Some(hb), Some(&off)) = (snap.hitboxes.get(i), snap.hitbox_offsets.get(i)) {
                if let Some(bm) = lookup_rigid_bone(hb.as_str()) {
                    let loc = [off[0] * S2_SCALE, off[1] * S2_SCALE, off[2] * S2_SCALE];
                    pts.push(transform_point(&bm, loc));
                    if has_normals {
                        norms.push(normalize(transform_dir(&bm, snap.normals[i])));
                    }
                    continue;
                }
            }
            // 3. Legacy `bone_index` + `string_list`.
            if let Some(&bi) = snap.bone_indices.get(i) {
                if let Some(bname) = snap.bone_names.get(bi) {
                    if let Some(bm) = lookup_rigid_bone(bname.as_str()) {
                        let loc = [p[0] * S2_SCALE, p[1] * S2_SCALE, p[2] * S2_SCALE];
                        pts.push(transform_point(&bm, loc));
                        if has_normals {
                            norms.push(normalize(transform_dir(&bm, snap.normals[i])));
                        }
                        continue;
                    }
                }
            }
            pts.push(s2_world_to_gltf(p));
            if has_normals {
                norms.push(normalize(s2_world_to_gltf(snap.normals[i])));
            }
        } else {
            pts.push([p[0] * S2_SCALE, p[1] * S2_SCALE, p[2] * S2_SCALE]);
            if has_normals {
                norms.push(normalize(snap.normals[i]));
            }
        }
    }
}
