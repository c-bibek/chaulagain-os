// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A view dropped down from a control in a popup window of its own, as a
//! combo box drops its list: on the menu's popup glass (an opaque fill
//! without the compositor's blur), `gap` pixels under the control, or above
//! it when there is no room below. Escape, a press elsewhere or
//! [`DropDownPopup::close`] put it away; the content has the keyboard focus
//! when it takes it and sees Escape first. The content stays with the popup
//! between openings, so it keeps its state.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use crate::application::{Application, Platform};
use crate::embedded_window::EmbeddedWindow;
use crate::event::{FocusReason, KeyEvent, NO_MODIFIER};
use crate::geometry::{PointF, RectF, SizeF};
use crate::keys;
use crate::painter::{Corners, Painter};
use crate::popup_glass::PopupGlass;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};
use crate::window::{PopupAnchor, PopupPlacement, Window};

// The bubble behind the content, as a menu's, and Escape.
struct Surface {
    core: ViewCore,
    popup: Weak<Inner>,
    glass: PopupGlass,
}

impl View for Surface {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        for child in self.core.children() {
            child.core().set_geometry(self.core.local_rect());
        }
    }

    fn paint(&self, painter: &mut Painter) {
        // An embedded host draws the glass, tint included.
        let embedded = Application::instance().is_some_and(|app| app.platform() == Platform::Embedded);
        if embedded && EmbeddedWindow::host().is_some() {
            return;
        }
        let Some(window) = self.core.window() else { return };
        if self.glass.update(&window) {
            return;
        }
        // Without the compositor's blur: opaque, in the window radius.
        let (radius, fill) = Theme::with(|theme| (theme.window_radius, theme.second_background));
        painter.fill_rounded_rect(self.core.local_rect(), radius, fill, Corners::Circular);
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.key != keys::ESCAPE || event.modifiers != NO_MODIFIER {
            return false;
        }
        if let Some(popup) = self.popup.upgrade() {
            DropDownPopup(popup).close();
        }
        true
    }
}

struct Inner {
    this: Weak<Inner>,
    content: RefCell<Option<Rc<dyn View>>>,
    window: RefCell<Option<Window>>,
    surface: RefCell<Option<Rc<Surface>>>,
    on_closed: RefCell<Option<Rc<dyn Fn()>>>,
}

/// A drop-down; cheap to clone, clones are the same popup.
#[derive(Clone)]
pub struct DropDownPopup(Rc<Inner>);

impl Default for DropDownPopup {
    fn default() -> Self {
        DropDownPopup::new()
    }
}

