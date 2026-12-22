use super::*;

#[derive(Clone, Default)]
pub(super) struct ParsedMaterial {
    pub(super) params: HeroMaterialParams,
    pub(super) color_path: Option<String>,
    pub(super) normal_path: Option<String>,
    pub(super) masks1_path: Option<String>,
    pub(super) masks2_path: Option<String>,
    pub(super) detail_path: Option<String>,
    pub(super) detail2_path: Option<String>,
    pub(super) specular_warp_path: Option<String>,
    pub(super) diffuse_warp_path: Option<String>,
    pub(super) fresnel_warp_path: Option<String>,
    pub(super) env_map_path: Option<String>,
}

pub(super) fn load_material_cached(
    pak: &mut PakIndex,
    mat_key: &str,
    cache: &mut HashMap<String, ParsedMaterial>,
) -> ParsedMaterial {
    if let Some(m) = cache.get(mat_key) {
        return m.clone();
    }
    let parsed = if !mat_key.is_empty() {
        let vmat_c = format!("{mat_key}_c");
        pak.read(&vmat_c)
            .and_then(|b| parse_vmat_native(&b))
            .unwrap_or_default()
    } else {
        ParsedMaterial::default()
    };
    cache.insert(mat_key.to_string(), parsed.clone());
    parsed
}

