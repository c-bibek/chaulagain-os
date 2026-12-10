// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The frosted bar over the top or bottom of a scrolling view.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::signal::Subscription;
use skia_safe::{self as sk, ImageInfo, runtime_effect::ChildPtr};

use crate::colors::{ColorId, ColorProvider, ColorRecipe, color};
use crate::geometry::{Color, PointF, RectF};
use crate::multi_effect_blur::{Texture, blur_pass, composite, multi_effect_blur_weights, read_texture, texture_length};
use crate::painter::{Corners, Painter, RoundedShape};
use crate::scroll_view::ScrollView;
use crate::text::TextContext;
use crate::theme::Theme;
use crate::view::{self, View, ViewCore, new_view};

// Content below the bar feeds the blur, so its edge does not fade out.
const BLUR_PADDING: f64 = 32.0;
const FADE_DISTANCE: f64 = 16.0;
const TINT_ALPHA: f64 = 0.72;
// A blurMax of 32 takes four blur levels.
const BLUR_ITEMS: usize = 4;
const BLUR_MAX: f64 = 32.0;

/// One blur level on the GPU: the source sampled four times, as
/// [`blur_pass`] does on the CPU.
const BLUR_ITEM_SHADER: &str = r"
uniform shader source;
uniform float2 sourceSize;
uniform float2 outputSize;
uniform float2 offset;

half4 main(float2 p) {
    float2 uv = p / outputSize;
    float dither = 0.33;
    return (source.eval((uv + float2(offset.x, offset.y * dither)) * sourceSize)
            + source.eval((uv + float2(offset.x * dither, -offset.y)) * sourceSize)
            + source.eval((uv + float2(-offset.x * dither, offset.y)) * sourceSize)
            + source.eval((uv + float2(-offset.x, -offset.y * dither)) * sourceSize)) / 4;
}
";

/// The four levels mixed at the source's size, as [`composite`] does on the
/// CPU; the source's own weight is nil at a blur of 1.
const COMPOSITE_SHADER: &str = r"
uniform shader blur1;
uniform shader blur2;
uniform shader blur3;
uniform shader blur4;
uniform float2 size1;
uniform float2 size2;
uniform float2 size3;
uniform float2 size4;
uniform float2 outputSize;
uniform float4 weights;

half4 main(float2 p) {
    float2 uv = p / outputSize;
    return blur1.eval(uv * size1) * weights.x + blur2.eval(uv * size2) * weights.y
            + blur3.eval(uv * size3) * weights.z + blur4.eval(uv * size4) * weights.w;
}
";

fn make_effect(code: &str, what: &str) -> Option<sk::RuntimeEffect> {
    sk::RuntimeEffect::make_for_shader(code, None).map_err(|error| eprintln!("danphe-ui: {what}: {error}")).ok()
}

thread_local! {
    static BLUR_ITEM: Option<sk::RuntimeEffect> = make_effect(BLUR_ITEM_SHADER, "the header blur shader");
    static COMPOSITE: Option<sk::RuntimeEffect> = make_effect(COMPOSITE_SHADER, "the header composite shader");
}

/// The effect's uniforms, set by name.
fn uniforms(effect: &sk::RuntimeEffect, values: &[(&str, &[f32])]) -> sk::Data {
    let mut bytes = vec![0u8; effect.uniform_size()];
    for (name, floats) in values {
        let Some(uniform) = effect.uniforms().iter().find(|uniform| uniform.name() == *name) else { continue };
        for (i, value) in floats.iter().enumerate() {
            let at = uniform.offset() + 4 * i;
            bytes[at..at + 4].copy_from_slice(&value.to_ne_bytes());
        }
    }
    sk::Data::new_copy(&bytes)
}

fn texture_shader(image: &sk::Image) -> Option<sk::Shader> {
    image.to_shader(
        (sk::TileMode::Clamp, sk::TileMode::Clamp),
        sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::None),
        None,
    )
}

