// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Skia's GPU backend on a GLES context the host owns and keeps current,
//! for [`EmbeddedWindow::render_gpu`](crate::embedded_window::EmbeddedWindow::render_gpu)
//! into the host's textures: no context of the kit's own and no sharing.
//! Windows and this object free GL objects when dropped, so drop them with
//! the context current, or after [`EmbeddedGpu::abandon`].
//!
//! The GL state contract, per render into a texture:
//! - Before drawing, Skia forgets all the GL state it cached, as the host
//!   changed it since.
//! - After drawing, the framebuffer bindings, the viewport, the scissor box
//!   and test, the clear colour and dithering are what they were before.
//! - Everything else is left as follows, which the host may rely on:
//!   program 0; vertex array 0 with every attribute disabled, divisor 0 and
//!   pointer (4, FLOAT, unnormalised, stride 0, no buffer, offset 0); array,
//!   element, pixel pack and unpack buffers 0; texture unit 0 active, 2D and
//!   external textures and samplers unbound on every unit up to 16;
//!   blending off with (ONE, ONE_MINUS_SRC_ALPHA) and ADD; colour mask all;
//!   depth, stencil, cull face, polygon offset, alpha-to-coverage and
//!   primitive restart off; pixel store alignments 4 and row lengths 0.
//! - Drawing is submitted (glFlush) but not waited for; the host's later
//!   commands on the same context see the texture finished.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::time::Duration;

use khronos_egl as egl;
use skia_safe::gpu::{self, DirectContext};

use crate::embedded_window::GpuTexture;

/// GL's numbers, as GLES3/gl3.h and GLES2/gl2ext.h define them (checked in
/// a test against the headers where they are installed).
pub(crate) mod gl {
    pub const VERSION: u32 = 0x1F02;
    pub const EXTENSIONS: u32 = 0x1F03;
    pub const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 0x8B4D;
    pub const MAX_VERTEX_ATTRIBS: u32 = 0x8869;
    pub const FRAMEBUFFER_BINDING: u32 = 0x8CA6;
    pub const READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
    pub const VIEWPORT: u32 = 0x0BA2;
    pub const SCISSOR_BOX: u32 = 0x0C10;
    pub const SCISSOR_TEST: u32 = 0x0C11;
    pub const DITHER: u32 = 0x0BD0;
    pub const COLOR_CLEAR_VALUE: u32 = 0x0C22;
    pub const ARRAY_BUFFER: u32 = 0x8892;
    pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
    pub const PIXEL_PACK_BUFFER: u32 = 0x88EB;
    pub const PIXEL_UNPACK_BUFFER: u32 = 0x88EC;
    pub const UNPACK_ROW_LENGTH: u32 = 0x0CF2;
    pub const PACK_ROW_LENGTH: u32 = 0x0D02;
    pub const UNPACK_ALIGNMENT: u32 = 0x0CF5;
    pub const PACK_ALIGNMENT: u32 = 0x0D05;
    pub const TEXTURE0: u32 = 0x84C0;
    pub const TEXTURE_2D: u32 = 0x0DE1;
    pub const TEXTURE_EXTERNAL_OES: u32 = 0x8D65;
    pub const BLEND: u32 = 0x0BE2;
    pub const ONE: u32 = 1;
    pub const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
    pub const FUNC_ADD: u32 = 0x8006;
    pub const DEPTH_TEST: u32 = 0x0B71;
    pub const STENCIL_TEST: u32 = 0x0B90;
    pub const CULL_FACE: u32 = 0x0B44;
    pub const POLYGON_OFFSET_FILL: u32 = 0x8037;
    pub const SAMPLE_ALPHA_TO_COVERAGE: u32 = 0x809E;
    pub const PRIMITIVE_RESTART_FIXED_INDEX: u32 = 0x8D69;
    pub const FRAMEBUFFER: u32 = 0x8D40;
    pub const READ_FRAMEBUFFER: u32 = 0x8CA8;
    pub const FLOAT: u32 = 0x1406;
    pub const RGBA8: u32 = 0x8058;
    pub const TRUE: u8 = 1;
}

