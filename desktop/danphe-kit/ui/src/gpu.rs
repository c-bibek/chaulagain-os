// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The GPU: one GLES 3 context on the compositor's connection, shared by
//! all windows, and Skia drawing through it into each window's surface.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;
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

pub struct Gpu {
    egl: egl::Instance<egl::Static>,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    skia: RefCell<DirectContext>,
    stencil: i32,
    has_buffer_age: bool,
    swap_with_damage: Option<SwapBuffersWithDamage>,
    draw_buffers: Option<DrawBuffers>,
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

impl Gpu {
    pub fn new(connection: &Connection) -> Result<Gpu, String> {
        let egl = egl::Instance::new(egl::Static);
        let native = connection.wayland().backend().display_ptr() as *mut c_void;
        // SAFETY: the pointer is the live wl_display of our connection,
        // which outlives the GPU (the application drops the GPU first).
        let display = unsafe { egl.get_platform_display(PLATFORM_WAYLAND_KHR, native, &[egl::ATTRIB_NONE]) }
            .map_err(|e| format!("cannot initialise EGL: {e}"))?;
        egl.initialize(display).map_err(|e| format!("cannot initialise EGL: {e}"))?;
        egl.bind_api(egl::OPENGL_ES_API).map_err(|e| format!("EGL: {e}"))?;
        let config = choose_config(&egl, display).ok_or("no suitable EGL config")?;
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
        Ok(Gpu {
            egl,
            display,
            config,
            context,
            skia: RefCell::new(skia),
            stencil,
            has_buffer_age,
            swap_with_damage,
            draw_buffers,
            idle: Rc::new(Idle::default()),
        })
    }

    // The driver binds every context made current without a surface to one
    // framebuffer shared by the process and copies its draw buffer into the
    // context, so a desktop OpenGL context of another thread (which draws to
    // the front by default) can leave ours drawing to a front buffer that is
    // never shown. A window surface is bound back to its back buffer.
    fn bind_drawing_to_back(&self, surface: egl::Surface) -> bool {
        if self.egl.make_current(self.display, Some(surface), Some(surface), Some(self.context)).is_err() {
            return false;
        }
        if let Some(draw_buffers) = self.draw_buffers {
            // SAFETY: a GL call on the context just made current.
            unsafe { draw_buffers(1, &GL_BACK) };
        }
        true
    }

    pub(crate) fn egl_display(&self) -> egl::Display {
        self.display
    }

    pub(crate) fn egl_config(&self) -> egl::Config {
        self.config
    }

    /// A drawing surface for `surface`, `width` by `height` buffer pixels.
    /// Swaps never wait for a frame callback: windows pace themselves.
    pub fn create_surface(&self, surface: &WlSurface, width: i32, height: i32) -> Result<WindowSurface, String> {
        let window = WlEglSurface::new(surface.id(), width.max(1), height.max(1)).map_err(|e| format!("{e}"))?;
        // SAFETY: the native window lives as long as the EGL surface: both
        // are fields of the WindowSurface, which destroys the EGL one first.
        let egl_surface = unsafe {
            self.egl.create_platform_window_surface(self.display, self.config, window.ptr() as *mut c_void, &[egl::ATTRIB_NONE])
        }
        .map_err(|_| "cannot create an EGL window surface".to_owned())?;
        self.bind_drawing_to_back(egl_surface);
        let _ = self.egl.swap_interval(self.display, 0);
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

    fn make_current(&self, surface: egl::Surface) -> bool {
        if self.egl.get_current_surface(egl::DRAW) == Some(surface) && self.egl.get_current_context() == Some(self.context) {
            return true;
        }
        self.bind_drawing_to_back(surface)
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
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) != (target.width, target.height) {
            // Takes effect with the next buffer, which is the one drawn below.
            target.window.resize(width, height, 0, 0);
            target.width = width;
            target.height = height;
            target.skia = None;
        }
        if !self.make_current(target.egl_surface) {
            return Err("EGL: cannot make the window current".to_owned());
        }
        let mut skia = self.skia.borrow_mut();
        if target.skia.is_none() {
            let info = FramebufferInfo { fboid: 0, format: GL_RGBA8, ..Default::default() };
            let render_target = gpu::backend_render_targets::make_gl((width, height), 0, self.stencil as usize, info);
            target.skia = gpu::surfaces::wrap_backend_render_target(
                &mut skia,
                &render_target,
                SurfaceOrigin::BottomLeft,
                ColorType::RGBA8888,
                None,
                Some(props),
            );
        }
        let Some(surface) = target.skia.as_mut() else { return Err("Skia couldn't draw into the window".to_owned()) };
        // Asked before drawing: the query fixes which buffer is the back one.
        let age = self.buffer_age_of(target.egl_surface);
        if !offscreen {
            target.offscreen = None;
            target.offscreen_drawn = false;
            target.offscreen_damage.clear();
        } else if target.offscreen.as_ref().is_none_or(|off| off.width() != width || off.height() != height) {
            let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
            target.offscreen = gpu::surfaces::render_target(
                &mut *skia,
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
        skia.flush_and_submit_surface(surface, None);
        drop(skia);
        before_swap();
        self.swap_buffers(target.egl_surface, &damage, height)
    }

    fn buffer_age_of(&self, surface: egl::Surface) -> i32 {
        if !self.has_buffer_age {
            return 0;
        }
        self.egl.query_surface(self.display, surface, BUFFER_AGE_EXT).unwrap_or(0)
    }

    // The damage is in device pixels from the top left of a buffer this tall.
    fn swap_buffers(&self, surface: egl::Surface, damage: &[Rect], height: i32) -> Result<(), String> {
        self.idle.frames.set(self.idle.frames.get() + 1);
        if !self.idle.armed.get() {
            self.arm_idle_timer();
        }
        let swapped = match (self.swap_with_damage, damage.is_empty()) {
            (Some(swap), false) => {
                // EGL counts rows from the bottom.
                let rects: Vec<egl::Int> =
                    damage.iter().flat_map(|rect| [rect.x, height - rect.y - rect.height, rect.width, rect.height]).collect();
                // SAFETY: the display and surface are live; the rects are
                // ours, four values each.
                unsafe { swap(self.display.as_ptr(), surface.as_ptr(), rects.as_ptr(), damage.len() as egl::Int) == egl::TRUE }
            }
            _ => self.egl.swap_buffers(self.display, surface).is_ok(),
        };
        if swapped { Ok(()) } else { Err("EGL swap failed".to_owned()) }
    }

    fn arm_idle_timer(&self) {
        arm_idle_timer(&self.idle);
    }

    pub fn destroy_surface(&self, surface: WindowSurface) {
        let WindowSurface { window, egl_surface, skia, offscreen, .. } = surface;
        // Skia lets go of the buffer with the context current on it.
        self.make_current(egl_surface);
        drop(offscreen);
        drop(skia);
        if self.egl.get_current_surface(egl::DRAW) == Some(egl_surface) {
            let _ = self.egl.make_current(self.display, None, None, Some(self.context));
        }
        let _ = self.egl.destroy_surface(self.display, egl_surface);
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
        let _ = self.egl.make_current(self.display, None, None, Some(self.context));
        self.skia.borrow_mut().abandon();
        let _ = self.egl.make_current(self.display, None, None, None);
        let _ = self.egl.destroy_context(self.display, self.context);
        let _ = self.egl.terminate(self.display);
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