/// The blur levels of the source on the GPU, as textures; none when the
/// shaders or the surfaces cannot be made.
fn make_blur_items_on_gpu(source: &mut sk::Surface, width: f64, height: f64, scale: f64) -> Vec<sk::Image> {
    BLUR_ITEM.with(|effect| {
        let Some(effect) = effect.as_ref() else { return Vec::new() };
        let mut previous = source.image_snapshot();
        let mut blurs = Vec::with_capacity(BLUR_ITEMS);
        let mut item_width = (width / 16.0).ceil() * 8.0;
        let mut item_height = (height / 16.0).ceil() * 8.0;
        for _ in 0..BLUR_ITEMS {
            let pixel_width = texture_length(item_width, scale);
            let pixel_height = texture_length(item_height, scale);
            let Some(mut surface) = source.new_surface_with_dimensions((pixel_width, pixel_height)) else {
                return Vec::new();
            };
            let Some(child) = texture_shader(&previous) else { return Vec::new() };
            let data = uniforms(
                effect,
                &[
                    ("sourceSize", &[previous.width() as f32, previous.height() as f32]),
                    ("outputSize", &[pixel_width as f32, pixel_height as f32]),
                    ("offset", &[(1.0 / item_width) as f32, (1.0 / item_height) as f32]),
                ],
            );
            let Some(shader) = effect.make_shader(data, &[ChildPtr::Shader(child)], None) else {
                return Vec::new();
            };
            let mut paint = sk::Paint::default();
            paint.set_shader(shader);
            paint.set_blend_mode(sk::BlendMode::Src);
            surface.canvas().draw_rect(sk::Rect::from_iwh(pixel_width, pixel_height), &paint);
            previous = surface.image_snapshot();
            blurs.push(previous.clone());
            item_width /= 2.0;
            item_height /= 2.0;
        }
        blurs
    })
}

/// The effect over the blur levels, drawn at the device position for the
/// rows from first to last of a source of the size.
fn draw_composite_on_gpu(
    canvas: &sk::Canvas,
    blurs: &[sk::Image],
    source_size: sk::ISize,
    origin: sk::Point,
    first_row: i32,
    last_row: i32,
    opacity: f32,
) {
    COMPOSITE.with(|effect| {
        let Some(effect) = effect.as_ref() else { return };
        if blurs.len() != BLUR_ITEMS {
            return;
        }
        // The source's own weight is nil at blur 1.
        let weights = multi_effect_blur_weights(BLUR_MAX, 1.0);
        let mut children = Vec::with_capacity(BLUR_ITEMS);
        for blur in blurs {
            let Some(shader) = texture_shader(blur) else { return };
            children.push(ChildPtr::Shader(shader));
        }
        let size = |i: usize| [blurs[i].width() as f32, blurs[i].height() as f32];
        let data = uniforms(
            effect,
            &[
                ("size1", &size(0)),
                ("size2", &size(1)),
                ("size3", &size(2)),
                ("size4", &size(3)),
                ("outputSize", &[source_size.width as f32, source_size.height as f32]),
                ("weights", &[weights[1] as f32, weights[2] as f32, weights[3] as f32, weights[4] as f32]),
            ],
        );
        let Some(shader) = effect.make_shader(data, &children, None) else { return };
        let mut paint = sk::Paint::default();
        paint.set_shader(shader);
        paint.set_alpha_f(opacity);
        canvas.save();
        canvas.translate(origin);
        canvas.draw_rect(sk::Rect::new(0.0, first_row as f32, source_size.width as f32, last_row as f32), &paint);
        canvas.restore();
    });
}

/// Which edge of the scrolling view the bar lies over.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Edge {
    #[default]
    Top,
    Bottom,
}

/// The blur as last made on the CPU, and what it was made from.
#[derive(Default)]
struct BlurCache {
    image: Option<sk::Image>,
    source: Vec<u8>,
    theme: u64,
    scale: f64,
    size: sk::ISize,
    view_position: PointF,
    first_row: i32,
    last_row: i32,
}

/// The frosted bar over the top or bottom of a scrolling view, the content
/// scrolled beneath it blurred by the mip blur of
/// [`crate::multi_effect_blur`] (blurMax 32), under a translucent tint and a
/// hairline. At rest it is invisible; it fades in over 16 pixels of content
/// scrolling under it. It lies over the view, which it must not be inside.
pub struct HeaderBackdrop {
    core: ViewCore,
    view: Rc<ScrollView>,
    edge: Edge,
    separator_visible: Cell<bool>,
    base_color: Cell<Option<ColorRecipe>>,
    tint_color: Cell<Option<ColorRecipe>>,
    scrolled: RefCell<Option<Subscription>>,
    cache: RefCell<BlurCache>,
}