// The GL entry points the state walk uses, from the driver.
#[allow(non_snake_case)]
struct Functions {
    GetString: unsafe extern "C" fn(u32) -> *const u8,
    GetIntegerv: unsafe extern "C" fn(u32, *mut i32),
    GetFloatv: unsafe extern "C" fn(u32, *mut f32),
    IsEnabled: unsafe extern "C" fn(u32) -> u8,
    UseProgram: unsafe extern "C" fn(u32),
    BindVertexArray: Option<unsafe extern "C" fn(u32)>,
    BindBuffer: unsafe extern "C" fn(u32, u32),
    DisableVertexAttribArray: unsafe extern "C" fn(u32),
    VertexAttribDivisor: Option<unsafe extern "C" fn(u32, u32)>,
    VertexAttribPointer: unsafe extern "C" fn(u32, i32, u32, u8, i32, *const c_void),
    PixelStorei: unsafe extern "C" fn(u32, i32),
    ActiveTexture: unsafe extern "C" fn(u32),
    BindTexture: unsafe extern "C" fn(u32, u32),
    BindSampler: Option<unsafe extern "C" fn(u32, u32)>,
    Disable: unsafe extern "C" fn(u32),
    Enable: unsafe extern "C" fn(u32),
    BlendFunc: unsafe extern "C" fn(u32, u32),
    BlendEquation: unsafe extern "C" fn(u32),
    ColorMask: unsafe extern "C" fn(u8, u8, u8, u8),
    ClearColor: unsafe extern "C" fn(f32, f32, f32, f32),
    BindFramebuffer: unsafe extern "C" fn(u32, u32),
    Viewport: unsafe extern "C" fn(i32, i32, i32, i32),
    Scissor: unsafe extern "C" fn(i32, i32, i32, i32),
}

impl Functions {
    fn load(egl: &egl::Instance<egl::Static>) -> Option<Functions> {
        fn find(egl: &egl::Instance<egl::Static>, name: &str) -> Option<*const c_void> {
            egl.get_proc_address(name).map(|f| f as *const c_void).filter(|f| !f.is_null())
        }
        macro_rules! required {
            ($name:literal) => {
                // SAFETY: the driver's entry point of that name, whose
                // signature is GL's.
                unsafe { std::mem::transmute::<*const c_void, _>(find(egl, $name)?) }
            };
        }
        macro_rules! optional {
            ($name:literal) => {
                // SAFETY: as above.
                find(egl, $name).map(|f| unsafe { std::mem::transmute::<*const c_void, _>(f) })
            };
        }
        Some(Functions {
            GetString: required!("glGetString"),
            GetIntegerv: required!("glGetIntegerv"),
            GetFloatv: required!("glGetFloatv"),
            IsEnabled: required!("glIsEnabled"),
            UseProgram: required!("glUseProgram"),
            BindVertexArray: optional!("glBindVertexArray"),
            BindBuffer: required!("glBindBuffer"),
            DisableVertexAttribArray: required!("glDisableVertexAttribArray"),
            VertexAttribDivisor: optional!("glVertexAttribDivisor"),
            VertexAttribPointer: required!("glVertexAttribPointer"),
            PixelStorei: required!("glPixelStorei"),
            ActiveTexture: required!("glActiveTexture"),
            BindTexture: required!("glBindTexture"),
            BindSampler: optional!("glBindSampler"),
            Disable: required!("glDisable"),
            Enable: required!("glEnable"),
            BlendFunc: required!("glBlendFunc"),
            BlendEquation: required!("glBlendEquation"),
            ColorMask: required!("glColorMask"),
            ClearColor: required!("glClearColor"),
            BindFramebuffer: required!("glBindFramebuffer"),
            Viewport: required!("glViewport"),
            Scissor: required!("glScissor"),
        })
    }
}