/// Source 2 hero normal maps are stored as DXT5nm (`AG` swizzled: R≈0, B≈0, A=X, G=Y).
/// Detects AG-encoded normal maps and unpacks them into standard RGB tangent-space normals
/// so OpenGL mipmapping and `perturb_normal` work cleanly.
pub(super) fn unpack_dxt5nm_if_needed(rgba: &mut [u8]) {
    let mut max_rb = 0u8;
    for px in rgba.as_chunks::<4>().0.iter().step_by(7) {
        max_rb = max_rb.max(px[0]).max(px[2]);
        if max_rb > 12 {
            return;
        }
    }
    for px in rgba.as_chunks_mut::<4>().0 {
        let nx = (px[3] as f32 / 127.5) - 1.0;
        let ny = (px[1] as f32 / 127.5) - 1.0;
        let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
        px[0] = px[3];
        px[2] = ((nz * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
        px[3] = 255;
    }
}

#[derive(Default)]
struct RawVmatParams {
    ints: HashMap<String, i32>,
    floats: HashMap<String, f32>,
    vecs: HashMap<String, [f32; 4]>,
    texs: HashMap<String, String>,
}

impl RawVmatParams {
    fn tex(&self, keys: &[&str]) -> Option<String> {
        keys.iter()
            .find_map(|k| self.texs.get(*k).filter(|p| !p.is_empty()).cloned())
    }

    fn num(&self, key: &str, default: f32) -> f32 {
        self.ints
            .get(key)
            .map(|v| *v as f32)
            .or_else(|| self.floats.get(key).copied())
            .unwrap_or(default)
    }
}

fn parse_kv3_vmat_params(kv: &Kv3) -> RawVmatParams {
    let mut raw = RawVmatParams::default();
    let RawVmatParams {
        ints,
        floats,
        vecs,
        texs,
    } = &mut raw;
    if let Some(arr) = kv.get("m_intParams").and_then(Kv3::as_arr) {
        for e in arr {
            if let (Some(k), Some(v)) = (
                e.get("m_name").and_then(Kv3::as_str),
                e.get("m_nValue").and_then(Kv3::as_i32),
            ) {
                ints.insert(k.to_ascii_lowercase(), v);
            }
        }
    }
    if let Some(arr) = kv.get("m_floatParams").and_then(Kv3::as_arr) {
        for e in arr {
            if let (Some(k), Some(v)) = (
                e.get("m_name").and_then(Kv3::as_str),
                e.get("m_flValue").and_then(Kv3::as_f32),
            ) {
                floats.insert(k.to_ascii_lowercase(), v);
            }
        }
    }
    if let Some(arr) = kv.get("m_vectorParams").and_then(Kv3::as_arr) {
        for e in arr {
            if let (Some(k), Some(v)) = (
                e.get("m_name").and_then(Kv3::as_str),
                e.get("m_value").and_then(Kv3::as_arr),
            ) {
                vecs.insert(
                    k.to_ascii_lowercase(),
                    [
                        v.first().and_then(Kv3::as_f32).unwrap_or(0.0),
                        v.get(1).and_then(Kv3::as_f32).unwrap_or(0.0),
                        v.get(2).and_then(Kv3::as_f32).unwrap_or(0.0),
                        v.get(3).and_then(Kv3::as_f32).unwrap_or(1.0),
                    ],
                );
            }
        }
    }
    if let Some(arr) = kv.get("m_textureParams").and_then(Kv3::as_arr) {
        for e in arr {
            if let (Some(k), Some(v)) = (
                e.get("m_name").and_then(Kv3::as_str),
                e.get("m_pValue").and_then(Kv3::as_str),
            ) {
                texs.insert(k.to_ascii_lowercase(), norm_res(v));
            }
        }
    }
    raw
}

fn parse_ntro_vmat_params(res: &ResourceBlocks<'_>, data: &[u8]) -> Option<RawVmatParams> {
    let mut raw = RawVmatParams::default();
    let RawVmatParams {
        ints,
        floats,
        vecs,
        texs,
    } = &mut raw;
    // Legacy NTRO `MaterialResourceData_t` struct (header 104 bytes = 0x68).
    let rerl = res.rerl_map();

    let int_off = rd_u32(data, 8)? as usize;
    let int_cnt = (rd_u32(data, 12)? as usize).min(256);
    let int_base = 8usize.checked_add(int_off)?;
    for i in 0..int_cnt {
        let e = int_base + i * 8;
        if let (Some(nr), Some(val)) = (rd_u32(data, e), rd_i32(data, e + 4)) {
            if let Some(k) = read_cstr_at(data, e + nr as usize) {
                ints.insert(k.to_ascii_lowercase(), val);
            }
        }
    }

    let flt_off = rd_u32(data, 16)? as usize;
    let flt_cnt = (rd_u32(data, 20)? as usize).min(256);
    let flt_base = 16usize.checked_add(flt_off)?;
    for i in 0..flt_cnt {
        let e = flt_base + i * 8;
        if let (Some(nr), Some(val)) = (rd_u32(data, e), rd_f32(data, e + 4)) {
            if let Some(k) = read_cstr_at(data, e + nr as usize) {
                floats.insert(k.to_ascii_lowercase(), val);
            }
        }
    }

    let vec_off = rd_u32(data, 24)? as usize;
    let vec_cnt = (rd_u32(data, 28)? as usize).min(256);
    let vec_base = 24usize.checked_add(vec_off)?;
    for i in 0..vec_cnt {
        let e = vec_base + i * 20;
        if let (Some(nr), Some(x), Some(y), Some(z), Some(w)) = (
            rd_u32(data, e),
            rd_f32(data, e + 4),
            rd_f32(data, e + 8),
            rd_f32(data, e + 12),
            rd_f32(data, e + 16),
        ) {
            if let Some(k) = read_cstr_at(data, e + nr as usize) {
                vecs.insert(k.to_ascii_lowercase(), [x, y, z, w]);
            }
        }
    }

    let tex_off = rd_u32(data, 32)? as usize;
    let tex_cnt = (rd_u32(data, 36)? as usize).min(256);
    let tex_base = 32usize.checked_add(tex_off)?;
    for i in 0..tex_cnt {
        let e = tex_base + i * 16;
        if let (Some(nr), Some(rid)) = (rd_u32(data, e), rd_u64(data, e + 8)) {
            if let (Some(k), Some(path)) = (read_cstr_at(data, e + nr as usize), rerl.get(&rid)) {
                texs.insert(k.to_ascii_lowercase(), norm_res(path));
            }
        }
    }
    Some(raw)
}

fn populate_detail_params(p: &mut HeroMaterialParams, raw: &RawVmatParams) {
    let (ints, floats, vecs) = (&raw.ints, &raw.floats, &raw.vecs);
    let f_detail = ints
        .get("f_detail")
        .or_else(|| ints.get("f_detail_blend_mode"))
        .copied()
        .unwrap_or(0);
    p.detail_mode = f_detail;
    p.detail_blend = floats
        .get("g_fldetailblendfactor")
        .or_else(|| floats.get("g_fldetail1blendfactor"))
        .copied()
        .unwrap_or(1.0)
        .clamp(0.0, 4.0);
    p.detail_blend_to_full = floats
        .get("g_fldetailblendtofull")
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);

    if let Some(sc) = vecs
        .get("g_vdetailtexcoordscale")
        .or_else(|| vecs.get("g_vdetail1texcoordscale"))
    {
        if sc[0].abs() > 1e-4 && sc[1].abs() > 1e-4 {
            p.detail_scale = [sc[0], sc[1]];
        }
    } else if let Some(&s) = floats.get("g_fldetailtexcoordscale") {
        if s.abs() > 1e-4 {
            p.detail_scale = [s, s];
        }
    }

    if let Some(scr) = vecs
        .get("g_vdetailtexcoordscroll")
        .or_else(|| vecs.get("g_vdetail1texcoordscroll"))
        .or_else(|| vecs.get("g_vdetail1scroll"))
    {
        p.detail_scroll = [scr[0], scr[1]];
    } else {
        let sx = floats
            .get("g_fldetail1scrollx")
            .or_else(|| floats.get("g_fldetailscrollx"))
            .copied()
            .unwrap_or(0.0);
        let sy = floats
            .get("g_fldetail1scrolly")
            .or_else(|| floats.get("g_fldetailscrolly"))
            .copied()
            .unwrap_or(0.0);
        p.detail_scroll = [sx, sy];
    }
}

fn populate_shader_uniforms(p: &mut HeroMaterialParams, raw: &RawVmatParams) {
    const FLOATS: &[(&str, &str, f32)] = &[
        ("u_spec_blend_to_full", "g_flspecularblendtofull", 0.0),
        (
            "u_spec_exp_blend_to_full",
            "g_flspecularexponentblendtofull",
            0.0,
        ),
        ("u_env_blend_to_full", "g_flenvmapblendtofull", 0.0),
        (
            "u_diffuse_warp_blend_to_full",
            "g_fldiffusewarpblendtofull",
            0.0,
        ),
        ("u_illumination_scale", "g_flilluminationscale", 1.0),
        (
            "u_world_illumination_scale",
            "g_flworldilluminationscale",
            1.0,
        ),
        (
            "u_fresnel_modulates_alpha",
            "g_flfresnelmodulatesalpha",
            0.0,
        ),
        ("u_premultiplied_alpha", "g_flpremultipliedalpha", 0.0),
        ("u_alpha_angle_power", "g_flalphaanglepower", 1.0),
        ("u_cube_map_scale", "g_flcubemapscalar", 1.0),
        (
            "u_cube_mask_by_metalness",
            "f_mask_cube_map_by_metalness",
            0.0,
        ),
        ("u_detail2_blend", "g_fldetail2blendfactor", 0.0),
    ];
    const VECS: &[(&str, &str, [f32; 3])] = &[
        ("u_detail_tint", "g_vdetail1colortint", [1.0, 1.0, 1.0]),
        (
            "u_detail2_scale",
            "g_vdetail2texcoordscale",
            [1.0, 1.0, 0.0],
        ),
        (
            "u_detail2_scroll",
            "g_vdetail2texcoordscroll",
            [0.0, 0.0, 0.0],
        ),
        ("u_detail2_tint", "g_vdetail2colortint", [1.0, 1.0, 1.0]),
    ];
    const FLAGS: &[(&str, &str, f32)] = &[
        (
            "u_diffuse_warp_mask_selects_row",
            "g_bdiffusewarpmaskselectswarptoporbottom",
            1.0,
        ),
        (
            "u_diffuse_warp_shadows_after",
            "g_bdiffusewarpapplyshadowsafterwarp",
            0.0,
        ),
        ("u_tint_self_illum", "f_tint_self_ilum", 0.0),
        (
            "u_tint_affects_lighting",
            "f_color_tint_affects_lighting",
            0.0,
        ),
        ("u_alpha_angle_enabled", "f_alpha_angle_power", 0.0),
        ("u_detail2_mode", "f_detail_2", 0.0),
    ];
    p.shader_floats = FLOATS.iter().map(|&(u, k, d)| (u, raw.num(k, d))).collect();
    p.shader_vectors = VECS
        .iter()
        .map(|&(u, k, d)| (u, raw.vecs.get(k).map(|v| [v[0], v[1], v[2]]).unwrap_or(d)))
        .collect();
    p.shader_flags = FLAGS
        .iter()
        .map(|&(u, k, d)| (u, raw.num(k, d) as i32))
        .collect();
}

fn build_hero_material_params(raw: &RawVmatParams, has_detail: bool) -> HeroMaterialParams {
    let (ints, floats, vecs) = (&raw.ints, &raw.floats, &raw.vecs);
    // Io's base sphere is a fully cloaked hero material, not its visible body.
    // Preserve its rig/surfaces, but omit it from color and shadow passes.
    let mut p = HeroMaterialParams {
        render_backfaces: ints.get("f_render_backfaces").copied().unwrap_or(0) != 0,
        fully_cloaked: ints.get("f_enable_cloak").copied().unwrap_or(0) != 0
            && floats
                .get("g_flmaterialcloakfactor")
                .copied()
                .unwrap_or(0.0)
                >= 1.0,
        ..Default::default()
    };

    let alpha_test = ints.get("f_alpha_test").copied().unwrap_or(0) != 0;
    let translucent = ints.get("f_translucent").copied().unwrap_or(0) != 0;
    p.additive = ints.get("f_additive_blend").copied().unwrap_or(0) != 0
        || ints.get("f_additive").copied().unwrap_or(0) != 0;
    p.translucent = translucent;
    if alpha_test {
        p.alpha_cutoff = floats
            .get("g_flalphatestreference")
            .copied()
            .unwrap_or(0.5)
            .clamp(0.05, 0.95);
    }

    p.self_illum_blend_to_full = floats
        .get("g_flselfillumblendtofull")
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    p.bloom_scale = floats
        .get("g_flbloomscale")
        .copied()
        .unwrap_or(0.0)
        .max(0.0);
    p.bloom_shift = floats
        .get("g_flbloomshift")
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    if let Some(v) = vecs.get("g_vbloomcolor") {
        p.bloom_color = [v[0], v[1], v[2]];
    }
    p.spec_scale = floats
        .get("g_flspecularscale")
        .copied()
        .unwrap_or(1.0)
        .max(0.0);
    p.spec_exp = floats
        .get("g_flspecularexponent")
        .copied()
        .unwrap_or(32.0)
        .clamp(1.0, 1024.0);
    if let Some(v) = vecs.get("g_vspecularcolor") {
        p.spec_color = [v[0], v[1], v[2]];
    }
    p.rim_scale = floats
        .get("g_flrimlightscale")
        .copied()
        .unwrap_or(1.0)
        .max(0.0);
    p.ambient_scale = floats
        .get("g_flambientscale")
        .copied()
        .unwrap_or(1.0)
        .max(0.0);
    if let Some(v) = vecs.get("g_vrimlightcolor") {
        p.rim_color = [v[0], v[1], v[2]];
    }
    p.metal_blend_to_full = floats
        .get("g_flmetalnessblendtofull")
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    p.tint_by_base_blend = floats
        .get("g_flreflectionstintbybaseblendtonone")
        .or_else(|| floats.get("g_flspecularcolorblendtofull"))
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    if let Some(v) = vecs.get("g_vcolortint") {
        p.tint_color = [v[0], v[1], v[2]];
    }
    p.opacity_scale = floats
        .get("g_flopacityscale")
        .copied()
        .unwrap_or(1.0)
        .max(0.0);
    p.color_warp = ints.get("f_color_warp").copied().unwrap_or(0) != 0;
    p.shadow_bias = floats
        .get("g_flshadowbias")
        .copied()
        .unwrap_or(1.0)
        .clamp(0.0, 10.0);
    if let Some(v) = vecs.get("g_vtexcoordscale") {
        if v[0].is_finite() && v[1].is_finite() && v[0].abs() > 1e-5 && v[1].abs() > 1e-5 {
            p.tex_coord_scale = [v[0], v[1]];
        }
    }
    if let Some(v) = vecs.get("g_vtexcoordoffset") {
        if v[0].is_finite() && v[1].is_finite() {
            p.tex_coord_offset = [v[0], v[1]];
        }
    }
    if has_detail {
        populate_detail_params(&mut p, raw);
    }
    populate_shader_uniforms(&mut p, raw);
    p
}

pub(super) fn parse_vmat_native(blob: &[u8]) -> Option<ParsedMaterial> {
    let res = ResourceBlocks::parse(blob)?;
    let data = res.get(b"DATA")?;
    let raw = if let Some(kv) = s2res::parse_kv3_block(data) {
        parse_kv3_vmat_params(&kv)
    } else if data.len() >= 40 {
        parse_ntro_vmat_params(&res, data)?
    } else {
        return None;
    };

    let color_path = raw.tex(&["g_tcolor", "g_tbasetexture", "g_tdiffuse", "g_tcolor0"]);
    let normal_path = raw.tex(&["g_tnormal", "g_tnormalmap"]);
    let masks1_path = (raw.ints.get("f_masks_1").copied() != Some(0))
        .then(|| raw.tex(&["g_tmasks1"]))
        .flatten();
    let masks2_path = (raw.ints.get("f_masks_2").copied() != Some(0))
        .then(|| raw.tex(&["g_tmasks2"]))
        .flatten();
    let diffuse_warp_path = raw.tex(&["g_tdiffusewarp"]);
    let fresnel_warp_path = raw.tex(&["g_tfresnelwarp"]);
    let env_map_path = (raw.ints.get("f_specular_cube_map").copied().unwrap_or(0) != 0)
        .then(|| raw.tex(&["g_tcubemap"]))
        .flatten();
    let detail_path = raw.tex(&["g_tdetail", "g_tdetail1"]);
    let detail2_path = raw.tex(&["g_tdetail2"]);
    let specular_warp_path = raw.tex(&["g_tspecularwarp"]);
    let params = build_hero_material_params(&raw, detail_path.is_some());

    Some(ParsedMaterial {
        params,
        color_path,
        normal_path,
        masks1_path,
        masks2_path,
        detail_path,
        detail2_path,
        specular_warp_path,
        diffuse_warp_path,
        fresnel_warp_path,
        env_map_path,
    })
}