impl HeaderBackdrop {
    pub fn new(view: &Rc<ScrollView>, edge: Edge) -> Rc<HeaderBackdrop> {
        let backdrop = new_view(|core| HeaderBackdrop {
            core,
            view: view.clone(),
            edge,
            separator_visible: Cell::new(true),
            base_color: Cell::new(None),
            tint_color: Cell::new(None),
            scrolled: RefCell::new(None),
            cache: RefCell::new(BlurCache::default()),
        });
        let weak = Rc::downgrade(&backdrop);
        let subscription = view.scrolled().connect(move |_| {
            if let Some(backdrop) = weak.upgrade() {
                backdrop.core.request_paint();
            }
        });
        *backdrop.scrolled.borrow_mut() = Some(subscription);
        backdrop
    }

    pub fn edge(&self) -> Edge {
        self.edge
    }

    pub fn set_separator_visible(&self, visible: bool) {
        self.separator_visible.set(visible);
        self.core.request_paint();
    }

    /// What the view's content is drawn on; the theme's background unless
    /// set.
    pub fn set_base_color(&self, color: Option<ColorRecipe>) {
        self.base_color.set(color);
        self.core.request_paint();
    }

    /// The tint, at 0.72; the theme's second background unless set.
    pub fn set_tint_color(&self, color: Option<ColorRecipe>) {
        self.tint_color.set(color);
        self.core.request_paint();
    }

    fn fade(&self) -> f64 {
        let position = self.view.scroll_position().y;
        let end = self.view.content_size().height - self.view.core().geometry().height;
        let distance = if self.edge == Edge::Bottom { end - position } else { position };
        (distance / FADE_DISTANCE).clamp(0.0, 1.0)
    }

    /// The blur from the source's pixels on the CPU, made again only when
    /// they or what it was made for changed.
    #[allow(clippy::too_many_arguments)]
    fn blur_on_cpu(
        &self,
        pixels: Vec<u8>,
        info: &ImageInfo,
        row_bytes: usize,
        width: f64,
        height: f64,
        scale: f64,
        view_position: PointF,
        first_row: i32,
        last_row: i32,
    ) -> Option<sk::Image> {
        let mut cache = self.cache.borrow_mut();
        let theme = Theme::generation();
        let current = cache.image.is_some()
            && cache.source == pixels
            && cache.theme == theme
            && cache.scale == scale
            && cache.size == info.dimensions()
            && cache.view_position == view_position
            && cache.first_row == first_row
            && cache.last_row == last_row;
        if current {
            return cache.image.clone();
        }
        let mut pixels = pixels;
        let texture = read_texture(&sk::Pixmap::new(info, &mut pixels, row_bytes)?);
        // The first blur level is half the source, in multiples of eight;
        // each next one half the one before.
        let mut blurs: Vec<Texture> = Vec::with_capacity(BLUR_ITEMS);
        let mut item_width = (width / 16.0).ceil() * 8.0;
        let mut item_height = (height / 16.0).ceil() * 8.0;
        for i in 0..BLUR_ITEMS {
            let level = blur_pass(if i == 0 { &texture } else { blurs.last().unwrap() }, item_width, item_height, scale);
            blurs.push(level);
            item_width /= 2.0;
            item_height /= 2.0;
        }
        let image = composite(&texture, &blurs, &multi_effect_blur_weights(BLUR_MAX, 1.0), first_row, last_row)
            .as_image();
        *cache = BlurCache {
            image: Some(image.clone()),
            source: pixels,
            theme,
            scale,
            size: info.dimensions(),
            view_position,
            first_row,
            last_row,
        };
        Some(image)
    }
}

impl View for HeaderBackdrop {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        let opacity = self.fade();
        let Some(content) = self.view.content_view() else { return };
        if opacity <= 0.0 {
            return;
        }
        let (background, second_background) = Theme::with(|theme| (theme.background, theme.second_background));
        let resolve = |recipe: Option<ColorRecipe>, fallback: Color| match recipe {
            Some(recipe) => ColorProvider::current().make(recipe),
            None => fallback,
        };
        let bounds = self.core.local_rect();
        let bottom = self.edge == Edge::Bottom;
        painter.save();
        painter.multiply_opacity(opacity);
        painter.clip(bounds);

