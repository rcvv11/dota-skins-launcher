//! Online sequence alignment (`ASEQ`) and item activity-modifier promotion (`ANIM` + `ASEQ`)
//! for compiled `.vmdl_c` models in file mode.
//!
//! 1. **Sequence alignment**: Valve game servers replicate animations by sequence index.
//!    When a replacement model (arcana, persona, custom model) replaces a stock model,
//!    reordering `ASEQ.m_localS1SeqDescArray` and `ASEQ.m_localSequenceNameArray` to
//!    preserve the stock model's index order keeps online animations synchronized.
//! 2. **Activity modifier promotion**: Strips item-gated activity modifiers (from
//!    `items_game.txt` `"type" "activity"`) on clips/sequences and zeroes conflicting
//!    unmodified vanilla weights for the same `(ACT_*, gameplay_modifiers)` signature so
//!    arcana/immortal stances and animations play in pure file mode without DLL hooks.

use std::collections::{HashMap, HashSet};

use super::kv3_codec::{Kv3Doc, Kv3Node, Kv3Val, TY_OBJECT};
use super::resource::S2Resource;

/// Activity modifier rule extracted from `items_game.txt` `"type" "activity"`.
/// When `scoped_activity` is `Some("act_dota_attack")`, only clips whose primary
/// `ACT_*` matches that activity are promoted; `None` applies to all activities (`"ALL"`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActivityModSpec {
    pub scoped_activity: Option<String>,
    pub modifier: String,
}

impl ActivityModSpec {
    pub fn unscoped(modifier: impl Into<String>) -> Self {
        Self {
            scoped_activity: None,
            modifier: modifier.into(),
        }
    }

    pub fn scoped(asset: Option<&str>, modifier: impl Into<String>) -> Self {
        let scoped_activity = asset
            .map(str::trim)
            .filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case("all"))
            .map(str::to_ascii_lowercase)
            .filter(|a| a.starts_with("act_"));
        Self {
            scoped_activity,
            modifier: modifier.into(),
        }
    }
}

/// Promotes clips/sequences carrying any of `active_modifiers` (case-insensitive,
/// respecting optional `ACT_*` scoping) across both `ASEQ` and `ANIM` blocks of `res`.
pub fn promote_activity_modifiers(
    res: &mut S2Resource,
    active_modifiers: &[ActivityModSpec],
) -> bool {
    let mut unscoped_mods: HashSet<String> = HashSet::new();
    let mut scoped_mods: HashMap<String, HashSet<String>> = HashMap::new();
    for spec in active_modifiers {
        let m = spec.modifier.trim().to_ascii_lowercase();
        if m.is_empty() || m.starts_with("act_") {
            continue;
        }
        if let Some(act) = spec
            .scoped_activity
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty() && a.to_ascii_lowercase().starts_with("act_"))
        {
            scoped_mods
                .entry(act.to_ascii_lowercase())
                .or_default()
                .insert(m);
        } else {
            unscoped_mods.insert(m);
        }
    }
    if unscoped_mods.is_empty() && scoped_mods.is_empty() {
        return false;
    }

    let mut changed = false;
    for (tag, array_key) in [
        (*b"ASEQ", "m_localS1SeqDescArray"),
        (*b"ANIM", "m_animArray"),
    ] {
        let indices: Vec<usize> = res
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, (t, _))| (*t == tag).then_some(i))
            .collect();
        for idx in indices {
            let Some(mut doc) = Kv3Doc::parse(&res.blocks[idx].1) else {
                continue;
            };
            if promote_in_array(&mut doc.root, array_key, &unscoped_mods, &scoped_mods) {
                res.set_block_at(idx, doc.serialize_v4());
                changed = true;
            }
        }
    }
    changed
}

