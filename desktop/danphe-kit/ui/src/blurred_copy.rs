// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A blurred copy of a view, such as a text or icon shadow.

use std::cell::RefCell;
use std::rc::Rc;

use skia_safe::{self as sk, ImageInfo};

use crate::geometry::{PointF, RectF, SizeF};
use crate::multi_effect_blur::{
    Texture, blur_pass, composite, multi_effect_blur_levels, multi_effect_blur_weights, read_texture,
    texture_length,
};
use crate::painter::Painter;
use crate::text::TextContext;
use crate::view::{self, View, ViewCore, new_view};

/// The blurred image and what it was made for.
#[derive(Default)]
struct Cache {
    image: Option<sk::Image>,
    scale: f64,
    size: SizeF,
    stale: bool,
}

/// A blurred copy of a view: the content view is drawn into a texture the
/// size of this view (whole logical pixels, then the device pixel ratio),
/// padded by `blur_max` all round, blurred by the mip blur of
/// [`crate::multi_effect_blur`] (`blur_max`, `blur`), and shown at this
/// view's opacity, reaching `blur_max` past each edge. The content itself is
/// not shown. It lives outside the window's tree: call
/// [`BlurredCopy::content_changed`] after changing it. The blur is computed
/// on the CPU once per change, size or scale.
pub struct BlurredCopy {
    core: ViewCore,
    blur_max: f64,
    blur: f64,
    content: RefCell<Option<Rc<dyn View>>>,
    cache: RefCell<Cache>,
}

impl BlurredCopy {
    /// The usual shadow is `BlurredCopy::new(6.0, 0.5)`.
    pub fn new(blur_max: f64, blur: f64) -> Rc<BlurredCopy> {
        new_view(|core| BlurredCopy {
            core,
            blur_max,
            blur,
            content: RefCell::new(None),
            cache: RefCell::new(Cache { stale: true, ..Cache::default() }),
        })
    }

    /// The content fills this view; give it children placed as the item's.
    pub fn set_content<T: View>(&self, content: Rc<T>) -> Rc<T> {
        self.set_content_view(Some(content.clone()));
        content
    }

    pub fn set_content_view(&self, content: Option<Rc<dyn View>>) {
        *self.content.borrow_mut() = content;
        self.content_changed();
        self.core.request_layout();
    }

    pub fn content(&self) -> Option<Rc<dyn View>> {
        self.content.borrow().clone()
    }

    pub fn content_changed(&self) {
        self.cache.borrow_mut().stale = true;
        // The content lies outside the window's tree: its requests stop at
        // it.
        self.core.request_layout();
    }

    pub fn blur_max(&self) -> f64 {
        self.blur_max
    }

    pub fn blur(&self) -> f64 {
        self.blur
    }

    // The content lies outside the window's tree: its text lays out as the
    // window's does only when told the window's scale and hinting.
    fn adopt_text_layout_mode(&self) -> bool {
        let mode = self.core.text_layout_mode();
        let Some(content) = self.content() else { return false };
        if content.core().text_layout_mode() == mode {
            return false;
        }
        content.core().set_text_layout_mode(mode);
        true
    }

    fn lay_out_content(&self, content: &Rc<dyn View>) {
        content.core().set_geometry(self.core.local_rect());
        // A few rounds settle layouts that ask for more, as a window's do.
        for _ in 0..8 {
            if !view::tree_needs_layout(content) {
                break;
            }
            view::layout_tree(content);
        }
    }

    /// The blurred image for the size at the scale, its top left
    /// `blur_max` above and left of the view's.
    fn blurred(&self, content: &Rc<dyn View>, size: SizeF, scale: f64) -> Option<sk::Image> {
        // The source with its padding, then the blur levels: the first half
        // the source in multiples of eight, each next one half.
        let width = (size.width - 1e-6).ceil() + 2.0 * self.blur_max;
        let height = (size.height - 1e-6).ceil() + 2.0 * self.blur_max;
        let info = ImageInfo::new_n32_premul((texture_length(width, scale), texture_length(height, scale)), None);
        let properties = TextContext::current().surface_props(false);
        let mut surface = sk::surfaces::raster(&info, None, Some(&properties))?;
        surface.canvas().clear(sk::Color::TRANSPARENT);
        {
            let mut source = Painter::new(surface.canvas(), scale);
            source.translate(PointF::new(self.blur_max, self.blur_max));
            view::paint_tree(content, &mut source);
        }
        let pixmap = surface.peek_pixels()?;
        let texture = read_texture(&pixmap);
        let mut blurs: Vec<Texture> = Vec::new();
        let mut item_width = (width / 16.0).ceil() * 8.0;
        let mut item_height = (height / 16.0).ceil() * 8.0;
        for i in 0..multi_effect_blur_levels(self.blur_max) {
            let level = blur_pass(if i == 0 { &texture } else { blurs.last().unwrap() }, item_width, item_height, scale);
            blurs.push(level);
            item_width /= 2.0;
            item_height /= 2.0;
        }
        let weights = multi_effect_blur_weights(self.blur_max, self.blur);
        Some(composite(&texture, &blurs, &weights, 0, info.height()).as_image())
    }
}

