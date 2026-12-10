// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The GPU: one GLES 3 context on the compositor's connection, shared by
//! all windows, and Skia drawing through it into each window's surface.

use std::cell::{Cell, RefCell, RefMut};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use khronos_egl as egl;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, gl::FramebufferInfo};
use skia_safe::{AlphaType, BlendMode, ColorType, IRect, ImageInfo, Paint, Region, Surface, SurfaceProps, region::RegionOp};
use wayland_client::Proxy;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_egl::WlEglSurface;

use crate::geometry::Rect;
use crate::wayland::Connection;

// EGL_KHR_platform_wayland.
const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31D8;
// EGL_EXT_buffer_age.
const BUFFER_AGE_EXT: egl::Int = 0x313D;
// GL_RGBA8, the window buffers' format, and GL_BACK.
const GL_RGBA8: u32 = 0x8058;
const GL_BACK: u32 = 0x0405;
// How long after the last frame the process counts as idle.
const IDLE_DELAY: Duration = Duration::from_secs(5);

type SwapBuffersWithDamage = unsafe extern "C" fn(egl::EGLDisplay, egl::EGLSurface, *const egl::Int, egl::Int) -> egl::Boolean;
type DrawBuffers = unsafe extern "C" fn(i32, *const u32);

/// Takes out the extensions that let Skia's shaders read the pixels they
/// draw over in place, so it copies them out first instead: frames read in
/// place through these go with GPU resets on some drivers.
pub fn remove_in_place_destination_reads(extensions: &mut gpu::gl::Extensions) {
    for name in [
        "GL_EXT_shader_framebuffer_fetch",
        "GL_NV_shader_framebuffer_fetch",
        "GL_ARM_shader_framebuffer_fetch",
        "GL_KHR_blend_equation_advanced_coherent",
        "GL_NV_blend_equation_advanced_coherent",
    ] {
        extensions.remove(name);
    }
}

/// Skia's GL interface for the current EGL context: every context the kit
/// draws with is made through it.
pub fn make_gl_interface() -> Option<gpu::gl::Interface> {
    let mut interface = gpu::ganesh::gl::make_egl_interface::interfaces::make_egl()?;
    remove_in_place_destination_reads(interface.extensions_mut());
    Some(interface)
}

struct GpuReady {
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    skia: DirectContext,
    stencil: i32,
    has_buffer_age: bool,
    swap_with_damage: Option<SwapBuffersWithDamage>,
    draw_buffers: Option<DrawBuffers>,
}

// SAFETY: When created on a background thread, that thread unbinds the
// context (`make_current(..., None, None, None)`) and calls
// `egl.release_thread()` before handing ownership through the `JoinHandle`
// back to the UI thread, which is the only thread that uses it afterward.
unsafe impl Send for GpuReady {}

enum InitState {
    Pending(JoinHandle<Result<GpuReady, String>>),
    Ready(GpuReady),
    Failed(String),
}

pub struct Gpu {
    egl: egl::Instance<egl::Static>,
    state: RefCell<InitState>,
    idle: Rc<Idle>,
}

// One config with alpha serves every window: popups are translucent around
// their rounded body, and opaque windows say so with their opaque region.
fn choose_config(egl: &egl::Instance<egl::Static>, display: egl::Display) -> Option<egl::Config> {
    let attributes = [
        egl::SURFACE_TYPE,
        egl::WINDOW_BIT,
        egl::RENDERABLE_TYPE,
        egl::OPENGL_ES3_BIT,
        egl::RED_SIZE,
        8,
        egl::GREEN_SIZE,
        8,
        egl::BLUE_SIZE,
        8,
        egl::ALPHA_SIZE,
        8,
        egl::STENCIL_SIZE,
        8,
        egl::NONE,
    ];
    let mut configs = Vec::with_capacity(egl.matching_config_count(display, &attributes).ok()?);
    egl.choose_config(display, &attributes, &mut configs).ok()?;
    let exact = configs.iter().copied().find(|&config| {
        egl.get_config_attrib(display, config, egl::ALPHA_SIZE).ok() == Some(8)
            && egl.get_config_attrib(display, config, egl::RED_SIZE).ok() == Some(8)
    });
    exact.or_else(|| configs.first().copied())
}

