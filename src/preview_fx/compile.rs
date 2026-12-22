use super::*;

mod build;
mod init;
mod ops;
mod snapshot;
mod types;

pub(super) use build::{build_emitter, TextureAtlasSink};
pub(super) use snapshot::skin_snapshot_into;
pub(super) use types::*;

pub(super) struct CompileContext<'a> {
    pub(super) all_vpcf: &'a HashMap<String, Kv3>,
    pub(super) snapshots: &'a HashMap<String, SnapshotData>,
    pub(super) eff: &'a EffectSpec,
    pub(super) rig: &'a ModelRig,
}

#[derive(Clone, Copy)]
pub(super) struct SystemCursor {
    pub(super) parent_idx: Option<usize>,
    pub(super) depth: u32,
}

pub(super) fn instantiate_system(
    path: &str,
    kv: &Kv3,
    ctx: &CompileContext<'_>,
    parent_cps: &CpBank,
    cursor: SystemCursor,
    sink: &mut TextureAtlasSink<'_, '_>,
    out: &mut Vec<EmitterState>,
) {
    if cursor.depth > 5 {
        return;
    }
    let mut cps = parent_cps.clone();
    if let Some(snap_path) = kv.get("m_hSnapshot").and_then(Kv3::as_str).map(norm_res) {
        let snap_cp = kv
            .get("m_nSnapshotControlPoint")
            .and_then(Kv3::as_i32)
            .unwrap_or(6)
            .clamp(0, 63) as usize;
        if let Some(s) = ctx.snapshots.get(&snap_path) {
            cps.snapshots.insert(snap_cp, s.clone());
        }
    }
    if cursor.depth > 0 {
        apply_pre_emission(kv, &mut cps, ctx.rig.entity_scale);
    }

    let my_idx = build_emitter(kv, &cps, ctx.eff, ctx.rig, cursor.parent_idx, sink).map(|e| {
        let idx = out.len();
        out.push(e);
        idx
    });
    let child_parent = my_idx.or(cursor.parent_idx);

    if let Some(kids) = kv.get("m_Children").and_then(Kv3::as_arr) {
        for (ci, k) in kids.iter().enumerate() {
            if k.get("m_bEndCap").and_then(Kv3::as_bool) == Some(true)
                || k.get("m_bDisableChild").and_then(Kv3::as_bool) == Some(true)
            {
                continue;
            }
            let Some(child_ref) = k.get("m_ChildRef").and_then(Kv3::as_str) else {
                continue;
            };
            let child_key = norm_res(child_ref);
            if child_key == path {
                continue;
            }
            let Some(child_kv) = ctx.all_vpcf.get(&child_key) else {
                continue;
            };
            let child_cps = remap_child_cps(kv, &cps, ci);
            let before = out.len();
            instantiate_system(
                &child_key,
                child_kv,
                ctx,
                &child_cps,
                SystemCursor {
                    parent_idx: child_parent,
                    depth: cursor.depth + 1,
                },
                sink,
                out,
            );
            if let Some(delay) = k.get("m_flDelay").and_then(Kv3::as_f32) {
                if delay > 0.0 {
                    for e in &mut out[before..] {
                        e.start_delay += delay;
                    }
                }
            }
        }
    }
}

fn clamp_time_range(op: &Kv3) -> (f32, f32) {
    let start_t = op
        .get("m_flStartTime")
        .and_then(Kv3::as_f32)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let min_end = (start_t + 1e-4).min(1.0);
    let end_t = op
        .get("m_flEndTime")
        .and_then(Kv3::as_f32)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(min_end, 1.0);
    (start_t, end_t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_time_range_handles_boundary_and_nan() {
        let kv = Kv3::parse(r#"{ m_flStartTime = 1.0 m_flEndTime = 1.0 }"#).unwrap();
        let (s, e) = clamp_time_range(&kv);
        assert_eq!((s, e), (1.0, 1.0));

        let kv_hi = Kv3::parse(r#"{ m_flStartTime = 0.99999 m_flEndTime = 0.5 }"#).unwrap();
        let (s, e) = clamp_time_range(&kv_hi);
        assert!(s <= e && e == 1.0);

        let kv_nan = Kv3::parse(r#"{ m_flStartTime = nan m_flEndTime = inf }"#).unwrap();
        let (s, e) = clamp_time_range(&kv_nan);
        assert_eq!((s, e), (0.0, 1.0));
    }
}