impl View for BlurredCopy {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    // The effect reaches blur_max past the item.
    fn visual_rect(&self) -> RectF {
        let rect = self.core.local_rect();
        let reach = self.blur_max;
        RectF::new(rect.x - reach, rect.y - reach, rect.width + 2.0 * reach, rect.height + 2.0 * reach)
    }

    fn layout(&self) {
        self.adopt_text_layout_mode();
        if let Some(content) = self.content() {
            self.lay_out_content(&content);
        }
        self.cache.borrow_mut().stale = true;
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(content) = self.content() else { return };
        if self.adopt_text_layout_mode() {
            self.lay_out_content(&content);
            self.cache.borrow_mut().stale = true;
        }
        let scale = painter.scale();
        let size = self.core.geometry().size();
        let mut cache = self.cache.borrow_mut();
        if cache.stale || cache.image.is_none() || scale != cache.scale || size != cache.size {
            cache.stale = false;
            cache.scale = scale;
            cache.size = size;
            cache.image = self.blurred(&content, size, scale);
        }
        let Some(image) = cache.image.as_ref() else { return };
        let origin = painter.offset();
        let mut paint = sk::Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        let x = ((origin.x - self.blur_max) * scale).round() as f32;
        let y = ((origin.y - self.blur_max) * scale).round() as f32;
        painter.canvas().draw_image(image, (x, y), Some(&paint));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colors::ColorRecipe;
    use crate::geometry::Color;
    use crate::label::Label;
    use crate::test_input::TestInput;
    use crate::view::Container;
    use crate::window::Window;

    struct Block {
        core: ViewCore,
    }

    impl View for Block {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn paint(&self, painter: &mut Painter) {
            painter.fill_rect(self.core.local_rect(), Color::new(0, 0, 0, 255));
        }
    }

    /// The window's frame as premultiplied BGRA rows, and their length.
    fn frame(window: &Window) -> (Vec<u8>, usize) {
        let image = TestInput::frame(window).expect("a frame");
        let pixmap = image.peek_pixels().expect("raster pixels");
        (pixmap.bytes().unwrap().to_vec(), pixmap.row_bytes())
    }

    #[test]
    fn shows_a_soft_shadow() {
        let window = Window::new();
        window.set_background_color(Some(ColorRecipe::Fixed(Color::TRANSPARENT)));
        let content = Container::new();
        let shadow = BlurredCopy::new(6.0, 0.5);
        content.core().add_child(shadow.clone());
        shadow.core().set_geometry(RectF::new(20.0, 20.0, 40.0, 32.0));
        let inner = shadow.set_content(Container::new());
        let block = new_view(|core| Block { core });
        inner.core().add_child(block.clone());
        block.core().set_geometry(RectF::new(16.0, 16.0, 8.0, 8.0));
        shadow.core().set_opacity(0.25);
        window.set_content_view(content);
        window.resize(SizeF::new(100.0, 80.0));
        let (pixels, stride) = frame(&window);
        let alpha = |x: usize, y: usize| pixels[y * stride + x * 4 + 3];
        // Soft: weaker in the middle than the block, reaching past it.
        assert!(alpha(40, 40) > 0);
        assert!(alpha(40, 40) < 64);
        assert!(alpha(46, 40) > 0);
        assert_eq!(alpha(5, 5), 0);
    }

    // A shadow's text lays out as the window's text does, and follows the
    // text: changed, it is the shadow a label of that text gets.
    #[test]
    fn text_follows_the_window() {
        struct Shadowed {
            window: Window,
            visible: Rc<Label>,
            shadow: Rc<BlurredCopy>,
            copy: Rc<Label>,
        }
        let shadowed = |text: &str| {
            let window = Window::new();
            let content = Container::new();
            let visible = Label::new(text);
            content.core().add_child(visible.clone());
            visible.core().set_geometry(RectF::new(10.0, 4.0, 200.0, 20.0));
            let shadow = BlurredCopy::new(6.0, 0.5);
            content.core().add_child(shadow.clone());
            shadow.core().set_geometry(RectF::new(10.0, 4.0, 200.0, 20.0));
            let inner = shadow.set_content(Container::new());
            let copy = Label::new(text);
            copy.set_color(Some(ColorRecipe::Fixed(Color::rgb(0x000000))));
            inner.core().add_child(copy.clone());
            copy.core().set_geometry(RectF::new(0.0, 0.0, 200.0, 20.0));
            window.set_content_view(content);
            TestInput::set_scale(&window, 1.5);
            window.resize(SizeF::new(220.0, 28.0));
            Shadowed { window, visible, shadow, copy }
        };
        let changed = shadowed("Fri Oct 16 9:43 PM");
        frame(&changed.window);
        assert_eq!(changed.copy.size_hint().width, changed.visible.size_hint().width);

        changed.visible.set_text("Fri Oct 16 9:48 PM");
        changed.copy.set_text("Fri Oct 16 9:48 PM");
        changed.shadow.content_changed();
        let after = frame(&changed.window);

        let fresh = shadowed("Fri Oct 16 9:48 PM");
        assert!(after == frame(&fresh.window));
    }
}