// SAFETY: `native_display` must remain a live `wl_display*` until the
// returned `GpuReady`'s EGL display is terminated.
unsafe fn initialize_ready(egl: &egl::Instance<egl::Static>, native_display: usize) -> Result<GpuReady, String> {
    let native = native_display as *mut c_void;
    let display = unsafe { egl.get_platform_display(PLATFORM_WAYLAND_KHR, native, &[egl::ATTRIB_NONE]) }
        .map_err(|e| format!("cannot initialise EGL: {e}"))?;
    egl.initialize(display).map_err(|e| format!("cannot initialise EGL: {e}"))?;
    egl.bind_api(egl::OPENGL_ES_API).map_err(|e| format!("EGL: {e}"))?;
    let config = choose_config(egl, display).ok_or("no suitable EGL config")?;
    let stencil = egl.get_config_attrib(display, config, egl::STENCIL_SIZE).unwrap_or(0);

    let extensions = egl.query_string(Some(display), egl::EXTENSIONS).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let has = |name: &str| extensions.contains(name);
    let has_buffer_age = has("EGL_EXT_buffer_age");
    let proc = |name: &str| egl.get_proc_address(name).map(|f| f as *const c_void).filter(|f| !f.is_null());
    let swap_with_damage = if has("EGL_KHR_swap_buffers_with_damage") {
        proc("eglSwapBuffersWithDamageKHR")
    } else if has("EGL_EXT_swap_buffers_with_damage") {
        proc("eglSwapBuffersWithDamageEXT")
    } else {
        None
    }
    // SAFETY: the extension's entry point, with its signature.
    .map(|f| unsafe { std::mem::transmute::<*const c_void, SwapBuffersWithDamage>(f) });

    let context = egl
        .create_context(display, config, None, &[egl::CONTEXT_MAJOR_VERSION, 3, egl::NONE])
        .map_err(|_| "cannot create a GLES 3 context")?;
    // Skia needs a current context to probe the driver; no window exists yet.
    egl.make_current(display, None, None, Some(context)).map_err(|e| format!("EGL: {e}"))?;
    // SAFETY: GL's entry point, with its signature.
    let draw_buffers = proc("glDrawBuffers").map(|f| unsafe { std::mem::transmute::<*const c_void, DrawBuffers>(f) });
    let interface = make_gl_interface().ok_or("Skia cannot use the GLES context")?;
    let skia = gpu::direct_contexts::make_gl(interface, None).ok_or("Skia cannot use the GLES context")?;
    Ok(GpuReady {
        display,
        config,
        context,
        skia,
        stencil,
        has_buffer_age,
        swap_with_damage,
        draw_buffers,
    })
}

impl Gpu {
    pub fn new(connection: &Connection) -> Result<Gpu, String> {
        let egl = egl::Instance::new(egl::Static);
        let native_display = connection.wayland().backend().display_ptr() as usize;
        // SAFETY: the pointer is the live `wl_display` of `connection`,
        // which outlives the `Gpu` (the application drops the GPU first).
        let ready = unsafe { initialize_ready(&egl, native_display) }?;
        Ok(Gpu {
            egl,
            state: RefCell::new(InitState::Ready(ready)),
            idle: Rc::new(Idle::default()),
        })
    }

