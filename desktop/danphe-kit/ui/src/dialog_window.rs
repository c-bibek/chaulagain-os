// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What dialogs are made of: [`DialogButton`], the flat pill their buttons
//! are, [`AlertView`], an alert's title, text and two buttons, and
//! [`DialogWindow`], a window with its title on the line of its close
//! control and the height of its content.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::colors::{ColorId, ColorProvider};
use crate::event::{KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{Color, RectF, SizeF};
use crate::header_button::HeaderButton;
use crate::keys;
use crate::label::Label;
use crate::painter::{Corners, Painter, RoundedShape};
use crate::text::TextAlignment;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};
use crate::window::Window;
use crate::window_controls;
use crate::window_header::WindowHeader;

// The dialog's metrics.
const HEADER_HEIGHT: f64 = 44.0;
const BUTTON_MARGIN: f64 = 8.0;
const BUTTON: f64 = 32.0;
const CONTROLS_HEADER_HEIGHT: f64 = window_controls::DIALOG_HEADER_HEIGHT;
const CONTROLS_END: f64 = window_controls::DIALOG_CLOSE_INSET + window_controls::BUTTON;
const CONTENT_PADDING: f64 = 16.0;
const TITLE_SIZE: f64 = 12.0;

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

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

fn call(callback: &Callback) {
    let callback = callback.borrow().clone();
    if let Some(callback) = callback {
        callback();
    }
}

// The dialog's view: the header line with the title and buttons, the
// content below with the dialog's padding. The empty parts of the window
// move it.
struct DialogRoot {
    core: ViewCore,
    header: Rc<WindowHeader>,
    back: Rc<HeaderButton>,
    title: Rc<Label>,
    content: RefCell<Option<Rc<dyn View>>>,
    controls_visible: Cell<bool>,
    height: Cell<f64>,
    edge_to_edge: Cell<bool>,
    on_back: Callback,
}

impl DialogRoot {
    fn new(title: &str) -> Rc<DialogRoot> {
        let header = WindowHeader::new(HEADER_HEIGHT);
        header.set_close_only(true);
        let back = HeaderButton::new("", BUTTON);
        back.set_glyph("chevron-left", 16.0);
        back.core().set_visible(false);
        let label = Label::new(title);
        label.set_font_size(TITLE_SIZE);
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        let root = new_view(|core| DialogRoot {
            core,
            header: header.clone(),
            back: back.clone(),
            title: label.clone(),
            content: RefCell::new(None),
            controls_visible: Cell::new(true),
            height: Cell::new(0.0),
            edge_to_edge: Cell::new(false),
            on_back: RefCell::new(None),
        });
        root.core.add_child(header.as_view());
        root.core.add_child(back.as_view());
        root.core.add_child(label.as_view());
        let weak = Rc::downgrade(&root);
        back.set_on_clicked(move || {
            if let Some(root) = weak.upgrade() {
                call(&root.on_back);
            }
        });
        root
    }

    fn set_controls_visible(&self, visible: bool) {
        self.header.set_close_visible(visible);
        self.controls_visible.set(visible);
        self.core.request_layout();
    }

    fn set_content(&self, view: Rc<dyn View>) {
        let old = self.content.replace(Some(view.clone()));
        if let Some(old) = old {
            self.core.take_child(&old);
        }
        self.core.add_child(view);
    }

    fn header_height(&self) -> f64 {
        if self.controls_visible.get() { CONTROLS_HEADER_HEIGHT } else { HEADER_HEIGHT }
    }

    fn content_padding(&self) -> f64 {
        if self.edge_to_edge.get() { 0.0 } else { CONTENT_PADDING }
    }
}

impl View for DialogRoot {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn height_for_width(&self, width: f64) -> f64 {
        if self.height.get() > 0.0 {
            return self.height.get();
        }
        let padding = self.content_padding();
        let content = self.content.borrow().as_ref().map_or(0.0, |content| content.height_for_width(width - 2.0 * padding));
        self.header_height() + content + padding
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        let width = geometry.width;
        let header = self.header_height();
        let line = (header - BUTTON) / 2.0;
        let small_spacing = Theme::with(|theme| theme.small_spacing);
        let mut x = BUTTON_MARGIN;
        let mut left = CONTENT_PADDING;
        self.header.core().set_geometry(RectF::new(0.0, 0.0, width, header));
        if self.controls_visible.get() {
            x = CONTROLS_END + small_spacing;
            left = x;
        }
        if self.back.core().is_visible() {
            self.back.core().set_geometry(RectF::new(x, line, BUTTON, BUTTON));
            x += BUTTON + small_spacing;
            left = x;
        }
        // Centred on the window: as far from the end as the buttons take at
        // the start.
        self.title.core().set_geometry(RectF::new(left, line, (width - 2.0 * left).max(0.0), BUTTON));
        if let Some(content) = self.content.borrow().as_ref() {
            let padding = self.content_padding();
            content.core().set_geometry(RectF::new(
                padding,
                header,
                width - 2.0 * padding,
                (geometry.height - header - padding).max(0.0),
            ));
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button == MouseButton::Left {
            if let Some(window) = self.core.window() {
                window.start_move();
            }
        }
    }
}

struct DialogInner {
    width: f64,
    window: RefCell<Option<Window>>,
    root: Rc<DialogRoot>,
    on_closed: Callback,
}

/// A dialog: a window over its parent, modal to it, its title on the line
/// of its close control and its height that of its content. Cheap to
/// clone: clones are the same dialog.
#[derive(Clone)]
pub struct DialogWindow(Rc<DialogInner>);

impl DialogWindow {
    /// A dialog of `parent`, `width` logical pixels wide (400 in most).
    pub fn new(parent: Option<&Window>, title: &str, width: f64) -> DialogWindow {
        let root = DialogRoot::new(title);
        let window = Window::new();
        window.set_content_view(root.as_view());
        window.set_transient_parent(parent, true);
        let dialog = DialogWindow(Rc::new(DialogInner {
            width,
            window: RefCell::new(Some(window.clone())),
            root,
            on_closed: RefCell::new(None),
        }));
        let weak: Weak<DialogInner> = Rc::downgrade(&dialog.0);
        window.set_on_close_requested(move || {
            if let Some(inner) = weak.upgrade() {
                DialogWindow(inner).close();
            }
        });
        dialog
    }

