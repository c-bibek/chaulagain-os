// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The keypad: four columns and five rows of round keys, as large as the
//! width or the height allows, centred. Each key is a round plate lit at
//! its top and bottom edge, with a label or a glyph.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_calculator_engine::Calculator;
use danphe_ui::colors::{ColorId, ColorProvider};
use danphe_ui::event::{MouseButton, PointerEvent};
use danphe_ui::icon::Icon;
use danphe_ui::label::Label;
use danphe_ui::painter::Corners;
use danphe_ui::path::{GradientStop, LinearGradient};
use danphe_ui::text::TextAlignment;
use danphe_ui::{Painter, PointF, RectF, View, ViewCore, new_view};

use crate::colors;

const COLUMNS: usize = 4;
const ROWS: usize = 5;
// The gap between keys and the margin around them, as shares of a key's diameter.
const KEY_SPACING: f64 = 31.0 / 216.0;
const KEYPAD_MARGIN: f64 = 58.0 / 216.0;
const RIM_WIDTH: f64 = 4.0 / 216.0;

/// What the clear key sends.
pub const CLEAR: &str = Calculator::CLEAR;
/// What the backspace key sends.
pub const BACKSPACE: &str = Calculator::BACKSPACE;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Digit,
    /// AC, %, backspace and the operators, a shade darker.
    Operator,
    /// The = key.
    Accent,
}

// Each key: what it sends, its label or glyph, its kind.
const KEYS: [(&str, Option<&str>, Option<&str>, Kind); 20] = [
    (CLEAR, Some("AC"), None, Kind::Operator),
    ("%", Some("%"), None, Kind::Operator),
    (BACKSPACE, None, Some("backspace"), Kind::Operator),
    ("÷", None, Some("divide"), Kind::Operator),
    ("7", Some("7"), None, Kind::Digit),
    ("8", Some("8"), None, Kind::Digit),
    ("9", Some("9"), None, Kind::Digit),
    ("×", None, Some("multiply"), Kind::Operator),
    ("4", Some("4"), None, Kind::Digit),
    ("5", Some("5"), None, Kind::Digit),
    ("6", Some("6"), None, Kind::Digit),
    ("−", None, Some("minus"), Kind::Operator),
    ("1", Some("1"), None, Kind::Digit),
    ("2", Some("2"), None, Kind::Digit),
    ("3", Some("3"), None, Kind::Digit),
    ("+", None, Some("plus"), Kind::Operator),
    ("00", Some("00"), None, Kind::Digit),
    ("0", Some("0"), None, Kind::Digit),
    (".", Some("."), None, Kind::Digit),
    ("=", None, Some("equals"), Kind::Accent),
];

// The accent shows only while the window is active, as the window controls' colours do.
fn window_active(view: &dyn View) -> bool {
    view.core().window().is_none_or(|window| window.is_active())
}

fn diameter_for_width(width: f64) -> f64 {
    width / (COLUMNS as f64 + (COLUMNS as f64 - 1.0) * KEY_SPACING + 2.0 * KEYPAD_MARGIN)
}

fn diameter_for_height(height: f64) -> f64 {
    height / (ROWS as f64 + (ROWS as f64 - 1.0) * KEY_SPACING + 2.0 * KEYPAD_MARGIN)
}