        // The view's content is still drawn beneath; an opaque base hides it.
        painter.fill_rect(bounds, resolve(self.base_color.get(), background));

        // The source: the content alone, from where the bar lies over the
        // view, the padding on the content's side.
        let scale = painter.scale();
        let width = bounds.width;
        let height = bounds.height + BLUR_PADDING;
        let view_position = self.core.map_to_window(PointF::default()) - self.view.core().map_to_window(PointF::default());
        let info = ImageInfo::new_n32_premul((texture_length(width, scale), texture_length(height, scale)), None);
        // Only the rows the clip leaves: the padding lies outside the bar.
        let padding = info.height() - texture_length(bounds.height, scale);
        let first_row = if bottom { padding.max(0) } else { 0 };
        let last_row = if bottom { info.height() } else { info.height() - padding.max(0) };
        let origin = painter.offset() + PointF::new(0.0, if bottom { -BLUR_PADDING } else { 0.0 });
        let device_origin = sk::Point::new((origin.x * scale).round() as f32, (origin.y * scale).round() as f32);
        let alpha = painter.opacity() as f32;
        let canvas = painter.canvas();

        // Greyscale text, as in any texture that starts transparent. Made by
        // the window's canvas, so a GPU window blurs on the GPU.
        let properties = TextContext::current().surface_props(false);
        let mut surface =
            canvas.new_surface(&info, Some(&properties)).or_else(|| sk::surfaces::raster(&info, None, Some(&properties)));
        if let Some(surface) = surface.as_mut() {
            surface.canvas().clear(sk::Color::TRANSPARENT);
            let mut source = Painter::new(surface.canvas(), scale);
            source.translate(PointF::new(-view_position.x, -(view_position.y - if bottom { BLUR_PADDING } else { 0.0 })));
            view::paint_tree(&content, &mut source);
        }
        if let Some(mut surface) = surface {
            if surface.recording_context().is_some() {
                let items = make_blur_items_on_gpu(&mut surface, width, height, scale);
                draw_composite_on_gpu(canvas, &items, info.dimensions(), device_origin, first_row, last_row, alpha);
            } else {
                let row_bytes = info.min_row_bytes();
                let mut pixels = vec![0u8; row_bytes * info.height() as usize];
                if surface.read_pixels(&info, &mut pixels, row_bytes, (0, 0)) {
                    let image = self.blur_on_cpu(
                        pixels,
                        &info,
                        row_bytes,
                        width,
                        height,
                        scale,
                        view_position,
                        first_row,
                        last_row,
                    );
                    if let Some(image) = image {
                        let mut paint = sk::Paint::default();
                        paint.set_alpha_f(alpha);
                        canvas.draw_image(&image, (device_origin.x, device_origin.y + first_row as f32), Some(&paint));
                    }
                }
            }
        }

        let tint = resolve(self.tint_color.get(), second_background);
        painter.fill_rect(bounds, tint.with_alpha(TINT_ALPHA));

        // A 0.5 px hairline; below 2x a device pixel with its alpha scaled to
        // the same weight.
        if self.separator_visible.get() {
            let device_pixels = (0.5 * scale).round().max(1.0);
            let line_height = device_pixels / scale;
            let separator = color(ColorId::HEADER_SEPARATOR);
            let y = if bottom { 0.0 } else { bounds.height - line_height };
            painter.draw_rounded_rect(
                RectF::new(0.0, y, bounds.width, line_height),
                RoundedShape::new(0.0, 0.0, Corners::Circular),
                separator.with_alpha(f64::from(separator.a) / 255.0 * 0.5 * scale / device_pixels),
                0.0,
                Color::TRANSPARENT,
            );
        }
        painter.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::SizeF;
    use crate::test_input::TestInput;
    use crate::view::Container;
    use crate::window::Window;

    /// A settings-like page: cards of rows, and a swatch whose colour
    /// changes on request.
    struct Page {
        core: ViewCore,
        swatch: Cell<Color>,
    }

