// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Views that show icons: a glyph in a colour, an icon of the theme, and an
//! icon as an image provider's pixmap.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use skia_safe::{BlendMode, ColorFilter, FilterMode, Image, Paint, SamplingOptions, color_filters};

use super::loader::IconLoader;
use crate::colors::{ColorProvider, ColorRecipe};
use crate::geometry::{Color, Rect, RectF, SizeF};
use crate::painter::Painter;
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};

/// `rect`, offset, in whole device pixels: its start rounded up and its
/// extent down, at least one pixel, as shapes snap.
fn snapped_rect(painter: &Painter, rect: RectF) -> Rect {
    const SLACK: f64 = 1e-4;
    let scale = painter.scale();
    let offset = painter.offset();
    let snapped = |begin: f64, extent: f64| {
        (((begin * scale) - SLACK).ceil() as i32, ((extent * scale + SLACK).floor() as i32).max(1))
    };
    let (x, width) = snapped(offset.x + rect.x, rect.width);
    let (y, height) = snapped(offset.y + rect.y, rect.height);
    Rect::new(x, y, width, height)
}

/// The square, in device pixels, an icon of the logical `size` takes in
/// `bounds`: its raster centred, then snapped.
pub fn icon_rect(painter: &Painter, bounds: RectF, size: f64) -> Rect {
    let side = ((size * painter.scale()).round() as i32).max(1);
    let extent = f64::from(side) / painter.scale();
    snapped_rect(
        painter,
        RectF::new(bounds.x + (bounds.width - extent) / 2.0, bounds.y + (bounds.height - extent) / 2.0, extent, extent),
    )
}

/// Draws `image` unscaled with its top left at device pixel (`x`, `y`), at
/// the painter's opacity, through `filter` when there is one.
pub fn draw_icon(painter: &Painter, image: &Image, x: i32, y: i32, filter: Option<ColorFilter>) {
    let mut paint = Paint::default();
    paint.set_alpha_f(painter.opacity() as f32);
    paint.set_color_filter(filter);
    painter.canvas().draw_image_with_sampling_options(
        image,
        (x as f32, y as f32),
        SamplingOptions::default(),
        Some(&paint),
    );
}

fn resolve(recipe: ColorRecipe) -> Color {
    ColorProvider::current().make(recipe)
}

/// One of the toolkit's single-colour glyphs, such as "check",
/// "chevron-down" or "search", or one an application registered, in a
/// colour; the theme's text colour unless set. Drawn square, centred and
/// whole on device pixels.
pub struct Icon {
    core: ViewCore,
    name: RefCell<String>,
    color: Cell<Option<ColorRecipe>>,
    size: Cell<f64>,
}

impl Icon {
    /// The glyph `name`, `size` logical pixels square.
    pub fn new(name: &str, size: f64) -> Rc<Icon> {
        new_view(|core| Icon { core, name: RefCell::new(name.to_owned()), color: Cell::new(None), size: Cell::new(size) })
    }

    /// Adds an application's own single-colour glyph, drawn tinted like the
    /// built-in ones: the SVG's text, not a file name.
    pub fn register_glyph(name: &str, svg: impl Into<String>) {
        IconLoader::with(|loader| loader.register_glyph(name, svg));
    }

    pub fn set_icon_name(&self, name: &str) {
        *self.name.borrow_mut() = name.to_owned();
        self.core.request_paint();
    }

    pub fn icon_name(&self) -> String {
        self.name.borrow().clone()
    }

    /// Unset is the theme's text colour.
    pub fn set_color(&self, color: Option<ColorRecipe>) {
        self.color.set(color);
        self.core.request_paint();
    }

    pub fn set_size(&self, size: f64) {
        if self.size.replace(size) != size {
            self.core.request_layout();
        }
    }

    pub fn size(&self) -> f64 {
        self.size.get()
    }
}