pub struct KeypadButton {
    core: ViewCore,
    kind: Kind,
    label: Option<Rc<Label>>,
    icon: Option<Rc<Icon>>,
    // The glyph's size as a share of the key's.
    glyph_scale: f64,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    key_down: Cell<bool>,
    clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl KeypadButton {
    fn new(text: Option<&str>, kind: Kind, glyph: Option<&str>) -> Rc<KeypadButton> {
        let ink = if kind == Kind::Accent { ColorId::HIGHLIGHTED_TEXT } else { ColorId::TEXT };
        let (label, icon, glyph_scale) = match glyph {
            Some(glyph) => {
                let icon = Icon::new(glyph, 0.0);
                icon.set_color(Some(ink.into()));
                (None, Some(icon), if glyph == "backspace" { 0.38 } else { 0.29 })
            }
            None => {
                let label = Label::new(text.unwrap_or_default());
                label.set_text_alignment(TextAlignment::Center);
                label.set_vertically_centered(true);
                label.set_color(Some(ink.into()));
                (Some(label), None, 0.29)
            }
        };
        let button = new_view(|core| KeypadButton {
            core,
            kind,
            label: label.clone(),
            icon: icon.clone(),
            glyph_scale,
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            key_down: Cell::new(false),
            clicked: RefCell::new(None),
        });
        if let Some(label) = label {
            button.core.add_child(label);
        }
        if let Some(icon) = icon {
            button.core.add_child(icon);
        }
        button
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get() || self.key_down.get()
    }

    /// Shown pressed while a keyboard key holds it down.
    pub fn set_key_down(&self, down: bool) {
        if self.key_down.replace(down) != down {
            self.core.request_paint();
        }
    }

    pub fn set_text(&self, text: &str) {
        if let Some(label) = &self.label {
            label.set_text(text);
        }
    }

    pub fn text(&self) -> String {
        self.label.as_ref().map(|label| label.text()).unwrap_or_default()
    }

    fn set_on_clicked(&self, clicked: impl Fn() + 'static) {
        *self.clicked.borrow_mut() = Some(Rc::new(clicked));
    }
}

impl View for KeypadButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        if let Some(label) = &self.label {
            label.set_font_size((geometry.height * 0.36).round());
            label.core().set_geometry(self.core.local_rect());
        }
        if let Some(icon) = &self.icon {
            let size = geometry.height * self.glyph_scale;
            icon.set_size(size);
            icon.core().set_geometry(RectF::new((geometry.width - size) / 2.0, (geometry.height - size) / 2.0, size, size));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let pressed = self.is_pressed();
        let hovered = self.hovered.get();
        let (base, rim) = match self.kind {
            Kind::Digit => (
                if pressed { colors::KEY_PRESSED } else if hovered { colors::KEY_HOVERED } else { colors::KEY },
                colors::KEY_RIM,
            ),
            Kind::Operator => (
                if pressed {
                    colors::OPERATOR_KEY_PRESSED
                } else if hovered {
                    colors::OPERATOR_KEY_HOVERED
                } else {
                    colors::OPERATOR_KEY
                },
                colors::OPERATOR_KEY_RIM,
            ),
            Kind::Accent if !window_active(self) => (colors::INACTIVE_ACCENT_KEY, colors::INACTIVE_ACCENT_KEY_RIM),
            Kind::Accent => (
                if pressed {
                    colors::ACCENT_KEY_PRESSED
                } else if hovered {
                    colors::ACCENT_KEY_HOVERED
                } else {
                    colors::ACCENT_KEY
                },
                colors::ACCENT_KEY_RIM,
            ),
        };
        // A square of whole device pixels, so the plate comes out round.
        let scale = painter.scale();
        let device = painter.snapped_rect(self.core.local_rect());
        let offset = painter.offset();
        let plate = RectF::new(
            device.x as f64 / scale - offset.x,
            device.y as f64 / scale - offset.y,
            device.width as f64 / scale,
            device.height as f64 / scale,
        );
        // The rim shows at the top and the bottom and fades out towards the sides.
        let provider = ColorProvider::current();
        let (fill, edge) = (provider.get(base), provider.get(rim));
        let stop = |position: f64, color| GradientStop { position, color };
        let gradient = LinearGradient {
            start: PointF::new(plate.x, plate.y),
            end: PointF::new(plate.x, plate.bottom()),
            stops: vec![stop(0.0, edge), stop(0.3, fill), stop(0.7, fill), stop(1.0, edge)],
        };
        painter.fill_rounded_rect_with_gradient(plate, plate.width / 2.0, &gradient, Corners::Circular);
        let inset = (plate.width * RIM_WIDTH * scale).round().max(1.0) / scale;
        painter.fill_ellipse(plate.adjusted(inset, inset, -inset, -inset), fill);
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
        let clicked = self.clicked.borrow().clone();
        if let (true, Some(clicked)) = (self.core.local_rect().contains(event.position), clicked) {
            clicked();
        }
    }
}

