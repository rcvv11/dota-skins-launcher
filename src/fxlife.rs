use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::extract::Req;
use crate::kv3::Kv3;

/// Extracts child `.vpcf` paths and `[endless, emits, ends]` flags directly from a `.vpcf_c` KV3 tree.
pub fn parse_effect_kv3(root: &Kv3) -> Vec<Vec<String>> {
    let children: Vec<String> = root
        .get("m_Children")
        .and_then(Kv3::as_arr)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.get("m_ChildRef").and_then(Kv3::as_str))
                .filter(|p| p.ends_with(".vpcf"))
                .map(str::to_ascii_lowercase)
                .collect()
        })
        .unwrap_or_default();
    let flag = |b: bool| if b { "1" } else { "0" }.to_string();
    let endless = emits_without_end(root);
    let has_emit = emits(root);
    let ends = ends_by_itself(root, endless, has_emit);
    vec![children, vec![flag(endless), flag(has_emit), flag(ends)]]
}

fn emitter_classes(root: &Kv3) -> impl Iterator<Item = (&Kv3, &str)> {
    root.get("m_Emitters")
        .and_then(Kv3::as_arr)
        .into_iter()
        .flatten()
        .filter_map(|op| Some((op, op.get("_class")?.as_str()?)))
}

fn operator_classes(root: &Kv3) -> impl Iterator<Item = &str> {
    root.get("m_Operators")
        .and_then(Kv3::as_arr)
        .into_iter()
        .flatten()
        .filter_map(|op| op.get("_class")?.as_str())
}

fn emits_without_end(root: &Kv3) -> bool {
    for (op, cls) in emitter_classes(root) {
        if cls == "C_OP_MaintainEmitter" {
            return true;
        }
        if cls == "C_OP_ContinuousEmitter" && !has_duration(op) {
            return true;
        }
    }
    false
}

fn emits(root: &Kv3) -> bool {
    emitter_classes(root).any(|(_, cls)| cls.starts_with("C_OP_") && cls.ends_with("Emitter"))
}

fn ends_by_itself(root: &Kv3, endless: bool, has_emit: bool) -> bool {
    if !has_emit {
        return true;
    }
    let has_decay = operator_classes(root).any(|c| c == "C_OP_Decay");
    let has_endcap_or_restart = operator_classes(root)
        .any(|c| c.starts_with("C_OP_EndCap") || c.starts_with("C_OP_Restart"));
    let recreates = root
        .get("m_flMaxRecreationTime")
        .and_then(Kv3::as_f32)
        .is_some_and(|v| v != 0.0);
    !endless && has_decay && !has_endcap_or_restart && !recreates
}

fn has_duration(op: &Kv3) -> bool {
    let Some(dur) = op.get("m_flEmissionDuration") else {
        return false;
    };
    if let Some(v) = dur.as_f32() {
        return v > 0.0;
    }
    let literal = dur
        .get("m_nType")
        .and_then(Kv3::as_str)
        .is_some_and(|t| t.contains("PF_TYPE_LITERAL"));
    let value = dur.get("m_flLiteralValue").and_then(Kv3::as_f32);
    !literal || value.is_some_and(|v| v > 0.0)
}

/// How an effect lives, its children counted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Life {
    /// Something in it emits without end.
    pub endless: bool,
    /// Something in it emits, and all of it ends by itself.
    pub ends: bool,
}

/// How effects (`.vpcf`) live, their children read too. An effect not found counts as
/// neither endless nor surely ending.
pub fn lives(pak: &Path, effects: &[String]) -> HashMap<String, Life> {
    let mut info: HashMap<String, ([bool; 3], Vec<String>)> = HashMap::new();
    let mut known: HashSet<String> = HashSet::new();
    let mut want: Vec<String> = effects
        .iter()
        .map(|e| e.trim().to_ascii_lowercase())
        .collect();
    for _ in 0..8 {
        let mut missing: Vec<String> = want
            .iter()
            .filter(|e| !info.contains_key(*e))
            .cloned()
            .collect();
        missing.sort();
        missing.dedup();
        if missing.is_empty() {
            break;
        }
        let got = crate::skins::data_cached(pak, &missing, "effect_life2.txt", parse_effect_kv3);
        let mut next = Vec::new();
        for e in missing {
            let entry = got.get(&e).map(|g| {
                let f = g.get(1).cloned().unwrap_or_default();
                let on = |i: usize| f.get(i).map(String::as_str) == Some("1");
                (
                    [on(0), on(1), on(2)],
                    g.first().cloned().unwrap_or_default(),
                )
            });
            if entry.is_some() {
                known.insert(e.clone());
            }
            let (flags, children) = entry.unwrap_or(([false, false, false], Vec::new()));
            next.extend(children.iter().cloned());
            info.insert(e, (flags, children));
        }
        want = next;
    }
    // over the tree: something emits without end; something emits; all of it known and ending
    fn walk(
        e: &str,
        info: &HashMap<String, ([bool; 3], Vec<String>)>,
        known: &HashSet<String>,
        seen: &mut HashSet<String>,
    ) -> (bool, bool, bool) {
        if !seen.insert(e.to_string()) {
            return (false, false, true);
        }
        let Some((f, children)) = info.get(e) else {
            return (false, false, false);
        };
        let mut acc = (f[0], f[1], known.contains(e) && f[2]);
        for c in children {
            let (endless, emits, ends) = walk(c, info, known, seen);
            acc = (acc.0 || endless, acc.1 || emits, acc.2 && ends);
        }
        acc
    }
    effects
        .iter()
        .map(|e| {
            let key = e.trim().to_ascii_lowercase();
            let (endless, emits, ends) = walk(&key, &info, &known, &mut HashSet::new());
            (
                key,
                Life {
                    endless,
                    ends: emits && ends && !endless,
                },
            )
        })
        .collect()
}

/// Drops the effect swaps that would put an effect which never ends by itself in
/// place of one that does. Returns the swaps left out (for the log).
pub fn drop_endless_swaps(pak: &Path, reqs: &mut Vec<Req>) -> Vec<Req> {
    let plain = |p: &str| p.strip_suffix("_c").unwrap_or(p).to_ascii_lowercase();
    let effects: Vec<String> = reqs
        .iter()
        .filter(|r| r.src.ends_with(".vpcf_c") && r.dst.ends_with(".vpcf_c"))
        .flat_map(|r| [plain(&r.src), plain(&r.dst)])
        .collect();
    if effects.is_empty() {
        return Vec::new();
    }
    let life = lives(pak, &effects);
    let unsafe_swap = |r: &Req| {
        r.src.ends_with(".vpcf_c")
            && r.dst.ends_with(".vpcf_c")
            && life.get(&plain(&r.src)).is_some_and(|l| l.endless)
            && life.get(&plain(&r.dst)).is_some_and(|l| l.ends)
    };
    let dropped: Vec<Req> = reqs.iter().filter(|r| unsafe_swap(r)).cloned().collect();
    reqs.retain(|r| !unsafe_swap(r));
    dropped
}
