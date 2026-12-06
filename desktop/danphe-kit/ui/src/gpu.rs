// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The GPU: one EGL context on the compositor's connection, shared by all
//! windows, and Skia drawing through it into each window's surface.

use std::cell::RefCell;
use std::ffi::c_void;

use khronos_egl as egl;
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, gl::FramebufferInfo};
use skia_safe::{ColorType, PixelGeometry, Surface, SurfaceProps, SurfacePropsFlags};
use wayland_client::Proxy;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_egl::WlEglSurface;

use crate::wayland::Connection;

// EGL_KHR_platform_wayland.
const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31D8;
// GL_RGBA8, the window buffers' format.
const GL_RGBA8: u32 = 0x8058;

pub struct Gpu {
    egl: egl::Instance<egl::Static>,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    skia: RefCell<DirectContext>,
    samples: i32,
    stencil: i32,
}

impl Gpu {
    pub fn new(connection: &Connection) -> Result<Gpu, String> {
        let egl = egl::Instance::new(egl::Static);
        let native = connection.wayland().backend().display_ptr() as *mut c_void;
        // SAFETY: the pointer is the live wl_display of our connection,
        // which outlives the GPU (the application drops the GPU first).
        let display = unsafe { egl.get_platform_display(PLATFORM_WAYLAND_KHR, native, &[egl::ATTRIB_NONE]) }
            .map_err(|e| format!("no EGL display: {e}"))?;
        egl.initialize(display).map_err(|e| format!("EGL: {e}"))?;
        egl.bind_api(egl::OPENGL_ES_API).map_err(|e| format!("EGL: {e}"))?;
        let attributes = [
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES2_BIT,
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
        let config = egl
            .choose_first_config(display, &attributes)
            .map_err(|e| format!("EGL: {e}"))?
            .ok_or("no EGL configuration with alpha")?;
        let context = egl
            .create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 2, egl::NONE])
            .map_err(|e| format!("no GL context: {e}"))?;
        // Current without a surface until a window draws.
        egl.make_current(display, None, None, Some(context)).map_err(|e| format!("EGL: {e}"))?;
        let interface = gpu::gl::Interface::new_load_with(|name| {
            egl.get_proc_address(name).map_or(std::ptr::null(), |f| f as *const c_void)
        })
        .ok_or("Skia found no GL interface")?;
        let skia = gpu::direct_contexts::make_gl(interface, None).ok_or("Skia made no GL context")?;
        let samples = egl.get_config_attrib(display, config, egl::SAMPLES).unwrap_or(0);
        let stencil = egl.get_config_attrib(display, config, egl::STENCIL_SIZE).unwrap_or(8);
        Ok(Gpu { egl, display, config, context, skia: RefCell::new(skia), samples, stencil })
    }

    /// A drawing surface for `surface`, `width` by `height` buffer pixels.
    pub fn create_surface(&self, surface: &WlSurface, width: i32, height: i32) -> Result<WindowSurface, String> {
        let window = WlEglSurface::new(surface.id(), width.max(1), height.max(1)).map_err(|e| format!("{e}"))?;
        // SAFETY: the native window lives as long as the EGL surface: both
        // are fields of the WindowSurface, which destroys the EGL one first.
        let egl_surface = unsafe {
            self.egl.create_window_surface(self.display, self.config, window.ptr() as egl::NativeWindowType, None)
        }
        .map_err(|e| format!("no EGL window surface: {e}"))?;
        Ok(WindowSurface { window, egl_surface, width: width.max(1), height: height.max(1), first: true })
    }

    /// Draws a frame: makes the surface current, hands `paint` a Skia
    /// surface over the buffer, and presents it, which commits the
    /// wl_surface.
    pub fn render(
        &self,
        target: &mut WindowSurface,
        width: i32,
        height: i32,
        subpixel_text: bool,
        paint: impl FnOnce(&mut Surface),
    ) -> Result<(), String> {
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) != (target.width, target.height) {
            target.window.resize(width, height, 0, 0);
            target.width = width;
            target.height = height;
        }
        self.egl
            .make_current(self.display, Some(target.egl_surface), Some(target.egl_surface), Some(self.context))
            .map_err(|e| format!("EGL: {e}"))?;
        if target.first {
            target.first = false;
            // Frames are paced by the compositor's frame callbacks, not by
            // a blocking swap.
            let _ = self.egl.swap_interval(self.display, 0);
        }
        let mut skia = self.skia.borrow_mut();
        let info = FramebufferInfo { fboid: 0, format: GL_RGBA8, ..Default::default() };
        let render_target = gpu::backend_render_targets::make_gl((width, height), self.samples as usize, self.stencil as usize, info);
        let geometry = if subpixel_text { PixelGeometry::RGBH } else { PixelGeometry::Unknown };
        let props = SurfaceProps::new(SurfacePropsFlags::default(), geometry);
        let mut surface = gpu::surfaces::wrap_backend_render_target(
            &mut skia,
            &render_target,
            SurfaceOrigin::BottomLeft,
            ColorType::RGBA8888,
            None,
            Some(&props),
        )
        .ok_or("Skia couldn't draw into the window")?;
        paint(&mut surface);
        skia.flush_and_submit();
        drop(surface);
        self.egl.swap_buffers(self.display, target.egl_surface).map_err(|e| format!("EGL swap: {e}"))
    }

    pub fn destroy_surface(&self, surface: WindowSurface) {
        let _ = self.egl.make_current(self.display, None, None, Some(self.context));
        let _ = self.egl.destroy_surface(self.display, surface.egl_surface);
        drop(surface.window);
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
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
    first: bool,
}
