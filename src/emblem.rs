//! Emblem visual and attack effect resolution (memory mode glow/attack lines, file mode selection ring).

use crate::extract::{compiled_path, Req};
use crate::visuals::{ItemRef, Table};

/// The particle the client draws under the selected unit.
pub const RING: &str = "particles/ui_mouseactions/selected_ring.vpcf";

/// Entities that only exist in the loadout preview, not in a match.
const PREVIEW_ASSET: &str = "npc_dota_loadout_generic";

/// The preset's emblem (a preset holds one per slot).
pub fn from_preset(chosen: &[&crate::catalog::Skin]) -> Option<ItemRef> {
    chosen
        .iter()
        .find(|s| crate::catalog::is_emblem(&s.slot))
        .map(|s| ItemRef::of(s))
}

/// What an emblem shows, read from its item-table block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Visuals {
    /// `.vpcf` spawned on the hero in a match.
    pub effect: Option<String>,
    /// `.vpcf` of the attack projectile, if the emblem has one.
    pub attack: Option<String>,
}

pub fn visuals(table: &Table, emblem: &ItemRef) -> Option<Visuals> {
    let mut out = Visuals::default();
    for m in table.modifiers(emblem)? {
        let Some(modifier) = m.modifier.filter(|p| p.ends_with(".vpcf")) else {
            continue;
        };
        match (m.kind.as_str(), m.asset.as_deref()) {
            ("particle_create", asset) if asset != Some(PREVIEW_ASSET) => {
                out.effect.get_or_insert(modifier);
            }
            ("diretide_effect", Some("emblem_attack_effect")) => {
                out.attack.get_or_insert(modifier);
            }
            _ => {}
        }
    }
    Some(out)
}

/// The emblem's file swap in file mode: its effect over the selection ring.
/// `None` = emblem not in the table.
pub fn ring_override(table: &Table, emblem: &ItemRef) -> Option<Vec<Req>> {
    let v = visuals(table, emblem)?;
    Some(
        v.effect
            .iter()
            .map(|effect| Req {
                id: emblem.name.clone(),
                src: compiled_path(effect),
                dst: compiled_path(RING),
            })
            .collect(),
    )
}

/// The DLL's line for the emblem's attack effect: added to the attacks of the
/// hero you play, as the game adds an owned emblem's.
pub fn attack_line(attack: &str) -> String {
    format!("attack|{attack}")
}

/// The DLL's line for the emblem's effect on the hero you play (any hero):
/// `drivers` from its particle file, or its origin on the hero when unknown.
pub fn glow_line(effect: &str, drivers: Vec<crate::glow::Driver>) -> String {
    let drivers = if drivers.is_empty() {
        vec![(0, "PATTACH_ABSORIGIN_FOLLOW".to_string(), String::new())]
    } else {
        drivers
    };
    crate::glow::config_line(
        crate::glow::ANY_HERO,
        effect,
        &drivers,
        None,
        &[effect.to_string()],
    )
}