    /// Starts EGL and Skia initialisation on a background thread so it can
    /// overlap with the rest of startup, joining on the first use.
    pub fn new_in_background(connection: &Connection) -> Gpu {
        let native_display = connection.wayland().backend().display_ptr() as usize;
        let handle = thread::spawn(move || {
            let egl = egl::Instance::new(egl::Static);
            // SAFETY: `Gpu::drop` joins this thread before `Connection`
            // (and thus `wl_display`) can be dropped.
            let ready = unsafe { initialize_ready(&egl, native_display) };
            if let Ok(ref ok) = ready {
                let _ = egl.make_current(ok.display, None, None, None);
            }
            let _ = egl.release_thread();
            ready
        });
        Gpu {
            egl: egl::Instance::new(egl::Static),
            state: RefCell::new(InitState::Pending(handle)),
            idle: Rc::new(Idle::default()),
        }
    }

    fn ready(&self) -> Result<RefMut<'_, GpuReady>, String> {
        {
            let mut state = self.state.borrow_mut();
            if matches!(*state, InitState::Pending(_)) {
                let InitState::Pending(handle) = std::mem::replace(&mut *state, InitState::Failed("initialisation interrupted".into()))
                else {
                    unreachable!();
                };
                match handle.join() {
                    Ok(Ok(ready)) => *state = InitState::Ready(ready),
                    Ok(Err(err)) => *state = InitState::Failed(err),
                    Err(_) => *state = InitState::Failed("EGL initialisation thread panicked".into()),
                }
            }
        }
        let state = self.state.borrow_mut();
        RefMut::filter_map(state, |state| match state {
            InitState::Ready(ready) => Some(ready),
            _ => None,
        })
        .map_err(|state| match &*state {
            InitState::Failed(err) => err.clone(),
            _ => "EGL not ready".to_owned(),
        })
    }

    // The driver binds every context made current without a surface to one
    // framebuffer shared by the process and copies its draw buffer into the
    // context, so a desktop OpenGL context of another thread (which draws to
    // the front by default) can leave ours drawing to a front buffer that is
    // never shown. A window surface is bound back to its back buffer.
    fn bind_drawing_to_back(&self, ready: &GpuReady, surface: egl::Surface) -> bool {
        if self.egl.make_current(ready.display, Some(surface), Some(surface), Some(ready.context)).is_err() {
            return false;
        }
        if let Some(draw_buffers) = ready.draw_buffers {
            // SAFETY: a GL call on the context just made current.
            unsafe { draw_buffers(1, &GL_BACK) };
        }
        true
    }

    pub(crate) fn egl_display_and_config(&self) -> Result<(egl::Display, egl::Config), String> {
        let ready = self.ready()?;
        Ok((ready.display, ready.config))
    }

    /// A drawing surface for `surface`, `width` by `height` buffer pixels.
    /// Swaps never wait for a frame callback: windows pace themselves.
    pub fn create_surface(&self, surface: &WlSurface, width: i32, height: i32) -> Result<WindowSurface, String> {
        let ready = self.ready()?;
        let window = WlEglSurface::new(surface.id(), width.max(1), height.max(1)).map_err(|e| format!("{e}"))?;
        // SAFETY: the native window lives as long as the EGL surface: both
        // are fields of the WindowSurface, which destroys the EGL one first.
        let egl_surface = unsafe {
            self.egl.create_platform_window_surface(ready.display, ready.config, window.ptr() as *mut c_void, &[egl::ATTRIB_NONE])
        }
        .map_err(|_| "cannot create an EGL window surface".to_owned())?;
        self.bind_drawing_to_back(&ready, egl_surface);
        let _ = self.egl.swap_interval(ready.display, 0);
        Ok(WindowSurface {
            window,
            egl_surface,
            width: width.max(1),
            height: height.max(1),
            skia: None,
            offscreen: None,
            offscreen_drawn: false,
            offscreen_damage: VecDeque::new(),
        })
    }

    fn make_current(&self, ready: &GpuReady, surface: egl::Surface) -> bool {
        if self.egl.get_current_surface(egl::DRAW) == Some(surface) && self.egl.get_current_context() == Some(ready.context) {
            return true;
        }
        self.bind_drawing_to_back(ready, surface)
    }

    /// Draws a frame: makes the surface current, hands `paint` a Skia
    /// surface over the buffer and the buffer's age, and presents it with
    /// the damage `paint` returns (device pixels from the top left), which
    /// commits the wl_surface. With `offscreen`, draws into a persistent
    /// texture first (so backdrop blurs read a texture instead of FBO 0)
    /// and blits what changed since `buffer_age`. `before_swap` runs right
    /// before the swap, for the state that lands with the commit.
    pub fn render(
        &self,
        target: &mut WindowSurface,
        width: i32,
        height: i32,
        props: &SurfaceProps,
        offscreen: bool,
        paint: impl FnOnce(&mut Surface, i32) -> Vec<Rect>,
        before_swap: impl FnOnce(),
    ) -> Result<(), String> {
        let mut ready = self.ready()?;
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) != (target.width, target.height) {
            // Takes effect with the next buffer, which is the one drawn below.
            target.window.resize(width, height, 0, 0);
            target.width = width;
            target.height = height;
            target.skia = None;
        }
        if !self.make_current(&ready, target.egl_surface) {
            return Err("EGL: cannot make the window current".to_owned());
        }
        if target.skia.is_none() {
            let info = FramebufferInfo { fboid: 0, format: GL_RGBA8, ..Default::default() };
            let render_target = gpu::backend_render_targets::make_gl((width, height), 0, ready.stencil as usize, info);
            target.skia = gpu::surfaces::wrap_backend_render_target(
                &mut ready.skia,
                &render_target,
                SurfaceOrigin::BottomLeft,
                ColorType::RGBA8888,
                None,
                Some(props),
            );
        }
        let Some(surface) = target.skia.as_mut() else { return Err("Skia couldn't draw into the window".to_owned()) };
        // Asked before drawing: the query fixes which buffer is the back one.
        let age = self.buffer_age_of(&ready, target.egl_surface);
        if !offscreen {
            target.offscreen = None;
            target.offscreen_drawn = false;
            target.offscreen_damage.clear();
        } else if target.offscreen.as_ref().is_none_or(|off| off.width() != width || off.height() != height) {
            let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
            target.offscreen = gpu::surfaces::render_target(
                &mut ready.skia,
                gpu::Budgeted::No,
                &info,
                None,
                SurfaceOrigin::TopLeft,
                Some(props),
                None,
                None,
            );
            target.offscreen_drawn = false;
            target.offscreen_damage.clear();
        }
        let damage = if let Some(offscreen_surface) = offscreen.then_some(target.offscreen.as_mut()).flatten() {
            let damage = paint(offscreen_surface, i32::from(target.offscreen_drawn));
            target.offscreen_drawn = true;
            target.offscreen_damage.push_front(damage.clone());
            let whole = age <= 0 || age as usize > target.offscreen_damage.len();
            let mut changed = Region::new();
            if !whole {
                for frame_rects in target.offscreen_damage.iter().take(age as usize) {
                    for rect in frame_rects {
                        changed.op_rect(IRect::from_xywh(rect.x, rect.y, rect.width, rect.height), RegionOp::Union);
                    }
                }
            }
            target.offscreen_damage.truncate(4);
            if whole || !changed.is_empty() {
                let canvas = surface.canvas();
                canvas.save();
                if !whole {
                    canvas.clip_region(&changed, None);
                }
                let mut copy = Paint::default();
                copy.set_blend_mode(BlendMode::Src);
                canvas.draw_image(offscreen_surface.image_snapshot(), (0, 0), Some(&copy));
                canvas.restore();
            }
            damage
        } else {
            paint(surface, age)
        };
        ready.skia.flush_and_submit_surface(surface, None);
        before_swap();
        self.swap_buffers(&ready, target.egl_surface, &damage, height)
    }

    fn buffer_age_of(&self, ready: &GpuReady, surface: egl::Surface) -> i32 {
        if !ready.has_buffer_age {
            return 0;
        }
        self.egl.query_surface(ready.display, surface, BUFFER_AGE_EXT).unwrap_or(0)
    }

    // The damage is in device pixels from the top left of a buffer this tall.
    fn swap_buffers(&self, ready: &GpuReady, surface: egl::Surface, damage: &[Rect], height: i32) -> Result<(), String> {
        self.idle.frames.set(self.idle.frames.get() + 1);
        if !self.idle.armed.get() {
            self.arm_idle_timer();
        }
        let swapped = match (ready.swap_with_damage, damage.is_empty()) {
            (Some(swap), false) => {
                // EGL counts rows from the bottom.
                let rects: Vec<egl::Int> =
                    damage.iter().flat_map(|rect| [rect.x, height - rect.y - rect.height, rect.width, rect.height]).collect();
                // SAFETY: the display and surface are live; the rects are
                // ours, four values each.
                unsafe { swap(ready.display.as_ptr(), surface.as_ptr(), rects.as_ptr(), damage.len() as egl::Int) == egl::TRUE }
            }
            _ => self.egl.swap_buffers(ready.display, surface).is_ok(),
        };
        if swapped { Ok(()) } else { Err("EGL swap failed".to_owned()) }
    }

    fn arm_idle_timer(&self) {
        arm_idle_timer(&self.idle);
    }

    pub fn destroy_surface(&self, surface: WindowSurface) {
        let WindowSurface { window, egl_surface, skia, offscreen, .. } = surface;
        if let Ok(ready) = self.ready() {
            // Skia lets go of the buffer with the context current on it.
            self.make_current(&ready, egl_surface);
            drop(offscreen);
            drop(skia);
            if self.egl.get_current_surface(egl::DRAW) == Some(egl_surface) {
                let _ = self.egl.make_current(ready.display, None, None, Some(ready.context));
            }
            let _ = self.egl.destroy_surface(ready.display, egl_surface);
        }
        drop(window);
    }
}