impl View for Icon {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size.get(), self.size.get())
    }

    fn paint(&self, painter: &mut Painter) {
        let name = self.name.borrow();
        if name.is_empty() {
            return;
        }
        let color = if self.core.is_enabled() {
            self.color.get().map_or_else(|| Theme::with(|theme| theme.text), resolve)
        } else {
            Theme::with(|theme| theme.disabled_text)
        };
        let rect = icon_rect(painter, self.core.local_rect(), self.size.get());
        if let Some(image) = IconLoader::with(|loader| loader.glyph(&name, rect.width, color, painter.scale())) {
            draw_icon(painter, &image, rect.x, rect.y, None);
        }
    }
}

/// An icon from the person's icon theme by its freedesktop name, such as
/// an application's icon, or the icon file at an absolute path.
pub struct ThemeIcon {
    core: ViewCore,
    name: RefCell<String>,
    size: Cell<f64>,
    provider: Cell<bool>,
    theme_size: Cell<i32>,
    color: Cell<Option<ColorRecipe>>,
}

impl ThemeIcon {
    /// The icon `name`, `size` logical pixels square.
    pub fn new(name: &str, size: f64) -> Rc<ThemeIcon> {
        new_view(|core| ThemeIcon {
            core,
            name: RefCell::new(name.to_owned()),
            size: Cell::new(size),
            provider: Cell::new(false),
            theme_size: Cell::new(0),
            color: Cell::new(None),
        })
    }

    pub fn set_icon_name(&self, name: &str) {
        *self.name.borrow_mut() = name.to_owned();
        self.core.request_paint();
    }

    pub fn icon_name(&self) -> String {
        self.name.borrow().clone()
    }

    pub fn set_size(&self, size: f64) {
        if self.size.replace(size) != size {
            self.core.request_layout();
        }
    }

    pub fn size(&self) -> f64 {
        self.size.get()
    }

    /// The icon as a silhouette in one colour (its alpha times the
    /// colour's); unset, or fully transparent, draws it as it is.
    pub fn set_color(&self, color: Option<ColorRecipe>) {
        if self.color.replace(color) != color {
            self.core.request_paint();
        }
    }

    /// The file the theme gives for the name at this size, at `scale`.
    pub fn path(&self, scale: f64) -> Option<PathBuf> {
        let name = self.name.borrow();
        IconLoader::with(|loader| loader.theme_icon_path(&name, self.size.get() as i32, scale))
    }

    /// Looked up as an image provider does: the device-pixel size at the
    /// integer scale, and the larger pixmap filtered down.
    pub fn set_image_provider_lookup(&self, provider: bool) {
        self.provider.set(provider);
        self.core.request_paint();
    }

    /// The artwork the theme has for this size at 1× (an outline glyph at
    /// 22, say), drawn at the icon's size and the window's density; 0 looks
    /// up the drawn size at the scale.
    pub fn set_theme_size(&self, size: i32) {
        if self.theme_size.replace(size) != size {
            self.core.request_paint();
        }
    }
}

