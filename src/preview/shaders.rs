use eframe::glow::{self, HasContext};

use super::gl_state::GlCleanup;
pub(super) const QUAD_VS: &str = r#"#version 330 core
out vec2 v_uv;
void main() {
    vec2 p = vec2((gl_VertexID & 1) * 4 - 1, (gl_VertexID & 2) * 2 - 1);
    v_uv = p * 0.5 + 0.5;
    gl_Position = vec4(p, 0.0, 1.0);
}
"#;

pub(super) const BG_FS: &str = r#"#version 330 core
in vec2 v_uv;
layout(location = 0) out vec4 o_color;
layout(location = 1) out vec4 o_bloom;
layout(location = 2) out vec4 o_normal;
void main() {
    vec3 top = vec3(0.007, 0.010, 0.019);
    vec3 bot = vec3(0.002, 0.003, 0.006);
    vec3 bg = mix(bot, top, smoothstep(0.0, 1.0, v_uv.y));
    vec2 d = (v_uv - vec2(0.5, 0.52)) * vec2(1.15, 1.0);
    float glow = exp(-dot(d, d) * 3.8);
    bg += vec3(0.014, 0.022, 0.044) * glow;
    float vig = 1.0 - smoothstep(0.45, 1.15, length(v_uv - 0.5) * 1.35);
    o_color = vec4(bg * (0.65 + 0.35 * vig), 1.0);
    o_bloom = vec4(0.0);
    o_normal = vec4(0.0);
}
"#;

// Native Dota 2 half-resolution 16-sample hemisphere SSAO + 5-tap separable bilateral blur
// (reconstructed from shaders/vfx/ssao_pc_50_ps.vcs: dota_ssao-2.asm & dota_ssao-3.asm,
// scheduled at half resolution per client.dll 0x18263f980).
pub(super) const SSAO_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_depth;
uniform sampler2D u_normal;
uniform sampler2D u_ssao;
uniform mat4 u_vp;
uniform mat4 u_inv_vp;
uniform vec2 u_depth_projection;
uniform float u_s2_unit_scale = 0.0254;
uniform vec2 u_texel;
uniform int u_pass;
out vec4 o_color;

float linear_depth(float d) {
    float denom = d * 2.0 - 1.0 + u_depth_projection.x;
    return (abs(denom) > 1e-6) ? (u_depth_projection.y / denom) : 1000.0;
}

vec3 world_pos_from_depth(vec2 uv, float d) {
    vec4 clip = vec4(uv * 2.0 - 1.0, d * 2.0 - 1.0, 1.0);
    vec4 w = u_inv_vp * clip;
    return w.xyz / max(abs(w.w), 1e-6) * sign(w.w);
}

void main() {
    if (u_pass == 0) {
        vec4 n_sample = texture(u_normal, v_uv);
        float d = texture(u_depth, v_uv).r;
        if (n_sample.a < 0.5 || d >= 0.99999) {
            o_color = vec4(0.0, 1000.0, 0.0, 1.0);
            return;
        }
        vec3 n = n_sample.xyz * 2.0 - 1.0;
        float nl2 = dot(n, n);
        n = (nl2 > 1e-6) ? n * inversesqrt(nl2) : vec3(0.0, 1.0, 0.0);
        float center_z = linear_depth(d);
        vec3 p = world_pos_from_depth(v_uv, d);

        // Exact 16 hemisphere offsets from ssao_pc_50_ps (dota_ssao-2.asm).
        const vec3 kernel[16] = vec3[16](
            vec3( 0.615195,  0.099185,  0.468574), vec3(-0.246664,  0.495551,  0.636662),
            vec3(-0.302699,  0.197356,  0.928992), vec3( 0.329761, -0.243882,  0.453554),
            vec3( 0.228839,  0.289674,  0.133150), vec3(-0.221339, -0.148409,  0.131756),
            vec3(-0.457569, -0.666197,  0.229464), vec3(-0.073882,  0.055014, -0.009701),
            vec3(-0.038274, -0.039986,  0.009818), vec3( 0.745164,  0.323719, -0.429083),
            vec3(-0.015386,  0.267425, -0.066036), vec3(-0.096176, -0.522937, -0.250845),
            vec3( 0.489685, -0.464403, -0.149240), vec3(-0.131151,  0.139137, -0.700880),
            vec3(-0.362332, -0.100502, -0.306237), vec3( 0.293372, -0.170633, -0.661786)
        );
        // 4x4 tiled unit random reflection vectors (matches ssao_pc_50_ps t1 pattern).
        const vec3 rand_lut[16] = vec3[16](
            vec3( 0.577350,  0.577350,  0.577350), vec3(-0.707107,  0.500000,  0.500000),
            vec3( 0.267261, -0.801784,  0.534522), vec3(-0.408248, -0.408248,  0.816497),
            vec3( 0.872872, -0.218218, -0.436436), vec3(-0.333333,  0.666667, -0.666667),
            vec3( 0.666667,  0.333333, -0.666667), vec3(-0.801784, -0.534522, -0.267261),
            vec3( 0.196116,  0.980581,  0.000000), vec3(-0.624695,  0.156174,  0.765252),
            vec3( 0.447214, -0.447214,  0.774597), vec3(-0.141421, -0.989949,  0.000000),
            vec3( 0.755929,  0.377964,  0.534522), vec3(-0.534522,  0.801784, -0.267261),
            vec3( 0.301511, -0.301511, -0.904534), vec3(-0.928477,  0.000000, -0.371391)
        );
        ivec2 px = ivec2(gl_FragCoord.xy) & 3;
        vec3 rv = rand_lut[px.y * 4 + px.x];

        // Portrait-scale sample radius (16 Source 2 inches) & normal bias (0.6 in).
        float radius = 16.0 * u_s2_unit_scale;
        float bias = 0.6 * u_s2_unit_scale;
        float inv_range = 1.0 / max(radius * 1.5, 1e-5);
        float min_diff = 0.0015 * radius;
        float occ = 0.0;
        for (int i = 0; i < 16; ++i) {
            vec3 v = reflect(kernel[i], rv);
            if (dot(v, n) < 0.0) {
                v = reflect(v, n);
            }
            vec3 sp = p + n * bias + v * radius;
            vec4 sc = u_vp * vec4(sp, 1.0);
            if (sc.w <= 1e-5) continue;
            vec2 suv = (sc.xy / sc.w) * 0.5 + 0.5;
            if (any(lessThan(suv, vec2(0.0))) || any(greaterThan(suv, vec2(1.0)))) continue;
            float sd = texture(u_depth, suv).r;
            if (sd >= 0.99999) continue;
            float occ_z = linear_depth(sd);
            float diff = sc.w - occ_z - min_diff;
            if (diff > 0.0) {
                occ += clamp(1.0 - diff * inv_range, 0.0, 1.0) * 0.0625;
            }
        }
        o_color = vec4(clamp(occ, 0.0, 1.0), center_z, 1.0, 1.0);
        return;
    }

    // Exact 5-tap separable bilateral depth + normal blur from ssao_pc_50_ps (dota_ssao-3.asm).
    vec4 center = texture(u_ssao, v_uv);
    if (center.b < 0.5) {
        o_color = vec4(0.0, center.g, 0.0, 1.0);
        return;
    }
    vec3 nc = texture(u_normal, v_uv).xyz * 2.0 - 1.0;
    float ncl2 = dot(nc, nc);
    nc = (ncl2 > 1e-6) ? nc * inversesqrt(ncl2) : vec3(0.0, 1.0, 0.0);
    vec2 dir = (u_pass == 1) ? vec2(u_texel.x, 0.0) : vec2(0.0, u_texel.y);
    float sum_ao = center.r;
    float sum_w = 1.0;
    for (int i = -2; i <= 2; ++i) {
        if (i == 0) continue;
        vec2 uv = clamp(v_uv + dir * float(i), vec2(0.0), vec2(1.0));
        vec4 tap = texture(u_ssao, uv);
        if (tap.b < 0.5) continue;
        float wz = 1.0 - clamp(abs(tap.g - center.g) / max(tap.g * 0.035, 1e-4), 0.0, 1.0);
        vec3 nt = texture(u_normal, uv).xyz * 2.0 - 1.0;
        float ntl2 = dot(nt, nt);
        nt = (ntl2 > 1e-6) ? nt * inversesqrt(ntl2) : nc;
        float wn = clamp((dot(nt, nc) - 0.7) * 3.333333, 0.0, 1.0);
        float w = wz * wn;
        sum_ao += tap.r * w;
        sum_w += w;
    }
    o_color = vec4(clamp(sum_ao / max(sum_w, 1e-5), 0.0, 1.0), center.g, 1.0, 1.0);
}
"#;