struct Inner {
    context: Option<DirectContext>,
    abandoned: bool,
    // Between begin_batch() and end_batch(): the saved state.
    batch: Option<SavedState>,
}

/// Skia on the host's GLES context; see the module's contract.
pub struct EmbeddedGpu {
    egl: egl::Instance<egl::Static>,
    // The host's context; drawing waits until it is current again.
    host: egl::Context,
    functions: Functions,
    es3: bool,
    external_textures: bool,
    // What the state reset walks over.
    units: i32,
    attributes: i32,
    inner: RefCell<Inner>,
    depth: Cell<u32>,
}

/// Skia's GPU resource cache: textures, buffers and atlases it keeps, and
/// how much of that it could free now. Zero once abandoned.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheUsage {
    pub resources: i32,
    pub bytes: usize,
    pub purgeable_bytes: usize,
}

struct SavedState {
    framebuffer: i32,
    read_framebuffer: i32,
    viewport: [i32; 4],
    scissor: [i32; 4],
    scissor_test: bool,
    dither: bool,
    clear_color: [f32; 4],
}

impl EmbeddedGpu {
    /// Over the context current on the calling thread; none when there is
    /// none or Skia cannot use it.
    pub fn create_for_current_context() -> Option<EmbeddedGpu> {
        let egl = egl::Instance::new(egl::Static);
        let host = egl.get_current_context()?;
        let functions = Functions::load(&egl)?;
        // SAFETY: GL calls on the current context with our own out values.
        let (es3, external_textures, units, attributes) = unsafe {
            let version = (functions.GetString)(gl::VERSION);
            let version =
                if version.is_null() { String::new() } else { CStr::from_ptr(version.cast()).to_string_lossy().into_owned() };
            let es3 = version.strip_prefix("OpenGL ES ").and_then(|rest| rest.chars().next()).is_some_and(|major| major >= '3');
            let extensions = (functions.GetString)(gl::EXTENSIONS);
            let external = !extensions.is_null()
                && CStr::from_ptr(extensions.cast()).to_string_lossy().contains("GL_OES_EGL_image_external");
            let mut units = 8;
            let mut attributes = 8;
            (functions.GetIntegerv)(gl::MAX_COMBINED_TEXTURE_IMAGE_UNITS, &mut units);
            (functions.GetIntegerv)(gl::MAX_VERTEX_ATTRIBS, &mut attributes);
            (es3, external, units, attributes)
        };
        let Some(context) = crate::gpu::make_gl_interface().and_then(|interface| gpu::direct_contexts::make_gl(interface, None))
        else {
            eprintln!("Skia cannot use the host's GL context");
            return None;
        };
        Some(EmbeddedGpu {
            egl,
            host,
            functions,
            es3,
            external_textures,
            // Skia binds no more than a few units; the walk stays short.
            units: units.min(16),
            attributes,
            inner: RefCell::new(Inner { context: Some(context), abandoned: false, batch: None }),
            depth: Cell::new(0),
        })
    }

    fn is_current(&self) -> bool {
        self.egl.get_current_context() == Some(self.host)
    }

    /// The context was lost or is about to go without being made current
    /// again: nothing touches GL from here on. Renders into textures fail.
    pub fn abandon(&self) {
        let mut inner = self.inner.borrow_mut();
        let abandoned = inner.abandoned;
        if let (Some(context), false) = (inner.context.as_mut(), abandoned) {
            context.abandon();
        }
        inner.abandoned = true;
    }

    /// With the context current: frees what Skia keeps on the GPU, then
    /// abandons, as before the host destroys the context.
    pub fn release(&self) {
        let current = self.is_current();
        let mut inner = self.inner.borrow_mut();
        let abandoned = inner.abandoned;
        if let (Some(context), false) = (inner.context.as_mut(), abandoned) {
            if current {
                context.release_resources_and_abandon();
            } else {
                context.abandon();
            }
        }
        inner.abandoned = true;
    }

