// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! An icon on a round plate that shows while hovered or pressed: one of the
//! toolkit's glyphs, tinted, or a theme icon or file drawn as it is. The
//! plate keeps the icon's device pixel parity, so both share a centre
//! wherever the button lands.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::colors::{ColorId, ColorProvider};
use crate::event::{MouseButton, PointerEvent};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::icon::{IconLoader, ThemeIcon};
use crate::painter::{Corners, Painter};
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

pub struct RoundImageButton {
    core: ViewCore,
    icon_name: RefCell<String>,
    source: RefCell<String>,
    size: Cell<f64>,
    icon_margins: Cell<f64>,
    icon_size: Cell<f64>,
    icon_offset: Cell<PointF>,
    icon_color: Cell<Option<Color>>,
    background_color: Cell<Option<Color>>,
    hovered_color: Cell<Option<Color>>,
    pressed_color: Cell<Option<Color>>,
    icon_opacity: Cell<Option<f64>>,
    highlighted: Cell<bool>,
    checked: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    image: Rc<ThemeIcon>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl RoundImageButton {
    /// One of the toolkit's glyphs, tinted with the icon colour, on a button
    /// `size` square (32 as a rule).
    pub fn new(icon_name: &str, size: f64) -> Rc<RoundImageButton> {
        let image = ThemeIcon::new("", size);
        image.core().set_visible(false);
        let button = new_view(|core| RoundImageButton {
            core,
            icon_name: RefCell::new(icon_name.to_owned()),
            source: RefCell::new(String::new()),
            size: Cell::new(size),
            icon_margins: Cell::new(0.0),
            icon_size: Cell::new(0.0),
            icon_offset: Cell::new(PointF::default()),
            icon_color: Cell::new(None),
            background_color: Cell::new(None),
            hovered_color: Cell::new(None),
            pressed_color: Cell::new(None),
            icon_opacity: Cell::new(None),
            highlighted: Cell::new(false),
            checked: Cell::new(false),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            image: image.clone(),
            on_clicked: RefCell::new(None),
        });
        button.core.add_child(image.as_view());
        button
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    fn changed(&self) {
        self.core.request_layout();
        self.core.request_paint();
    }

    /// The button's width and height.
    pub fn set_button_size(&self, size: f64) {
        if self.size.replace(size) != size {
            self.changed();
        }
    }

    pub fn button_size(&self) -> f64 {
        self.size.get()
    }

    /// Around the icon; the icon is the button less these unless sized.
    pub fn set_icon_margins(&self, margins: f64) {
        if self.icon_margins.replace(margins) != margins {
            self.changed();
        }
    }

    /// The size the icon is drawn at; 0 follows the button and the margins.
    pub fn set_icon_size(&self, size: f64) {
        if self.icon_size.replace(size) != size {
            self.changed();
        }
    }

    /// In whole logical pixels.
    pub fn icon_size(&self) -> f64 {
        let size = self.icon_size.get();
        if size > 0.0 { size.round() } else { (self.size.get() - self.icon_margins.get() * 2.0).round() }
    }

    pub fn set_icon_offset(&self, offset: PointF) {
        if self.icon_offset.replace(offset) != offset {
            self.changed();
        }
    }

    pub fn set_icon_name(&self, name: &str) {
        *self.icon_name.borrow_mut() = name.to_owned();
        self.update_icon();
        self.core.request_paint();
    }

    pub fn icon_name(&self) -> String {
        self.icon_name.borrow().clone()
    }

    /// A theme icon name or a file, drawn untinted, when no glyph is set.
    pub fn set_source(&self, source: &str) {
        *self.source.borrow_mut() = source.to_owned();
        self.update_icon();
    }

    pub fn source(&self) -> String {
        self.source.borrow().clone()
    }

    /// The glyph's colour; unset follows the theme's text.
    pub fn set_icon_color(&self, color: Option<Color>) {
        self.icon_color.set(color);
        self.core.request_paint();
    }

    /// The plate at rest, transparent unless set.
    pub fn set_background_color(&self, color: Option<Color>) {
        self.background_color.set(color);
        self.core.request_paint();
    }

    /// Unset, the text colour at 0.11 (0.12 dark).
    pub fn set_hovered_color(&self, color: Option<Color>) {
        self.hovered_color.set(color);
        self.core.request_paint();
    }

    /// Unset, the text colour at 0.21 (0.06 dark).
    pub fn set_pressed_color(&self, color: Option<Color>) {
        self.pressed_color.set(color);
        self.core.request_paint();
    }

    /// The hovered plate without the pointer, as for a drop target.
    pub fn set_highlighted(&self, highlighted: bool) {
        if self.highlighted.replace(highlighted) != highlighted {
            self.core.request_paint();
        }
    }

    pub fn is_highlighted(&self) -> bool {
        self.highlighted.get()
    }

    /// The pressed plate while set, as while the button's menu is open.
    pub fn set_checked(&self, checked: bool) {
        if self.checked.replace(checked) != checked {
            self.core.request_paint();
        }
    }

    pub fn is_checked(&self) -> bool {
        self.checked.get()
    }

    /// Unset, 1 enabled and 0.35 disabled.
    pub fn set_icon_opacity(&self, opacity: Option<f64>) {
        self.icon_opacity.set(opacity);
        self.update_icon();
        self.core.request_paint();
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    fn shown_icon_opacity(&self) -> f64 {
        self.icon_opacity.get().unwrap_or(if self.core.is_enabled() { 1.0 } else { 0.35 })
    }

    // The icon's top left in the button, on whole logical pixels.
    fn icon_position(&self) -> PointF {
        let bounds = self.core.local_rect();
        let icon = self.icon_size();
        let offset = self.icon_offset.get();
        PointF::new(((bounds.width - icon) / 2.0 + offset.x).round(), ((bounds.height - icon) / 2.0 + offset.y).round())
    }

    fn update_icon(&self) {
        let source = self.source.borrow().clone();
        self.image.set_icon_name(&source);
        self.image.core().set_visible(self.icon_name.borrow().is_empty() && !source.is_empty());
        self.image.core().set_opacity(self.shown_icon_opacity());
    }
}

impl View for RoundImageButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size.get(), self.size.get())
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let icon = self.icon_size();
        let position = self.icon_position();
        self.image.set_size(icon);
        self.image.core().set_geometry(RectF::new(position.x, position.y, icon, icon));
    }