pub(super) const BLOOM_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_tex;
uniform int u_pass;
uniform vec2 u_texel;
out vec4 o_color;
vec3 finite_color(vec3 c) {
    return vec3((isnan(c.x)||isinf(c.x))?0.0:c.x,
                (isnan(c.y)||isinf(c.y))?0.0:c.y,
                (isnan(c.z)||isinf(c.z))?0.0:c.z);
}
void main() {
    if (u_pass == 0) {
        // Exact 13-tap diamond downsample from bloom_dota_pc_50_ps (bloom-sid2-d0.asm):
        // center * 1.0, axial +-1 * 0.75, diagonal +-1 and axial +-2 * 0.50, total * 0.125.
        vec2 t = u_texel;
        vec3 s = max(finite_color(texture(u_tex, v_uv).rgb), vec3(0.0));
        s += (max(finite_color(texture(u_tex, v_uv + vec2(-t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0, -t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0,  t.y)).rgb), vec3(0.0))) * 0.75;
        s += (max(finite_color(texture(u_tex, v_uv + vec2(-t.x, -t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( t.x, -t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(-t.x,  t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( t.x,  t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(-2.0 * t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2( 2.0 * t.x, 0.0)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0, -2.0 * t.y)).rgb), vec3(0.0))
            + max(finite_color(texture(u_tex, v_uv + vec2(0.0,  2.0 * t.y)).rgb), vec3(0.0))) * 0.50;
        o_color = vec4(s * 0.125, 1.0);
        return;
    }
    // Exact 5-tap bilinear separable Gaussian 2 kernel (blur_pc_50_ps/blur-sid2-d0.asm).
    vec2 dir = (u_pass == 1) ? vec2(u_texel.x, 0.0) : vec2(0.0, u_texel.y);
    vec3 sum = max(finite_color(texture(u_tex, v_uv).rgb), vec3(0.0)) * 0.319224;
    sum += (max(finite_color(texture(u_tex, v_uv + dir * 1.276878).rgb), vec3(0.0))
          + max(finite_color(texture(u_tex, v_uv - dir * 1.276878).rgb), vec3(0.0))) * 0.320561;
    sum += (max(finite_color(texture(u_tex, v_uv + dir * 3.096215).rgb), vec3(0.0))
          + max(finite_color(texture(u_tex, v_uv - dir * 3.096215).rgb), vec3(0.0))) * 0.019827;
    o_color = vec4(sum, 1.0);
}
"#;

pub(super) const COMPOSITE_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_scene;
uniform sampler2D u_bloom;
uniform sampler2D u_ssao;
uniform sampler2D u_normal;
uniform int u_has_ssao = 0;
out vec4 o_color;
vec3 finite_color(vec3 c) {
    return vec3((isnan(c.x)||isinf(c.x))?0.0:c.x,
                (isnan(c.y)||isinf(c.y))?0.0:c.y,
                (isnan(c.z)||isinf(c.z))?0.0:c.z);
}
vec3 dota_tonemap(vec3 c) {
    // Exact deferred_post_process_pc_50_ps (dpp-key-5-1-35.asm), r_dota_tonemap = 1.
    c = clamp(finite_color(c), vec3(0.0), vec3(65504.0));
    vec3 x = c * 0.6;
    return clamp((x * (9.48 * c + 2.12)) / (x * (0.72 * c + 5.92) + 1.90), 0.0, 1.0);
}
void main() {
    // client.dll 0x18263b080 + dpp-key-5-1-35.asm: modulate hero scene by blurred SSAO,
    // then add linear bloom before tonemapping into SRGB8_ALPHA8 outputColorIntermediate1.
    vec3 scene = max(finite_color(texture(u_scene, v_uv).rgb), vec3(0.0));
    if (u_has_ssao != 0) {
        float geom = clamp(texture(u_normal, v_uv).a, 0.0, 1.0);
        float ao = clamp(finite_color(vec3(texture(u_ssao, v_uv).r)).x, 0.0, 1.0);
        scene *= mix(1.0, 1.0 - ao * 0.45, geom);
    }
    vec3 hdr = scene * 1.14 + max(finite_color(texture(u_bloom, v_uv).rgb), vec3(0.0));
    o_color = vec4(dota_tonemap(hdr), 1.0);
}
"#;

pub(super) const PRESENT_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_post;
out vec4 o_color;
vec3 linear_to_srgb(vec3 c) {
    c = clamp(c, 0.0, 1.0);
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, greaterThan(c, vec3(0.0031308)));
}
void main() {
    // post_tex is SRGB8_ALPHA8 (hardware sRGB -> linear on sample); encode back to sRGB for egui.
    o_color = vec4(linear_to_srgb(texture(u_post, v_uv).rgb), 1.0);
}
"#;

pub(super) const FX_VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_col;
layout(location = 3) in vec3 a_next_frame;
layout(location = 4) in vec2 a_local_uv;
uniform mat4 u_mvp;
uniform mat4 u_fx_model;
uniform vec3 u_depth_offset;
out vec2 v_uv;
out vec4 v_col;
out vec3 v_next_frame;
out vec2 v_local_uv;
out vec3 v_world_pos;
void main() {
    v_uv = a_uv;
    v_col = a_col;
    v_next_frame = a_next_frame;
    v_local_uv = a_local_uv;
    v_world_pos = (u_fx_model*vec4(a_pos,1.0)).xyz;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
    // spritecard VS g_vecDepthControlAndRotationCenterData.x: project a
    // camera-forward offset for Z alone. Translate its reversed-Z max guard
    // to OpenGL's increasing [-1,1] depth range. Keep unbiased XY/W and world
    // position so size, perspective interpolation and feathering do not move.
    vec4 depth_pos = u_mvp * vec4(a_pos + u_depth_offset, 1.0);
    float safe_dw = abs(depth_pos.w) > 1e-5 ? depth_pos.w : (depth_pos.w < 0.0 ? -1e-5 : 1e-5);
    gl_Position.z = min(depth_pos.z/safe_dw*gl_Position.w,
        max(gl_Position.z,0.998*gl_Position.w));
}
"#;

pub(super) const FX_FS: &str = r#"#version 330 core
in vec2 v_uv;
in vec4 v_col;
in vec3 v_next_frame;
in vec2 v_local_uv;
in vec3 v_world_pos;
uniform sampler2D u_tex;
uniform sampler2D u_scene_depth;
uniform int u_has_scene_depth;
uniform vec2 u_depth_projection;
uniform vec3 u_fx_eye;
uniform vec2 u_feather;
uniform sampler2D u_layer_tex0;
uniform sampler2D u_layer_tex1;
uniform sampler2D u_layer_tex2;
uniform int u_layer_count;
uniform vec4 u_layer_uv[3];
uniform vec2 u_layer_rotation[3];
uniform ivec2 u_layer_mix[3];
uniform float u_layer_blend[3];
uniform int u_layer_order[3] = int[3](1,2,3);
uniform int u_gradient_order = 1;
uniform int u_base_enabled = 1;
uniform vec2 u_layer_zoom[3];
uniform float u_blend_ctrl;
uniform vec4 u_rope_rect;
uniform int u_rope_tile;
uniform int u_gradient_count;
uniform int u_gradient_lookup;
uniform vec2 u_gradient_axis;
uniform float u_gradient_pos[16];
uniform vec4 u_gradient_color[16];
uniform ivec2 u_base_mix;
uniform ivec2 u_gradient_mix;
uniform int u_gradient_first;
uniform int u_is_mod2x;
uniform int u_hdr;
uniform float u_fx_bloom_gain;
out vec4 o_color;
vec3 linear_to_srgb(vec3 rgb) {
    rgb = max(rgb, vec3(0.0));
    return mix(1.055 * pow(rgb,vec3(1.0/2.4)) - 0.055, rgb*12.92, lessThanEqual(rgb,vec3(0.0031308)));
}
float sprite_luma(vec3 rgb) { return dot(rgb,vec3(0.299,0.587,0.114)); }
vec4 sprite_channels(vec4 previous, vec4 tex, int channels, int blend) {
    bool zero_neutral = (blend == 3 || blend == 4);
    vec3 neutral_rgb = zero_neutral ? vec3(0.0) : (blend == 0 ? vec3(1.0) : (blend == 1 ? vec3(0.5) : previous.rgb));
    float neutral_alpha = zero_neutral ? 0.0 : (blend == 0 ? 1.0 : (blend == 1 ? 0.5 : previous.a));
    if (channels == 0) tex.a = neutral_alpha;
    else if (channels == 2) tex.rgb = neutral_rgb;
    else if (channels == 3) tex.a *= previous.a;
    else if (channels == 4) tex = vec4(mix(previous.rgb,tex.rgb,tex.a),neutral_alpha);
    else if (channels == 5) tex = vec4(mix(previous.rgb,tex.rgb,sprite_luma(tex.rgb)),neutral_alpha);
    else if (channels == 6) tex.a = sprite_luma(tex.rgb);
    else if (channels == 7) tex = vec4(neutral_rgb,sprite_luma(tex.rgb));
    else if (channels == 8) tex = vec4(neutral_rgb,sprite_luma(tex.rgb)*previous.a);
    else if (channels >= 9 && channels <= 14) {
        int component = (channels-9)%3;
        float value = tex[component];
        vec3 rgb = zero_neutral ? vec3(0.0) : vec3(value);
        rgb[component] = value;
        tex = vec4(rgb, channels >= 12 ? value : neutral_alpha);
    }
    return tex;
}
vec4 sprite_layer(vec4 previous, vec4 tex, ivec2 mode) {
    tex = sprite_channels(previous,tex,mode.x,mode.y);
    vec4 result = tex;
    if (mode.y == 0) result = previous*tex;
    else if (mode.y == 1) result = previous*tex*2.0;
    else if (mode.y == 3) result = previous+tex;
    else if (mode.y == 4) result = previous-tex;
    else if (mode.y == 5) result = (previous+tex)*0.5;
    else if (mode.y == 6) result = vec4(previous.rgb*dot(tex.rgb,vec3(0.2125,0.7154,0.0721)),tex.a);
    return clamp(result,0.0,1.0);
}
vec4 sprite_gradient(float x) {
    vec4 ramp = u_gradient_color[0];
    for (int i=1; i<u_gradient_count; ++i) {
        float t = clamp((x-u_gradient_pos[i-1])/max(u_gradient_pos[i]-u_gradient_pos[i-1],0.00001),0.0,1.0);
        ramp = mix(ramp,u_gradient_color[i],t);
    }
    return ramp;
}
vec4 sprite_layer_texture(int i,vec2 uv) {
    if (i==0) return texture(u_layer_tex0,uv);
    if (i==1) return texture(u_layer_tex1,uv);
    return texture(u_layer_tex2,uv);
}
vec4 sprite_secondary_layers(vec4 tex,int first,int last) {
        for (int i=0;i<u_layer_count;++i) {
            if (u_layer_order[i] < first || u_layer_order[i] >= last) continue;
            vec2 uv = (v_local_uv-0.5)*u_layer_uv[i].xy;
            vec2 axis = u_layer_rotation[i];
            uv = vec2(dot(uv,vec2(axis.x,-axis.y)),dot(uv,axis.yx))+0.5+u_layer_uv[i].zw;
            vec4 mask;
            if (u_layer_zoom[i].x != 0.0) {
                // Native spritecard zoom crossfades two centered scales;
                // scaling UV by age alone collapses the noise to a solid spot.
                // ps-001-70cd144d.asm, zoom texture branch.
                float phase=fract(u_layer_zoom[i].y);
                float t=phase/(0.6+0.4*phase);
                vec2 centered=uv-0.5;
                mask=mix(sprite_layer_texture(i,centered*(4.0-3.0*t)+0.5),
                         sprite_layer_texture(i,centered*(1.0-0.9375*t)+0.5),t*t);
            } else mask=sprite_layer_texture(i,uv);
            tex=mix(tex,sprite_layer(tex,mask,u_layer_mix[i]),clamp(u_layer_blend[i],0.0,1.0));
        }
    return tex;
}
vec4 sprite_apply_gradient(vec4 tex,float gradient_uv) {
            vec3 lookup_rgb = tex.rgb*tex.a;
            int channels = u_gradient_mix.x;
            if (channels == 0 || channels == 4 || channels == 5) lookup_rgb = tex.rgb;
            else if (channels == 2 || channels == 7) lookup_rgb = vec3(tex.a);
            // The original spritecard PS evaluates lookup coordinates in gamma space.
            float x = u_gradient_lookup != 0 ? dot(linear_to_srgb(lookup_rgb),vec3(0.2125,0.7154,0.0721)) : gradient_uv;
            vec4 ramp = sprite_gradient(x);
            if (u_gradient_lookup != 0) ramp.a = (channels == 2 || channels == 7) ? sprite_luma(ramp.rgb) : tex.a;
            return sprite_layer(tex,ramp,u_gradient_mix);
}
void main() {
    vec2 tiled_uv = mix(u_rope_rect.xy, u_rope_rect.zw, vec2(v_uv.x, fract(v_uv.y)));
    vec4 tex = (u_rope_tile != 0) ? texture(u_tex, tiled_uv)
        : mix(texture(u_tex, v_uv), texture(u_tex, v_next_frame.xy), v_next_frame.z);
    float gradient_uv = dot(v_local_uv-0.5,u_gradient_axis)+0.5;
    if (u_gradient_count > 0 && u_gradient_first != 0) {
        vec4 previous = sprite_apply_gradient(vec4(1.0),gradient_uv);
        tex = u_base_enabled != 0 ? sprite_layer(previous,tex,u_base_mix) : previous;
        tex = sprite_secondary_layers(tex,0,16);
    } else {
        tex = u_base_enabled != 0 ? sprite_layer(vec4(1.0),tex,u_base_mix) : vec4(1.0);
        tex = sprite_secondary_layers(tex,0,u_gradient_count > 0 ? u_gradient_order : 16);
        if (u_gradient_count > 0) {
            tex = sprite_apply_gradient(tex,gradient_uv);
            tex = sprite_secondary_layers(tex,u_gradient_order+1,16);
        }
    }
    float a = tex.a * v_col.a;
    if (u_has_scene_depth != 0 && abs(u_feather.y-u_feather.x)>0.000001) {
        float depth = texelFetch(u_scene_depth,ivec2(gl_FragCoord.xy),0).r;
        float denom = depth*2.0-1.0+u_depth_projection.x;
        if (abs(denom) > 1e-6 && gl_FragCoord.w > 1e-6) {
            float scene_z = u_depth_projection.y/denom;
            float particle_z = 1.0/gl_FragCoord.w;
            // Native spritecard measures world-space separation along the pixel ray,
            // rather than subtracting nonlinear window-space depth values.
            float separation = abs(scene_z/particle_z-1.0)*length(v_world_pos-u_fx_eye);
            a *= clamp((separation-u_feather.x)/(u_feather.y-u_feather.x),0.0,1.0);
        }
    }
    if (a <= 0.0 && (u_blend_ctrl >= 0.0 || u_is_mod2x != 0)) discard;
    if (u_is_mod2x != 0) {
        // Exact Source 2 PARTICLE_OUTPUT_BLEND_MODE_MOD2X (spritecard_pc_50_ps)
        vec3 mod_rgb = mix(vec3(0.5), min(tex.rgb * v_col.rgb, vec3(4.0)), a);
        o_color = vec4(mod_rgb, a);
        return;
    }
    vec3 rgb = tex.rgb * v_col.rgb;
    if (u_fx_bloom_gain > 0.0 && u_fx_bloom_gain < 0.999) {
        rgb = max(rgb - vec3(0.18), vec3(0.0)) * u_fx_bloom_gain;
    }
    if (u_hdr == 0) {
        float peak = max(max(rgb.r, rgb.g), rgb.b);
        if (peak > 1.0) rgb *= (1.0 + log(peak) * 0.25) / peak;
        rgb = pow(clamp(rgb, 0.0, 1.0), vec3(1.0 / 2.2));
    }
    // Exact Source 2 spritecard_pc_50_ps premultiplied blend:
    //   neg_blend = clamp(-blend_ctrl, 0, 1)
    //   rgb_alpha = mix(a, 1.0, neg_blend)
    //   o_color   = vec4(rgb * rgb_alpha, a * abs(blend_ctrl))
    float neg_blend = clamp(-u_blend_ctrl, 0.0, 1.0);
    float rgb_alpha = mix(a, 1.0, neg_blend);
    o_color = vec4(rgb * rgb_alpha, a * abs(u_blend_ctrl));
}
"#;

pub(super) const VS: &str = r#"#version 330 core
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_nrm;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_tangent;
layout(location = 4) in vec4 a_joints;
layout(location = 5) in vec4 a_weights;
uniform sampler2D u_bones;
uniform int u_has_skin;
uniform mat4 u_mvp;
uniform mat4 u_model;
uniform vec2 u_uv_scale = vec2(1.0);
uniform vec2 u_uv_offset = vec2(0.0);
out vec3 v_world;
out vec3 v_nrm;
out vec2 v_uv;
out vec4 v_tangent;
mat4 bone_matrix(int index) {
    return mat4(texelFetch(u_bones,ivec2(0,index),0),texelFetch(u_bones,ivec2(1,index),0),
                texelFetch(u_bones,ivec2(2,index),0),texelFetch(u_bones,ivec2(3,index),0));
}
void main() {
    mat4 skin = mat4(1.0);
    if (u_has_skin != 0) {
        float total = dot(a_weights,vec4(1.0));
        if (total > 0.0001) {
            skin = mat4(0.0);
            for (int i=0;i<4;i++) {
                if (a_weights[i] > 0.0) skin += bone_matrix(int(a_joints[i])) * (a_weights[i]/total);
            }
        }
    }
    vec4 posed = skin * vec4(a_pos,1.0);
    vec4 w = u_model * posed;
    v_world = w.xyz;
    v_nrm = mat3(u_model) * mat3(skin) * a_nrm;
    v_uv = a_uv * u_uv_scale + u_uv_offset;
    v_tangent = vec4(mat3(u_model) * mat3(skin) * a_tangent.xyz, a_tangent.w);
    gl_Position = u_mvp * posed;
}
"#;

// Reuse the visible mesh's vertex shader, including its bone palette and UVs.
pub(super) const SHADOW_FS: &str = r#"#version 330 core
in vec2 v_uv;
uniform sampler2D u_tex;
uniform float u_alpha_cutoff;
void main() {
    if (u_alpha_cutoff > 0.0 && texture(u_tex,v_uv).a < u_alpha_cutoff) discard;
}
"#;

/// Dota 2 `hero.vfx`-inspired fragment shader using native `g_tColor`,
/// `g_tNormal` (DXT5nm unpacked), `g_tMasks1` (detail, warp, metalness, self-illum),
/// `g_tMasks2` (spec intensity, rim mask, tint-by-base, spec exponent),
/// and animated `g_tDetail` / `g_tDetail2`.
pub(super) const FS: &str = r#"#version 330 core
// Reconstructed from installed hero_pc_50_ps.vcs DXBC, not VRF renderer code.
// Core references: sid802-d0, sid4898-d0, sid8994-d0, sid13090-d0,
// sid17186-d0, sid33570-d0, sid66338-d0. See their per-combo mappings.
// The defaults below are preview lighting placeholders. The real wardrobe's
// DotaGlobalParams_t / interpolated global rim color must be bound by the scene.

in vec3 v_world;
in vec3 v_nrm;
in vec2 v_uv;
in vec4 v_tangent;

uniform sampler2D u_tex;
uniform sampler2D u_norm;
uniform sampler2D u_masks1;
uniform sampler2D u_masks2;
uniform sampler2D u_detail;
uniform sampler2D u_diffuse_warp;
uniform sampler2D u_fresnel_warp;
uniform sampler2D u_specular_warp;
uniform samplerCube u_env_map;
uniform sampler2D u_detail2;

uniform int u_has_norm;
uniform int u_has_masks1;
uniform int u_has_masks2;
uniform int u_has_detail;
uniform int u_has_diffuse_warp;
uniform int u_has_fresnel_warp;
uniform int u_has_specular_warp = 0;
uniform int u_has_env_map = 0;
uniform int u_has_detail2 = 0;

uniform float u_alpha_cutoff;
uniform float u_self_illum_blend;
uniform float u_bloom_scale = 0.0;
uniform float u_bloom_shift = 0.0;
uniform vec3 u_bloom_color = vec3(1.0);
uniform float u_spec_scale;
uniform float u_spec_exp;
uniform vec3 u_spec_color;
uniform float u_ambient_scale;
uniform vec2 u_detail_scale;
uniform vec2 u_detail_scroll;
uniform float u_detail_blend;
uniform float u_detail_blend_to_full;
uniform int u_detail_mode;
uniform float u_metal_blend;
uniform float u_tint_base_blend;
uniform vec3 u_tint_color;
uniform float u_opacity_scale = 1.0;
uniform float u_shadow_bias = 1.0;
uniform float u_s2_unit_scale = 0.0254;
uniform int u_translucent;
uniform float u_time;

// Actual hero material minimum-mask parameters (all max(), not lerp-to-one).
uniform float u_spec_blend_to_full = 0.0;
uniform float u_spec_exp_blend_to_full = 0.0;
uniform float u_env_blend_to_full = 0.0;
uniform float u_diffuse_warp_blend_to_full = 0.0;
uniform int u_diffuse_warp_mask_selects_row = 1;
uniform int u_diffuse_warp_shadows_after = 0;
uniform vec3 u_detail_tint = vec3(1.0);
uniform int u_tint_self_illum = 0;
uniform int u_tint_affects_lighting = 0;
uniform float u_illumination_scale = 1.0;
uniform float u_world_illumination_scale = 1.0;
uniform float u_fresnel_modulates_alpha = 0.0;
uniform float u_premultiplied_alpha = 0.0;
uniform int u_alpha_angle_enabled = 0;
uniform float u_alpha_angle_power = 1.0;
uniform float u_cube_map_scale = 1.0;
uniform float u_cube_mask_by_metalness = 0.0;

// F_DETAIL_2 is independent of F_DETAIL; enum 0=None, 1=Add, 2=Add Self Illum.
uniform int u_detail2_mode = 0;
uniform vec2 u_detail2_scale = vec2(1.0);
uniform vec2 u_detail2_scroll = vec2(0.0);
uniform float u_detail2_blend = 0.0;
uniform vec3 u_detail2_tint = vec3(1.0);

// Scene data: source2's up axis is converted to GLTF +Y by the importer.
uniform vec3 u_light;
uniform vec3 u_view;
uniform vec3 u_camera_direction;
uniform vec3 u_sun_color = vec3(1.48, 1.41, 1.32);
uniform float u_sun_shadow = 1.0;
uniform vec3 u_ambient_direction = vec3(0.0, 1.0, 0.0);
uniform vec3 u_ambient_directional_color = vec3(0.0);
uniform float u_ambient_directional_strength = 1.0;
uniform vec3 u_ambient_top_color = vec3(0.1);
uniform vec3 u_ambient_bottom_color = vec3(0.1);
uniform float u_ambient_strength = 1.0;
uniform mat3 u_light_rotation = mat3(1.0);
uniform float u_cloud_occlusion = 1.0;
uniform vec3 u_global_rim_color = vec3(0.16, 0.18, 0.22);
uniform int u_point_light_count = 0;
uniform vec4 u_point_light_pos_rad[16];
uniform vec4 u_point_light_col_falloff[16];
uniform int u_hdr;
layout(location = 0) out vec4 o_color;
layout(location = 1) out vec4 o_bloom;
layout(location = 2) out vec4 o_normal;

vec3 srgb_to_linear(vec3 c) {
    c = max(c, vec3(0.0));
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), greaterThan(c, vec3(0.04045)));
}
vec3 linear_to_srgb(vec3 c) {
    c = max(c, vec3(0.0));
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, greaterThan(c, vec3(0.0031308)));
}