// Frames drawn, and whether the idle timer is armed: a timer moved on every
// frame would cost a clock read each time.
#[derive(Default)]
struct Idle {
    frames: Cell<u64>,
    frames_when_armed: Cell<u64>,
    armed: Cell<bool>,
}

// Drawing frees most of what it allocates, and the allocator keeps those
// pages until it is asked: once frames stop for a while, it is.
fn arm_idle_timer(idle: &Rc<Idle>) {
    let Some(event_loop) = danphe_base::EventLoop::current() else { return };
    idle.armed.set(true);
    idle.frames_when_armed.set(idle.frames.get());
    let weak = Rc::downgrade(idle);
    event_loop.start_timer(IDLE_DELAY, false, move || {
        let Some(idle) = weak.upgrade() else { return };
        idle.armed.set(false);
        if idle.frames.get() != idle.frames_when_armed.get() {
            arm_idle_timer(&idle);
            return;
        }
        // SAFETY: glibc's, touching no state of ours.
        unsafe { libc::malloc_trim(0) };
    });
}

impl Drop for Gpu {
    fn drop(&mut self) {
        let _ = self.ready();
        let state = std::mem::replace(&mut *self.state.borrow_mut(), InitState::Failed("dropped".into()));
        if let InitState::Ready(mut ready) = state {
            let _ = self.egl.make_current(ready.display, None, None, Some(ready.context));
            ready.skia.abandon();
            let _ = self.egl.make_current(ready.display, None, None, None);
            let _ = self.egl.destroy_context(ready.display, ready.context);
            let _ = self.egl.terminate(ready.display);
        }
    }
}