    pub fn set_title(&self, title: &str) {
        self.0.root.title.set_text(title);
        if let Some(window) = self.window() {
            window.set_title(title);
        }
    }

    pub fn title(&self) -> String {
        self.0.root.title.text()
    }

    /// The view below the header, in the dialog's padding.
    pub fn set_content_view(&self, view: Rc<dyn View>) {
        self.0.root.set_content(view);
    }

    pub fn content_view(&self) -> Option<Rc<dyn View>> {
        self.0.root.content.borrow().clone()
    }

    /// A back button, before the title, for pages that replace each other.
    pub fn set_back_visible(&self, visible: bool) {
        self.0.root.back.core().set_visible(visible);
    }

    /// The close control; hidden for dialogs whose own Cancel or Close
    /// button closes them.
    pub fn set_close_visible(&self, visible: bool) {
        self.0.root.set_controls_visible(visible);
    }

    /// The whole window's height, the content taking what the header and
    /// the padding leave; 0, the default, takes the content's own height.
    pub fn set_height(&self, height: f64) {
        self.0.root.height.set(height);
        self.0.root.core.request_layout();
    }

    /// The content reaching the window's sides and bottom, for a scroll
    /// view whose bar runs at the dialog's edge; the content then keeps its
    /// own margins.
    pub fn set_edge_to_edge(&self, edge_to_edge: bool) {
        self.0.root.edge_to_edge.set(edge_to_edge);
        self.0.root.core.request_layout();
    }

    pub fn set_on_back(&self, handler: impl Fn() + 'static) {
        *self.0.root.on_back.borrow_mut() = Some(Rc::new(handler));
    }

    /// Closed, whichever way.
    pub fn set_on_closed(&self, handler: impl Fn() + 'static) {
        *self.0.on_closed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn show(&self) {
        let Some(window) = self.window() else { return };
        window.set_title(&self.0.root.title.text());
        window.resize(SizeF::new(self.0.width, 0.0));
        window.set_fits_content_height(true);
        window.show();
    }

    /// The window goes once the event being handled is over.
    pub fn close(&self) {
        let window = self.0.window.borrow_mut().take();
        if let Some(window) = window {
            danphe_base::event_loop::post(move || {
                window.hide();
                drop(window);
            });
        }
        call(&self.0.on_closed);
    }

    /// The window, until the dialog is closed.
    pub fn window(&self) -> Option<Window> {
        self.0.window.borrow().clone()
    }

    pub fn same(&self, other: &DialogWindow) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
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

    #[test]
    fn a_dialog_is_as_tall_as_its_content_under_its_title_line() {
        let dialog = DialogWindow::new(None, "Install", 400.0);
        let content = CellLayout::column();
        let button = DialogButton::new("OK", true);
        content.core().add_child(button.as_view());
        dialog.set_content_view(content.as_view());
        dialog.set_close_visible(false);
        let window = dialog.window().unwrap();
        window.resize(SizeF::new(400.0, 0.0));
        window.set_fits_content_height(true);
        TestInput::layout(&window);
        // The title line, 44 high without the close control, the content
        // and the padding under it.
        assert_eq!(window.size().height, HEADER_HEIGHT + 32.0 + CONTENT_PADDING);
        assert_eq!(content.core().geometry(), RectF::new(16.0, 44.0, 368.0, 32.0));
        let title = dialog.0.root.title.core().geometry();
        assert_eq!(title, RectF::new(16.0, 6.0, 368.0, 32.0));
        // With the close control the line is the control's.
        dialog.set_close_visible(true);
        TestInput::layout(&window);
        assert_eq!(content.core().geometry().y, CONTROLS_HEADER_HEIGHT);
        assert_eq!(dialog.0.root.title.core().geometry().x, CONTROLS_END + 6.0);
    }

    #[test]
    fn closing_lets_go_of_the_window_and_tells() {
        let dialog = DialogWindow::new(None, "Install", 400.0);
        let closed = Rc::new(Cell::new(0));
        let count = closed.clone();
        dialog.set_on_closed(move || count.set(count.get() + 1));
        let window = dialog.window().unwrap();
        TestInput::request_close(&window);
        assert_eq!(closed.get(), 1);
        assert!(dialog.window().is_none());
        // The empty parts move it.
        let other = DialogWindow::new(None, "Install", 400.0);
        let window = other.window().unwrap();
        window.resize(SizeF::new(400.0, 200.0));
        TestInput::layout(&window);
        TestInput::press(&window, crate::geometry::PointF::new(200.0, 100.0), MouseButton::Left);
        assert_eq!(TestInput::move_requests(&window), 1);
    }
}