fn promote_in_array(
    root: &mut Kv3Node,
    array_key: &str,
    unscoped_mods: &HashSet<String>,
    scoped_mods: &HashMap<String, HashSet<String>>,
) -> bool {
    let Some(items) = root.get_mut(array_key).and_then(Kv3Node::as_items_mut) else {
        return false;
    };

    // Pass 1: strip matching active_mods from clips that carry them, recording promoted signatures.
    let mut promoted_flags = vec![false; items.len()];
    let mut promoted_sigs: HashSet<(String, Vec<String>)> = HashSet::new();
    let mut changed = false;

    for (i, item) in items.iter_mut().enumerate() {
        let Some(acts) = item
            .get_mut("m_activityArray")
            .and_then(Kv3Node::as_items_mut)
        else {
            continue;
        };
        let primary_act = clip_activity_signature(acts).map(|(act, _)| act);
        let scoped_for_clip = primary_act.as_deref().and_then(|a| scoped_mods.get(a));
        let matches_mod = |name: &str| {
            let lower = name.trim().to_ascii_lowercase();
            unscoped_mods.contains(&lower)
                || scoped_for_clip.is_some_and(|set| set.contains(&lower))
        };
        let has_match = acts.iter().any(|a| {
            a.get("m_name")
                .and_then(Kv3Node::as_str)
                .is_some_and(matches_mod)
        });
        if !has_match {
            continue;
        }
        acts.retain(|a| {
            a.get("m_name")
                .and_then(Kv3Node::as_str)
                .is_none_or(|n| !matches_mod(n))
        });
        promoted_flags[i] = true;
        changed = true;

        if let Some(sig) = clip_activity_signature(acts) {
            promoted_sigs.insert(sig);
        }
    }

    if !changed {
        return false;
    }

    // Pass 2: demote unmodified clips that share the exact `(ACT_*, remaining_mods)` signature
    // so the engine consistently plays the promoted item animation instead of mixing with stock.
    for (i, item) in items.iter_mut().enumerate() {
        if promoted_flags[i] {
            continue;
        }
        let Some(acts) = item
            .get_mut("m_activityArray")
            .and_then(Kv3Node::as_items_mut)
        else {
            continue;
        };
        let Some(sig) = clip_activity_signature(acts) else {
            continue;
        };
        if !promoted_sigs.contains(&sig) {
            continue;
        }
        for a in acts.iter_mut() {
            if a.get("m_name")
                .and_then(Kv3Node::as_str)
                .is_some_and(|n| n.trim().to_ascii_lowercase() == sig.0)
            {
                if let Some(w) = a.get_mut("m_nWeight") {
                    w.set_i32_preserving_type(0);
                }
            }
        }
    }

    true
}

fn clip_activity_signature(acts: &[Kv3Node]) -> Option<(String, Vec<String>)> {
    let mut primary: Option<String> = None;
    let mut mods: Vec<String> = Vec::new();
    for a in acts {
        let Some(name) = a.get("m_name").and_then(Kv3Node::as_str) else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        if lower.starts_with("act_") {
            let weight = a.get("m_nWeight").and_then(Kv3Node::as_i64).unwrap_or(1);
            if weight > 0 && primary.is_none() {
                primary = Some(lower);
            }
        } else if !mods.contains(&lower) {
            mods.push(lower);
        }
    }
    mods.sort();
    Some((primary?, mods))
}

