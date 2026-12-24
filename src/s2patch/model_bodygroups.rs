//! Bakes `bodygroup_visibility` and `arcana_level` mesh-group choices into
//! `DATA.m_nDefaultMeshGroupMask` on compiled `.vmdl_c` models.

use super::kv3_codec::{Kv3Doc, Kv3Node};
use super::resource::S2Resource;

/// Applies `(group_name, choice_index)` pairs to `DATA.m_nDefaultMeshGroupMask`.
///
/// Source 2 names mesh-group bits in `DATA.m_meshGroups` as `<group>_@<choice>` or
/// `<group>_@<choice>_<label>` (for example `"arcana_@0_default"`, `"arcana_@1_lvl2"`).
/// For each requested `(group, choice)`, all bits belonging to `group` are cleared and
/// the matching choice bit(s) are set.
pub fn bake_bodygroups(res: &mut S2Resource, choices: &[(String, u32)]) -> bool {
    if choices.is_empty() {
        return false;
    }
    let Some(data_raw) = res.block(b"DATA") else {
        return false;
    };
    let Some(mut data_doc) = Kv3Doc::parse(data_raw) else {
        return false;
    };
    if !apply_bodygroups_to_doc(&mut data_doc.root, choices) {
        return false;
    }
    res.set_block(b"DATA", data_doc.serialize_v4());
    true
}

pub(crate) fn apply_bodygroups_to_doc(data_root: &mut Kv3Node, choices: &[(String, u32)]) -> bool {
    let names: Vec<String> = data_root
        .get("m_meshGroups")
        .and_then(Kv3Node::as_items)
        .map(|items| {
            items
                .iter()
                .take(64)
                .map(|n| n.as_str().unwrap_or("").trim().to_string())
                .collect()
        })
        .unwrap_or_default();
    if names.is_empty() {
        return false;
    }

    let orig_mask = data_root
        .get("m_nDefaultMeshGroupMask")
        .and_then(Kv3Node::as_u64_mask)
        .unwrap_or(0);
    let mut mask = orig_mask;

    for (group, wanted_choice) in choices {
        let g_lower = group.trim().to_ascii_lowercase();
        if g_lower.is_empty() {
            continue;
        }
        let prefix = format!("{g_lower}_@");
        let mut group_bits = 0u64;
        let mut set_bits = 0u64;

        for (bit, raw_name) in names.iter().enumerate() {
            let lower = raw_name.to_ascii_lowercase();
            let parsed_choice = if let Some(rest) = lower.strip_prefix(&prefix) {
                rest.split('_').next().and_then(|s| s.parse::<u32>().ok())
            } else if lower == g_lower {
                // Single-bit toggle group without `@<n>` suffix: choice > 0 enables it.
                Some(1)
            } else {
                None
            };
            if let Some(choice) = parsed_choice {
                let bit_mask = 1u64 << bit;
                group_bits |= bit_mask;
                if choice == *wanted_choice {
                    set_bits |= bit_mask;
                }
            }
        }

        if group_bits != 0 && (set_bits != 0 || *wanted_choice == 0) {
            mask = (mask & !group_bits) | set_bits;
        }
    }

    if mask == orig_mask {
        return false;
    }
    if let Some(field) = data_root.get_mut("m_nDefaultMeshGroupMask") {
        field.set_u64_preserving_type(mask);
    } else {
        data_root.set_field("m_nDefaultMeshGroupMask", Kv3Node::u64(mask));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s2patch::kv3_codec::{GENERIC_FORMAT_GUID, TY_STRING};

    #[test]
    fn bake_bodygroups_updates_arcana_and_named_groups() {
        let data_doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![
                (
                    "m_meshGroups".into(),
                    Kv3Node::typed_arr(
                        TY_STRING,
                        0,
                        vec![
                            Kv3Node::str("arcana_@0_base"),
                            Kv3Node::str("arcana_@1_unlocked"),
                            Kv3Node::str("cape_@0_off"),
                            Kv3Node::str("cape_@1_on"),
                        ],
                    ),
                ),
                ("m_nDefaultMeshGroupMask".into(), Kv3Node::u64(0b0101)),
            ]),
        };
        let mut res = S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![(*b"DATA", data_doc.serialize_v4())],
            trailing: Vec::new(),
        };

        assert!(bake_bodygroups(
            &mut res,
            &[("arcana".into(), 1), ("cape".into(), 1)]
        ));

        let after = Kv3Doc::parse(res.block(b"DATA").unwrap()).unwrap();
        assert_eq!(
            after
                .root
                .get("m_nDefaultMeshGroupMask")
                .and_then(Kv3Node::as_u64_mask),
            Some(0b1010)
        );
    }

    #[test]
    fn bake_bodygroups_preserves_other_bits_when_default_mask_is_signed_minus_one() {
        let data_doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![
                (
                    "m_meshGroups".into(),
                    Kv3Node::typed_arr(
                        TY_STRING,
                        0,
                        vec![
                            Kv3Node::str("body_@0_base"),
                            Kv3Node::str("arm_@0_show"),
                            Kv3Node::str("arm_@1_hide"),
                        ],
                    ),
                ),
                ("m_nDefaultMeshGroupMask".into(), Kv3Node::i32(-1)),
            ]),
        };
        let mut res = S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![(*b"DATA", data_doc.serialize_v4())],
            trailing: Vec::new(),
        };

        assert!(bake_bodygroups(&mut res, &[("arm".into(), 1)]));
        let after = Kv3Doc::parse(res.block(b"DATA").unwrap()).unwrap();
        let mask = after
            .root
            .get("m_nDefaultMeshGroupMask")
            .and_then(Kv3Node::as_u64_mask)
            .unwrap();
        // Bit 1 (arm_@0_show) cleared; bit 0 (body_@0_base), bit 2 (arm_@1_hide), and upper bits preserved.
        assert_eq!(mask, !(1u64 << 1));
    }
}
