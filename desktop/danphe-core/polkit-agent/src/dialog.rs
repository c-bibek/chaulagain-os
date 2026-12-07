// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The password dialog of one authentication request: a rounded card with
//! the title and polkit's message, the account asked for, the password
//! field, PAM's notices and the Cancel and Authenticate buttons.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::secret::Secret;
use danphe_ui::cell_layout::{CellLayout, CellLayoutCore, Flow};
use danphe_ui::colors::{ColorId, ColorRecipe};
use danphe_ui::event::{FocusReason, MouseButton, NO_MODIFIER, PointerEvent};
use danphe_ui::geometry::{Color, Margins, PointF, SizeF};
use danphe_ui::layout::BoxLayout;
use danphe_ui::theme::{Theme, accent};
use danphe_ui::view::{Alignment, LayoutHints, View, ViewCore, ViewRc, new_view};
use danphe_ui::{DialogButton, EchoMode, Label, Painter, TextField, Window, keys};

const WIDTH: f64 = 420.0;
const MARGIN: f64 = 16.0;
const RADIUS: f64 = 16.0;
// A drag this far from the press moves the window.
const DRAG_DISTANCE: f64 = 10.0;

pub const TITLE: &str = "Authentication Required";
// The field's placeholder while PAM asks for the plain password.
const PASSWORD: &str = "Password";

fn fill_width() -> LayoutHints {
    LayoutHints { fill_width: true, ..LayoutHints::default() }
}

// The rounded card the window shows, and the column on it; any empty part
// of it drags the window, as there is no title bar.
struct Content {
    core: ViewCore,
    layout: CellLayoutCore,
    pressed: Cell<bool>,
    press_position: Cell<PointF>,
}

impl View for Content {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.layout.size_hint(&self.core)
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.layout.height_for_width(&self.core, width)
    }

    fn layout(&self) {
        self.layout.layout(&self.core);
    }

    fn as_cell_layout(&self) -> Option<&CellLayoutCore> {
        Some(&self.layout)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        let background = Theme::with(|theme| theme.second_background);
        painter.draw_smooth_rectangle(self.core.local_rect(), RADIUS, background, 0.0, Color::TRANSPARENT);
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(event.button == MouseButton::Left);
        self.press_position.set(event.position);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        let Some(window) = self.core.window() else { return };
        if !self.pressed.get() {
            return;
        }
        let from = self.press_position.get();
        if (event.position.x - from.x).abs() > DRAG_DISTANCE || (event.position.y - from.y).abs() > DRAG_DISTANCE {
            self.pressed.set(false);
            window.start_move();
        }
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        self.pressed.set(false);
    }
}

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

/// The dialog. It shows once; its window goes with it.
pub struct Dialog {
    message: String,
    identity: String,
    password: RefCell<Secret>,
    prompt: RefCell<String>,
    echo: Cell<bool>,
    notice: RefCell<String>,
    notice_is_error: Cell<bool>,
    window: RefCell<Option<Window>>,
    password_input: RefCell<Option<Rc<TextField>>>,
    notice_label: RefCell<Option<Rc<Label>>>,
    done_button: RefCell<Option<Rc<DialogButton>>>,
    on_accepted: Callback,
    on_cancel: Callback,
}

impl Dialog {
    pub fn new(message: &str, identity: &str) -> Rc<Dialog> {
        Rc::new(Dialog {
            message: message.to_owned(),
            identity: identity.to_owned(),
            password: RefCell::new(Secret::new()),
            prompt: RefCell::new(String::new()),
            echo: Cell::new(false),
            notice: RefCell::new(String::new()),
            notice_is_error: Cell::new(false),
            window: RefCell::new(None),
            password_input: RefCell::new(None),
            notice_label: RefCell::new(None),
            done_button: RefCell::new(None),
            on_accepted: RefCell::new(None),
            on_cancel: RefCell::new(None),
        })
    }