    /// Abandoned, by [`EmbeddedGpu::abandon`] or [`EmbeddedGpu::release`],
    /// or after Skia saw a reset of a robust context.
    pub fn is_abandoned(&self) -> bool {
        let mut inner = self.inner.borrow_mut();
        let abandoned = inner.abandoned;
        abandoned || inner.context.as_mut().is_none_or(|context| context.abandoned())
    }

    /// With the context current: drops what Skia caches but does not need
    /// now, keeping the context usable.
    pub fn purge_resources(&self) {
        if !self.is_abandoned() && self.is_current() {
            if let Some(context) = self.inner.borrow_mut().context.as_mut() {
                context.purge_unlocked_resources(gpu::PurgeResourceOptions::AllResources);
            }
        }
    }

    pub fn cache_usage(&self) -> CacheUsage {
        if self.is_abandoned() {
            return CacheUsage::default();
        }
        let inner = self.inner.borrow();
        let Some(context) = inner.context.as_ref() else { return CacheUsage::default() };
        let usage = context.resource_cache_usage();
        CacheUsage {
            resources: i32::try_from(usage.resource_count).unwrap_or(i32::MAX),
            bytes: usage.resource_bytes,
            purgeable_bytes: context.resource_cache_purgeable_bytes(),
        }
    }

    /// With the context current: frees resources unused for that long.
    pub fn perform_deferred_cleanup(&self, unused_for: Duration) {
        if !self.is_abandoned() && self.is_current() {
            if let Some(context) = self.inner.borrow_mut().context.as_mut() {
                context.perform_deferred_cleanup(unused_for, None);
            }
        }
    }

    /// The cache's budget; Skia's default is 256 MB.
    pub fn set_cache_limit(&self, bytes: usize) {
        if !self.is_abandoned() {
            if let Some(context) = self.inner.borrow_mut().context.as_mut() {
                context.set_resource_cache_limit(bytes);
            }
        }
    }

    /// Renders into textures until [`EmbeddedGpu::end_batch`] share one save
    /// and reset of the GL state and one submit, for a host drawing several
    /// windows a frame. False when the context is not current or usable.
    pub fn begin_batch(&self) -> bool {
        self.end_batch();
        if self.is_abandoned() || !self.is_current() {
            return false;
        }
        let saved = self.save_state();
        self.inner.borrow_mut().batch = Some(saved);
        true
    }

    pub fn end_batch(&self) {
        let saved = self.inner.borrow_mut().batch.take();
        if let Some(saved) = saved {
            self.finish(saved);
        }
    }

    pub fn in_batch(&self) -> bool {
        self.inner.borrow().batch.is_some()
    }