/// Aligns `target`'s `ASEQ` sequence table order to `stock`'s `ASEQ` order so server-replicated
/// sequence indices resolve to the intended animations in online matches.
pub fn align_sequences_to_stock(target: &mut S2Resource, stock: &S2Resource) -> bool {
    let (Some(t_raw), Some(s_raw)) = (target.block(b"ASEQ"), stock.block(b"ASEQ")) else {
        return false;
    };
    let (Some(mut t_doc), Some(s_doc)) = (Kv3Doc::parse(t_raw), Kv3Doc::parse(s_raw)) else {
        return false;
    };

    let Some(stock_s1) = s_doc
        .root
        .get("m_localS1SeqDescArray")
        .and_then(Kv3Node::as_items)
        .filter(|a| !a.is_empty())
    else {
        return false;
    };
    let Some(target_s1) = t_doc
        .root
        .get("m_localS1SeqDescArray")
        .and_then(Kv3Node::as_items)
        .filter(|a| !a.is_empty())
    else {
        return false;
    };

    let stock_names: Vec<String> = stock_s1
        .iter()
        .map(|s| {
            s.get("m_sName")
                .and_then(Kv3Node::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .collect();
    let target_names: Vec<String> = target_s1
        .iter()
        .map(|s| {
            s.get("m_sName")
                .and_then(Kv3Node::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .collect();

    // Already aligned prefix -> nothing to do.
    if target_names.len() >= stock_names.len()
        && stock_names
            .iter()
            .zip(target_names.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    {
        return false;
    }

    // Index target sequences by exact lowercase name, full `(ACT_*, mods)` signature,
    // and fallback primary `ACT_*` activity.
    let mut by_name: HashMap<String, usize> = HashMap::with_capacity(target_s1.len());
    let mut by_sig: HashMap<(String, Vec<String>), Vec<usize>> = HashMap::new();
    let mut by_activity: HashMap<String, Vec<usize>> = HashMap::new();
    for (ti, seq) in target_s1.iter().enumerate() {
        let lower = target_names[ti].to_ascii_lowercase();
        if !lower.is_empty() {
            by_name.entry(lower).or_insert(ti);
        }
        if let Some(acts) = seq.get("m_activityArray").and_then(Kv3Node::as_items) {
            if let Some((act, mods)) = clip_activity_signature(acts) {
                by_sig.entry((act.clone(), mods)).or_default().push(ti);
                by_activity.entry(act).or_default().push(ti);
            }
        }
    }

    // Fallback sequence (prefer idle, else 0) when a stock slot has no match at all.
    let fallback_idx = by_activity
        .get("act_dota_idle")
        .and_then(|v| v.first().copied())
        .or_else(|| {
            target_names
                .iter()
                .position(|n| n.to_ascii_lowercase().contains("idle"))
        })
        .unwrap_or(0);

    let mut used = vec![false; target_s1.len()];
    let mut new_s1: Vec<Kv3Node> = Vec::with_capacity(stock_s1.len().max(target_s1.len()));

    for (si, stock_seq) in stock_s1.iter().enumerate() {
        let s_name = &stock_names[si];
        let s_lower = s_name.to_ascii_lowercase();

        let matched = by_name.get(&s_lower).copied().or_else(|| {
            let acts = stock_seq
                .get("m_activityArray")
                .and_then(Kv3Node::as_items)?;
            let sig = clip_activity_signature(acts)?;
            if let Some(cands) = by_sig.get(&sig) {
                if let Some(idx) = cands
                    .iter()
                    .copied()
                    .find(|&idx| !used[idx])
                    .or_else(|| cands.first().copied())
                {
                    return Some(idx);
                }
            }
            let cands = by_activity.get(&sig.0)?;
            cands
                .iter()
                .copied()
                .find(|&idx| !used[idx])
                .or_else(|| cands.first().copied())
        });

        let chosen_idx = matched.unwrap_or(fallback_idx);
        let already_used = used[chosen_idx];
        used[chosen_idx] = true;

        let mut seq_node = target_s1[chosen_idx].clone();
        if already_used && !s_name.is_empty() {
            seq_node.set_field("m_sName", Kv3Node::str(s_name.clone()));
        }
        new_s1.push(seq_node);
    }

    // Append any remaining target-only sequences after the aligned stock prefix.
    for (ti, seq) in target_s1.iter().enumerate() {
        if !used[ti] {
            new_s1.push(seq.clone());
        }
    }

    // IMPORTANT: Never rebuild or overwrite `m_localSequenceNameArray` — in Source 2 ASEQ,
    // it is the symbol table indexed by `m_fetch.m_localReferenceArray` and
    // `m_autoLayerArray[].m_nLocalReference` (which are NOT parallel to `m_localS1SeqDescArray`).
    t_doc.root.set_field(
        "m_localS1SeqDescArray",
        Kv3Node::typed_arr(TY_OBJECT, 0, new_s1),
    );

    target.set_block(b"ASEQ", t_doc.serialize_v4());
    true
}

/// Checks if a KV3 `m_sName` field is non-empty (used in tests).
#[allow(dead_code)]
pub(crate) fn seq_names(res: &S2Resource) -> Vec<String> {
    res.block(b"ASEQ")
        .and_then(Kv3Doc::parse)
        .and_then(|d| {
            d.root
                .get("m_localS1SeqDescArray")
                .and_then(Kv3Node::as_items)
                .map(|items| {
                    items
                        .iter()
                        .map(|n| match n.get("m_sName").map(|s| &s.val) {
                            Some(Kv3Val::Str(s)) => s.clone(),
                            _ => String::new(),
                        })
                        .collect()
                })
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s2patch::kv3_codec::{GENERIC_FORMAT_GUID, TY_STRING};

    fn make_seq(name: &str, acts: &[(&str, i32)]) -> Kv3Node {
        Kv3Node::obj(vec![
            ("m_sName".into(), Kv3Node::str(name)),
            (
                "m_activityArray".into(),
                Kv3Node::typed_arr(
                    TY_OBJECT,
                    0,
                    acts.iter()
                        .map(|(n, w)| {
                            Kv3Node::obj(vec![
                                ("m_name".into(), Kv3Node::str(*n)),
                                ("m_nWeight".into(), Kv3Node::i32(*w)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }

    fn make_aseq_res(seqs: Vec<Kv3Node>) -> S2Resource {
        let names = seqs
            .iter()
            .map(|s| Kv3Node::str(s.get("m_sName").unwrap().as_str().unwrap()))
            .collect();
        let doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![
                (
                    "m_localSequenceNameArray".into(),
                    Kv3Node::typed_arr(TY_STRING, 0, names),
                ),
                (
                    "m_localS1SeqDescArray".into(),
                    Kv3Node::typed_arr(TY_OBJECT, 0, seqs),
                ),
            ]),
        };
        S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![(*b"ASEQ", doc.serialize_v4())],
            trailing: Vec::new(),
        }
    }

    #[test]
    fn promotes_active_modifier_and_demotes_stock_conflict_only() {
        let mut res = make_aseq_res(vec![
            make_seq("run_vanilla", &[("ACT_DOTA_RUN", 1)]),
            make_seq("run_injured", &[("ACT_DOTA_RUN", 1), ("injured", 1)]),
            make_seq("run_arcana", &[("ACT_DOTA_RUN", 1), ("arcana", 1)]),
        ]);

        assert!(promote_activity_modifiers(
            &mut res,
            &[ActivityModSpec::unscoped("arcana")]
        ));

        let doc = Kv3Doc::parse(res.block(b"ASEQ").unwrap()).unwrap();
        let seqs = doc
            .root
            .get("m_localS1SeqDescArray")
            .unwrap()
            .as_items()
            .unwrap();

        // Vanilla run weight zeroed.
        assert_eq!(
            seqs[0].get("m_activityArray").unwrap().as_items().unwrap()[0]
                .get("m_nWeight")
                .unwrap()
                .as_i64(),
            Some(0)
        );
        // Injured run preserved intact.
        let injured_acts = seqs[1].get("m_activityArray").unwrap().as_items().unwrap();
        assert_eq!(injured_acts.len(), 2);
        assert_eq!(injured_acts[0].get("m_nWeight").unwrap().as_i64(), Some(1));
        // Arcana run had "arcana" stripped and keeps weight 1.
        let arcana_acts = seqs[2].get("m_activityArray").unwrap().as_items().unwrap();
        assert_eq!(arcana_acts.len(), 1);
        assert_eq!(
            arcana_acts[0].get("m_name").unwrap().as_str(),
            Some("ACT_DOTA_RUN")
        );
        assert_eq!(arcana_acts[0].get("m_nWeight").unwrap().as_i64(), Some(1));
    }

    #[test]
    fn scoped_activity_modifier_only_promotes_matching_activity() {
        let mut res = make_aseq_res(vec![
            make_seq("attack_vanilla", &[("ACT_DOTA_ATTACK", 1)]),
            make_seq("attack_mod", &[("ACT_DOTA_ATTACK", 1), ("odachi", 1)]),
            make_seq("run_vanilla", &[("ACT_DOTA_RUN", 1)]),
            make_seq("run_mod", &[("ACT_DOTA_RUN", 1), ("odachi", 1)]),
        ]);

        assert!(promote_activity_modifiers(
            &mut res,
            &[ActivityModSpec::scoped(Some("ACT_DOTA_ATTACK"), "odachi")]
        ));

        let doc = Kv3Doc::parse(res.block(b"ASEQ").unwrap()).unwrap();
        let seqs = doc
            .root
            .get("m_localS1SeqDescArray")
            .unwrap()
            .as_items()
            .unwrap();
        // Attack vanilla demoted, attack_mod stripped.
        assert_eq!(
            seqs[0].get("m_activityArray").unwrap().as_items().unwrap()[0]
                .get("m_nWeight")
                .unwrap()
                .as_i64(),
            Some(0)
        );
        assert_eq!(
            seqs[1]
                .get("m_activityArray")
                .unwrap()
                .as_items()
                .unwrap()
                .len(),
            1
        );
        // Run untouched because modifier was scoped to ACT_DOTA_ATTACK.
        assert_eq!(
            seqs[2].get("m_activityArray").unwrap().as_items().unwrap()[0]
                .get("m_nWeight")
                .unwrap()
                .as_i64(),
            Some(1)
        );
        assert_eq!(
            seqs[3]
                .get("m_activityArray")
                .unwrap()
                .as_items()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn aligns_target_sequences_to_stock_order_without_corrupting_symbol_table() {
        let stock = make_aseq_res(vec![
            make_seq("bindpose", &[]),
            make_seq("idle", &[("ACT_DOTA_IDLE", 1)]),
            make_seq("idle_agg", &[("ACT_DOTA_IDLE", 1), ("aggressive", 1)]),
            make_seq("run", &[("ACT_DOTA_RUN", 1)]),
            make_seq("attack", &[("ACT_DOTA_ATTACK", 1)]),
        ]);
        let target_doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![
                (
                    "m_localSequenceNameArray".into(),
                    Kv3Node::typed_arr(
                        TY_STRING,
                        0,
                        vec![
                            Kv3Node::str("@clip_run"),
                            Kv3Node::str("@clip_turns"),
                            Kv3Node::str("@clip_idle"),
                        ],
                    ),
                ),
                (
                    "m_localS1SeqDescArray".into(),
                    Kv3Node::typed_arr(
                        TY_OBJECT,
                        0,
                        vec![
                            make_seq("run", &[("ACT_DOTA_RUN", 1)]),
                            make_seq("arcana_special", &[("ACT_DOTA_VICTORY", 1)]),
                            make_seq("bindpose", &[]),
                            make_seq(
                                "arcana_idle_agg",
                                &[("ACT_DOTA_IDLE", 1), ("aggressive", 1)],
                            ),
                            make_seq("arcana_idle", &[("ACT_DOTA_IDLE", 1)]),
                        ],
                    ),
                ),
            ]),
        };
        let mut target = S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![(*b"ASEQ", target_doc.serialize_v4())],
            trailing: Vec::new(),
        };

        assert!(align_sequences_to_stock(&mut target, &stock));
        let names = seq_names(&target);
        assert_eq!(names[0], "bindpose");
        assert_eq!(names[1], "arcana_idle"); // matched exact (ACT_DOTA_IDLE, [])
        assert_eq!(names[2], "arcana_idle_agg"); // matched exact (ACT_DOTA_IDLE, ["aggressive"])
        assert_eq!(names[3], "run");
        assert_eq!(names[4], "attack"); // filled via fallback clone named "attack"
        assert_eq!(names[5], "arcana_special"); // extra sequence appended after stock prefix

        // Symbol table m_localSequenceNameArray MUST stay verbatim for m_fetch / m_autoLayerArray.
        let after = Kv3Doc::parse(target.block(b"ASEQ").unwrap()).unwrap();
        let sym: Vec<&str> = after
            .root
            .get("m_localSequenceNameArray")
            .unwrap()
            .as_items()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        assert_eq!(sym, vec!["@clip_run", "@clip_turns", "@clip_idle"]);
    }
}