/// A window's buffers on the GPU.
pub struct WindowSurface {
    window: WlEglSurface,
    egl_surface: egl::Surface,
    width: i32,
    height: i32,
    skia: Option<Surface>,
    offscreen: Option<Surface>,
    offscreen_drawn: bool,
    offscreen_damage: VecDeque<Vec<Rect>>,
}

impl WindowSurface {
    /// The buffer's size in pixels.
    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const PLATFORM_SURFACELESS_MESA: egl::Enum = 0x31DD;

    fn make_surfaceless_gles3() -> Option<(egl::Instance<egl::Static>, egl::Display, egl::Context)> {
        let egl = egl::Instance::new(egl::Static);
        let display = unsafe { egl.get_platform_display(PLATFORM_SURFACELESS_MESA, std::ptr::null_mut(), &[egl::ATTRIB_NONE]) }.ok()?;
        egl.initialize(display).ok()?;
        egl.bind_api(egl::OPENGL_ES_API).ok()?;
        let attrs = [
            egl::SURFACE_TYPE,
            egl::PBUFFER_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES3_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::ALPHA_SIZE,
            8,
            egl::NONE,
        ];
        let config = egl.choose_first_config(display, &attrs).ok().flatten()?;
        let context = egl.create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE]).ok()?;
        egl.make_current(display, None, None, Some(context)).ok()?;
        Some((egl, display, context))
    }

    #[test]
    fn gl_interface_drops_in_place_destination_read_extensions() {
        let Some((egl, display, context)) = make_surfaceless_gles3() else {
            return;
        };
        if let Some(interface) = make_gl_interface() {
            let exts = interface.extensions();
            for forbidden in [
                "GL_EXT_shader_framebuffer_fetch",
                "GL_NV_shader_framebuffer_fetch",
                "GL_ARM_shader_framebuffer_fetch",
                "GL_KHR_blend_equation_advanced_coherent",
                "GL_NV_blend_equation_advanced_coherent",
            ] {
                assert!(!exts.has(forbidden), "{forbidden} should be stripped");
            }
        }
        let _ = egl.make_current(display, None, None, None);
        let _ = egl.destroy_context(display, context);
        let _ = egl.terminate(display);
    }

    #[test]
    #[ignore = "measurement benchmark run explicitly"]
    fn measure_gpu_shader_compile_and_init_costs() {
        let t0 = Instant::now();
        let Some((egl, display, context)) = make_surfaceless_gles3() else {
            eprintln!("BENCH: no surfaceless Mesa EGL display available");
            return;
        };
        let interface = make_gl_interface().expect("gl interface");
        let mut skia = gpu::direct_contexts::make_gl(interface, None).expect("DirectContext");
        let init_us = t0.elapsed().as_micros();

        let info = ImageInfo::new((320, 240), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut target = gpu::surfaces::render_target(&mut skia, gpu::Budgeted::No, &info, None, SurfaceOrigin::TopLeft, None, None, None)
            .expect("offscreen rt");

        let draw_sample = |surf: &mut Surface, skia: &mut DirectContext| {
            let c = surf.canvas();
            c.clear(skia_safe::Color::WHITE);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(skia_safe::Color::from_argb(220, 40, 110, 220));
            c.draw_rrect(skia_safe::RRect::new_rect_xy(skia_safe::Rect::from_xywh(16.0, 16.0, 200.0, 120.0), 14.0, 14.0), &paint);
            let mut blur_paint = Paint::default();
            if let Some(blur) = skia_safe::image_filters::blur((12.0, 12.0), skia_safe::TileMode::Clamp, None, None) {
                blur_paint.set_image_filter(blur);
            }
            c.save_layer(&skia_safe::canvas::SaveLayerRec::default().paint(&blur_paint));
            c.draw_circle((140.0, 120.0), 48.0, &paint);
            c.restore();
            skia.flush_and_submit_surface(surf, None);
        };

        let cold_start = Instant::now();
        draw_sample(&mut target, &mut skia);
        let cold_us = cold_start.elapsed().as_micros();

        let warm_start = Instant::now();
        for _ in 0..10 {
            draw_sample(&mut target, &mut skia);
        }
        let warm_us = warm_start.elapsed().as_micros() / 10;

        eprintln!("BENCH: egl+skia init={init_us}us cold_first_frame={cold_us}us warm_frame_avg={warm_us}us");

        drop(target);
        skia.abandon();
        let _ = egl.make_current(display, None, None, None);
        let _ = egl.destroy_context(display, context);
        let _ = egl.terminate(display);
    }
}
