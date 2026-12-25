//! Clean-room Source 2 binary resource & `.vmdl_c` model patchers for file mode.
//!
//! Enables styles (`model_skin`), bodygroups (`bodygroup_visibility` / `arcana_level`),
//! ambient effects (`particle_create`), merged wearables (empty slots & `additional_wearable`),
//! and online-safe animations (`ASEQ` alignment + `activity` modifier promotion) in pure file mode.

pub mod kv3_codec;
pub mod model_bodygroups;
pub mod model_merge;
pub mod model_particles;
pub mod model_sequences;
pub mod model_skin;
pub mod resource;

use model_sequences::ActivityModSpec;
use resource::S2Resource;

/// Patching instructions for a single output `.vmdl_c` file in file mode.
#[derive(Clone, Debug, Default)]
pub struct ModelPatchSpec {
    /// Material group index (`> 0`) to bake into skin 0.
    pub style_skin: u32,
    /// `(bodygroup_name, choice_index)` choices to bake into `m_nDefaultMeshGroupMask`.
    pub bodygroups: Vec<(String, u32)>,
    /// Ambient `.vpcf` paths (`particle_create`) to inject via `particle_cfg_list` + `RERL`.
    pub ambient_particles: Vec<String>,
    /// Item-gated `activity` modifiers to promote in `ASEQ` / `ANIM`.
    pub activity_modifiers: Vec<ActivityModSpec>,
    /// Optional raw bytes of the stock `.vmdl_c` being replaced, for online `ASEQ` index alignment.
    pub stock_model_for_seq_align: Option<Vec<u8>>,
    /// Wearable models (already patched with their own style/bodygroups/particles) to merge into this host model.
    pub merged_wearables: Vec<Vec<u8>>,
}

/// Outcome of `patch_vmdl_detailed`, reporting both patched bytes (if any) and indices
/// of any `merged_wearables` entries that failed to parse or merge.
#[derive(Clone, Debug, Default)]
pub struct PatchOutcome {
    pub bytes: Option<Vec<u8>>,
    pub failed_merges: Vec<usize>,
}

impl ModelPatchSpec {
    pub fn is_empty(&self) -> bool {
        self.style_skin == 0
            && self.bodygroups.is_empty()
            && self.ambient_particles.is_empty()
            && self.activity_modifiers.is_empty()
            && self.stock_model_for_seq_align.is_none()
            && self.merged_wearables.is_empty()
    }
}

/// Applies all requested binary patches to `raw_vmdl_c`, also reporting indices of any
/// wearable merges that failed.
pub fn patch_vmdl_detailed(raw_vmdl_c: &[u8], spec: &ModelPatchSpec) -> PatchOutcome {
    if spec.is_empty() {
        return PatchOutcome::default();
    }
    let Some(mut res) = S2Resource::parse(raw_vmdl_c) else {
        return PatchOutcome {
            bytes: None,
            failed_merges: (0..spec.merged_wearables.len()).collect(),
        };
    };
    let mut changed = false;
    let mut failed_merges = Vec::new();

    if spec.style_skin > 0 {
        changed |= model_skin::bake_material_group(&mut res, spec.style_skin);
    }
    if !spec.bodygroups.is_empty() {
        changed |= model_bodygroups::bake_bodygroups(&mut res, &spec.bodygroups);
    }
    if !spec.ambient_particles.is_empty() {
        changed |= model_particles::inject_ambient_particles(&mut res, &spec.ambient_particles);
    }
    if !spec.activity_modifiers.is_empty() {
        changed |= model_sequences::promote_activity_modifiers(&mut res, &spec.activity_modifiers);
    }
    if let Some(stock_bytes) = &spec.stock_model_for_seq_align {
        if let Some(stock_res) = S2Resource::parse(stock_bytes) {
            changed |= model_sequences::align_sequences_to_stock(&mut res, &stock_res);
        }
    }
    for (idx, wear_bytes) in spec.merged_wearables.iter().enumerate() {
        let merged = S2Resource::parse(wear_bytes)
            .is_some_and(|wear_res| model_merge::merge_wearable(&mut res, &wear_res));
        if merged {
            changed = true;
        } else {
            failed_merges.push(idx);
        }
    }

    PatchOutcome {
        bytes: changed.then(|| res.serialize()),
        failed_merges,
    }
}

/// Applies all requested binary patches to `raw_vmdl_c`.
/// Returns `Some(patched_bytes)` if at least one patch modified the model, or `None` if unchanged.
pub fn patch_vmdl(raw_vmdl_c: &[u8], spec: &ModelPatchSpec) -> Option<Vec<u8>> {
    patch_vmdl_detailed(raw_vmdl_c, spec).bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_vmdl_patch_pipeline_on_real_dota_arcana_if_installed() {
        let Some(exe) = crate::config::detect_dota() else {
            return;
        };
        let Some(game_dir) = crate::vpk::game_dir_from_exe(&exe.to_string_lossy()) else {
            return;
        };
        let pak_path = game_dir.join("pak01_dir.vpk");
        let Ok(mut pak) = crate::s2res::PakIndex::open(&pak_path) else {
            return;
        };
        let (Some(stock_tb), Some(arcana_tb), Some(armor_tb)) = (
            pak.read("models/heroes/terrorblade/terrorblade.vmdl_c"),
            pak.read("models/heroes/terrorblade/terrorblade_arcana.vmdl_c"),
            pak.read("models/heroes/terrorblade/armor.vmdl_c"),
        ) else {
            return;
        };

        let spec = ModelPatchSpec {
            style_skin: 0,
            bodygroups: vec![("arcana".into(), 1)],
            ambient_particles: vec![
                "particles/econ/items/terrorblade/terrorblade_horns_arcana/terrorblade_ambient_body_arcana_horns.vpcf"
                    .into(),
            ],
            activity_modifiers: vec![ActivityModSpec::unscoped("arcana")],
            stock_model_for_seq_align: Some(stock_tb),
            merged_wearables: vec![armor_tb],
        };
        let patched = patch_vmdl(&arcana_tb, &spec).expect("patch_vmdl should modify arcana");

        // Verify the resulting binary is valid to both S2Resource and legacy ResourceBlocks + KV3!
        let res = S2Resource::parse(&patched).expect("S2Resource must parse patched output");
        let blocks = crate::s2res::ResourceBlocks::parse(&patched)
            .expect("ResourceBlocks must parse patched output");
        let data = crate::s2res::parse_kv3_block(blocks.get(b"DATA").unwrap())
            .expect("DATA KV3 must parse cleanly");
        let kv_text = data
            .get("m_modelInfo")
            .and_then(|m| m.get("m_keyValueText"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(kv_text.contains("terrorblade_ambient_body_arcana_horns.vpcf"));
        assert!(res
            .parse_rerl()
            .iter()
            .any(|(_, p)| p.contains("terrorblade_ambient_body_arcana_horns.vpcf")));
        assert!(res
            .parse_rerl()
            .iter()
            .any(|(_, p)| p.contains("armor_color.vmat")));
        // Ensure ASEQ and ANIM blocks parse cleanly after sequence alignment & modifier promotion.
        assert!(crate::s2res::parse_kv3_block(blocks.get(b"ASEQ").unwrap()).is_some());
        assert!(crate::s2res::parse_kv3_block(blocks.get(b"ANIM").unwrap()).is_some());
    }
}
