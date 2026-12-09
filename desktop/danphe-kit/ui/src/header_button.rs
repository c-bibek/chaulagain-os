// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A title bar button: window button artwork, or one of the toolkit's
//! glyphs, on a round plate that shows on hover, dimmed while the window is
//! inactive.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::colors::{ColorId, ColorProvider};
use crate::event::{MouseButton, PointerEvent};
use crate::geometry::{Color, Rect, RectF, SizeF};
use crate::icon::IconLoader;
use crate::painter::{Corners, Painter};
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};
use crate::window_controls::{self, Artwork};

// The artwork is drawn on a 24-pixel grid; any other size would be soft.
const ARTWORK: f64 = 24.0;

/// The plate's alpha over the header tint, hovered and pressed.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PlateAlphas {
    pub hovered: f64,
    pub pressed: f64,
}

// A window control's artwork by its name.
fn control_artwork(name: &str) -> Artwork {
    match name {
        "minimize" => Artwork::Minimize,
        "maximize" => Artwork::Maximize,
        "restore" => Artwork::Restore,
        "dialog-close" => Artwork::DialogClose,
        _ => Artwork::Close,
    }
}

pub struct HeaderButton {
    core: ViewCore,
    artwork: RefCell<String>,
    glyph: RefCell<String>,
    glyph_size: Cell<f64>,
    size: f64,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    checked: Cell<bool>,
    highlighted: Cell<bool>,
    window_control: Cell<bool>,
    group_hovered: Cell<bool>,
    segment: Cell<bool>,
    glyph_color: Cell<Option<Color>>,
    light: Cell<PlateAlphas>,
    dark: Cell<PlateAlphas>,
    // Picks the glyph or colour from the window's state as it paints, as a
    // button made for one purpose does.
    before_paint: RefCell<Option<Rc<dyn Fn(&HeaderButton)>>>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl HeaderButton {
    /// An artwork such as "close", "minimize", "maximize", "restore", "add"
    /// or "menu", `size` logical pixels square.
    pub fn new(artwork: &str, size: f64) -> Rc<HeaderButton> {
        new_view(|core| {
            core.set_moves_window(true);
            HeaderButton {
                core,
                artwork: RefCell::new(artwork.to_owned()),
                glyph: RefCell::new(String::new()),
                glyph_size: Cell::new(16.0),
                size,
                hovered: Cell::new(false),
                pressed: Cell::new(false),
                checked: Cell::new(false),
                highlighted: Cell::new(false),
                window_control: Cell::new(false),
                group_hovered: Cell::new(false),
                segment: Cell::new(false),
                glyph_color: Cell::new(None),
                light: Cell::new(PlateAlphas { hovered: 0.11, pressed: 0.21 }),
                dark: Cell::new(PlateAlphas { hovered: 0.12, pressed: 0.06 }),
                before_paint: RefCell::new(None),
                on_clicked: RefCell::new(None),
            }
        })
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_artwork(&self, artwork: &str) {
        *self.artwork.borrow_mut() = artwork.to_owned();
        self.core.request_paint();
    }

    pub fn artwork(&self) -> String {
        self.artwork.borrow().clone()
    }

    /// One of the toolkit's glyphs instead of window artwork, such as
    /// "chevron-left", `size` logical pixels square.
    pub fn set_glyph(&self, name: &str, size: f64) {
        *self.glyph.borrow_mut() = name.to_owned();
        self.glyph_size.set(size);
        self.core.request_paint();
    }

    pub fn glyph(&self) -> String {
        self.glyph.borrow().clone()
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

    /// The hovered plate without the pointer, as for a drop target.
    pub fn set_highlighted(&self, highlighted: bool) {
        if self.highlighted.replace(highlighted) != highlighted {
            self.core.request_paint();
        }
    }

    /// 0.11/0.21 in light and 0.12/0.06 in dark unless set.
    pub fn set_plate_alphas(&self, light: PlateAlphas, dark: PlateAlphas) {
        self.light.set(light);
        self.dark.set(dark);
        self.core.request_paint();
    }

    /// The glyph or artwork in this colour instead of the header mode's
    /// tint; the plates keep the tint.
    pub fn set_glyph_color(&self, color: Option<Color>) {
        if self.glyph_color.replace(color) != color {
            self.core.request_paint();
        }
    }

    pub fn glyph_color(&self) -> Option<Color> {
        self.glyph_color.get()
    }

    /// A window control, drawn by window_controls in the theme's style.
    pub fn set_window_control(&self, window_control: bool) {
        if self.window_control.replace(window_control) != window_control {
            self.core.request_paint();
        }
    }

    /// The group's hover, set by the owner of the neighbouring controls;
    /// only coloured controls light up with their row.
    pub fn set_group_hovered(&self, hovered: bool) {
        if self.group_hovered.replace(hovered) != hovered {
            self.core.request_paint();
        }
    }

    /// One square of the plate its parent paints: shaded under the pointer
    /// within the plate's round ends, its glyph in the window controls' ink.
    pub fn set_segment(&self, segment: bool) {
        if self.segment.replace(segment) != segment {
            self.core.request_paint();
        }
    }

    /// Runs before each paint, for a button that picks its glyph or its
    /// colour from the theme or the window as it is drawn.
    pub fn set_before_paint(&self, update: impl Fn(&HeaderButton) + 'static) {
        *self.before_paint.borrow_mut() = Some(Rc::new(update));
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered.get()
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    // The header's mode, which a window may set apart from the theme.
    fn dark_mode(&self) -> bool {
        match self.core.window() {
            Some(window) => window.header_dark_mode(),
            None => Theme::with(|theme| theme.dark_mode),
        }
    }

    fn active(&self) -> bool {
        self.core.window().is_some_and(|window| window.is_active())
    }

    fn paint_window_control(&self, painter: &mut Painter) {
        let colored = Theme::with(|theme| theme.colored_window_controls);
        let state = window_controls::State {
            artwork: control_artwork(&self.artwork.borrow()),
            colored,
            dark: self.dark_mode(),
            active: self.active(),
            enabled: self.core.is_enabled(),
            hovered: self.hovered.get() || (colored && self.group_hovered.get()),
            pressed: self.pressed.get() || self.checked.get(),
        };
        window_controls::paint(painter, self.core.local_rect(), &state);
    }

    fn paint_segment(&self, painter: &mut Painter) {
        let dark = self.dark_mode();
        let pressed = self.pressed.get() || self.checked.get();
        let parent = self.core.parent();
        if let (true, true, Some(parent)) =
            (self.core.is_enabled(), pressed || self.hovered.get() || self.highlighted.get(), parent)
        {
            let group = parent.core().local_rect();
            let geometry = self.core.geometry();
            let plate = RectF::new(group.x - geometry.x, group.y - geometry.y, group.width, group.height);
            painter.save();
            painter.clip_rounded_rect(plate, plate.height / 2.0, Corners::Circular);
            let overlay = if dark { Color::rgb(0xFFFFFF) } else { Color::rgb(0x000000) };
            painter.fill_rect(self.core.local_rect(), overlay.with_alpha(if pressed { 0.08 } else { 0.04 }));
            painter.restore();
        }
        let glyph = self.glyph.borrow().clone();
        if glyph.is_empty() {
            return;
        }
        let bounds = self.core.local_rect();
        let size = self.glyph_size.get();
        let icon = painter.snapped_rect(RectF::new(
            ((bounds.width - size) / 2.0).round(),
            ((bounds.height - size) / 2.0).round(),
            size,
            size,
        ));
        let ink = window_controls::ink_color(dark, self.active() || self.hovered.get());
        let image = IconLoader::with(|loader| loader.glyph(&glyph, icon.width, ink, 1.0));
        painter.save();
        painter.multiply_opacity(if self.core.is_enabled() { 1.0 } else { 0.35 });
        if let Some(image) = image {
            painter.draw_image_at(&image, icon.x, icon.y);
        }
        painter.restore();
    }
}

impl View for HeaderButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size, self.size)
    }

    fn visual_rect(&self) -> RectF {
        if !self.window_control.get() {
            return self.core.local_rect();
        }
        let mut state = window_controls::State::new(control_artwork(&self.artwork.borrow()));
        state.colored = Theme::with(|theme| theme.colored_window_controls);
        window_controls::visual_rect(self.core.local_rect(), &state)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        let update = self.before_paint.borrow().clone();
        if let Some(update) = update {
            update(self);
        }
        if self.window_control.get() {
            self.paint_window_control(painter);
            return;
        }
        if self.segment.get() {
            self.paint_segment(painter);
            return;
        }
        let dark = self.dark_mode();
        let tint = ColorProvider::for_mode(dark).get(ColorId::HEADER_BUTTON_TINT);
        let box_rect = painter.device_rect(self.core.local_rect());
        // The icon at whole logical pixels in the button, then snapped onto
        // the device grid as icons snap.
        let glyph = self.glyph.borrow().clone();
        let icon_size = if glyph.is_empty() { ARTWORK } else { self.glyph_size.get() };
        let bounds = self.core.local_rect();
        let icon = painter.snapped_rect(RectF::new(
            ((bounds.width - icon_size) / 2.0).round(),
            ((bounds.height - icon_size) / 2.0).round(),
            icon_size,
            icon_size,
        ));

        // The plate keeps the icon's parity, so both stay centred on the
        // same pixel.
        let pressed = self.pressed.get() || self.checked.get();
        if self.core.is_enabled() && (pressed || self.hovered.get() || self.highlighted.get()) {
            let alphas = if dark { self.dark.get() } else { self.light.get() };
            let alpha = if pressed { alphas.pressed } else { alphas.hovered };
            let margin = (self.size * 0.1 * painter.scale()).round() as i32;
            let mut plate = box_rect.width.min(box_rect.height) - 2 * margin;
            if (plate - icon.width) % 2 != 0 {
                plate -= 1;
            }
            painter.fill_device_rounded_rect(
                Rect::new(icon.x + (icon.width - plate) / 2, icon.y + (icon.height - plate) / 2, plate, plate),
                f64::from(plate) / 2.0,
                tint.with_alpha(alpha),
            );
        }

        let artwork = self.artwork.borrow().clone();
        if artwork.is_empty() && glyph.is_empty() {
            return;
        }
        let opacity = if !self.core.is_enabled() {
            0.35
        } else if self.active() {
            1.0
        } else {
            0.6
        };
        let ink = self.glyph_color.get().unwrap_or(tint);
        let name = if glyph.is_empty() { format!("window-{artwork}") } else { glyph };
        let image = IconLoader::with(|loader| loader.glyph(&name, icon.width, ink, 1.0));
        painter.save();
        painter.multiply_opacity(opacity);
        if let Some(image) = image {
            painter.draw_image_at(&image, icon.x, icon.y);
        }
        painter.restore();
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
        if !self.core.local_rect().contains(event.position) {
            return;
        }
        let handler = self.on_clicked.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_input::TestInput;
    use crate::view::ViewRc;
    use crate::window::Window;
    use crate::geometry::PointF;

    #[test]
    fn a_release_over_it_clicks() {
        let window = Window::new();
        let button = HeaderButton::new("", 24.0);
        button.set_glyph("stop", 16.0);
        window.set_content_view(button.as_view());
        window.resize(SizeF::new(24.0, 24.0));
        let clicks = Rc::new(Cell::new(0));
        let count = clicks.clone();
        button.set_on_clicked(move || count.set(count.get() + 1));
        TestInput::click(&window, PointF::new(12.0, 12.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
        TestInput::press(&window, PointF::new(12.0, 12.0), MouseButton::Left);
        assert!(button.is_pressed());
        TestInput::release(&window, PointF::new(40.0, 12.0), MouseButton::Left);
        assert_eq!(clicks.get(), 1);
        assert!(button.core().moves_window());
    }

    #[test]
    fn the_plate_keeps_the_icons_parity() {
        // At 125 % a 24 button's box is 30 pixels and its 16 glyph 20: the
        // plate, 30 less 2 * 3, keeps the glyph's even parity.
        let window = Window::new();
        let button = HeaderButton::new("", 24.0);
        button.set_glyph("stop", 16.0);
        window.set_content_view(button.as_view());
        window.resize(SizeF::new(24.0, 24.0));
        TestInput::enter_pointer(&window, PointF::new(12.0, 12.0));
        assert!(button.is_hovered());
        let image = TestInput::grab(&window, 1.25);
        let pixmap = image.peek_pixels().expect("pixels");
        let background = pixmap.get_color((0, 0));
        // The plate's first and last full rows: 3 and 26.
        assert_ne!(pixmap.get_color((15, 3)), background);
        assert_eq!(pixmap.get_color((15, 2)), background);
        assert_ne!(pixmap.get_color((15, 26)), background);
        assert_eq!(pixmap.get_color((15, 27)), background);
    }
}