impl View for ThemeIcon {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size.get(), self.size.get())
    }

    fn paint(&self, painter: &mut Painter) {
        let name = self.name.borrow();
        if name.is_empty() {
            return;
        }
        let size = self.size.get();
        let scale = painter.scale();
        let rect = icon_rect(painter, self.core.local_rect(), size);
        // Tinted in device pixels, before placing the raster.
        let color = self.color.get().map_or(Color::TRANSPARENT, resolve);
        let tint = (color.a > 0)
            .then(|| {
                color_filters::blend(skia_safe::Color::from_argb(color.a, color.r, color.g, color.b), BlendMode::SrcIn)
            })
            .flatten();
        if self.provider.get() {
            // At the integer scale: the theme is searched at the device size
            // at that scale, for a pixmap that many times larger.
            let requested = (size * scale).round() as i32;
            let icon_scale = scale.ceil() as i32;
            let pixels = requested * icon_scale;
            let image = IconLoader::with(|loader| loader.theme_icon_at(&name, requested, icon_scale, pixels));
            if let Some(image) = image {
                let mut paint = Paint::default();
                paint.set_alpha_f(painter.opacity() as f32);
                paint.set_color_filter(tint);
                let target = skia_safe::Rect::from_xywh(
                    rect.x as f32,
                    rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                );
                painter.canvas().draw_image_rect_with_sampling_options(&image, None, target, FilterMode::Linear, &paint);
            }
            return;
        }
        // The size is taken in whole logical pixels; a theme size picks the
        // artwork at 1×.
        let theme_size = self.theme_size.get();
        let image = IconLoader::with(|loader| {
            if theme_size > 0 {
                loader.theme_icon_at(&name, theme_size, 1, (size * scale).round() as i32)
            } else {
                loader.theme_icon(&name, size as i32, scale)
            }
        });
        if let Some(image) = image {
            draw_icon(painter, &image, rect.x, rect.y, tint);
        }
    }
}

/// An icon as an image provider's pixmap: the theme's icon by name, or the
/// file at an absolute path, made `pixels` square at a device pixel ratio
/// of 1 and drawn smoothly stretched into the view, unsnapped.
pub struct IconImage {
    core: ViewCore,
    name: RefCell<String>,
    fallback: RefCell<String>,
    pixels: Cell<i32>,
}

impl IconImage {
    pub fn new(name: &str, pixels: i32) -> Rc<IconImage> {
        new_view(|core| IconImage {
            core,
            name: RefCell::new(name.to_owned()),
            fallback: RefCell::new(String::new()),
            pixels: Cell::new(pixels),
        })
    }

    pub fn set_name(&self, name: &str) {
        *self.name.borrow_mut() = name.to_owned();
        self.core.request_paint();
    }

    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    /// The pixmap's size in pixels, whatever size the view is drawn at.
    pub fn set_pixels(&self, pixels: i32) {
        self.pixels.set(pixels);
        self.core.request_paint();
    }

    /// Shown when nothing has the name.
    pub fn set_fallback_name(&self, name: &str) {
        *self.fallback.borrow_mut() = name.to_owned();
        self.core.request_paint();
    }

    /// Makes the pixmap now, into the cache the views draw from, so an idle
    /// moment can pay for it; false when nothing has the name.
    pub fn preload(name: &str, pixels: i32) -> bool {
        IconLoader::with(|loader| loader.pixmap(name, pixels).is_some())
    }
}

impl View for IconImage {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        let pixels = self.pixels.get();
        let image = IconLoader::with(|loader| {
            let name = self.name.borrow();
            let fallback = self.fallback.borrow();
            let found = if name.is_empty() { None } else { loader.pixmap(&name, pixels) };
            found.or_else(|| if fallback.is_empty() { None } else { loader.pixmap(&fallback, pixels) })
        });
        let Some(image) = image else { return };
        let scale = painter.scale();
        let origin = painter.offset();
        let mut paint = Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        // At its own size the pixmap is copied to the rounded device
        // position, unfiltered; otherwise it is scaled smoothly.
        let geometry = self.core.geometry();
        let (width, height) = (geometry.width * scale, geometry.height * scale);
        let canvas = painter.canvas();
        if (width - f64::from(image.width())).abs() < 1e-6 && (height - f64::from(image.height())).abs() < 1e-6 {
            let position = ((origin.x * scale + 0.5).floor() as f32, (origin.y * scale + 0.5).floor() as f32);
            canvas.draw_image_with_sampling_options(&image, position, SamplingOptions::default(), Some(&paint));
            return;
        }
        let target = skia_safe::Rect::from_xywh(
            (origin.x * scale) as f32,
            (origin.y * scale) as f32,
            width as f32,
            height as f32,
        );
        canvas.draw_image_rect_with_sampling_options(&image, None, target, FilterMode::Linear, &paint);
    }
}