pub struct Keypad {
    core: ViewCore,
    buttons: Vec<(String, Rc<KeypadButton>)>,
    pressed: RefCell<Option<Rc<dyn Fn(&str)>>>,
}

impl Keypad {
    pub fn new() -> Rc<Keypad> {
        let buttons: Vec<(String, Rc<KeypadButton>)> = KEYS
            .iter()
            .map(|(key, label, glyph, kind)| {
                let button = KeypadButton::new(*label, *kind, *glyph);
                button.core.set_name(&format!("key:{key}"));
                ((*key).to_owned(), button)
            })
            .collect();
        let keypad = new_view(|core| Keypad { core, buttons, pressed: RefCell::new(None) });
        for (key, button) in &keypad.buttons {
            let (weak, key) = (Rc::downgrade(&keypad), key.clone());
            button.set_on_clicked(move || {
                let handler = weak.upgrade().and_then(|keypad| keypad.pressed.borrow().clone());
                if let Some(handler) = handler {
                    handler(&key);
                }
            });
            keypad.core.add_child(button.clone());
        }
        keypad
    }

    /// Runs `handler` with the key's name when a key is clicked: the
    /// digits and operators as they read, CLEAR and BACKSPACE.
    pub fn set_on_pressed(&self, handler: impl Fn(&str) + 'static) {
        *self.pressed.borrow_mut() = Some(Rc::new(handler));
    }

    /// The height that fits keys as large as the width allows.
    pub fn fitting_height(width: f64) -> f64 {
        diameter_for_width(width) * (ROWS as f64 + (ROWS as f64 - 1.0) * KEY_SPACING + 2.0 * KEYPAD_MARGIN)
    }

    pub fn button(&self, key: &str) -> Option<Rc<KeypadButton>> {
        self.buttons.iter().find(|(name, _)| name == key).map(|(_, button)| button.clone())
    }
}

impl View for Keypad {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        // Positions are fractional; the plates snap to the device grid as they paint.
        let geometry = self.core.geometry();
        let diameter = diameter_for_width(geometry.width).min(diameter_for_height(geometry.height)).max(0.0);
        let pitch = diameter * (1.0 + KEY_SPACING);
        let grid_width = COLUMNS as f64 * diameter + (COLUMNS as f64 - 1.0) * diameter * KEY_SPACING;
        let grid_height = ROWS as f64 * diameter + (ROWS as f64 - 1.0) * diameter * KEY_SPACING;
        let x = (geometry.width - grid_width) / 2.0;
        let y = (geometry.height - grid_height) / 2.0;
        for (index, (_, button)) in self.buttons.iter().enumerate() {
            let (column, row) = (index % COLUMNS, index / COLUMNS);
            button.core.set_geometry(RectF::new(x + column as f64 * pitch, y + row as f64 * pitch, diameter, diameter));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        // The shadows reach past the keys, so the keypad draws them under all of them.
        let provider = ColorProvider::current();
        let active = window_active(self);
        for (_, button) in &self.buttons {
            let rect = button.core.geometry();
            let diameter = rect.width;
            if button.kind == Kind::Accent && active {
                painter.draw_shadow(
                    rect,
                    diameter / 2.0,
                    diameter * 0.09,
                    provider.get(colors::ACCENT_KEY_SHADOW),
                    PointF::new(0.0, diameter * 0.07),
                );
            } else {
                painter.draw_shadow(
                    rect,
                    diameter / 2.0,
                    diameter * 0.1,
                    provider.get(colors::KEY_SHADOW),
                    PointF::new(0.0, diameter * 0.04),
                );
            }
        }
    }
}