vec3 normalize_or(vec3 v,vec3 fallback) {
    float length2=dot(v,v);
    return (length2>1e-12 && !isinf(length2)) ? v*inversesqrt(length2) : fallback;
}

vec3 material_normal(vec3 n) {
    vec3 ts = texture(u_norm, v_uv).xyz * 2.0 - 1.0;
    // DXBC uses tangent * A - bitangent * G + normal * reconstructed Z.
    // CPU has already unpacked A/G into R/G; retaining the minus is essential.
    ts.y = -ts.y;
    ts.z = sqrt(max(1.0 - dot(ts.xy, ts.xy), 0.0));
    // Derivatives must be evaluated before the varying basis-validity branch.
    vec3 dp1 = dFdx(v_world), dp2 = dFdy(v_world);
    vec2 duv1 = dFdx(v_uv), duv2 = dFdy(v_uv);
    if (abs(v_tangent.w) > 0.5) {
        vec3 t = normalize_or(v_tangent.xyz,vec3(0.0));
        vec3 b = cross(n,t);
        if (dot(b,b)>1e-12) {
            b=normalize_or(b,vec3(0.0))*v_tangent.w;
            return normalize_or(t*ts.x+b*ts.y+n*ts.z,n);
        }
    }
    vec3 t = cross(dp2, n) * duv1.x + cross(n, dp1) * duv2.x;
    vec3 b = cross(dp2, n) * duv1.y + cross(n, dp1) * duv2.y;
    float k = inversesqrt(max(max(dot(t,t), dot(b,b)), 1e-12));
    return normalize_or(t * k * ts.x + b * k * ts.y + n * ts.z,n);
}

