//! Bakes a chosen material-group style (`model_skin` / `styles/<n>/skin`) into skin 0
//! of a compiled `.vmdl_c` (`DATA.m_materialGroups`, embedded `MDAT` drawcalls, and `RERL`).

use std::collections::HashMap;

use super::kv3_codec::{Kv3Doc, Kv3Node, Kv3Val, FLAG_RESOURCE};
use super::resource::{normalize_rerl_path, S2Resource};

/// Bakes `skin_index` (> 0) as the model's default material group (index 0) and
/// rewrites every embedded `MDAT` drawcall material reference accordingly.
/// Returns `true` if any block was modified.
pub fn bake_material_group(res: &mut S2Resource, skin_index: u32) -> bool {
    if skin_index == 0 {
        return false;
    }
    let Some(data_raw) = res.block(b"DATA") else {
        return false;
    };
    let Some(mut data_doc) = Kv3Doc::parse(data_raw) else {
        return false;
    };

    let (remap, new_materials) = {
        let Some(groups) = data_doc
            .root
            .get_mut("m_materialGroups")
            .and_then(Kv3Node::as_items_mut)
        else {
            return false;
        };
        let target_idx = skin_index as usize;
        if groups.len() <= target_idx {
            return false;
        }
        let base_mats = extract_materials(&groups[0]);
        let target_mats = extract_materials(&groups[target_idx]);
        if base_mats.is_empty() || target_mats.is_empty() {
            return false;
        }

        let mut remap = HashMap::new();
        let mut new_mats = Vec::new();
        for (src, dst) in base_mats.iter().zip(target_mats.iter()) {
            let s_norm = normalize_rerl_path(src);
            let d_norm = normalize_rerl_path(dst);
            if !s_norm.is_empty() && !d_norm.is_empty() && s_norm != d_norm {
                remap.insert(s_norm, dst.clone());
                new_mats.push(d_norm);
            }
        }
        if remap.is_empty() {
            return false;
        }

        // Bake chosen style into group 0 so the default skin uses the target materials.
        if let Some(target_mat_node) = groups[target_idx].get("m_materials").cloned() {
            groups[0].set_field("m_materials", target_mat_node);
        }
        (remap, new_mats)
    };

    res.set_block(b"DATA", data_doc.serialize_v4());

    // Rewrite material references inside every embedded MDAT block.
    let mdat_indices: Vec<usize> = res
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(i, (tag, _))| (tag == b"MDAT").then_some(i))
        .collect();

    for idx in mdat_indices {
        let Some(mut mdat_doc) = Kv3Doc::parse(&res.blocks[idx].1) else {
            continue;
        };
        if rewrite_mdat_materials(&mut mdat_doc.root, &remap) {
            res.set_block_at(idx, mdat_doc.serialize_v4());
        }
    }

    res.ensure_rerl_paths(&new_materials);
    true
}

fn extract_materials(group: &Kv3Node) -> Vec<String> {
    group
        .get("m_materials")
        .and_then(Kv3Node::as_items)
        .map(|items| {
            items
                .iter()
                .map(|n| n.as_str().unwrap_or("").trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn rewrite_mdat_materials(mdat_root: &mut Kv3Node, remap: &HashMap<String, String>) -> bool {
    let mut changed = false;
    let Some(scene_objs) = mdat_root
        .get_mut("m_sceneObjects")
        .and_then(Kv3Node::as_items_mut)
    else {
        return false;
    };
    for obj in scene_objs {
        if let Some(draw_calls) = obj.get_mut("m_drawCalls").and_then(Kv3Node::as_items_mut) {
            for dc in draw_calls {
                if let Some(mat) = dc.get_mut("m_material") {
                    if let Some(cur) = mat.as_str() {
                        let key = normalize_rerl_path(cur);
                        if let Some(replacement) = remap.get(&key) {
                            mat.val = Kv3Val::Str(replacement.clone());
                            if mat.flag == 0 {
                                mat.flag = FLAG_RESOURCE;
                            }
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s2patch::kv3_codec::{GENERIC_FORMAT_GUID, TY_OBJECT, TY_STRING};

    #[test]
    fn bake_material_group_rewrites_group0_mdat_and_rerl() {
        let data_doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![(
                "m_materialGroups".into(),
                Kv3Node::typed_arr(
                    TY_OBJECT,
                    0,
                    vec![
                        Kv3Node::obj(vec![
                            ("m_name".into(), Kv3Node::str("default")),
                            (
                                "m_materials".into(),
                                Kv3Node::typed_arr(
                                    TY_STRING,
                                    FLAG_RESOURCE,
                                    vec![Kv3Node::resource("materials/hero/base.vmat")],
                                ),
                            ),
                        ]),
                        Kv3Node::obj(vec![
                            ("m_name".into(), Kv3Node::str("style2")),
                            (
                                "m_materials".into(),
                                Kv3Node::typed_arr(
                                    TY_STRING,
                                    FLAG_RESOURCE,
                                    vec![Kv3Node::resource("materials/hero/style2.vmat")],
                                ),
                            ),
                        ]),
                    ],
                ),
            )]),
        };
        let mdat_doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![(
                "m_sceneObjects".into(),
                Kv3Node::typed_arr(
                    TY_OBJECT,
                    0,
                    vec![Kv3Node::obj(vec![(
                        "m_drawCalls".into(),
                        Kv3Node::typed_arr(
                            TY_OBJECT,
                            0,
                            vec![Kv3Node::obj(vec![(
                                "m_material".into(),
                                Kv3Node::resource("materials/hero/base.vmat"),
                            )])],
                        ),
                    )])],
                ),
            )]),
        };
        let mut res = S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![
                (*b"MDAT", mdat_doc.serialize_v4()),
                (*b"DATA", data_doc.serialize_v4()),
            ],
            trailing: Vec::new(),
        };

        assert!(bake_material_group(&mut res, 1));

        let data_after = Kv3Doc::parse(res.block(b"DATA").unwrap()).unwrap();
        let g0_mat = data_after
            .root
            .get("m_materialGroups")
            .unwrap()
            .as_items()
            .unwrap()[0]
            .get("m_materials")
            .unwrap()
            .as_items()
            .unwrap()[0]
            .as_str();
        assert_eq!(g0_mat, Some("materials/hero/style2.vmat"));

        let mdat_after = Kv3Doc::parse(res.block(b"MDAT").unwrap()).unwrap();
        let dc_mat = mdat_after
            .root
            .get("m_sceneObjects")
            .unwrap()
            .as_items()
            .unwrap()[0]
            .get("m_drawCalls")
            .unwrap()
            .as_items()
            .unwrap()[0]
            .get("m_material")
            .unwrap();
        assert_eq!(dc_mat.as_str(), Some("materials/hero/style2.vmat"));
        assert_eq!(dc_mat.flag, FLAG_RESOURCE);

        assert!(res
            .parse_rerl()
            .iter()
            .any(|(_, p)| p == "materials/hero/style2.vmat"));
    }
}