    impl View for Page {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn height_for_width(&self, _width: f64) -> f64 {
            1400.0
        }

        fn paint(&self, painter: &mut Painter) {
            let width = self.core.geometry().width;
            let (second, text) = Theme::with(|theme| (theme.second_background, theme.text));
            for card in 0..10 {
                let top = 64.0 + card as f64 * 130.0;
                painter.draw_rounded_rect(
                    RectF::new(24.0, top, width - 48.0, 116.0),
                    RoundedShape::new(12.0, 0.0, Corners::Continuous),
                    second,
                    1.0 / painter.scale(),
                    text.with_alpha(0.08),
                );
                for row in 0..4 {
                    let y = top + 12.0 + row as f64 * 26.0;
                    painter.fill_rect(RectF::new(40.0, y, 120.0 + row as f64 * 30.0, 10.0), text.with_alpha(0.7));
                    painter.draw_rounded_rect(
                        RectF::new(width - 90.0, y - 4.0, 42.0, 22.0),
                        RoundedShape::new(11.0, 0.0, Corners::Circular),
                        Color::rgb(0x34C759),
                        0.0,
                        Color::TRANSPARENT,
                    );
                }
            }
            painter.fill_rect(RectF::new(24.0, 180.0, width - 48.0, 40.0), self.swatch.get());
        }
    }

    struct Scene {
        window: Window,
        view: Rc<ScrollView>,
        page: Rc<Page>,
        button: Rc<Container>,
        bar: Option<Rc<HeaderBackdrop>>,
    }

    fn scene(backdrop: bool) -> Scene {
        let window = Window::new();
        TestInput::set_scale(&window, 1.5);
        let root = Container::new();
        let view = ScrollView::new();
        let page = new_view(|core| Page { core, swatch: Cell::new(Color::rgb(0x3080F0)) });
        view.set_content_view(page.clone());
        root.core().add_child(view.clone());
        let bar = backdrop.then(|| HeaderBackdrop::new(&view, Edge::Top));
        if let Some(bar) = &bar {
            root.core().add_child(bar.clone());
        }
        let button = Container::new();
        root.core().add_child(button.clone());
        window.set_content_view(root.clone());
        window.resize(SizeF::new(900.0, 700.0));
        view.core().set_geometry(RectF::new(0.0, 0.0, 900.0, 700.0));
        if let Some(bar) = &bar {
            bar.core().set_geometry(RectF::new(0.0, 0.0, 900.0, 52.0));
        }
        button.core().set_geometry(RectF::new(840.0, 10.0, 32.0, 32.0));
        TestInput::layout(&window);
        Scene { window, view, page, button, bar }
    }

    /// The swatch under the bar.
    const UNDER_THE_BAR: f64 = 170.0;

    fn grab(scene: &Scene) -> Vec<u8> {
        let image = TestInput::frame(&scene.window).expect("a frame");
        let pixmap = image.peek_pixels().expect("raster pixels");
        pixmap.bytes().unwrap().to_vec()
    }