uniform sampler2DShadow u_shadow_map;
uniform mat4 u_shadow_matrix;
uniform int u_has_shadow;
uniform int u_high_quality_shadows = 1;

float sun_visibility(vec3 normal, vec3 light_dir) {
    if (u_has_shadow == 0) return 1.0;
    // hero_pc_50_ps/sid802-d0 offsets along geometric normal by g_flShadowBias (default 1.0 in),
    // plus cb2[0].xyz (-l, 1.0 in) in the 25-tap Poisson branch.
    vec3 shadow_pos = v_world + normal * (u_shadow_bias * u_s2_unit_scale)
        + ((u_high_quality_shadows != 0) ? (-light_dir * u_s2_unit_scale) : vec3(0.0));
    vec4 clip = u_shadow_matrix * vec4(shadow_pos, 1.0);
    if (clip.w <= 0.0) return 1.0;
    vec3 uvz = clip.xyz / clip.w * 0.5 + 0.5;
    if (any(lessThan(uvz,vec3(0.0))) || any(greaterThan(uvz,vec3(1.0)))) return 1.0;
    vec2 step_uv = 1.0 / vec2(textureSize(u_shadow_map,0));
    if (u_high_quality_shadows != 0) {
        // hero_pc_50_ps/sid802-d0: 25-point Poisson branch, five texel
        // radius, fixed comparison bias, and zero contribution outside the map.
        const vec2 poisson[25] = vec2[25](
            vec2(-0.978698,-0.088412),vec2(-0.841121,0.521165),
            vec2(-0.717460,-0.503220),vec2(-0.702933,0.903134),
            vec2(-0.663198,0.154820),vec2(-0.495102,-0.232887),
            vec2(-0.364238,-0.961791),vec2(-0.345866,-0.564379),
            vec2(-0.325663,0.640370),vec2(-0.182714,0.321329),
            vec2(-0.142613,-0.022736),vec2(-0.056429,-0.367290),
            vec2(-0.018586,0.918882),vec2(0.038179,-0.728996),
            vec2(0.165990,0.093112),vec2(0.253639,0.719535),
            vec2(0.369549,-0.655019),vec2(0.423627,0.429975),
            vec2(0.530747,-0.364971),vec2(0.566027,-0.940489),
            vec2(0.639332,0.028413),vec2(0.652089,0.669668),
            vec2(0.773797,0.345012),vec2(0.968871,0.840449),
            vec2(0.991882,-0.657338));
        float visibility = 0.0;
        for (int i=0;i<25;i++) {
            vec2 uv = uvz.xy+poisson[i]*step_uv*5.0;
            if (all(greaterThanEqual(uv,vec2(0.0))) && all(lessThanEqual(uv,vec2(1.0))))
                visibility += texture(u_shadow_map,vec3(uv,uvz.z-0.0007));
        }
        return clamp(visibility*0.04,0.0,1.0);
    }
    float visibility = 0.0;
    for (int y=-1;y<=1;y++) for (int x=-1;x<=1;x++) {
        float weight = (x==0 && y==0) ? 0.205993 : ((x==0 || y==0) ? 0.123596 : 0.074906);
        visibility += weight * texture(u_shadow_map,vec3(uvz.xy+vec2(x,y)*step_uv,uvz.z));
    }
    return clamp(visibility,0.0,1.0);
}

