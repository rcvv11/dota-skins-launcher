//! Clean-room Source 2 binary resource & `.vmdl_c` model patchers for file mode.
//!
//! Enables styles (`model_skin`), bodygroups (`bodygroup_visibility` / `arcana_level`),
//! and ambient effects (`particle_create`) in pure file mode.

pub mod kv3_codec;
pub mod model_bodygroups;
pub mod model_particles;
pub mod model_skin;
pub mod resource;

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
}

impl ModelPatchSpec {
    pub fn is_empty(&self) -> bool {
        self.style_skin == 0 && self.bodygroups.is_empty() && self.ambient_particles.is_empty()
    }
}

/// Applies all requested binary patches to `raw_vmdl_c`.
/// Returns `Some(patched_bytes)` if at least one patch modified the model, or `None` if unchanged.
pub fn patch_vmdl(raw_vmdl_c: &[u8], spec: &ModelPatchSpec) -> Option<Vec<u8>> {
    if spec.is_empty() {
        return None;
    }
    let mut res = S2Resource::parse(raw_vmdl_c)?;
    let mut changed = false;

    if spec.style_skin > 0 {
        changed |= model_skin::bake_material_group(&mut res, spec.style_skin);
    }
    if !spec.bodygroups.is_empty() {
        changed |= model_bodygroups::bake_bodygroups(&mut res, &spec.bodygroups);
    }
    if !spec.ambient_particles.is_empty() {
        changed |= model_particles::inject_ambient_particles(&mut res, &spec.ambient_particles);
    }

    changed.then(|| res.serialize())
}
