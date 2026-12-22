//! Authored full-body wardrobe cameras and lighting, read from Dota's VPK.
//!
//! Values retain the units and conventions of `portraits_full_body_loadout.txt`.
//! In particular, `PortraitFOV` is kept as authored; the portrait renderer's
//! aspect-ratio policy is separate from loading this resource.

use std::path::Path;

use crate::kv3::Kv3;
use crate::s2res::{self, PakIndex};

pub const RESOURCE: &str = "scripts/npc/portraits_full_body_loadout.txt";
/// Native DotaGlobalParams fallback (FUN_18267d830) used when no wardrobe preset
/// is active: cb[6].rgb and cb[17].rgb are both linear 0.1; cb[6].w is 1.0.
/// Active wardrobe presets map `PortraitShadowColor` and `PortraitShadowScale`
/// via client.dll `0x181f7d0f0`.
pub const FALLBACK_HEMISPHERE: [f32; 3] = [0.1; 3];
const S2_SCALE: f32 = 0.0254;

#[derive(Clone, Debug, PartialEq)]
pub struct WardrobeCamera {
    /// Source 2 world coordinates, in inches: +X forward, +Y left, +Z up.
    pub position_s2: [f32; 3],
    /// Source 2 QAngle: pitch (positive down), yaw about +Z, roll.
    pub angles_s2: [f32; 3],
    pub fov_degrees: f32,
    pub far_s2: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraFrame {
    pub eye: [f32; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
}

impl WardrobeCamera {
    /// Convert to the same meter-based basis as s2model/preview_fx.
    /// This does not recenter on the mesh bounds or change the authored FOV.
    pub fn gltf_frame(&self) -> CameraFrame {
        let (_, up) = angle_vectors_s2(self.angles_s2);
        CameraFrame {
            eye: point_to_gltf(self.position_s2),
            forward: forward_to_gltf(self.angles_s2),
            up: direction_to_gltf(up),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WardrobeLight {
    pub position_s2: [f32; 3],
    pub angles_s2: [f32; 3],
    pub fov_degrees: f32,
    pub distance_s2: f32,
    /// Authored RGB bytes divided by 255, without a guessed gamma conversion.
    pub color: [f32; 3],
    pub scale: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WardrobeAmbient {
    /// Parsed with V_StringToVector in the native client, not QAngle.
    pub direction_s2: [f32; 3],
    pub color: [f32; 3],
    pub scale: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WardrobePreset {
    /// Loadout entity scale from the hero script, distinct from camera zoom.
    pub entity_scale: f32,
    /// Low-to-high priority resource blocks that supplied this preset.
    pub source_keys: Vec<String>,
    pub reference_size: [f32; 2],
    pub camera_name: String,
    pub camera: WardrobeCamera,
    pub light: WardrobeLight,
    pub ambient: WardrobeAmbient,
    pub shadow_color: [f32; 3],
    pub shadow_scale: f32,
    pub ground_shadow_scale: f32,
    pub specular_color: [f32; 3],
    pub specular_direction_s2: [f32; 3],
    pub specular_power: f32,
    pub hero_angles_s2: [f32; 3],
    pub background_texture: Option<String>,
    pub background_model: Option<String>,
    pub background_map: Option<String>,
    pub background_colors: [Option<[f32; 3]>; 4],
    pub godrays_color: Option<[f32; 3]>,
    pub groundfog_color: Option<[f32; 3]>,
    pub animation_activity: String,
    pub animation_cycle: f32,
    pub animation_rate: f32,
    pub hide_particles: bool,
    pub hide_drop_shadow: bool,
    pub desaturate_hero: bool,
    pub desaturate_particles: bool,
}

/// `npc` is the canonical `npc_dota_hero_*` key, not its localized display name.
/// `models` should be the resolved outfit (including an arcana's body model).
pub fn load(
    pak: &Path,
    npc: &str,
    persona: bool,
    models: &[String],
) -> Result<WardrobePreset, String> {
    load_camera(pak, npc, persona, models, "default")
}

pub fn load_camera(
    pak: &Path,
    npc: &str,
    persona: bool,
    models: &[String],
    camera: &str,
) -> Result<WardrobePreset, String> {
    s2res::with_cached_pak(pak, |index| {
        load_from_index(index, npc, persona, models, camera)
    })
    .unwrap_or_else(|| Err(format!("could not open {}", pak.display())))
}

/// Variant for callers already holding the native VPK cache lock.
pub fn load_from_index(
    pak: &mut PakIndex,
    npc: &str,
    persona: bool,
    models: &[String],
    camera: &str,
) -> Result<WardrobePreset, String> {
    let bytes = pak
        .read(RESOURCE)
        .ok_or_else(|| format!("could not read {RESOURCE}"))?;
    let mut preset = from_text(&bytes, npc, persona, models, camera)?;
    let base_npc = npc.trim_end_matches("_persona1");
    if let Some(script) = pak.read(&format!("scripts/npc/heroes/{base_npc}.txt")) {
        if let Ok(text) = std::str::from_utf8(&script) {
            if let Some(root) = crate::vdf::parse_kv1_root(text) {
                if let Some(hero) = get_ci(&root, base_npc) {
                    preset.entity_scale = scalar(get_ci(hero, "LoadoutScale"))
                        .or_else(|| scalar(get_ci(hero, "ModelScale")))
                        .filter(|s| *s > 0.0 && *s <= 16.0)
                        .unwrap_or(1.0);
                }
            }
        }
    }
    Ok(preset)
}

pub fn from_text(
    bytes: &[u8],
    npc: &str,
    persona: bool,
    models: &[String],
    camera: &str,
) -> Result<WardrobePreset, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{RESOURCE}: {e}"))?;
    let root =
        crate::vdf::parse_kv1_root(text).ok_or_else(|| format!("{RESOURCE}: invalid KeyValues"))?;
    let mut keys = vec![
        "default_entity_replacement".to_string(),
        npc.to_ascii_lowercase(),
    ];
    if persona && !npc.to_ascii_lowercase().ends_with("_persona1") {
        keys.push(format!("{}_persona1", npc.to_ascii_lowercase()));
    }
    for model in models {
        let key = crate::s2res::norm_res(model);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let layers: Vec<(&str, &Kv3)> = keys
        .iter()
        .filter_map(|key| get_ci(&root, key).map(|v| (key.as_str(), v)))
        .collect();
    if layers.is_empty() {
        return Err(format!("{RESOURCE}: no preset for {npc}"));
    }
    let field = |key: &str| layers.iter().rev().find_map(|(_, node)| get_ci(node, key));
    let camera_field = |key: &str| {
        layers.iter().rev().find_map(|(_, node)| {
            let cameras = get_ci(node, "cameras")?;
            get_ci(cameras, camera)
                .and_then(|v| get_ci(v, key))
                .or_else(|| get_ci(cameras, "default").and_then(|v| get_ci(v, key)))
        })
    };
    let required = |value: Option<&Kv3>, key: &str| -> Result<f32, String> {
        scalar(value).ok_or_else(|| format!("{RESOURCE}: invalid {key} for {npc}"))
    };
    let vector = |value: Option<&Kv3>, key: &str| -> Result<[f32; 3], String> {
        vec3(value).ok_or_else(|| format!("{RESOURCE}: invalid {key} for {npc}"))
    };
    let color =
        |key: &str| -> Result<[f32; 3], String> { Ok(vector(field(key), key)?.map(|v| v / 255.0)) };
    let hero_angles = layers.iter().rev().find_map(|(_, node)| {
        let presets = get_ci(node, "hero_presets")?;
        get_ci(presets, camera)
            .and_then(|v| get_ci(v, "PortraitHeroRotation"))
            .or_else(|| get_ci(presets, "Default").and_then(|v| get_ci(v, "PortraitHeroRotation")))
    });
    let fov = required(camera_field("PortraitFOV"), "PortraitFOV")?;
    let far = required(camera_field("PortraitFar"), "PortraitFar")?;
    if fov <= 0.0 || fov >= 180.0 || far <= 0.0 {
        return Err(format!("{RESOURCE}: invalid camera range"));
    }
    let activity = field("PortraitAnimationActivity")
        .and_then(Kv3::as_str)
        .or_else(|| get_ci(&root, "DefaultActivity").and_then(Kv3::as_str))
        .ok_or_else(|| format!("{RESOURCE}: missing activity"))?
        .to_string();
    Ok(WardrobePreset {
        entity_scale: 1.0,
        source_keys: layers.iter().map(|(key, _)| key.to_string()).collect(),
        reference_size: [
            required(get_ci(&root, "PreviewWidth"), "PreviewWidth")?,
            required(get_ci(&root, "PreviewHeight"), "PreviewHeight")?,
        ],
        camera_name: camera.to_string(),
        camera: WardrobeCamera {
            position_s2: vector(camera_field("PortraitPosition"), "PortraitPosition")?,
            angles_s2: vector(camera_field("PortraitAngles"), "PortraitAngles")?,
            fov_degrees: fov,
            far_s2: far,
        },
        light: WardrobeLight {
            position_s2: vector(field("PortraitLightPosition"), "PortraitLightPosition")?,
            angles_s2: vector(field("PortraitLightAngles"), "PortraitLightAngles")?,
            fov_degrees: required(field("PortraitLightFOV"), "PortraitLightFOV")?,
            distance_s2: required(field("PortraitLightDistance"), "PortraitLightDistance")?,
            color: color("PortraitLightColor")?,
            scale: required(field("PortraitLightScale"), "PortraitLightScale")?,
        },
        ambient: WardrobeAmbient {
            direction_s2: vector(
                field("PortraitAmbientDirection"),
                "PortraitAmbientDirection",
            )?,
            color: color("PortraitAmbientColor")?,
            scale: required(field("PortraitAmbientScale"), "PortraitAmbientScale")?,
        },
        shadow_color: color("PortraitShadowColor")?,
        shadow_scale: required(field("PortraitShadowScale"), "PortraitShadowScale")?,
        ground_shadow_scale: required(
            field("PortraitGroundShadowScale"),
            "PortraitGroundShadowScale",
        )?,
        specular_color: color("PortraitSpecularColor")?,
        specular_direction_s2: vector(
            field("PortraitSpecularDirection"),
            "PortraitSpecularDirection",
        )?,
        specular_power: required(field("PortraitSpecularPower"), "PortraitSpecularPower")?,
        hero_angles_s2: vector(hero_angles, "PortraitHeroRotation")?,
        background_texture: string(field("PortraitBackgroundTexture")),
        background_model: string(field("PortraitBackgroundModel")),
        background_map: string(field("PortraitBackgroundMap")),
        background_colors: std::array::from_fn(|i| {
            vec3(field(&format!("PortraitBackgroundColor{}", i + 1)))
        }),
        godrays_color: vec3(field("GodraysFXColor")),
        groundfog_color: vec3(field("GroundfogFXColor")),
        animation_activity: activity,
        animation_cycle: required(field("PortraitAnimationCycle"), "PortraitAnimationCycle")?,
        animation_rate: required(field("PortraitAnimationRate"), "PortraitAnimationRate")?,
        hide_particles: boolean(field("PortraitHideParticles")),
        hide_drop_shadow: boolean(field("PortraitHideDropShadow")),
        desaturate_hero: boolean(field("PortraitDesaturateHero")),
        desaturate_particles: boolean(field("PortraitDesaturateParticles")),
    })
}

fn get_ci<'a>(node: &'a Kv3, key: &str) -> Option<&'a Kv3> {
    let Kv3::Obj(entries) = node else { return None };
    entries
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}
fn scalar(value: Option<&Kv3>) -> Option<f32> {
    let value = value?;
    let n = value
        .as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| value.as_f32())?;
    f32::is_finite(n).then_some(n)
}
fn vec3(value: Option<&Kv3>) -> Option<[f32; 3]> {
    let value = value?;
    if let Some(s) = value.as_str() {
        let mut v = s.split_whitespace();
        let out = [
            v.next()?.parse().ok()?,
            v.next()?.parse().ok()?,
            v.next()?.parse().ok()?,
        ];
        if v.next().is_none() && out.iter().all(|v: &f32| v.is_finite()) {
            return Some(out);
        }
        return None;
    }
    value.as_vec3().filter(|v| v.iter().all(|n| n.is_finite()))
}
fn string(value: Option<&Kv3>) -> Option<String> {
    value?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
fn boolean(value: Option<&Kv3>) -> bool {
    scalar(value).is_some_and(|v| v != 0.0)
        || value.and_then(Kv3::as_bool) == Some(true)
        || value
            .and_then(Kv3::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("true"))
}

pub fn point_to_gltf(point: [f32; 3]) -> [f32; 3] {
    [
        point[1] * S2_SCALE,
        point[2] * S2_SCALE,
        point[0] * S2_SCALE,
    ]
}
pub fn direction_to_gltf(direction: [f32; 3]) -> [f32; 3] {
    [direction[1], direction[2], direction[0]]
}
pub fn forward_to_gltf(angles_s2: [f32; 3]) -> [f32; 3] {
    direction_to_gltf(angle_vectors_s2(angles_s2).0)
}

fn angle_vectors_s2(angles: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let (sp, cp) = angles[0].to_radians().sin_cos();
    let (sy, cy) = angles[1].to_radians().sin_cos();
    let (sr, cr) = angles[2].to_radians().sin_cos();
    (
        [cp * cy, cp * sy, -sp],
        [cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp],
    )
}