impl DropDownPopup {
    pub fn new() -> DropDownPopup {
        DropDownPopup(Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            content: RefCell::new(None),
            window: RefCell::new(None),
            surface: RefCell::new(None),
            on_closed: RefCell::new(None),
        }))
    }

    /// After it closed, whatever closed it.
    pub fn set_on_closed(&self, handler: impl Fn() + 'static) {
        *self.0.on_closed.borrow_mut() = Some(Rc::new(handler));
    }

    /// Fills the popup, which takes its preferred size: the size hint's
    /// width and the height for that width, rounded up. It paints over the
    /// bubble and keeps its own margins.
    pub fn set_content_view(&self, view: Rc<dyn View>) {
        *self.0.content.borrow_mut() = Some(view.clone());
        let surface = self.0.surface.borrow().clone();
        if let Some(surface) = surface {
            for child in surface.core.children() {
                surface.core.take_child(&child);
            }
            surface.core.add_child(view);
            self.update_size();
        }
    }

    /// Puts `view` in the popup and gives it back.
    pub fn set_content<T: View>(&self, view: Rc<T>) -> Rc<T> {
        self.set_content_view(view.clone());
        view
    }

    pub fn content_view(&self) -> Option<Rc<dyn View>> {
        self.0.content.borrow().clone()
    }

    pub fn is_open(&self) -> bool {
        self.0.window.borrow().is_some()
    }

    /// The popup while open.
    pub fn window(&self) -> Option<Window> {
        self.0.window.borrow().clone()
    }

    // The content's implicit size, rounded up.
    fn content_size(&self) -> SizeF {
        let Some(content) = self.content_view() else { return SizeF::default() };
        let width = content.size_hint().width.ceil();
        SizeF::new(width, content.height_for_width(width).ceil())
    }

    fn apply_size(&self, window: &Window, size: SizeF) {
        window.resize(size);
        window.set_background_blur(RectF::from_size(size), Theme::with(|theme| theme.window_radius));
    }

    /// `gap` pixels (3 as a rule) under the view, or under a rect of it in
    /// its coordinates, from its left edge.
    pub fn popup_for(&self, view: &dyn View, gap: f64, rect: Option<RectF>) {
        self.close();
        let Some(parent) = view.core().window() else { return };
        let local = rect.unwrap_or_else(|| view.core().local_rect());
        let top_left = view.core().map_to_window(PointF::new(local.x, local.y));
        // The item's rect on whole pixels, gap above and below it; the
        // compositor flips it above when it does not fit, and slides it
        // along the screen.
        let (x, y) = (top_left.x.round(), top_left.y.round());
        let placement = PopupPlacement {
            anchor_rect: RectF::new(x, y - gap, local.width.ceil(), local.height.ceil() + 2.0 * gap),
            anchor: PopupAnchor::BottomLeft,
            gravity: PopupAnchor::BottomRight,
            flip_x: false,
            ..PopupPlacement::default()
        };
        let window = Window::new_popup(&parent, placement, true);
        let surface = new_view(|core| Surface { core, popup: self.0.this.clone(), glass: PopupGlass::default() });
        let content = self.content_view();
        if let Some(content) = &content {
            surface.core.add_child(content.clone());
        }
        // Measured in the popup, at its scale.
        window.set_content_view(surface.as_view());
        PopupGlass::prepare(&window);
        self.apply_size(&window, self.content_size());
        let weak = self.0.this.clone();
        window.set_on_close_requested(move || {
            if let Some(popup) = weak.upgrade() {
                DropDownPopup(popup).close();
            }
        });
        *self.0.surface.borrow_mut() = Some(surface.clone());
        *self.0.window.borrow_mut() = Some(window.clone());
        // The content sees keys first; Escape reaches the surface unless it
        // takes it.
        match content.filter(|content| content.accepts_focus()) {
            Some(content) => content.core().set_focus(FocusReason::Other),
            None => surface.core.set_focus(FocusReason::Other),
        }
        window.show();
    }

    /// Measures the content again and resizes the open popup to it.
    pub fn update_size(&self) {
        let window = self.window();
        if let Some(window) = window {
            self.apply_size(&window, self.content_size());
        }
    }

    pub fn close(&self) {
        let Some(window) = self.0.window.borrow_mut().take() else { return };
        // The content may be closing it from its own event handling: it
        // stays here, and the window goes once that is over, off screen now.
        let surface = self.0.surface.borrow_mut().take();
        if let (Some(surface), Some(content)) = (surface, self.content_view()) {
            let inside = content.core().parent().is_some_and(|parent| Rc::ptr_eq(&parent, &surface.as_view()));
            if inside {
                surface.core.take_child(&content);
            }
        }
        window.hide();
        danphe_base::event_loop::post(move || drop(window));
        let handler = self.0.on_closed.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The content goes with the window; nothing is told.
        if let Some(window) = self.window.borrow_mut().take() {
            window.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use danphe_base::EventLoop;

    use super::*;
    use crate::event::{MouseButton, PointerEvent};
    use crate::geometry::Margins;
    use crate::layout::BoxLayout;
    use crate::test_input::TestInput;

    // A month's worth of content: 252 wide, its height from its width,
    // counting its clicks and keys.
    struct Content {
        core: ViewCore,
        focusable: Cell<bool>,
        takes_escape: Cell<bool>,
        clicks: Cell<i32>,
        keys: Cell<i32>,
        on_clicked: RefCell<Option<Box<dyn Fn()>>>,
    }

    impl View for Content {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            SizeF::new(251.4, 0.0)
        }
        fn height_for_width(&self, width: f64) -> f64 {
            width / 2.0 + 0.3
        }
        fn accepts_pointer(&self) -> bool {
            true
        }
        fn accepts_focus(&self) -> bool {
            self.focusable.get()
        }
        fn pointer_release(&self, _event: &PointerEvent) {
            self.clicks.set(self.clicks.get() + 1);
            if let Some(clicked) = self.on_clicked.borrow().as_ref() {
                clicked();
            }
        }
        fn key_press(&self, event: &KeyEvent) -> bool {
            self.keys.set(self.keys.get() + 1);
            self.takes_escape.get() && event.key == keys::ESCAPE
        }
    }

    /// A view of a fixed size.
    struct Block {
        core: ViewCore,
        size: SizeF,
    }

    impl View for Block {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            self.size
        }
    }

    struct Fixture {
        _event_loop: EventLoop,
        _window: Window,
        anchor: Rc<Block>,
        popup: DropDownPopup,
        content: Rc<Content>,
        closed: Rc<Cell<i32>>,
    }

    impl Fixture {
        fn new() -> Fixture {
            let event_loop = EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap());
            let column = BoxLayout::column();
            column.set_margins(Margins::all(10.0));
            let anchor = new_view(|core| Block { core, size: SizeF::new(150.0, 35.0) });
            column.core().add_child(anchor.as_view());
            let window = Window::new();
            window.set_screen_size(SizeF::new(1280.0, 800.0));
            window.resize(SizeF::new(400.0, 300.0));
            window.set_content_view(column.as_view());
            window.show();
            TestInput::layout(&window);
            let popup = DropDownPopup::new();
            let content = popup.set_content(new_view(|core| Content {
                core,
                focusable: Cell::new(false),
                takes_escape: Cell::new(false),
                clicks: Cell::new(0),
                keys: Cell::new(0),
                on_clicked: RefCell::new(None),
            }));
            let closed = Rc::new(Cell::new(0));
            let count = closed.clone();
            popup.set_on_closed(move || count.set(count.get() + 1));
            Fixture { _event_loop: event_loop, _window: window, anchor, popup, content, closed }
        }

        fn content_window(&self) -> Option<Window> {
            self.content.core().window()
        }
    }

    // DropDownPopupTest.TakesTheContentsSize: rounded up.
    #[test]
    fn takes_the_contents_size() {
        let f = Fixture::new();
        f.popup.popup_for(&*f.anchor, 3.0, None);
        assert!(f.popup.is_open());
        let window = f.popup.window().unwrap();
        TestInput::layout(&window);
        assert_eq!(window.size(), SizeF::new(252.0, 127.0));
        assert_eq!(f.content.core().geometry(), RectF::new(0.0, 0.0, 252.0, 127.0));
        assert!(f.content_window().is_some_and(|shown| shown.same(&window)));
    }

    // DropDownPopupTest.EscapeAndDismissalClose: the content stays the same
    // view between openings.
    #[test]
    fn escape_and_dismissal_close() {
        let f = Fixture::new();
        f.popup.popup_for(&*f.anchor, 3.0, None);
        TestInput::type_key(&f.popup.window().unwrap(), keys::ESCAPE, NO_MODIFIER, "");
        assert!(!f.popup.is_open());
        assert_eq!(f.closed.get(), 1);
        assert!(Rc::ptr_eq(&f.popup.content_view().unwrap(), &f.content.as_view()));
        assert!(f.content_window().is_none());

        f.popup.popup_for(&*f.anchor, 3.0, None);
        assert!(f.popup.is_open());
        assert!(Rc::ptr_eq(&f.popup.content_view().unwrap(), &f.content.as_view()));
        TestInput::request_close(&f.popup.window().unwrap());
        assert!(!f.popup.is_open());
        assert_eq!(f.closed.get(), 2);
        // Closing a closed popup tells nobody.
        f.popup.close();
        assert_eq!(f.closed.get(), 2);
    }

    // DropDownPopupTest.ContentSeesKeysFirst, Escape included.
    #[test]
    fn content_sees_keys_first() {
        let f = Fixture::new();
        f.content.focusable.set(true);
        f.content.takes_escape.set(true);
        f.popup.popup_for(&*f.anchor, 3.0, None);
        let window = f.popup.window().unwrap();
        TestInput::set_keyboard_focus(&window, true);
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        assert!(f.popup.is_open());
        assert_eq!(f.content.keys.get(), 1);
        f.content.takes_escape.set(false);
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        assert!(!f.popup.is_open());
        assert_eq!(f.content.keys.get(), 2);
    }

    // DropDownPopupTest.ContentClosesFromItsOwnClick: it survives, and the
    // window goes once the loop runs.
    #[test]
    fn content_closes_from_its_own_click() {
        let f = Fixture::new();
        let popup = f.popup.clone();
        *f.content.on_clicked.borrow_mut() = Some(Box::new(move || popup.close()));
        f.popup.popup_for(&*f.anchor, 3.0, None);
        let window = f.popup.window().unwrap();
        TestInput::layout(&window);
        TestInput::click(&window, PointF::new(100.0, 50.0), MouseButton::Left);
        assert_eq!(f.content.clicks.get(), 1);
        assert!(!f.popup.is_open());
        assert_eq!(f.closed.get(), 1);
        assert!(Rc::ptr_eq(&f.popup.content_view().unwrap(), &f.content.as_view()));
        f._event_loop.turn(Some(std::time::Duration::from_millis(1)));
        assert!(f.content_window().is_none());
    }

    // DropDownPopupTest.OpaqueWithoutGlass: the second background, opaque,
    // in the window radius.
    #[test]
    fn opaque_without_glass() {
        let f = Fixture::new();
        f.popup.popup_for(&*f.anchor, 3.0, None);
        let image = TestInput::frame(&f.popup.window().unwrap()).unwrap();
        let pixmap = image.peek_pixels().unwrap();
        let expected = Theme::current().second_background;
        let centre = pixmap.get_color((image.width() / 2, image.height() / 2));
        assert_eq!(centre.a(), 255);
        assert!((i32::from(centre.r()) - i32::from(expected.r)).abs() <= 1);
        // Rounded: the corner pixel is clear.
        assert_eq!(pixmap.get_color((0, 0)).a(), 0);
        assert!(f.popup.window().unwrap().requested_glass().is_none());
    }

    // DropDownPopupTest.PopupGlassWithoutFill: with the compositor's glass,
    // the popup glass and no fill of its own.
    #[test]
    fn popup_glass_without_fill() {
        Window::set_headless_glass_available(true);
        let f = Fixture::new();
        f.popup.popup_for(&*f.anchor, 3.0, None);
        let window = f.popup.window().unwrap();
        let image = TestInput::frame(&window).unwrap();
        let centre = image.peek_pixels().unwrap().get_color((image.width() / 2, image.height() / 2));
        assert_eq!(centre.a(), 0);
        let dark = Theme::with(|theme| theme.dark_mode);
        assert_eq!(window.requested_glass(), Some(crate::popup_glass::popup_glass(dark)));
        Window::set_headless_glass_available(false);
    }

    // DropDownPopupTest.ResizesToItsContent
    #[test]
    fn resizes_to_its_content() {
        let f = Fixture::new();
        f.popup.popup_for(&*f.anchor, 3.0, None);
        let other = new_view(|core| Block { core, size: SizeF::new(100.0, 40.0) });
        f.popup.set_content_view(other.as_view());
        assert!(Rc::ptr_eq(&f.popup.content_view().unwrap(), &other.as_view()));
        assert_eq!(f.popup.window().unwrap().size(), SizeF::new(100.0, 40.0));
    }
}
