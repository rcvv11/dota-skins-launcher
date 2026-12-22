//! 3D item preview.
//!
//! Reads compiled Source 2 `.vmdl_c` models, `.vmat_c` materials, `.vtex_c`
//! textures, `ANIM` idle stances, and `.vpcf_c` ambient particle effects
//! directly from Dota 2's `pak01_dir.vpk` (read-only, zero external CLI
//! processes or temporary disk caches) and renders them with a Dota 2
//! `hero.vfx`-style HDR OpenGL shader inside an egui window.

mod camera;
mod gl_state;
mod loader;
mod locs;
mod postfx;
mod shaders;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{self, Color32, Pos2, Rect, Rounding, Sense, Stroke};
use eframe::glow;

use crate::math::{
    cross, dot, invert_mat4, mul, normalize, sub, transform_dir as transform_direction, Mat4,
    IDENTITY,
};
use crate::preview_fx::{self, FxScene, PreviewFxItem};
use crate::s2model;
use crate::theme::{self, bold_font};

use camera::{
    fit_wardrobe_eye, look_at, orbit_light_frame, perspective, rolled_camera_up, wardrobe_distance,
    DEFAULT_DISTANCE,
};
use gl_state::Gpu;
use loader::{spawn_load, Load};
/// What a preview shows, so the launcher can rebuild it when the preset changes.
#[derive(Clone, PartialEq)]
pub enum Subject {
    /// A hero wearing the active preset; `forced` is shown in its slot regardless.
    Hero {
        hero: String,
        persona: bool,
        forced: Option<String>,
    },
    /// A lone item (general items, or no hero model data).
    Item,
}

struct Outfit {
    models: Vec<String>,
    fx_items: Vec<PreviewFxItem>,
}

pub struct Preview {
    pub title: String,
    pub subject: Subject,
    /// Promote a request only after the new scene has reached the GPU.
    shown: Option<Outfit>,
    pending: Option<Outfit>,
    pak: PathBuf,
    state: Arc<Mutex<Load>>,
    loading: bool,
    gpu: Option<Arc<Mutex<Gpu>>>,
    model: Option<(Mat4, f32, usize)>, // normalising transform, radius, triangles
    half: [f32; 3],
    fx: Option<FxScene>,
    fx_batches: Arc<Vec<preview_fx::FxBatch>>,
    fx_lights: Arc<Vec<preview_fx::FxLight>>,
    animator: s2model::NativeAnimator,
    cached_worlds: Arc<Vec<Vec<Mat4>>>,
    worlds_rev: u64,
    rig: preview_fx::ModelRig,
    wardrobe: Option<crate::s2wardrobe::WardrobePreset>,
    show_effects: bool,
    yaw: f32,
    pitch: f32,
    distance: f32,
    pan: [f32; 3],
    auto_rotate: bool,
    elapsed: f32,
    last_frame: Instant,
    pub open: bool,
}

impl Preview {
    pub fn new(
        ctx: &egui::Context,
        title: String,
        subject: Subject,
        pak: PathBuf,
        models: Vec<String>,
        fx_items: Vec<PreviewFxItem>,
    ) -> Self {
        let state = spawn_load(
            ctx,
            pak.clone(),
            models.clone(),
            fx_items.clone(),
            subject.clone(),
        );
        Self {
            title,
            subject,
            shown: None,
            pending: Some(Outfit { models, fx_items }),
            pak,
            state,
            loading: true,
            gpu: None,
            model: None,
            half: [1.0; 3],
            fx: None,
            fx_batches: Arc::new(Vec::new()),
            fx_lights: Arc::new(Vec::new()),
            animator: s2model::NativeAnimator::default(),
            cached_worlds: Arc::new(Vec::new()),
            worlds_rev: 0,
            rig: preview_fx::ModelRig::default(),
            wardrobe: None,
            show_effects: true,
            yaw: 0.0,
            pitch: 0.0,
            distance: DEFAULT_DISTANCE,
            pan: [0.0; 3],
            auto_rotate: false,
            elapsed: 0.0,
            last_frame: Instant::now(),
            open: true,
        }
    }