    // Repaints that leave the content under the bar as it was draw the same
    // blur; a change there, or a scroll, shows at once.
    #[test]
    fn blurs_what_the_content_shows_now() {
        let scene = scene(true);
        scene.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        let scrolled = grab(&scene);

        scene.button.core().request_paint();
        assert!(grab(&scene) == scrolled);

        scene.page.swatch.set(Color::rgb(0xF04020));
        scene.page.core.request_paint();
        let changed = grab(&scene);
        assert!(changed != scrolled);
        let fresh = self::scene(true);
        fresh.page.swatch.set(Color::rgb(0xF04020));
        fresh.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        assert!(changed == grab(&fresh));

        scene.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR + 1.0));
        fresh.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR + 1.0));
        assert!(grab(&scene) == grab(&fresh));
        assert!(scene.bar.is_some());
    }

    // A theme change repaints what the content shows under the bar.
    #[test]
    fn follows_the_theme() {
        let scene = scene(true);
        scene.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        grab(&scene);
        Theme::set_current(Theme::dark());
        let dark = grab(&scene);
        let fresh = self::scene(true);
        fresh.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        let expected = grab(&fresh);
        Theme::set_current(Theme::light());
        assert!(dark == expected);
    }

    // At rest the bar shows nothing; it fades in over 16 pixels of content
    // scrolling under it.
    #[test]
    fn fades_in_with_the_scroll() {
        let plain = scene(false);
        let scene = scene(true);
        assert!(grab(&scene) == grab(&plain));
        scene.view.set_scroll_position(PointF::new(0.0, 8.0));
        plain.view.set_scroll_position(PointF::new(0.0, 8.0));
        assert!(grab(&scene) != grab(&plain));
        assert_eq!(scene.bar.as_ref().unwrap().fade(), 0.5);
    }

    /// Black stripes, 4 of every 8 pixels.
    struct Stripes {
        core: ViewCore,
    }

    impl View for Stripes {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            SizeF::new(200.0, 1000.0)
        }
        fn paint(&self, painter: &mut Painter) {
            let mut y = 0.0;
            while y < 1000.0 {
                painter.fill_rect(RectF::new(0.0, y, 200.0, 4.0), Color::rgb(0));
                y += 8.0;
            }
        }
    }

    // Invisible at rest, it fades in over 16 pixels of scrolling: a blur of
    // the content under the tint, here black stripes greyed under it.
    #[test]
    fn fades_in_over_scrolled_content() {
        let window = Window::new();
        let root = Container::new();
        let view = ScrollView::new();
        view.set_content(new_view(|core| Stripes { core }));
        root.core().add_child(view.clone());
        let backdrop = HeaderBackdrop::new(&view, Edge::Top);
        root.core().add_child(backdrop.clone());
        window.resize(SizeF::new(200.0, 100.0));
        window.set_content_view(root);
        TestInput::layout(&window);
        view.core().set_geometry(RectF::new(0.0, 0.0, 200.0, 100.0));
        backdrop.core().set_geometry(RectF::new(0.0, 0.0, 200.0, 40.0));
        let row = |y: usize| {
            let image = TestInput::frame(&window).expect("a frame");
            let pixmap = image.peek_pixels().expect("raster pixels");
            let bytes = pixmap.bytes().unwrap();
            let greens: Vec<u8> = (0..200).map(|x| bytes[y * pixmap.row_bytes() + x * 4 + 1]).collect();
            (*greens.iter().min().unwrap(), *greens.iter().max().unwrap())
        };
        // At rest the stripes show through.
        assert_eq!(row(1).0, 0);
        view.set_scroll_position(PointF::new(0.0, 16.0));
        // Blurred to an even grey, nothing as dark as a stripe.
        let (darkest, lightest) = row(10);
        assert!(darkest > 60, "{darkest}");
        assert!(lightest - darkest < 8, "{lightest} {darkest}");
    }

    /// EGL_PLATFORM_SURFACELESS_MESA (EGL/eglext.h).
    const PLATFORM_SURFACELESS_MESA: khronos_egl::Enum = 0x31DD;

    #[test]
    fn the_surfaceless_platform_matches_the_header() {
        let Ok(header) = std::fs::read_to_string("/usr/include/EGL/eglext.h") else {
            eprintln!("EGL/eglext.h is not installed; skipped");
            return;
        };
        let line = header
            .lines()
            .find(|line| line.starts_with("#define EGL_PLATFORM_SURFACELESS_MESA "))
            .expect("EGL_PLATFORM_SURFACELESS_MESA in the header");
        let value = line.split_whitespace().nth(2).unwrap().trim_start_matches("0x");
        assert_eq!(u32::from_str_radix(value, 16).unwrap(), PLATFORM_SURFACELESS_MESA as u32);
    }

    /// A GLES context without a surface, current, and Skia on it; none
    /// where EGL has no surfaceless platform (no Mesa).
    fn surfaceless_gpu() -> Option<(khronos_egl::Instance<khronos_egl::Static>, khronos_egl::Display, skia_safe::gpu::DirectContext)> {
        use khronos_egl as egl;
        let instance = egl::Instance::new(egl::Static);
        // SAFETY: the default display of the surfaceless platform.
        let display = unsafe {
            instance.get_platform_display(PLATFORM_SURFACELESS_MESA, std::ptr::null_mut(), &[egl::ATTRIB_NONE])
        }
        .ok()?;
        instance.initialize(display).ok()?;
        instance.bind_api(egl::OPENGL_ES_API).ok()?;
        let attributes = [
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
        let config = instance.choose_first_config(display, &attributes).ok()??;
        let context =
            instance.create_context(display, config, None, &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE]).ok()?;
        instance.make_current(display, None, None, Some(context)).ok()?;
        let skia = crate::gpu::make_gl_interface()
            .and_then(|interface| skia_safe::gpu::direct_contexts::make_gl(interface, None))?;
        Some((instance, display, skia))
    }

    /// The window's content painted on the canvas as a frame paints it.
    fn paint_window(scene: &Scene, canvas: &skia_safe::Canvas, scale: f64) {
        canvas.clear(skia_safe::Color::WHITE);
        let content = scene.window.content_view().unwrap();
        let mut painter = Painter::new(canvas, scale);
        view::paint_tree(&content, &mut painter);
    }

    // On the GPU the bar blurs through runtime shaders. Drawn there it shows
    // what the CPU draws, to the GPU's coarser filtering: a level or two.
    #[test]
    fn blurs_on_the_gpu_as_on_the_cpu() {
        let Some((_instance, _display, mut context)) = surfaceless_gpu() else {
            eprintln!("no surfaceless GLES (Mesa) here; skipped");
            return;
        };
        let scene = scene(true);
        scene.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        TestInput::layout(&scene.window);
        let info = skia_safe::ImageInfo::new_n32_premul((1350, 120), None);
        let properties = TextContext::current().surface_props(false);
        let mut gpu = skia_safe::gpu::surfaces::render_target(
            &mut context,
            skia_safe::gpu::Budgeted::Yes,
            &info,
            None,
            skia_safe::gpu::SurfaceOrigin::TopLeft,
            Some(&properties),
            false,
            None,
        )
        .expect("a GPU surface");
        let mut cpu = skia_safe::surfaces::raster(&info, None, Some(&properties)).unwrap();
        paint_window(&scene, gpu.canvas(), 1.5);
        context.flush_and_submit();
        paint_window(&scene, cpu.canvas(), 1.5);
        let read = |surface: &mut skia_safe::Surface| {
            let mut bytes = vec![0u8; info.compute_min_byte_size()];
            assert!(surface.read_pixels(&info, &mut bytes, info.min_row_bytes(), (0, 0)));
            bytes
        };
        let (on_gpu, on_cpu) = (read(&mut gpu), read(&mut cpu));
        // Only the bar's rows: 52 logical pixels at 1.5.
        let rows = 78 * info.min_row_bytes();
        let differences: Vec<i32> =
            on_gpu[..rows].iter().zip(&on_cpu[..rows]).map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()).collect();
        let largest = differences.iter().copied().max().unwrap();
        let mean = differences.iter().sum::<i32>() as f64 / differences.len() as f64;
        println!("header backdrop, GPU against CPU: largest {largest}, mean {mean:.3}");
        assert!(largest <= 3, "{largest}");
        assert!(mean < 0.5, "{mean}");
    }

    // What the bar adds to a whole-window repaint, at 1.5.
    #[test]
    fn frame_cost() {
        let cost = |scene: &Scene, frames: u32, step: &dyn Fn(u32)| {
            grab(scene);
            let start = std::time::Instant::now();
            for i in 0..frames {
                step(i);
                grab(scene);
            }
            start.elapsed().as_secs_f64() * 1e3 / f64::from(frames)
        };
        let plain = scene(false);
        plain.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        let page = scene(true);
        page.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR));
        let without = cost(&plain, 10, &|_| {});
        let still = cost(&page, 10, &|_| {});
        let changing = cost(&page, 10, &|i| {
            page.page.swatch.set(Color::rgb(if i % 2 == 1 { 0xF04020 } else { 0x3080F0 }));
        });
        let scrolling = cost(&page, 10, &|i| page.view.set_scroll_position(PointF::new(0.0, UNDER_THE_BAR + f64::from(i))));
        println!(
            "header backdrop at 1.5: page {without:.2} ms, with the bar {still:.2} ms still, {changing:.2} ms content \
             changing, {scrolling:.2} ms scrolling"
        );
    }
}
