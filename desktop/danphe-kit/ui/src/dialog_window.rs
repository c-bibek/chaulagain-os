// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What dialogs are made of: [`DialogButton`], the flat pill their buttons
//! are, and [`AlertView`], an alert's title, text and two buttons.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::colors::{ColorId, ColorProvider};
use crate::event::{KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{Color, RectF, SizeF};
use crate::keys;
use crate::label::Label;
use crate::painter::{Corners, Painter, RoundedShape};
use crate::text::TextAlignment;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

const BUTTON_TEXT_SIZE: f64 = 13.0;
// The keyboard focus ring outside a dialog button.
const FOCUS_RING: f64 = 3.0;

// The alert's metrics. Its labels' lines start at their tops and leave two
// pixels under the last line.
const ALERT_INSET: f64 = 16.0;
const ALERT_TEXT_INSET: f64 = 22.0;
const ALERT_TOP: f64 = 19.0;
const ALERT_TEXT_SIZE: f64 = 13.0;
const ALERT_LINE_HEIGHT: f64 = 16.0;
const ALERT_LABEL_SLACK: f64 = 2.0;
const ALERT_TEXT_GAP: f64 = 9.0;
const ALERT_BUTTONS_GAP: f64 = 14.0;
const ALERT_BUTTON_HEIGHT: f64 = 28.0;
const ALERT_BUTTON_SPACING: f64 = 8.0;
const ALERT_BUTTON_PADDING: f64 = 12.0;
const BOLD: i32 = 700;

// Pressing lightens the accent a tenth towards white in dark mode and
// darkens it a tenth towards black in light.
fn pressed_accent(accent: Color) -> Color {
    let target = if Theme::with(|theme| theme.dark_mode) { 255.0 } else { 0.0 };
    let mix = |channel: u8| (f64::from(channel) + (target - f64::from(channel)) * 0.1).round() as u8;
    Color::new(mix(accent.r), mix(accent.g), mix(accent.b), accent.a)
}

/// A dialog button: a flat pill with no edge, in the accent colour when
/// primary, red tinted when it confirms something that cannot be undone.
/// Space presses it and its release clicks; Return is left to the dialog.
pub struct DialogButton {
    core: ViewCore,
    label: Rc<Label>,
    primary: Cell<bool>,
    destructive: Cell<bool>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl DialogButton {
    pub fn new(text: &str, primary: bool) -> Rc<DialogButton> {
        let label = Label::new(text);
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        label.set_font_size(BUTTON_TEXT_SIZE);
        let button = new_view(|core| DialogButton {
            core,
            label: label.clone(),
            primary: Cell::new(primary),
            destructive: Cell::new(false),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        button.core.add_child(label.as_view());
        button.update_text_color();
        button
    }

    pub fn set_text(&self, text: &str) {
        self.label.set_text(text);
        self.core.request_layout();
    }

    pub fn text(&self) -> String {
        self.label.text()
    }

    pub fn set_primary(&self, primary: bool) {
        self.primary.set(primary);
        self.update_text_color();
        self.core.request_paint();
    }

    pub fn set_destructive(&self, destructive: bool) {
        self.destructive.set(destructive);
        self.update_text_color();
        self.core.request_paint();
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    /// The width of its text alone.
    pub fn text_width(&self) -> f64 {
        self.label.size_hint().width
    }

    pub fn is_pressed(&self) -> bool {
        self.pressed.get()
    }

    fn update_text_color(&self) {
        let color = if self.destructive.get() {
            ColorId::DIALOG_BUTTON_DESTRUCTIVE_TEXT
        } else if self.primary.get() {
            ColorId::DIALOG_BUTTON_PROMINENT_TEXT
        } else {
            ColorId::ALERT_TEXT
        };
        self.label.set_color(Some(color.into()));
    }

    fn click(&self) {
        let handler = self.on_clicked.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

impl View for DialogButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let text = self.label.size_hint();
        let spacing = Theme::with(|theme| theme.large_spacing);
        SizeF::new((text.width + 2.0 * spacing).max(64.0), text.height.max(32.0))
    }

    fn visual_rect(&self) -> RectF {
        self.core.local_rect().adjusted(-FOCUS_RING, -FOCUS_RING, FOCUS_RING, FOCUS_RING)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.label.core().set_geometry(self.core.local_rect());
    }

    fn paint(&self, painter: &mut Painter) {
        let provider = ColorProvider::current();
        let bounds = self.core.local_rect();
        let radius = bounds.height / 2.0;
        let shape = RoundedShape::new(radius, 0.0, Corners::Circular);
        let pressed = self.core.is_enabled() && self.pressed.get();
        if self.destructive.get() {
            let red = provider.get(ColorId::DIALOG_BUTTON_DESTRUCTIVE_BACKGROUND);
            painter.draw_rounded_rect(bounds, shape, if pressed { pressed_accent(red) } else { red }, 0.0, Color::TRANSPARENT);
        } else if self.primary.get() {
            let accent = provider.get(ColorId::HIGHLIGHT);
            painter.draw_rounded_rect(
                bounds,
                shape,
                if pressed { pressed_accent(accent) } else { accent },
                0.0,
                Color::TRANSPARENT,
            );
        } else {
            let fill = provider.get(if pressed {
                ColorId::DIALOG_BUTTON_BACKGROUND_PRESSED
            } else {
                ColorId::DIALOG_BUTTON_BACKGROUND
            });
            painter.draw_rounded_rect(bounds, shape, fill, 0.0, Color::TRANSPARENT);
        }
        if self.core.has_visible_focus() {
            let ring = if self.primary.get() && !self.destructive.get() {
                provider.get(ColorId::HIGHLIGHT).with_alpha(0.3)
            } else {
                provider.get(ColorId::DIALOG_BUTTON_FOCUS_RING)
            };
            painter.draw_rounded_rect(
                bounds.adjusted(-FOCUS_RING, -FOCUS_RING, FOCUS_RING, FOCUS_RING),
                RoundedShape::new(radius, -FOCUS_RING, Corners::Circular),
                Color::TRANSPARENT,
                2.0,
                ring,
            );
        }
    }

    // A dialog button fades as a whole when disabled.
    fn enabled_changed(&self) {
        self.core.set_opacity(if self.core.is_enabled() { 1.0 } else { 0.5 });
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.get() {
            return;
        }
        self.pressed.set(false);
        self.core.request_paint();
        if self.core.local_rect().contains(event.position) {
            self.click();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || event.modifiers != NO_MODIFIER {
            return false;
        }
        self.pressed.set(true);
        self.core.request_paint();
        true
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        if event.key != keys::SPACE || !self.pressed.get() {
            return false;
        }
        self.pressed.set(false);
        self.core.request_paint();
        self.click();
        true
    }
}

/// An alert's content, 260 wide: its title and text left aligned over a
/// cancel and a confirm button, side by side when both texts fit, else
/// stacked full width with the confirm one on top. Its window gives it the
/// alert background.
pub struct AlertView {
    core: ViewCore,
    title: Rc<Label>,
    text: Rc<Label>,
    cancel: Rc<DialogButton>,
    confirm: Rc<DialogButton>,
    top_inset: Cell<f64>,
}

impl AlertView {
    pub const WIDTH: f64 = 260.0;

    pub fn new() -> Rc<AlertView> {
        let title = Label::new("");
        let text = Label::new("");
        for label in [&title, &text] {
            label.set_font_size(ALERT_TEXT_SIZE);
            label.set_fixed_line_height(ALERT_LINE_HEIGHT);
            label.set_color(Some(ColorId::ALERT_TEXT.into()));
            label.set_wrap(true);
        }
        title.set_weight(BOLD);
        text.core().set_visible(false);
        let cancel = DialogButton::new("", false);
        let confirm = DialogButton::new("", true);
        let alert = new_view(|core| AlertView {
            core,
            title: title.clone(),
            text: text.clone(),
            cancel: cancel.clone(),
            confirm: confirm.clone(),
            top_inset: Cell::new(ALERT_TOP),
        });
        for view in [title.as_view(), text.as_view(), cancel.as_view(), confirm.as_view()] {
            alert.core.add_child(view);
        }
        alert
    }

    pub fn title(&self) -> &Rc<Label> {
        &self.title
    }

    /// Hidden while empty.
    pub fn text(&self) -> &Rc<Label> {
        &self.text
    }

    pub fn cancel(&self) -> &Rc<DialogButton> {
        &self.cancel
    }

    pub fn confirm(&self) -> &Rc<DialogButton> {
        &self.confirm
    }

    pub fn set_text(&self, text: &str) {
        self.text.core().set_visible(!text.is_empty());
        self.text.set_text(text);
        self.core.request_layout();
    }

    pub fn set_cancel_visible(&self, visible: bool) {
        self.cancel.core().set_visible(visible);
        self.core.request_layout();
    }

    /// Room left above the title, for window controls over it.
    pub fn set_top_inset(&self, inset: f64) {
        self.top_inset.set(inset);
        self.core.request_layout();
    }

    fn buttons_side_by_side(&self) -> bool {
        if !self.cancel.core().is_visible() {
            return false;
        }
        let width = (Self::WIDTH - 2.0 * ALERT_INSET - ALERT_BUTTON_SPACING) / 2.0;
        self.cancel.text_width() + 2.0 * ALERT_BUTTON_PADDING <= width
            && self.confirm.text_width() + 2.0 * ALERT_BUTTON_PADDING <= width
    }
}

impl View for AlertView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(Self::WIDTH, self.height_for_width(Self::WIDTH))
    }

    fn height_for_width(&self, width: f64) -> f64 {
        let text_width = width - 2.0 * ALERT_TEXT_INSET;
        let mut height = self.top_inset.get() + self.title.height_for_width(text_width) + ALERT_LABEL_SLACK;
        if self.text.core().is_visible() {
            height += ALERT_TEXT_GAP + self.text.height_for_width(text_width) + ALERT_LABEL_SLACK;
        }
        let rows = if self.buttons_side_by_side() || !self.cancel.core().is_visible() { 1.0 } else { 2.0 };
        height += ALERT_BUTTONS_GAP + rows * ALERT_BUTTON_HEIGHT + (rows - 1.0) * ALERT_BUTTON_SPACING + ALERT_INSET;
        height.ceil()
    }

    fn layout(&self) {
        let width = self.core.geometry().width;
        let text_width = width - 2.0 * ALERT_TEXT_INSET;
        let mut y = self.top_inset.get();
        let title_height = self.title.height_for_width(text_width);
        self.title.core().set_geometry(RectF::new(ALERT_TEXT_INSET, y, text_width, title_height));
        y += title_height + ALERT_LABEL_SLACK;
        if self.text.core().is_visible() {
            y += ALERT_TEXT_GAP;
            let text_height = self.text.height_for_width(text_width);
            self.text.core().set_geometry(RectF::new(ALERT_TEXT_INSET, y, text_width, text_height));
            y += text_height + ALERT_LABEL_SLACK;
        }
        y += ALERT_BUTTONS_GAP;
        let full = width - 2.0 * ALERT_INSET;
        if self.buttons_side_by_side() {
            let button_width = (full - ALERT_BUTTON_SPACING) / 2.0;
            self.cancel.core().set_geometry(RectF::new(ALERT_INSET, y, button_width, ALERT_BUTTON_HEIGHT));
            self.confirm.core().set_geometry(RectF::new(
                ALERT_INSET + button_width + ALERT_BUTTON_SPACING,
                y,
                button_width,
                ALERT_BUTTON_HEIGHT,
            ));
            return;
        }
        self.confirm.core().set_geometry(RectF::new(ALERT_INSET, y, full, ALERT_BUTTON_HEIGHT));
        if self.cancel.core().is_visible() {
            self.cancel.core().set_geometry(RectF::new(
                ALERT_INSET,
                y + ALERT_BUTTON_HEIGHT + ALERT_BUTTON_SPACING,
                full,
                ALERT_BUTTON_HEIGHT,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cell_layout::CellLayout;
    use crate::event::{FocusReason, SHIFT};
    use crate::test_input::TestInput;
    use crate::window::Window;

    #[test]
    fn pressing_moves_the_accent_a_tenth() {
        let accent = Color::rgb(0x3385FF);
        Theme::set_current(Theme::light());
        assert_eq!(pressed_accent(accent), Color::new(46, 120, 230, 255));
        Theme::set_current(Theme::dark());
        assert_eq!(pressed_accent(accent), Color::new(71, 145, 255, 255));
        Theme::set_current(Theme::light());
    }

    #[test]
    fn space_clicks_and_tab_shows_the_focus() {
        let window = Window::new();
        let row = CellLayout::row();
        let (cancel, done) = (DialogButton::new("Cancel", false), DialogButton::new("Authenticate", true));
        row.core().add_child(cancel.as_view());
        row.core().add_child(done.as_view());
        window.set_content_view(row.as_view());
        window.resize(SizeF::new(300.0, 40.0));
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        let clicks = Rc::new(Cell::new(0));
        let count = clicks.clone();
        done.set_on_clicked(move || count.set(count.get() + 1));

        TestInput::type_key(&window, keys::TAB, NO_MODIFIER, "");
        assert!(cancel.core().has_visible_focus());
        TestInput::type_key(&window, keys::TAB, NO_MODIFIER, "");
        assert!(done.core().has_visible_focus());
        TestInput::type_key(&window, keys::TAB, SHIFT, "");
        assert!(cancel.core().has_visible_focus());
        TestInput::type_key(&window, keys::TAB, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::SPACE, NO_MODIFIER, " ");
        assert_eq!(clicks.get(), 1);
        // Return is the dialog's, not the button's.
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "");
        assert_eq!(clicks.get(), 1);
        // Focus from a press is not drawn.
        done.core().set_focus(FocusReason::Mouse);
        assert!(done.core().has_focus() && !done.core().has_visible_focus());
        // Disabled, it fades whole.
        done.core().set_enabled(false);
        assert_eq!(done.core().opacity(), 0.5);
    }

    #[test]
    fn alert_buttons_sit_side_by_side_when_they_fit() {
        let alert = AlertView::new();
        alert.title().set_text("Remove the account?");
        alert.cancel().set_text("Cancel");
        alert.confirm().set_text("Remove");
        alert.core().set_geometry(RectF::new(0.0, 0.0, AlertView::WIDTH, alert.height_for_width(AlertView::WIDTH)));
        alert.layout();
        let (cancel, confirm) = (alert.cancel().core().geometry(), alert.confirm().core().geometry());
        assert_eq!(cancel.y, confirm.y);
        assert_eq!(cancel.width, (AlertView::WIDTH - 2.0 * ALERT_INSET - ALERT_BUTTON_SPACING) / 2.0);
        alert.set_cancel_visible(false);
        alert.layout();
        assert_eq!(alert.confirm().core().geometry().width, AlertView::WIDTH - 2.0 * ALERT_INSET);
    }
}