    fn paint(&self, painter: &mut Painter) {
        let bounds = self.core.local_rect();
        let icon = self.icon_size();
        let position = self.icon_position();
        let ratio = painter.scale();
        let colors = ColorProvider::current();

        let mut plate = self.background_color.get().unwrap_or(Color::TRANSPARENT);
        if !self.core.is_enabled() {
            plate = Color::TRANSPARENT;
        } else if self.pressed.get() || self.checked.get() {
            plate = self.pressed_color.get().unwrap_or_else(|| colors.get(ColorId::ROUND_BUTTON_PRESSED));
        } else if self.hovered.get() || self.highlighted.get() {
            plate = self.hovered_color.get().unwrap_or_else(|| colors.get(ColorId::ROUND_BUTTON_HOVERED));
        }

        if plate.a > 0 {
            // Whole device pixels of the icon's parity, so the snapped plate
            // and the snapped icon share a centre wherever the button lands.
            let icon_pixels = (icon * ratio).round() as i32;
            let plate_length = |length: f64| {
                let mut pixels = (length * ratio).round() as i32;
                if (pixels - icon_pixels) % 2 != 0 {
                    pixels -= 1;
                }
                f64::from(pixels) / ratio
            };
            let margin = (self.size.get() * 0.1).round();
            let width = plate_length(bounds.width - margin * 2.0);
            let height = plate_length(bounds.height - margin * 2.0);
            painter.fill_rounded_rect(
                RectF::new(position.x + (icon - width) / 2.0, position.y + (icon - height) / 2.0, width, height),
                width.min(height) / 2.0,
                plate,
                Corners::Circular,
            );
        }

        let name = self.icon_name.borrow().clone();
        if name.is_empty() {
            return;
        }
        // A glyph keeps its colour in every state, faded rather than greyed
        // when disabled.
        let side = ((icon * ratio).round() as i32).max(1);
        let extent = f64::from(side) / ratio;
        let rect = painter.snapped_rect(RectF::new(
            position.x + (icon - extent) / 2.0,
            position.y + (icon - extent) / 2.0,
            extent,
            extent,
        ));
        let color = self.icon_color.get().unwrap_or_else(|| Theme::with(|theme| theme.text));
        let Some(image) = IconLoader::with(|loader| loader.glyph(&name, rect.width, color, ratio)) else { return };
        painter.save();
        painter.multiply_opacity(self.shown_icon_opacity());
        painter.draw_image_at(&image, rect.x, rect.y);
        painter.restore();
    }