void main() {
    vec4 color = texture(u_tex, v_uv); // g_tColor is hardware-sRGB, alpha is linear.
    if (u_alpha_cutoff > 0.0 && color.a < u_alpha_cutoff) discard;
    if (u_translucent != 0 && color.a * u_opacity_scale < 0.001) discard;
    vec3 geometric_n=normalize_or(v_nrm,normalize_or(cross(dFdx(v_world),dFdy(v_world)),vec3(0.0,1.0,0.0)));
    vec3 n = geometric_n;
    // Original hero PS does not flip normals on gl_FrontFacing. F_RENDER_BACKFACES
    // controls raster state, not the normal map's handedness.
    if (u_has_norm != 0) n = material_normal(n);
    vec3 v = normalize_or(u_view - v_world,n);
    vec3 l = normalize_or(u_light,vec3(0.0,1.0,0.0));
    float ndv = clamp(dot(n, v), 0.0, 1.0);
    vec3 fresnel = (u_has_fresnel_warp != 0)
        ? textureLod(u_fresnel_warp, vec2(ndv, 0.5), 0.0).rgb
        : vec3(0.0, 0.0, 1.0);
    vec4 m1 = (u_has_masks1 != 0) ? texture(u_masks1, v_uv) : vec4(0.0);
    vec4 m2 = (u_has_masks2 != 0) ? texture(u_masks2, v_uv) : vec4(0.0);
    float detail_mask = max(m1.r, u_detail_blend_to_full);
    float diffuse_mask = max(m1.g, u_diffuse_warp_blend_to_full);
    float metal = max(m1.b, u_metal_blend);
    float self_illum = max(m1.a, u_self_illum_blend);
    float spec_mask = max(m2.r, u_spec_blend_to_full);
    float rim_mask = max(m2.g, u_env_blend_to_full);
    float tint_by_base = max(m2.b, u_tint_base_blend);
    float exponent_mask = max(m2.a, u_spec_exp_blend_to_full);

    vec3 base_original = color.rgb;
    vec3 base = base_original;
    // Verified feature enum: 0=None, 1=Add, 2=Add Self Illum, 3=Mod2X.
    if (u_has_detail != 0 && u_detail_mode != 0) {
        vec4 detail = texture(u_detail, v_uv * u_detail_scale + u_detail_scroll * u_time);
        detail.rgb *= srgb_to_linear(u_detail_tint);
        float weight = detail_mask * u_detail_blend;
        if (u_detail_mode == 3) base *= vec3(1.0) + weight * (detail.rgb * 2.0 - 1.0);
        else {
            base += detail.rgb * weight;
            if (u_detail_mode == 2) self_illum = clamp(self_illum + detail.a * weight, 0.0, 1.0);
        }
    }
    if (u_has_detail2 != 0 && u_detail2_mode != 0) {
        vec4 detail = texture(u_detail2, v_uv * u_detail2_scale + u_detail2_scroll * u_time);
        detail.rgb *= srgb_to_linear(u_detail2_tint);
        float weight = detail_mask * u_detail2_blend;
        base += detail.rgb * weight;
        if (u_detail2_mode == 2) self_illum = clamp(self_illum + detail.a * weight, 0.0, 1.0);
    }
    vec3 linear_tint = srgb_to_linear(u_tint_color);
    vec3 lit_albedo = (u_tint_affects_lighting != 0) ? base : base * linear_tint;

    float ndl = dot(n,l);
    float half_lambert = ndl * 0.5 + 0.5;
    float shadow = clamp(u_sun_shadow, 0.0, 1.0) * sun_visibility(geometric_n, l);
    vec3 sun_diffuse = vec3(half_lambert * shadow);
    if (u_has_diffuse_warp != 0) {
        float sample_shadow = (u_diffuse_warp_shadows_after != 0) ? 1.0 : shadow;
        float x = half_lambert * sample_shadow;
        vec3 warped = texture(u_diffuse_warp, vec2(x, diffuse_mask)).rgb;
        float blend = (u_diffuse_warp_mask_selects_row != 0) ? 1.0 : diffuse_mask;
        sun_diffuse = mix(vec3(x), warped, blend);
        if (u_diffuse_warp_shadows_after != 0) sun_diffuse *= shadow;
    }
    vec3 directional_ambient = clamp(dot(n, normalize_or(u_ambient_direction,vec3(0.0,1.0,0.0))), 0.0, 1.0)
        * u_ambient_directional_color * u_ambient_directional_strength;
    float hemisphere_normal = dot(n,u_light_rotation*vec3(0.0,1.0,0.0));
    vec3 hemisphere = mix(u_ambient_bottom_color, u_ambient_top_color, hemisphere_normal * 0.5 + 0.5)
        * u_ambient_strength * max(u_cloud_occlusion, 1.0 - shadow);
    // Native C_OP_RenderDeferredLight point lights (deferred_local_light_pc_50_ps / dota_local_light-0.asm).
    vec3 local_light = vec3(0.0);
    for (int i = 0; i < u_point_light_count && i < 16; ++i) {
        vec3 to_light = u_point_light_pos_rad[i].xyz - v_world;
        float radius = u_point_light_pos_rad[i].w;
        float dist2 = dot(to_light, to_light);
        if (dist2 < radius * radius && dist2 > 1e-10) {
            float dist = sqrt(dist2);
            float ndl_pt = dot(n, to_light / dist);
            if (ndl_pt > 0.0) {
                float norm_rem = (radius - dist) / radius;
                float t = clamp(norm_rem / max(u_point_light_col_falloff[i].w, 1e-4), 0.0, 1.0);
                float atten = t * t * (3.0 - 2.0 * t);
                local_light += u_point_light_col_falloff[i].rgb * (atten * ndl_pt);
            }
        }
    }
    vec3 illumination = sun_diffuse * u_sun_color + (directional_ambient + hemisphere) * u_ambient_scale + local_light;

    vec3 reflected = reflect(-v,n);
    float spec_angle = clamp(dot(l, reflected), 0.0, 1.0);
    vec3 specular_light;
    if (u_has_specular_warp != 0) specular_light = texture(u_specular_warp, vec2(spec_angle, exponent_mask)).rgb * u_sun_color;
    else specular_light = pow(max(spec_angle, 0.001), max(exponent_mask * u_spec_exp, 1e-4))
        * clamp(ndl, 0.0, 1.0) * u_sun_color;
    specular_light *= u_spec_scale;
    vec3 environment = vec3(0.0);
    if (u_has_env_map != 0) {
        // The game's cube is in Source 2 XYZ, while this model is in GLTF YZX.
        vec3 environment_direction = transpose(u_light_rotation)*reflected;
        environment = texture(u_env_map, environment_direction.zxy).rgb * u_cube_map_scale;
        specular_light += environment * (1.0 - u_cube_mask_by_metalness);
    }
    vec3 specular_tint = mix(base_original, srgb_to_linear(u_spec_color), tint_by_base);
    vec3 reflected_light = specular_light * spec_mask * specular_tint * max(metal, fresnel.b);
    vec3 result = lit_albedo * illumination + reflected_light;
    result = mix(result, reflected_light + environment * u_cube_mask_by_metalness, metal);
    result *= u_world_illumination_scale * u_illumination_scale;
    // The original VS combines material rim color/scale with the scene rim light.
    result += u_global_rim_color * rim_mask * max(hemisphere_normal, 0.0) * fresnel.r;
    vec3 self_illum_color = (u_tint_self_illum != 0) ? lit_albedo : base;
    result = mix(result, self_illum_color, clamp(self_illum,0.0,1.0));
    if (u_tint_affects_lighting != 0) result *= linear_tint;

    float alpha = color.a * u_opacity_scale;
    if (u_alpha_angle_enabled != 0) alpha *= pow(max(abs(dot(n, normalize_or(u_camera_direction,-v))), 1e-4), max(u_alpha_angle_power, 1e-4));
    alpha *= mix(1.0, fresnel.b, u_fresnel_modulates_alpha);
    result *= mix(1.0, alpha, u_premultiplied_alpha);
    // Hero GBuffer self-illum bloom (hero_pc_50_ps/ps-009-927072a2.asm + bloom_dota_pc_50_ps):
    // bloom_amt = max(self_illum, 0) * g_flBloomScale;
    // bloom_rgb = clamp(bloom_amt * bloom_amt, 0, 1) * mix(albedo, g_vBloomColor, bloom_amt * g_flBloomShift) * illum_scale.
    float bloom_amt = max(self_illum, 0.0) * u_bloom_scale;
    vec3 bloom_base = mix(self_illum_color, srgb_to_linear(u_bloom_color), clamp(bloom_amt * u_bloom_shift, 0.0, 1.0));
    bloom_base *= u_world_illumination_scale * u_illumination_scale;
    vec3 hero_bloom = clamp(bloom_amt * bloom_amt, 0.0, 1.0) * bloom_base;
    hero_bloom *= mix(1.0, alpha, u_premultiplied_alpha);
    if (u_hdr == 0) {
        vec3 c = max(result, vec3(0.0));
        vec3 x = c * 0.6;
        result = linear_to_srgb(clamp((x * (9.48 * c + 2.12)) / (x * (0.72 * c + 5.92) + 1.90), 0.0, 1.0));
    }
    float out_alpha = (u_translucent != 0) ? alpha : 1.0;
    o_color = vec4(result, out_alpha);
    o_bloom = vec4(max(hero_bloom, vec3(0.0)), out_alpha);
    o_normal = vec4(n * 0.5 + 0.5, 1.0);
}
"#;

pub(super) unsafe fn compile_program(
    gl: &glow::Context,
    vs: &str,
    fs: &str,
) -> Result<glow::Program, String> {
    let mut guard = GlCleanup::new(gl);
    let program = guard.program(gl.create_program()?);
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
        let sh = guard.shader(gl.create_shader(kind)?);
        gl.shader_source(sh, src);
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) {
            return Err(gl.get_shader_info_log(sh));
        }
        gl.attach_shader(program, sh);
        shaders.push(sh);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(gl.get_program_info_log(program));
    }
    for sh in shaders {
        gl.detach_shader(program, sh);
        gl.delete_shader(sh);
    }
    guard.commit();
    Ok(program)
}