    /// The scope of one render: none unless the context is current and
    /// usable.
    pub(crate) fn scope(&self) -> Option<Scope<'_>> {
        if self.is_abandoned() || !self.is_current() {
            return None;
        }
        let saved = (!self.in_batch()).then(|| self.save_state());
        self.depth.set(self.depth.get() + 1);
        Some(Scope { gpu: self, saved })
    }

    fn save_state(&self) -> SavedState {
        let f = &self.functions;
        let mut state = SavedState {
            framebuffer: 0,
            read_framebuffer: 0,
            viewport: [0; 4],
            scissor: [0; 4],
            scissor_test: false,
            dither: true,
            clear_color: [0.0; 4],
        };
        // SAFETY: GL queries on the current context into our own values.
        unsafe {
            (f.GetIntegerv)(gl::FRAMEBUFFER_BINDING, &mut state.framebuffer);
            if self.es3 {
                (f.GetIntegerv)(gl::READ_FRAMEBUFFER_BINDING, &mut state.read_framebuffer);
            }
            (f.GetIntegerv)(gl::VIEWPORT, state.viewport.as_mut_ptr());
            (f.GetIntegerv)(gl::SCISSOR_BOX, state.scissor.as_mut_ptr());
            state.scissor_test = (f.IsEnabled)(gl::SCISSOR_TEST) != 0;
            state.dither = (f.IsEnabled)(gl::DITHER) != 0;
            (f.GetFloatv)(gl::COLOR_CLEAR_VALUE, state.clear_color.as_mut_ptr());
        }
        // The host drew since Skia last looked.
        if let Some(context) = self.inner.borrow_mut().context.as_mut() {
            context.reset(None);
        }
        state
    }

    // Submits what was drawn and leaves the state the contract promises.
    fn finish(&self, saved: SavedState) {
        {
            let mut inner = self.inner.borrow_mut();
            let Some(context) = inner.context.as_mut() else { return };
            context.flush_and_submit();
            if context.abandoned() {
                inner.abandoned = true;
                return;
            }
        }
        let f = &self.functions;
        let es3 = self.es3;
        // SAFETY: GL state calls on the current context, with arguments the
        // contract above names.
        unsafe {
            (f.UseProgram)(0);
            if let (true, Some(bind)) = (es3, f.BindVertexArray) {
                bind(0);
            }
            (f.BindBuffer)(gl::ARRAY_BUFFER, 0);
            (f.BindBuffer)(gl::ELEMENT_ARRAY_BUFFER, 0);
            // Skia may draw on vertex array 0 itself: instanced attributes
            // there would make the host's plain draws draw nothing.
            for attribute in 0..self.attributes.max(0) as u32 {
                (f.DisableVertexAttribArray)(attribute);
                if let (true, Some(divisor)) = (es3, f.VertexAttribDivisor) {
                    divisor(attribute, 0);
                }
                (f.VertexAttribPointer)(attribute, 4, gl::FLOAT, 0, 0, std::ptr::null());
            }
            if es3 {
                (f.BindBuffer)(gl::PIXEL_PACK_BUFFER, 0);
                (f.BindBuffer)(gl::PIXEL_UNPACK_BUFFER, 0);
                (f.PixelStorei)(gl::UNPACK_ROW_LENGTH, 0);
                (f.PixelStorei)(gl::PACK_ROW_LENGTH, 0);
            }
            (f.PixelStorei)(gl::UNPACK_ALIGNMENT, 4);
            (f.PixelStorei)(gl::PACK_ALIGNMENT, 4);
            for unit in (0..self.units.max(0) as u32).rev() {
                (f.ActiveTexture)(gl::TEXTURE0 + unit);
                (f.BindTexture)(gl::TEXTURE_2D, 0);
                if self.external_textures {
                    (f.BindTexture)(gl::TEXTURE_EXTERNAL_OES, 0);
                }
                if let (true, Some(bind)) = (es3, f.BindSampler) {
                    bind(unit, 0);
                }
            }
            (f.Disable)(gl::BLEND);
            (f.BlendFunc)(gl::ONE, gl::ONE_MINUS_SRC_ALPHA);
            (f.BlendEquation)(gl::FUNC_ADD);
            (f.ColorMask)(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
            (f.Disable)(gl::DEPTH_TEST);
            (f.Disable)(gl::STENCIL_TEST);
            (f.Disable)(gl::CULL_FACE);
            (f.Disable)(gl::POLYGON_OFFSET_FILL);
            (f.Disable)(gl::SAMPLE_ALPHA_TO_COVERAGE);
            if es3 {
                (f.Disable)(gl::PRIMITIVE_RESTART_FIXED_INDEX);
            }
            if saved.dither {
                (f.Enable)(gl::DITHER);
            } else {
                (f.Disable)(gl::DITHER);
            }
            let [r, g, b, a] = saved.clear_color;
            (f.ClearColor)(r, g, b, a);
            (f.BindFramebuffer)(gl::FRAMEBUFFER, saved.framebuffer as u32);
            if es3 {
                (f.BindFramebuffer)(gl::READ_FRAMEBUFFER, saved.read_framebuffer as u32);
            }
            let [x, y, w, h] = saved.viewport;
            (f.Viewport)(x, y, w, h);
            let [x, y, w, h] = saved.scissor;
            (f.Scissor)(x, y, w, h);
            if saved.scissor_test {
                (f.Enable)(gl::SCISSOR_TEST);
            } else {
                (f.Disable)(gl::SCISSOR_TEST);
            }
        }
    }
}