    pub fn belongs_to(&self, dota_exe: &str) -> bool {
        crate::vpk::game_dir_path(dota_exe).is_some_and(|dir| dir.join("pak01_dir.vpk") == self.pak)
    }

    /// Keep a failed request available for explicit retry even if the preset stays unchanged.
    pub fn sync_outfit(
        &mut self,
        ctx: &egui::Context,
        models: Vec<String>,
        fx_items: Vec<PreviewFxItem>,
    ) {
        let same = |o: &Outfit| o.models == models && o.fx_items == fx_items;
        if self.pending.as_ref().is_some_and(&same) && self.loading {
            return;
        }
        if self.pending.is_none() && self.shown.as_ref().is_some_and(&same) {
            return;
        }
        self.pending = Some(Outfit { models, fx_items });
        self.retry(ctx);
    }

    fn retry(&mut self, ctx: &egui::Context) {
        let Some(request) = &self.pending else {
            return;
        };
        self.loading = true;
        self.state = spawn_load(
            ctx,
            self.pak.clone(),
            request.models.clone(),
            request.fx_items.clone(),
            self.subject.clone(),
        );
    }

    /// Frees GPU resources; call before dropping the preview.
    pub fn destroy(&mut self, gl: Option<&Arc<glow::Context>>) {
        self.destroy_context(gl.map(Arc::as_ref));
    }

    pub fn destroy_context(&mut self, gl: Option<&glow::Context>) {
        let Some(gl) = gl else { return };
        if let Some(gpu) = self.gpu.take() {
            if let Ok(mut g) = gpu.lock() {
                unsafe { g.destroy(gl) };
            }
        }
    }

    fn prepare(&mut self, gl: Option<&Arc<glow::Context>>) -> f32 {
        // Upload once the worker is done (needs the GL context, i.e. the UI thread).
        if self.loading {
            let mut failed = false;
            let ready = match self.state.lock() {
                Ok(mut s) => match std::mem::replace(
                    &mut *s,
                    Load::Working(crate::tr!(
                        "Загрузка в видеокарту…",
                        "Uploading to the GPU…"
                    )),
                ) {
                    Load::Ready(m) => Some(*m),
                    Load::Failed(e) => {
                        *s = Load::Failed(e);
                        failed = true;
                        None
                    }
                    other => {
                        *s = other;
                        None
                    }
                },
                Err(_) => {
                    failed = true;
                    None
                }
            };
            if failed {
                self.loading = false;
            }
            if let Some(m) = ready {
                match gl.map(|gl| unsafe { Gpu::new(gl, &m) }) {
                    Some(Ok(gpu)) => {
                        self.destroy(gl);
                        let s = 1.0 / m.radius;
                        let mut t = IDENTITY;
                        t[0] = s;
                        t[5] = s;
                        t[10] = s;
                        t[12] = -m.center[0] * s;
                        t[13] = -m.center[1] * s;
                        t[14] = -m.center[2] * s;
                        self.model = Some((t, m.radius, m.triangles));
                        self.half = m.half.map(|h| h * s);
                        self.fx = (!m.fx.is_empty()).then_some(m.fx);
                        self.animator = m.animator;
                        self.rig = m.rig;
                        self.wardrobe = m.wardrobe;
                        self.elapsed = 0.0;
                        // Sample initial pose once so static models never re-sample or re-upload bones per frame.
                        self.cached_worlds = Arc::new(self.animator.sample(0.0, &mut self.rig));
                        self.worlds_rev = self.worlds_rev.wrapping_add(1).max(1);
                        self.gpu = Some(Arc::new(Mutex::new(gpu)));
                        self.shown = self.pending.take();
                        self.loading = false;
                    }
                    Some(Err(e)) => {
                        if let Ok(mut s) = self.state.lock() {
                            *s = Load::Failed(format!("OpenGL: {e}"));
                        }
                        self.loading = false;
                    }
                    None => {
                        if let Ok(mut s) = self.state.lock() {
                            *s = Load::Failed(
                                crate::tr!("нет OpenGL-контекста", "no OpenGL context").into(),
                            );
                        }
                        self.loading = false;
                    }
                }
            }
        }

        let dt = self.last_frame.elapsed().as_secs_f32().min(0.1);
        self.last_frame = Instant::now();
        self.elapsed += dt;
        dt
    }