    /// Authenticate, or Return with a password typed.
    pub fn set_on_accepted(&self, handler: impl Fn() + 'static) {
        *self.on_accepted.borrow_mut() = Some(Rc::new(handler));
    }

    /// Cancel, Escape, or the compositor closed it.
    pub fn set_on_cancel(&self, handler: impl Fn() + 'static) {
        *self.on_cancel.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn clear_callbacks(&self) {
        self.on_accepted.borrow_mut().take();
        self.on_cancel.borrow_mut().take();
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn prompt(&self) -> String {
        self.prompt.borrow().clone()
    }

    pub fn echo(&self) -> bool {
        self.echo.get()
    }

    pub fn notice(&self) -> String {
        self.notice.borrow().clone()
    }

    pub fn notice_is_error(&self) -> bool {
        self.notice_is_error.get()
    }

    pub fn window(&self) -> Option<Window> {
        self.window.borrow().clone()
    }

    pub fn password_field(&self) -> Option<Rc<TextField>> {
        self.password_input.borrow().clone()
    }

    pub fn authenticate_button(&self) -> Option<Rc<DialogButton>> {
        self.done_button.borrow().clone()
    }

    /// The password last accepted, taken out of the dialog.
    pub fn take_password(&self) -> Secret {
        std::mem::take(&mut *self.password.borrow_mut())
    }

    fn call(callback: &Callback) {
        let callback = callback.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn placeholder(&self) -> String {
        let prompt = self.prompt.borrow();
        if prompt.is_empty() { PASSWORD.into() } else { prompt.clone() }
    }

    fn echo_mode(&self) -> EchoMode {
        if self.echo.get() { EchoMode::Normal } else { EchoMode::Password }
    }

    pub fn show(self: &Rc<Self>) {
        let window = Window::new();
        window.set_title(TITLE);
        window.set_skip_taskbar(true);
        // Text lays out unhinted at every scale, so lines wrap where they
        // always did.
        window.set_hinted_text_layout(false);
        window.set_always_on_top(true);
        window.set_background_color(Some(ColorRecipe::Fixed(Color::TRANSPARENT)));
        let weak = Rc::downgrade(self);
        window.set_on_close_requested(move || {
            if let Some(dialog) = weak.upgrade() {
                Self::call(&dialog.on_cancel);
            }
        });

        let content = new_view(|core| Content {
            core,
            layout: CellLayoutCore::new(Flow::Column, 1),
            pressed: Cell::new(false),
            press_position: Cell::new(PointF::default()),
        });
        content.layout.set_padding(content.core(), Margins::all(MARGIN));
        content.layout.set_spacing(content.core(), 16.0);

        // A box column, not a cell layout: its labels are as wide as the
        // window less the margins.
        let texts = BoxLayout::column();
        texts.set_spacing(4.0);
        texts.core().set_layout_hints(fill_width());
        let title = Label::new(TITLE);
        title.core().set_layout_hints(fill_width());
        title.set_font_size(14.0);
        title.set_weight(600);
        texts.core().add_child(title.as_view());
        let message = Label::new(&self.message);
        message.core().set_layout_hints(fill_width());
        message.set_font_size(14.0);
        message.set_wrap(true);
        message.set_fixed_line_height(20.0);
        message.set_color(Some(ColorId::DISABLED_TEXT.into()));
        texts.core().add_child(message.as_view());
        content.core().add_child(texts.as_view());

        let identity = TextField::new(&self.identity);
        identity.core().set_enabled(false);
        identity.core().set_layout_hints(fill_width());
        content.core().add_child(identity.as_view());

        let password = TextField::new("");
        password.core().set_layout_hints(fill_width());
        password.set_placeholder(&self.placeholder());
        password.set_echo_mode(self.echo_mode());
        let weak = Rc::downgrade(self);
        password.set_on_accepted(move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.submit();
            }
        });
        content.core().add_child(password.as_view());

        let notice = Label::new("");
        notice.core().set_layout_hints(fill_width());
        notice.set_font_size(14.0);
        notice.set_wrap(true);
        content.core().add_child(notice.as_view());

        let buttons = CellLayout::row();
        buttons.set_spacing(8.0);
        buttons
            .core()
            .set_layout_hints(LayoutHints { horizontal_alignment: Alignment::End, ..LayoutHints::default() });
        let cancel = DialogButton::new("Cancel", false);
        let weak = Rc::downgrade(self);
        cancel.set_on_clicked(move || {
            if let Some(dialog) = weak.upgrade() {
                Self::call(&dialog.on_cancel);
            }
        });
        buttons.core().add_child(cancel.as_view());
        let done = DialogButton::new("Authenticate", true);
        let weak = Rc::downgrade(self);
        done.set_on_clicked(move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.submit();
            }
        });
        buttons.core().add_child(done.as_view());
        content.core().add_child(buttons.as_view());

