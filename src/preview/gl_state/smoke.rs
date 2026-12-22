//! Opt-in exercise of the real GL backend with generated geometry. No game files are opened.
//! Run with `cargo test --locked preview_gpu_smoke -- --ignored --nocapture`.

use super::{current_fbo, Gpu};
use crate::math::IDENTITY;
use crate::preview::loader::ModelData;
use crate::preview_fx::FxScene;
use crate::s2model::NativePart;
use eframe::egui;
use eframe::glow::{self, HasContext};
use glutin::config::ConfigTemplateBuilder;
use glutin::context::{ContextApi, ContextAttributesBuilder, Version};
use glutin::display::GetGlDisplay;
use glutin::prelude::*;
use glutin_winit::{DisplayBuilder, GlWindow};
use winit::dpi::PhysicalSize;
use winit::event_loop::EventLoop;
use winit::platform::windows::EventLoopBuilderExtWindows;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::Window;

#[test]
#[ignore = "requires a Windows desktop with OpenGL 3.3"]
fn preview_gpu_smoke() {
    let events = EventLoop::builder().with_any_thread(true).build().unwrap();
    // WGL needs a native window handle even for a framebuffer-only readback.
    let attrs = Window::default_attributes()
        .with_visible(false)
        .with_active(false)
        .with_inner_size(PhysicalSize::new(96, 96));
    let (window, config) = DisplayBuilder::new()
        .with_window_attributes(Some(attrs))
        .build(&events, ConfigTemplateBuilder::new(), |mut configs| {
            configs.next().expect("no desktop GL configuration")
        })
        .unwrap();
    let window = window.unwrap();
    let display = config.display();
    let context_attrs = ContextAttributesBuilder::new()
        .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
        .build(Some(window.window_handle().unwrap().as_raw()));
    let surface_attrs = window.build_surface_attributes(Default::default()).unwrap();

    // SAFETY: the window outlives the surface and context. All GL calls and
    // resource destruction happen on this thread while the context is current.
    unsafe {
        let surface = display
            .create_window_surface(&config, &surface_attrs)
            .unwrap();
        let context = display
            .create_context(&config, &context_attrs)
            .unwrap()
            .make_current(&surface)
            .unwrap();
        let gl = glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name));
        eprintln!(
            "{} / {}",
            gl.get_parameter_string(glow::RENDERER),
            gl.get_parameter_string(glow::VERSION)
        );
        draw_scene(&gl);
        context.make_not_current().unwrap();
    }
}

fn triangle() -> NativePart {
    NativePart {
        vertices: [[-0.8, -0.8], [0.8, -0.8], [0., 0.8]]
            .into_iter()
            .flat_map(|[x, y]| [x, y, 0., 0., 0., 1., 0., 0., 1., 0., 0., 1.])
            .collect(),
        indices: vec![0, 1, 2],
        skin: None,
        color_tex: None,
        normal_tex: None,
        masks1_tex: None,
        masks2_tex: None,
        detail_tex: None,
        detail2_tex: None,
        specular_warp_tex: None,
        diffuse_warp_tex: None,
        fresnel_warp_tex: None,
        env_map: None,
        mat: Default::default(),
    }
}

unsafe fn draw_scene(gl: &glow::Context) {
    let mut model = ModelData {
        parts: vec![triangle()],
        textures: Default::default(),
        center: [0.; 3],
        half: [1.; 3],
        radius: 1.0,
        triangles: 1,
        fx: FxScene::test_scene(),
        animator: Default::default(),
        rig: Default::default(),
        wardrobe: None,
    };
    let mut gpu = Gpu::new(gl, &model).expect("compile and upload the preview");
    assert_eq!(gl.get_error(), glow::NO_ERROR, "initialization");
    let mut batches = Vec::new();
    let mut lights = Vec::new();
    let mut unlit = None;
    for side in [64, 96] {
        if side == 96 {
            model.fx.test_batches(&mut batches);
            model.fx.build_lights_into(&mut lights);
        }
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(side as f32));
        let info = egui::PaintCallbackInfo {
            viewport,
            clip_rect: viewport,
            pixels_per_point: 1.0,
            screen_size_px: [side as u32; 2],
        };
        gpu.paint(
            gl,
            &super::PaintFrame {
                info: &info,
                mvp: &IDENTITY,
                vp_mat: &IDENTITY,
                inv_vp: &IDENTITY,
                model: &IDENTITY,
                light: [0., 0., 1.],
                view: [0., 0., 2.],
                fx_batches: &batches,
                fx_lights: &lights,
                time: 0.025,
                worlds: &[],
                worlds_rev: 1,
                camera_direction: [0., 0., -1.],
                depth_projection: [-1., -0.2],
            },
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR, "draw at {side}px");
        assert_eq!(current_fbo(gl), None, "restore the original draw target");
        let post = gpu.post.as_ref().expect("HDR and post-processing targets");
        assert_eq!((post.w, post.h), (side, side));
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(post.post_fbo));
        let read_pixel = |x, y| {
            let mut px = [0; 4];
            gl.read_pixels(
                x,
                y,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(&mut px),
            );
            px
        };
        let background = read_pixel(1, 1);
        let center = read_pixel(side / 2, side / 2);
        // The right sprite is at x=0.6 in clip space. Sample its top half,
        // above the trail, at the same relative position in both framebuffers.
        let sprite = read_pixel(side * 4 / 5, side / 2 + side / 32);
        if batches.is_empty() {
            unlit = Some(sprite[0]);
        } else {
            assert!(
                sprite[0] > unlit.unwrap().saturating_add(40),
                "sprite {sprite:?}, unlit red {unlit:?}"
            );
        }
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        assert_eq!(gl.get_error(), glow::NO_ERROR, "readback");
        assert!(
            center[0] > background[0].saturating_add(20),
            "center {center:?}, background {background:?}"
        );
    }
    gpu.destroy(gl);
    assert_eq!(gl.get_error(), glow::NO_ERROR, "resource release");
}