    pub fn show(&mut self, ctx: &egui::Context, gl: Option<&Arc<glow::Context>>) {
        let dt = self.prepare(gl);
        let mut open = self.open;
        egui::Window::new(
            egui::RichText::new(format!("3D – {}", self.title)).font(bold_font(13.5)),
        )
        .id(egui::Id::new("model_preview"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([560.0, 500.0])
        .min_size([320.0, 300.0])
        .show(ctx, |ui| {
            let w = ui.available_width().max(280.0);
            self.body(ui, dt, egui::vec2(w, (w * 0.78).clamp(240.0, 900.0)), false);
        });
        self.open = open;
    }

    pub fn show_inline(
        &mut self,
        ui: &mut egui::Ui,
        gl: Option<&Arc<glow::Context>>,
        size: egui::Vec2,
    ) {
        let dt = self.prepare(gl);
        // Reserve the toolbar before giving the remaining height to the model.
        // Its actual height includes the current style's interaction size/spacing.
        ui.allocate_ui_with_layout(size, egui::Layout::bottom_up(egui::Align::Min), |ui| {
            self.inline_toolbar(ui);
            ui.add_space(8.0);
            let viewport = ui.available_size_before_wrap().max(egui::vec2(1.0, 1.0));
            self.body(ui, dt, viewport, true);
        });
    }

    fn inline_toolbar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::none()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .rounding(Rounding::same(theme::R_MD))
            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().interact_size.y =
                    ui.spacing().interact_size.y.max(theme::TOGGLE_HEIGHT);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    theme::toggle(
                        ui,
                        &mut self.auto_rotate,
                        crate::tr!("Автоповорот", "Auto-rotate"),
                    );
                    if self.fx.is_some() {
                        theme::toggle(ui, &mut self.show_effects, crate::tr!("Эффекты", "Effects"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let cam_moved = self.yaw.abs() > 0.01
                            || self.pitch.abs() > 0.01
                            || (self.distance - DEFAULT_DISTANCE).abs() > 0.01
                            || self.pan.iter().any(|p| p.abs() > 0.001);
                        if cam_moved
                            && theme::icon_button_ex(
                                ui,
                                theme::Icon::Revert,
                                24.0,
                                theme::TEXT_DIM,
                                crate::tr!("Сбросить камеру", "Reset camera"),
                            )
                            .clicked()
                        {
                            self.yaw = 0.0;
                            self.pitch = 0.0;
                            self.distance = DEFAULT_DISTANCE;
                            self.pan = [0.0; 3];
                            self.auto_rotate = false;
                        }
                    });
                });
            });
    }

    fn body(&mut self, ui: &mut egui::Ui, dt: f32, size: egui::Vec2, inline: bool) {
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let resp = if resp.dragged() {
            resp.on_hover_cursor(egui::CursorIcon::Grabbing)
        } else {
            resp.on_hover_cursor(egui::CursorIcon::Grab)
        };
        let r = Rounding::same(theme::R_LG);
        let p = ui.painter_at(rect);
        p.rect_filled(rect, r, theme::BG_DEEP);
        p.add(theme::vgradient(
            Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.center().y)),
            theme::VIOLET.gamma_multiply(0.07),
            Color32::TRANSPARENT,
        ));
        p.add(theme::vgradient(
            Rect::from_min_max(Pos2::new(rect.min.x, rect.center().y), rect.max),
            Color32::TRANSPARENT,
            theme::ACCENT.gamma_multiply(0.05),
        ));
        p.rect_stroke(rect, r, Stroke::new(1.0_f32, theme::BORDER));

        if ui.is_rect_visible(rect) && !crate::tray::is_window_hidden() {
            match (self.gpu.clone(), self.model) {
                (Some(gpu), Some((normalise, _, _))) => {
                    let pan_drag = resp.dragged_by(egui::PointerButton::Secondary)
                        || resp.dragged_by(egui::PointerButton::Middle)
                        || (resp.dragged_by(egui::PointerButton::Primary)
                            && ui.input(|i| i.modifiers.shift));
                    if resp.dragged_by(egui::PointerButton::Primary) && !pan_drag {
                        let d = resp.drag_delta();
                        self.yaw -= d.x * 0.01;
                        self.pitch = (self.pitch + d.y * 0.01).clamp(-1.45, 1.45);
                        self.auto_rotate = false;
                    }
                    let mut zoom_ratio = 1.0;
                    if resp.hovered() {
                        let scroll = ui.input_mut(|i| {
                            let scroll = i.smooth_scroll_delta.y;
                            i.smooth_scroll_delta.y = 0.0;
                            i.raw_scroll_delta.y = 0.0;
                            scroll
                        });
                        if scroll != 0.0 {
                            let previous = self.distance;
                            self.distance = (previous * (-scroll * 0.0025).exp()).clamp(0.12, 10.0);
                            zoom_ratio = self.distance / previous;
                            self.auto_rotate = false;
                        }
                    }
                    if resp.double_clicked() {
                        self.yaw = 0.0;
                        self.pitch = 0.0;
                        self.distance = DEFAULT_DISTANCE;
                        self.pan = [0.0; 3];
                        zoom_ratio = 1.0;
                        self.auto_rotate = false;
                    }
                    if self.auto_rotate {
                        self.yaw += dt * 0.5;
                        request_animation_frame(ui.ctx());
                    }

                    let aspect = if rect.height() > 1.0 && rect.width() > 1.0 {
                        (rect.width() / rect.height()).clamp(0.1, 10.0)
                    } else {
                        1.0
                    };
                    let (mut eye, mut target, fov, far, roll) = if let Some(preset) = &self.wardrobe
                    {
                        let frame = preset.camera.gltf_frame();
                        let eye = std::array::from_fn(|i| {
                            frame.eye[i] * normalise[0] + normalise[12 + i]
                        });
                        let distance = sub(eye, [0.0; 3])
                            .iter()
                            .map(|x| x * x)
                            .sum::<f32>()
                            .sqrt()
                            .max(1e-6);
                        let target = std::array::from_fn(|i| eye[i] + frame.forward[i] * distance);
                        // Portrait renderer mode-0 FOV policy (client.dll 0x1830fe230 / 0x183d258d0):
                        // PortraitFOV is horizontal for aspect >= 1.0 and vertical for aspect < 1.0.
                        let vfov = 2.0
                            * ((preset.camera.fov_degrees.to_radians() * 0.5).tan()
                                / aspect.max(1.0))
                            .atan();
                        let eye =
                            fit_wardrobe_eye(eye, frame.forward, frame.up, self.half, vfov, aspect);
                        let offset = sub(eye, target);
                        let distance = dot(offset, offset).sqrt().max(1e-6);
                        let yaw = offset[0].atan2(offset[2]) + self.yaw;
                        let pitch = ((offset[1] / distance).clamp(-1.0, 1.0).asin() + self.pitch)
                            .clamp(-1.45, 1.45);
                        let scale = distance * self.distance / DEFAULT_DISTANCE;
                        let eye = [
                            target[0] + pitch.cos() * yaw.sin() * scale,
                            target[1] + pitch.sin() * scale,
                            target[2] + pitch.cos() * yaw.cos() * scale,
                        ];
                        let right = normalize(cross(frame.forward, [0.0, 1.0, 0.0]));
                        let up = cross(right, frame.forward);
                        let roll = dot(frame.up, right).atan2(dot(frame.up, up));
                        (
                            eye,
                            target,
                            vfov,
                            preset.camera.far_s2 * 0.0254 * normalise[0],
                            roll,
                        )
                    } else {
                        let direction = [
                            self.pitch.cos() * self.yaw.sin(),
                            self.pitch.sin(),
                            self.pitch.cos() * self.yaw.cos(),
                        ];
                        let distance = wardrobe_distance(self.half, direction, aspect)
                            * self.distance
                            / DEFAULT_DISTANCE;
                        (
                            direction.map(|v| v * distance),
                            [0.0; 3],
                            35f32.to_radians(),
                            50.0,
                            0.0,
                        )
                    };
                    let cam_fwd = normalize(sub(target, eye));
                    let cam_right = normalize(cross(cam_fwd, rolled_camera_up(cam_fwd, roll)));
                    let cam_up = cross(cam_right, cam_fwd);
                    let base_forward = self
                        .wardrobe
                        .as_ref()
                        .map(|p| p.camera.gltf_frame().forward)
                        .unwrap_or([0.0, 0.0, -1.0]);
                    let light_frame = if self.yaw == 0.0 && self.pitch == 0.0 {
                        IDENTITY
                    } else {
                        orbit_light_frame(base_forward, cam_fwd, roll, target)
                    };

                    let offset = sub(eye, target);
                    let camera_distance = dot(offset, offset).sqrt();
                    let units_per_pixel =
                        2.0 * camera_distance * (fov * 0.5).tan() / rect.height().max(1.0);
                    if pan_drag {
                        let delta = resp.drag_delta();
                        for i in 0..3 {
                            self.pan[i] +=
                                (-cam_right[i] * delta.x + cam_up[i] * delta.y) * units_per_pixel;
                        }
                        self.auto_rotate = false;
                    }
                    if zoom_ratio != 1.0 {
                        if let Some(pointer) = resp.hover_pos() {
                            let delta = pointer - rect.center();
                            // Anchor the point under the cursor on the orbit plane.
                            // Its projection stays fixed while eye distance changes.
                            for i in 0..3 {
                                self.pan[i] += (cam_right[i] * delta.x - cam_up[i] * delta.y)
                                    * units_per_pixel
                                    * (1.0 / zoom_ratio - 1.0);
                            }
                        }
                    }
                    for i in 0..3 {
                        eye[i] += self.pan[i];
                        target[i] += self.pan[i];
                    }

                    if self.animator.is_animated() {
                        self.cached_worlds =
                            Arc::new(self.animator.sample(self.elapsed, &mut self.rig));
                        self.worlds_rev = self.worlds_rev.wrapping_add(1).max(1);
                        request_animation_frame(ui.ctx());
                    }
                    let worlds = Arc::clone(&self.cached_worlds);
                    let worlds_rev = self.worlds_rev;

                    let (fx_batches, fx_lights) = if self.show_effects {
                        if let Some(fx) = &mut self.fx {
                            fx.update_rig(&self.rig);
                            fx.step(dt);
                            request_animation_frame(ui.ctx());
                            let inv_s = 1.0 / normalise[0].max(1e-6);
                            let cam_pos = [
                                (eye[0] - normalise[12]) * inv_s,
                                (eye[1] - normalise[13]) * inv_s,
                                (eye[2] - normalise[14]) * inv_s,
                            ];
                            let tan_half_fov = (fov * 0.5).tan().max(0.05);
                            if Arc::strong_count(&self.fx_batches) > 1 {
                                self.fx_batches = Arc::new(Vec::new());
                            }
                            if Arc::strong_count(&self.fx_lights) > 1 {
                                self.fx_lights = Arc::new(Vec::new());
                            }
                            if let (Some(batches_mut), Some(lights_mut)) = (
                                Arc::get_mut(&mut self.fx_batches),
                                Arc::get_mut(&mut self.fx_lights),
                            ) {
                                fx.build_batches_into(
                                    cam_pos,
                                    cam_right,
                                    cam_up,
                                    cam_fwd,
                                    tan_half_fov,
                                    batches_mut,
                                );
                                fx.build_lights_into(lights_mut);
                            }
                            (Arc::clone(&self.fx_batches), Arc::clone(&self.fx_lights))
                        } else {
                            (Arc::new(Vec::new()), Arc::new(Vec::new()))
                        }
                    } else {
                        (Arc::new(Vec::new()), Arc::new(Vec::new()))
                    };

                    let view = look_at(eye, target, cam_up);
                    let proj = perspective(fov, aspect, 0.01, far.max(1.0));
                    let vp_mat = mul(&proj, &view);
                    let inv_vp = invert_mat4(&vp_mat).unwrap_or(IDENTITY);
                    let mvp = mul(&vp_mat, &normalise);
                    let light = self
                        .wardrobe
                        .as_ref()
                        .map(|p| crate::s2wardrobe::forward_to_gltf(p.light.angles_s2).map(|v| -v))
                        .unwrap_or_else(|| normalize([-0.5, 0.9, 0.8]));
                    let light = transform_direction(&light_frame, light);
                    let model = normalise;
                    let elapsed = self.elapsed;
                    let paint_rect = rect.shrink(1.0);
                    if paint_rect.width() >= 1.0 && paint_rect.height() >= 1.0 {
                        let callback = egui::PaintCallback {
                            rect: paint_rect,
                            callback: Arc::new(eframe::egui_glow::CallbackFn::new(
                                move |info, painter| {
                                    if let Ok(mut g) = gpu.lock() {
                                        g.light_frame = light_frame;
                                        unsafe {
                                            g.paint(
                                                painter.gl(),
                                                &gl_state::PaintFrame {
                                                    info: &info,
                                                    mvp: &mvp,
                                                    vp_mat: &vp_mat,
                                                    inv_vp: &inv_vp,
                                                    model: &model,
                                                    light,
                                                    view: eye,
                                                    fx_batches: &fx_batches,
                                                    fx_lights: &fx_lights,
                                                    time: elapsed,
                                                    worlds: &worlds,
                                                    worlds_rev,
                                                    camera_direction: cam_fwd,
                                                    depth_projection: [proj[10], proj[14]],
                                                },
                                            );
                                        }
                                    }
                                },
                            )),
                        };
                        ui.painter().add(callback);
                    }
                }
                _ => {
                    let msg = match self.state.lock().ok().as_deref() {
                        Some(Load::Failed(e)) => Some(Err(e.clone())),
                        Some(Load::Working(m)) => Some(Ok(m.to_string())),
                        _ => None,
                    };
                    match msg {
                        Some(Err(e)) => {
                            p.text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                crate::tr!(
                                    "Не удалось показать модель",
                                    "Could not show the model"
                                ),
                                bold_font(14.0),
                                theme::DANGER,
                            );
                            let g = theme::galley(
                                ui,
                                &e,
                                egui::FontId::proportional(11.5),
                                theme::TEXT_DIM,
                                rect.width() - 30.0,
                            );
                            p.galley(
                                Pos2::new(
                                    rect.center().x - g.size().x / 2.0,
                                    rect.center().y + 14.0,
                                ),
                                g,
                                theme::TEXT_DIM,
                            );
                        }
                        Some(Ok(m)) => {
                            let t = ui.input(|i| i.time) as f32;
                            let c = rect.center() - egui::vec2(0.0, 14.0);
                            for k in 0..8 {
                                let a = t * 4.0 + k as f32 * std::f32::consts::TAU / 8.0;
                                let alpha = ((k as f32) / 8.0 * 200.0) as u8 + 40;
                                p.circle_filled(
                                    c + egui::vec2(a.cos(), a.sin()) * 14.0,
                                    3.0,
                                    theme::ACCENT.gamma_multiply(alpha as f32 / 255.0),
                                );
                            }
                            p.text(
                                rect.center() + egui::vec2(0.0, 20.0),
                                egui::Align2::CENTER_CENTER,
                                m,
                                egui::FontId::proportional(12.5),
                                theme::TEXT_DIM,
                            );
                            request_animation_frame(ui.ctx());
                        }
                        None => {}
                    }
                }
            }
        }

        if self.pending.is_some() && !self.loading {
            let retry_rect = Rect::from_min_size(
                rect.left_top() + egui::vec2(10.0, 10.0),
                egui::vec2((rect.width() - 20.0).clamp(100.0, 300.0), 30.0),
            );
            let label = if self.gpu.is_some() {
                crate::tr!(
                    "Ошибка обновления облика · Повторить",
                    "Outfit update failed · Retry"
                )
            } else {
                crate::tr!("Повторить загрузку", "Retry loading")
            };
            let button = egui::Button::new(egui::RichText::new(label).color(theme::DANGER))
                .fill(theme::SURFACE);
            let retry = ui.put(retry_rect, button);
            let error = self.state.lock().ok().and_then(|state| match &*state {
                Load::Failed(message) => Some(message.clone()),
                _ => None,
            });
            if retry.clicked() {
                self.retry(ui.ctx());
            } else if let Some(message) = error {
                retry.on_hover_text(message);
            }
        } else if self.gpu.is_some() && self.loading {
            let color = theme::TEXT;
            let g = theme::galley(
                ui,
                crate::tr!("Обновление облика…", "Updating outfit…"),
                egui::FontId::proportional(11.5),
                color,
                (rect.width() - 48.0).max(40.0),
            );
            let lead = 16.0;
            let pill = Rect::from_min_size(
                rect.left_top() + egui::vec2(10.0, 10.0),
                egui::vec2(g.size().x + lead + 20.0, 24.0),
            );
            p.rect(
                pill,
                Rounding::same(12.0),
                Color32::from_black_alpha(185),
                Stroke::new(1.0_f32, Color32::from_white_alpha(26)),
            );
            let t = ui.input(|i| i.time) as f32;
            let c = Pos2::new(pill.min.x + 13.0, pill.center().y);
            for k in 0..6 {
                let a = t * 5.0 + k as f32 * std::f32::consts::TAU / 6.0;
                let alpha = 0.25 + 0.75 * (k as f32 / 5.0);
                p.circle_filled(
                    c + egui::vec2(a.cos(), a.sin()) * 4.5,
                    1.3,
                    theme::ACCENT_HI.gamma_multiply(alpha),
                );
            }
            request_animation_frame(ui.ctx());
            p.galley(
                Pos2::new(pill.min.x + 10.0 + lead, pill.center().y - g.size().y / 2.0),
                g,
                color,
            );
        }

        if inline {
            return;
        }

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(crate::tr!(
                    "ЛКМ: вращать, колесо: масштаб, двойной клик: сброс",
                    "LMB: rotate, wheel: zoom, double click: reset"
                ))
                .size(11.5)
                .color(theme::TEXT_FAINT),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::toggle(
                    ui,
                    &mut self.auto_rotate,
                    crate::tr!("Автоповорот", "Auto-rotate"),
                );
                if self.fx.is_some() {
                    theme::toggle(ui, &mut self.show_effects, crate::tr!("Эффекты", "Effects"));
                }
                if let Some((_, _, tris)) = self.model {
                    let count = self.shown.as_ref().map_or(0, |o| o.models.len());
                    let text = if count > 1 {
                        crate::trf!(
                            "моделей: {}, {tris} треуг.",
                            "models: {}, {tris} tris",
                            count
                        )
                    } else {
                        crate::trf!("{tris} треуг.", "{tris} tris")
                    };
                    ui.label(
                        egui::RichText::new(text)
                            .size(11.5)
                            .color(theme::TEXT_FAINT),
                    );
                }
            });
        });
    }
}

fn request_animation_frame(ctx: &egui::Context) {
    if ctx.input(|i| i.focused) {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_load_preserves_shown_outfit_and_allows_same_request_again() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("dsl-preview-test-{}", std::process::id()));
        let mut p = Preview::new(
            &ctx,
            "test".into(),
            Subject::Item,
            root.join("game/dota/pak01_dir.vpk"),
            vec!["a.vmdl".into()],
            vec![],
        );
        assert!(p.belongs_to(&root.join("game/bin/win64/dota2.exe").to_string_lossy()));
        assert!(!p.belongs_to(
            &root
                .join("other/game/bin/win64/dota2.exe")
                .to_string_lossy()
        ));
        p.shown = p.pending.take();
        p.loading = false;
        p.sync_outfit(&ctx, vec!["b.vmdl".into()], vec![]);
        p.state = Arc::new(Mutex::new(Load::Failed("test".into())));
        p.prepare(None);
        assert!(!p.loading);
        assert_eq!(p.shown.as_ref().unwrap().models, ["a.vmdl"]);
        assert_eq!(p.pending.as_ref().unwrap().models, ["b.vmdl"]);
        p.sync_outfit(&ctx, vec!["b.vmdl".into()], vec![]);
        assert!(p.loading);
    }
}