        let weak = Rc::downgrade(self);
        window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || {
            if let Some(dialog) = weak.upgrade() {
                Self::call(&dialog.on_cancel);
            }
        });

        *self.password_input.borrow_mut() = Some(password.clone());
        *self.notice_label.borrow_mut() = Some(notice);
        *self.done_button.borrow_mut() = Some(done);
        *self.window.borrow_mut() = Some(window.clone());

        self.update_notice();
        window.set_content_view(content.as_view());
        window.resize(SizeF::new(WIDTH, 0.0));
        window.set_fits_content_height(true);
        password.core().set_focus(FocusReason::Other);
        window.show();
        window.activate();
    }

    pub fn hide(&self) {
        if let Some(window) = self.window.borrow().as_ref() {
            window.hide();
        }
    }

    // An empty response would still count as an attempt, and pass on an
    // account without a password.
    fn submit(&self) {
        let (Some(input), Some(done)) = (self.password_input.borrow().clone(), self.done_button.borrow().clone())
        else {
            return;
        };
        if input.is_empty() {
            return;
        }
        done.core().set_enabled(false);
        input.core().set_enabled(false);
        *self.password.borrow_mut() = input.with_text(|text| Secret::from_bytes(text.as_bytes()));
        Self::call(&self.on_accepted);
    }

    fn ready(&self) {
        let (Some(input), Some(done)) = (self.password_input.borrow().clone(), self.done_button.borrow().clone())
        else {
            return;
        };
        done.core().set_enabled(true);
        input.core().set_enabled(true);
        input.core().set_focus(FocusReason::Other);
    }

    /// PAM rejected the answer: the field empties for another try.
    pub fn authentication_failure(&self) {
        let Some(input) = self.password_input.borrow().clone() else { return };
        // Enter would otherwise send the rejected password again.
        input.set_text("");
        self.ready();
    }

    /// PAM asks; an empty prompt shows the dialog's own placeholder.
    pub fn set_request(&self, prompt: &str, echo: bool) {
        *self.prompt.borrow_mut() = prompt.to_owned();
        self.echo.set(echo);
        let Some(input) = self.password_input.borrow().clone() else { return };
        input.set_placeholder(&self.placeholder());
        input.set_echo_mode(self.echo_mode());
        // Each further PAM question starts empty; a field still being typed
        // in is left alone.
        if !input.core().is_enabled() {
            input.set_text("");
        }
        self.ready();
    }

    pub fn set_notice(&self, text: &str, error: bool) {
        if *self.notice.borrow() == text && self.notice_is_error.get() == error {
            return;
        }
        *self.notice.borrow_mut() = text.to_owned();
        self.notice_is_error.set(error);
        self.update_notice();
    }

    fn update_notice(&self) {
        let Some(label) = self.notice_label.borrow().clone() else { return };
        let notice = self.notice.borrow().clone();
        label.set_text(&notice);
        label.core().set_visible(!notice.is_empty());
        label.set_color(Some(if self.notice_is_error.get() {
            ColorRecipe::Fixed(accent::RED)
        } else {
            ColorRecipe::Same(ColorId::DISABLED_TEXT)
        }));
    }
}
