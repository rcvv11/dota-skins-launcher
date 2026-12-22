use crate::math::{
    cross, dot, mul, normalize, sub, transform_dir as transform_direction, Mat4, IDENTITY,
};
/// Camera distance for a model normalised to radius 1 with a 35° field of view:
/// 1 / sin(17.5°) ≈ 3.33, plus a margin.
pub(super) const DEFAULT_DISTANCE: f32 = 3.7;

pub(super) fn wardrobe_distance(half: [f32; 3], direction: [f32; 3], aspect: f32) -> f32 {
    let right = normalize(cross(
        [-direction[0], -direction[1], -direction[2]],
        [0.0, 1.0, 0.0],
    ));
    let up = cross(right, [-direction[0], -direction[1], -direction[2]]);
    let tan = (35.0f32.to_radians() * 0.5).tan();
    let mut distance = 0.1f32;
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            for z in [-1.0, 1.0] {
                let p = [half[0] * x, half[1] * y, half[2] * z];
                let depth = dot(p, direction);
                distance = distance.max(
                    depth
                        + (dot(p, up).abs() / tan)
                            .max(dot(p, right).abs() / (tan * aspect.max(0.1)))
                            * 1.12,
                );
            }
        }
    }
    distance
}

/// Keep the authored view unless the outfit would be clipped in this preview's
/// viewport. Move along the view axis; do not recenter the hero or change FOV.
pub(super) fn fit_wardrobe_eye(
    eye: [f32; 3],
    forward: [f32; 3],
    up: [f32; 3],
    half: [f32; 3],
    vfov: f32,
    aspect: f32,
) -> [f32; 3] {
    let right = normalize(cross(forward, up));
    let up = cross(right, forward);
    let tan = (vfov * 0.5).tan() * 0.94;
    let mut retreat = 0.0f32;
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            for z in [-1.0, 1.0] {
                let p = sub([half[0] * x, half[1] * y, half[2] * z], eye);
                let depth = dot(p, forward);
                retreat = retreat.max(
                    (dot(p, up).abs() / tan).max(dot(p, right).abs() / (tan * aspect.max(0.1)))
                        - depth,
                );
            }
        }
    }
    std::array::from_fn(|i| eye[i] - forward[i] * retreat)
}

pub(super) fn rolled_camera_up(forward: [f32; 3], roll: f32) -> [f32; 3] {
    let right = normalize(cross(forward, [0.0, 1.0, 0.0]));
    let up = cross(right, forward);
    let (sin, cos) = roll.sin_cos();
    std::array::from_fn(|i| up[i] * cos + right[i] * sin)
}

/// Orbit is implemented with a moving camera for particle billboards. Move the
/// portrait light rig through the same rotation so this remains equivalent to
/// turning the hero under the wardrobe's fixed studio lights.
pub(super) fn orbit_light_frame(from: [f32; 3], to: [f32; 3], roll: f32, pivot: [f32; 3]) -> Mat4 {
    let a = normalize(cross(from, rolled_camera_up(from, roll)));
    let b = cross(a, from);
    let x = normalize(cross(to, rolled_camera_up(to, roll)));
    let y = cross(x, to);
    let mut frame = IDENTITY;
    for c in 0..3 {
        for r in 0..3 {
            frame[c * 4 + r] = x[r] * a[c] + y[r] * b[c] + to[r] * from[c];
        }
    }
    let rotated = transform_direction(&frame, pivot);
    for i in 0..3 {
        frame[12 + i] = pivot[i] - rotated[i];
    }
    frame
}

pub(super) fn perspective(fovy: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fovy / 2.0).tan();
    let mut m = [0.0; 16];
    m[0] = f / aspect;
    m[5] = f;
    m[10] = (far + near) / (near - far);
    m[11] = -1.0;
    m[14] = 2.0 * far * near / (near - far);
    m
}

pub(super) fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
    let f = normalize(sub(target, eye));
    let s = normalize(cross(f, up));
    let u = cross(s, f);
    [
        s[0],
        u[0],
        -f[0],
        0.0,
        s[1],
        u[1],
        -f[1],
        0.0,
        s[2],
        u[2],
        -f[2],
        0.0,
        -dot(s, eye),
        -dot(u, eye),
        dot(f, eye),
        1.0,
    ]
}

/// Project the authored portrait light in the same normalized world as v_world.
/// The orbit frame must match the directional light used by the visible pass.
pub(super) fn light_shadow_matrix(
    light: &crate::s2wardrobe::WardrobeLight,
    model: &Mat4,
    orbit: &Mat4,
) -> Option<Mat4> {
    let scale = dot(
        [model[0], model[1], model[2]],
        [model[0], model[1], model[2]],
    )
    .sqrt();
    let unit = 0.0254 * scale;
    let far = light.distance_s2 * unit;
    if !far.is_finite()
        || far <= 0.001
        || !light.fov_degrees.is_finite()
        || !(0.0..180.0).contains(&light.fov_degrees)
        || light.fov_degrees == 0.0
    {
        return None;
    }
    // Portrait shadow near plane is 4.0 Source 2 inches (client.dll 0x181f7d0f0 / 0x18262f340).
    let near = (4.0 * unit).min(far * 0.25);
    let frame = crate::s2wardrobe::WardrobeCamera {
        position_s2: light.position_s2,
        angles_s2: light.angles_s2,
        fov_degrees: light.fov_degrees,
        far_s2: light.distance_s2,
    }
    .gltf_frame();
    let position = std::array::from_fn(|i| {
        model[i] * frame.eye[0]
            + model[4 + i] * frame.eye[1]
            + model[8 + i] * frame.eye[2]
            + model[12 + i]
    });
    let rotated = transform_direction(orbit, position);
    let eye = std::array::from_fn(|i| rotated[i] + orbit[12 + i]);
    if !eye.iter().all(|v| v.is_finite()) {
        return None;
    }
    let forward = transform_direction(orbit, frame.forward);
    let target = std::array::from_fn(|i| eye[i] + forward[i]);
    let up = transform_direction(orbit, frame.up);
    Some(mul(
        &perspective(light.fov_degrees.to_radians(), 1.0, near, far),
        &look_at(eye, target, up),
    ))
}
