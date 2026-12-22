//! Validate and upload material, cubemap and sprite pixels.

use crate::s2res;
use eframe::glow::{self, HasContext};

fn validate_rgba(size: [usize; 2], rgba: &[u8]) -> Result<(i32, i32, usize), String> {
    let [w, h] = size;
    if w == 0 || h == 0 {
        return Err(format!("empty texture dimensions {w}x{h}"));
    }
    let wi = i32::try_from(w).map_err(|_| format!("texture width overflow: {w}"))?;
    let hi = i32::try_from(h).map_err(|_| format!("texture height overflow: {h}"))?;
    let need = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| format!("texture byte size overflow: {w}x{h}"))?;
    if rgba.len() < need {
        return Err(format!(
            "texture buffer too small: {} < {need} for {w}x{h}",
            rgba.len()
        ));
    }
    Ok((wi, hi, need))
}

pub(super) unsafe fn upload_fx_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
    repeat_v: bool,
    max_mip_level: Option<u32>,
) -> Result<glow::Texture, String> {
    let (w, h, need) = validate_rgba(size, rgba)?;
    let tex = gl.create_texture()?;
    let prev_align = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    // Exact Source 2 `g_tBaseTexture` sampling: hardware sRGB -> Linear RGB decoding, linear Alpha.
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::SRGB8_ALPHA8 as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        Some(&rgba[..need]),
    );
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, prev_align);
    if let Some(level) = max_mip_level {
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, level as i32);
    }
    if max_mip_level != Some(0) {
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR_MIPMAP_LINEAR as i32,
        );
    } else {
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
    }
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_S,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        if repeat_v {
            glow::REPEAT
        } else {
            glow::CLAMP_TO_EDGE
        } as i32,
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

pub(super) unsafe fn upload_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
) -> Result<glow::Texture, String> {
    upload_material_texture(gl, size, rgba, false)
}

pub(super) unsafe fn upload_cubemap(
    gl: &glow::Context,
    cube: &s2res::NativeCubemap,
) -> Result<glow::Texture, String> {
    if cube.mips.is_empty() {
        return Err("cubemap has no mip levels".into());
    }
    for (level, mip) in cube.mips.iter().enumerate() {
        if mip.faces.len() != 6 {
            return Err(format!(
                "cubemap mip {level} has {} faces (expected 6)",
                mip.faces.len()
            ));
        }
        for pixels in &mip.faces {
            validate_rgba([mip.size, mip.size], pixels)?;
        }
    }
    let texture = gl.create_texture()?;
    let prev_align = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
    gl.active_texture(glow::TEXTURE8);
    gl.bind_texture(glow::TEXTURE_CUBE_MAP, Some(texture));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    for (level, mip) in cube.mips.iter().enumerate() {
        let need = mip.size * mip.size * 4;
        for (face, pixels) in mip.faces.iter().enumerate() {
            gl.tex_image_2d(
                glow::TEXTURE_CUBE_MAP_POSITIVE_X + face as u32,
                level as i32,
                glow::SRGB8_ALPHA8 as i32,
                mip.size as i32,
                mip.size as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                Some(&pixels[..need]),
            );
        }
    }
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, prev_align);
    gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP, glow::TEXTURE_BASE_LEVEL, 0);
    gl.tex_parameter_i32(
        glow::TEXTURE_CUBE_MAP,
        glow::TEXTURE_MAX_LEVEL,
        cube.mips.len() as i32 - 1,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_CUBE_MAP,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR_MIPMAP_LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_CUBE_MAP,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
    );
    for axis in [
        glow::TEXTURE_WRAP_S,
        glow::TEXTURE_WRAP_T,
        glow::TEXTURE_WRAP_R,
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP, axis, glow::CLAMP_TO_EDGE as i32);
    }
    gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
    gl.active_texture(glow::TEXTURE0);
    Ok(texture)
}

pub(super) unsafe fn upload_srgb_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
) -> Result<glow::Texture, String> {
    upload_material_texture(gl, size, rgba, true)
}

pub(super) unsafe fn upload_lookup_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
) -> Result<glow::Texture, String> {
    let texture = upload_texture(gl, size, rgba)?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_S,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR as i32,
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(texture)
}

unsafe fn upload_material_texture(
    gl: &glow::Context,
    size: [usize; 2],
    rgba: &[u8],
    srgb: bool,
) -> Result<glow::Texture, String> {
    let (w, h, need) = validate_rgba(size, rgba)?;
    let tex = gl.create_texture()?;
    let prev_align = gl.get_parameter_i32(glow::UNPACK_ALIGNMENT);
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        if srgb {
            glow::SRGB8_ALPHA8
        } else {
            glow::RGBA8
        } as i32,
        w,
        h,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        Some(&rgba[..need]),
    );
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, prev_align);
    gl.generate_mipmap(glow::TEXTURE_2D);
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::LINEAR_MIPMAP_LINEAR as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::LINEAR as i32,
    );
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rgba_rejects_empty_short_and_overflow() {
        assert!(validate_rgba([0, 4], &[0; 16]).is_err());
        assert!(validate_rgba([4, 0], &[0; 16]).is_err());
        assert!(validate_rgba([2, 2], &[0; 15]).is_err());
        assert!(validate_rgba([usize::MAX, 2], &[]).is_err());
        assert_eq!(validate_rgba([2, 2], &[0; 16]).unwrap(), (2, 2, 16));
        assert_eq!(validate_rgba([2, 2], &[0; 20]).unwrap(), (2, 2, 16));
    }
}