    fn enabled_changed(&self) {
        self.update_icon();
        self.core.request_paint();
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.core.request_paint();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.core.request_paint();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        self.core.request_paint();
        if self.core.local_rect().contains(event.position) {
            let handler = self.on_clicked.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::test_input::TestInput;
    use crate::view::Container;
    use crate::window::Window;
    use skia_safe as sk;

    struct Fixture {
        window: Window,
        button: Rc<RoundImageButton>,
    }

    impl Fixture {
        // The button at a fixed place in a white window of 120 by 80.
        fn new(rect: RectF, scale: f64, glyph: &str) -> Fixture {
            let place = Container::new();
            let button = RoundImageButton::new(glyph, rect.width);
            place.core().add_child(button.as_view());
            let placed = button.clone();
            place.set_layout(move |_| placed.core().set_geometry(rect));
            let window = Window::new();
            window.resize(SizeF::new(120.0, 80.0));
            window.set_background_color(Some(Color::rgb(0xFFFFFF).into()));
            window.set_content_view(place.as_view());
            TestInput::configure(&window, 0, 0, TestInput::active_states());
            TestInput::set_scale(&window, scale);
            TestInput::layout(&window);
            Fixture { window, button }
        }

        fn grab(&self) -> sk::Image {
            TestInput::grab(&self.window, self.window.scale())
        }

        fn pixel(image: &sk::Image, x: i32, y: i32) -> Color {
            let color = image.peek_pixels().unwrap().get_color((x, y));
            Color::new(color.r(), color.g(), color.b(), color.a())
        }

        // The device pixels that differ from the white background.
        fn inked(&self) -> Rect {
            let image = self.grab();
            let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for y in 0..image.height() {
                for x in 0..image.width() {
                    if Self::pixel(&image, x, y) == Color::rgb(0xFFFFFF) {
                        continue;
                    }
                    left = left.min(x);
                    top = top.min(y);
                    right = right.max(x + 1);
                    bottom = bottom.max(y + 1);
                }
            }
            if left > right { Rect::default() } else { Rect::new(left, top, right - left, bottom - top) }
        }
    }

    #[test]
    fn clicks_on_release_inside() {
        let f = Fixture::new(RectF::new(10.0, 10.0, 24.0, 24.0), 1.0, "");
        let clicks = Rc::new(Cell::new(0));
        let count = clicks.clone();
        f.button.set_on_clicked(move || count.set(count.get() + 1));
        TestInput::click(&f.window, PointF::new(22.0, 22.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
        TestInput::press(&f.window, PointF::new(22.0, 22.0), MouseButton::Left);
        assert!(f.button.is_pressed());
        TestInput::move_pointer(&f.window, PointF::new(80.0, 60.0));
        TestInput::release(&f.window, PointF::new(80.0, 60.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
        assert!(!f.button.is_pressed());
        f.button.core().set_enabled(false);
        TestInput::click(&f.window, PointF::new(22.0, 22.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
    }

    #[test]
    fn icon_size_follows_the_button_and_margins() {
        let button = RoundImageButton::new("chevron-left", 24.0);
        assert_eq!(button.icon_size(), 24.0);
        assert_eq!(button.size_hint(), SizeF::new(24.0, 24.0));
        button.set_icon_margins(4.3);
        assert_eq!(button.icon_size(), 15.0);
        button.set_icon_size(16.0);
        assert_eq!(button.icon_size(), 16.0);
    }

    // Hovered, pressed, checked or highlighted, never disabled, in the text
    // colour at its alphas over the white window.
    #[test]
    fn plate_follows_the_state() {
        let f = Fixture::new(RectF::new(10.0, 10.0, 24.0, 24.0), 1.0, "");
        f.button.set_icon_size(16.0);
        let theme = Theme::current();
        let plate = || Fixture::pixel(&f.grab(), 22, 22);
        let over = |alpha: f64| {
            let mix = |c: u8| (f64::from(c) * alpha + 255.0 * (1.0 - alpha)).round() as u8;
            Color::new(mix(theme.text.r), mix(theme.text.g), mix(theme.text.b), 255)
        };
        let near = |a: Color, b: Color| {
            (i32::from(a.r) - i32::from(b.r)).abs() <= 1
                && (i32::from(a.g) - i32::from(b.g)).abs() <= 1
                && (i32::from(a.b) - i32::from(b.b)).abs() <= 1
        };
        assert!(!theme.dark_mode);
        assert_eq!(plate(), Color::rgb(0xFFFFFF));
        TestInput::move_pointer(&f.window, PointF::new(22.0, 22.0));
        assert!(near(plate(), over(0.11)));
        TestInput::press(&f.window, PointF::new(22.0, 22.0), MouseButton::Left);
        assert!(near(plate(), over(0.21)));
        TestInput::release(&f.window, PointF::new(22.0, 22.0), MouseButton::Left);
        TestInput::leave_pointer(&f.window);
        assert_eq!(plate(), Color::rgb(0xFFFFFF));
        f.button.set_highlighted(true);
        assert!(near(plate(), over(0.11)));
        f.button.set_checked(true);
        assert!(near(plate(), over(0.21)));
        f.button.core().set_enabled(false);
        assert_eq!(plate(), Color::rgb(0xFFFFFF));
    }

    // Inset a tenth of the button, keeping the icon's device pixel parity:
    // at 125 % a 24 button with a 16 icon (20 px) gets 24 px, not 25.
    #[test]
    fn plate_keeps_the_icons_parity() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let f = Fixture::new(RectF::new(10.5, 11.0, 24.0, 24.0), scale, "");
            f.button.set_icon_size(16.0);
            f.button.set_highlighted(true);
            let plate = f.inked();
            let icon = (16.0 * scale).round() as i32;
            let mut expected = (20.0 * scale).round() as i32;
            if (expected - icon) % 2 != 0 {
                expected -= 1;
            }
            assert_eq!(plate.width, expected, "{scale}");
            assert_eq!(plate.height, expected, "{scale}");
            let icon_left = ((10.5 + 4.0) * scale - 1e-9).ceil() as i32;
            let icon_top = ((11.0 + 4.0) * scale - 1e-9).ceil() as i32;
            assert_eq!(plate.x * 2 + plate.width, icon_left * 2 + icon, "{scale}");
            assert_eq!(plate.y * 2 + plate.height, icon_top * 2 + icon, "{scale}");
        }
    }

    // A glyph keeps its colour when disabled and fades to 0.35.
    #[test]
    fn disabled_glyph_fades() {
        let f = Fixture::new(RectF::new(10.0, 10.0, 24.0, 24.0), 1.0, "chevron-left");
        f.button.set_icon_size(16.0);
        f.button.set_icon_color(Some(Color::rgb(0x000000)));
        let darkest = || {
            let image = f.grab();
            let mut value = 255;
            for y in 0..image.height() {
                for x in 0..image.width() {
                    value = value.min(i32::from(Fixture::pixel(&image, x, y).r));
                }
            }
            value
        };
        assert!(darkest() < 40);
        f.button.core().set_enabled(false);
        let faded = darkest();
        assert!((f64::from(faded) - 255.0 * 0.65).abs() <= 25.0, "{faded}");
    }
}