impl Drop for EmbeddedGpu {
    fn drop(&mut self) {
        let saved = self.inner.get_mut().batch.take();
        if let Some(saved) = saved {
            self.finish(saved);
        }
        let current = self.is_current();
        let inner = self.inner.get_mut();
        let abandoned = inner.abandoned;
        // An abandoned context frees nothing through GL.
        if let (Some(context), false, false) = (inner.context.as_mut(), abandoned, current) {
            context.abandon();
        }
    }
}

/// The host's GL state around one render into its texture, or nothing but
/// a check inside a batch.
pub(crate) struct Scope<'a> {
    gpu: &'a EmbeddedGpu,
    saved: Option<SavedState>,
}

impl Scope<'_> {
    /// What a render into `texture` draws with.
    pub(crate) fn target(&self, texture: &GpuTexture) -> GpuTarget {
        let context = self.gpu.inner.borrow().context.clone().expect("a usable context");
        GpuTarget {
            context,
            texture: texture.id,
            width: texture.width,
            height: texture.height,
            keeps_last_frame: texture.keeps_last_frame,
        }
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        self.gpu.depth.set(self.gpu.depth.get().saturating_sub(1));
        if let Some(saved) = self.saved.take() {
            self.gpu.finish(saved);
        }
    }
}

/// The texture a render draws into, on the host's context.
pub(crate) struct GpuTarget {
    context: DirectContext,
    pub(crate) texture: u32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) keeps_last_frame: bool,
}

impl GpuTarget {
    pub(crate) fn is_context(&self, context: &DirectContext) -> bool {
        context.id() == self.context.id()
    }

    /// The texture as a surface, its first row the frame's top.
    pub(crate) fn wrap_texture(&self, props: &skia_safe::SurfaceProps) -> Option<skia_safe::Surface> {
        let info = gpu::gl::TextureInfo {
            target: gl::TEXTURE_2D,
            id: self.texture,
            format: gl::RGBA8,
            ..Default::default()
        };
        // SAFETY: the texture is the host's, live on the current context
        // for the render, which is all the backend texture is used for.
        let texture = unsafe { gpu::backend_textures::make_gl((self.width, self.height), gpu::Mipmapped::No, info, "") };
        let mut context = self.context.clone();
        gpu::surfaces::wrap_backend_texture(
            &mut context,
            &texture,
            gpu::SurfaceOrigin::TopLeft,
            None,
            skia_safe::ColorType::RGBA8888,
            None,
            Some(props),
        )
    }

    /// Issues what was drawn; it is submitted once the render, or the
    /// host's batch, ends.
    pub(crate) fn flush(&self, surface: &mut skia_safe::Surface) {
        let mut context = self.context.clone();
        context.flush_surface(surface);
    }
}

#[cfg(test)]
mod tests {
    use super::gl;

    // The numbers above against Debian's headers, where they are installed.
    #[test]
    fn gl_numbers_match_the_headers() {
        let mut text = String::new();
        for header in ["/usr/include/GLES3/gl3.h", "/usr/include/GLES2/gl2ext.h"] {
            match std::fs::read_to_string(header) {
                Ok(contents) => text.push_str(&contents),
                Err(_) => {
                    eprintln!("{header} is not installed; skipped");
                    return;
                }
            }
        }
        let defined = |name: &str| -> u32 {
            let line = text
                .lines()
                .find(|line| line.split_whitespace().nth(1) == Some(name) && line.starts_with("#define"))
                .unwrap_or_else(|| panic!("{name} is not in the headers"));
            let value = line.split_whitespace().nth(2).unwrap();
            let value = value.trim_start_matches("0x");
            u32::from_str_radix(value, if line.contains("0x") { 16 } else { 10 }).unwrap()
        };
        for (name, value) in [
            ("GL_VERSION", gl::VERSION),
            ("GL_EXTENSIONS", gl::EXTENSIONS),
            ("GL_MAX_COMBINED_TEXTURE_IMAGE_UNITS", gl::MAX_COMBINED_TEXTURE_IMAGE_UNITS),
            ("GL_MAX_VERTEX_ATTRIBS", gl::MAX_VERTEX_ATTRIBS),
            ("GL_FRAMEBUFFER_BINDING", gl::FRAMEBUFFER_BINDING),
            ("GL_READ_FRAMEBUFFER_BINDING", gl::READ_FRAMEBUFFER_BINDING),
            ("GL_VIEWPORT", gl::VIEWPORT),
            ("GL_SCISSOR_BOX", gl::SCISSOR_BOX),
            ("GL_SCISSOR_TEST", gl::SCISSOR_TEST),
            ("GL_DITHER", gl::DITHER),
            ("GL_COLOR_CLEAR_VALUE", gl::COLOR_CLEAR_VALUE),
            ("GL_ARRAY_BUFFER", gl::ARRAY_BUFFER),
            ("GL_ELEMENT_ARRAY_BUFFER", gl::ELEMENT_ARRAY_BUFFER),
            ("GL_PIXEL_PACK_BUFFER", gl::PIXEL_PACK_BUFFER),
            ("GL_PIXEL_UNPACK_BUFFER", gl::PIXEL_UNPACK_BUFFER),
            ("GL_UNPACK_ROW_LENGTH", gl::UNPACK_ROW_LENGTH),
            ("GL_PACK_ROW_LENGTH", gl::PACK_ROW_LENGTH),
            ("GL_UNPACK_ALIGNMENT", gl::UNPACK_ALIGNMENT),
            ("GL_PACK_ALIGNMENT", gl::PACK_ALIGNMENT),
            ("GL_TEXTURE0", gl::TEXTURE0),
            ("GL_TEXTURE_2D", gl::TEXTURE_2D),
            ("GL_TEXTURE_EXTERNAL_OES", gl::TEXTURE_EXTERNAL_OES),
            ("GL_BLEND", gl::BLEND),
            ("GL_ONE", gl::ONE),
            ("GL_ONE_MINUS_SRC_ALPHA", gl::ONE_MINUS_SRC_ALPHA),
            ("GL_FUNC_ADD", gl::FUNC_ADD),
            ("GL_DEPTH_TEST", gl::DEPTH_TEST),
            ("GL_STENCIL_TEST", gl::STENCIL_TEST),
            ("GL_CULL_FACE", gl::CULL_FACE),
            ("GL_POLYGON_OFFSET_FILL", gl::POLYGON_OFFSET_FILL),
            ("GL_SAMPLE_ALPHA_TO_COVERAGE", gl::SAMPLE_ALPHA_TO_COVERAGE),
            ("GL_PRIMITIVE_RESTART_FIXED_INDEX", gl::PRIMITIVE_RESTART_FIXED_INDEX),
            ("GL_FRAMEBUFFER", gl::FRAMEBUFFER),
            ("GL_READ_FRAMEBUFFER", gl::READ_FRAMEBUFFER),
            ("GL_FLOAT", gl::FLOAT),
            ("GL_RGBA8", gl::RGBA8),
            ("GL_TRUE", u32::from(gl::TRUE)),
        ] {
            assert_eq!(defined(name), value, "{name}");
        }
    }
}
