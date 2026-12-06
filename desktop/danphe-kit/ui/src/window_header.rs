// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A window's header: the bar along its top that moves the window, toggles
//! maximize on a double click, and holds the window controls at its start
//! (close, minimize, maximize), with room after them for a title or tools.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;

use crate::event::{MouseButton, PointerEvent};
use crate::geometry::{RectF, SizeF};
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};
use crate::window::Window;
use crate::window_controls::{self, Artwork, WindowControl};

/// The height most windows give their header.
pub const DEFAULT_HEIGHT: f64 = 40.0;
/// The controls sit centred in a slot this wide and high, the slot the
/// programs line their margins up with.
const SLOT: f64 = 32.0;
/// The margin from the top and the start unless set.
const DEFAULT_BUTTON_MARGIN: f64 = 4.0;

/// The bar at a window's top. A press on the bar itself moves the window
/// at once, and a press on a view in it that moves the window (as the
/// controls do) moves it once the pointer goes far enough; a double click
/// maximizes or restores the window.
pub struct WindowHeader {
    core: ViewCore,
    height: f64,
    button_margin: Cell<f64>,
    buttons_centered: Cell<bool>,
    button_size: Cell<f64>,
    content_under_buttons: Cell<bool>,
    close_only: Cell<bool>,
    leading_inset: Cell<f64>,
    content: RefCell<Option<Rc<dyn View>>>,
    zone: Rc<ControlsZone>,
    close: Rc<WindowControl>,
    minimize: Rc<WindowControl>,
    maximize: Rc<WindowControl>,
    theme_changed: RefCell<Option<Subscription>>,
}

impl WindowHeader {
    /// A header `height` logical pixels high, [`DEFAULT_HEIGHT`] in most
    /// windows.
    pub fn new(height: f64) -> Rc<WindowHeader> {
        let close = WindowControl::new(Artwork::Close);
        let minimize = WindowControl::new(Artwork::Minimize);
        let maximize = WindowControl::new(Artwork::Maximize);
        let zone = ControlsZone::new([close.clone(), minimize.clone(), maximize.clone()]);
        let header = new_view(|core| WindowHeader {
            core,
            height,
            button_margin: Cell::new(DEFAULT_BUTTON_MARGIN),
            buttons_centered: Cell::new(false),
            button_size: Cell::new(window_controls::BUTTON),
            content_under_buttons: Cell::new(false),
            close_only: Cell::new(false),
            leading_inset: Cell::new(0.0),
            content: RefCell::new(None),
            zone,
            close,
            minimize,
            maximize,
            theme_changed: RefCell::new(None),
        });
        header.core.add_child(header.zone.clone());

        // Close asks the window to close, as the window manager's close does.
        let on_window = |action: fn(&Window)| {
            let header: Weak<WindowHeader> = Rc::downgrade(&header);
            move || {
                if let Some(window) = header.upgrade().and_then(|header| header.core.window()) {
                    action(&window);
                }
            }
        };
        header.close.set_on_clicked(on_window(Window::close));
        header.minimize.set_on_clicked(on_window(Window::minimize));
        header.maximize.set_on_clicked(on_window(|window| window.set_maximized(!window.states().maximized)));

        // Coloured controls keep another size and spacing.
        let weak = Rc::downgrade(&header);
        let subscription = Theme::changed().connect(move |_| {
            if let Some(header) = weak.upgrade() {
                header.core.request_layout();
            }
        });
        *header.theme_changed.borrow_mut() = Some(subscription);
        header
    }

    /// Fills the bar after the controls, or the whole bar under them with
    /// [`set_content_under_buttons`](WindowHeader::set_content_under_buttons).
    pub fn set_content_view(&self, view: Rc<dyn View>) {
        let old = self.content.replace(Some(view.clone()));
        if let Some(old) = old {
            self.core.take_child(&old);
        }
        self.core.add_child(view);
        // The controls over it.
        let zone: Rc<dyn View> = self.zone.clone();
        self.core.raise_child(&zone);
    }

    /// What [`set_content_view`](WindowHeader::set_content_view) put in.
    pub fn content_view(&self) -> Option<Rc<dyn View>> {
        self.content.borrow().clone()
    }

    pub fn close_control(&self) -> &Rc<WindowControl> {
        &self.close
    }

    pub fn minimize_control(&self) -> &Rc<WindowControl> {
        &self.minimize
    }

    pub fn maximize_control(&self) -> &Rc<WindowControl> {
        &self.maximize
    }

    pub fn set_close_visible(&self, visible: bool) {
        self.set_control_visible(&self.close, visible);
    }

    pub fn set_minimize_visible(&self, visible: bool) {
        self.set_control_visible(&self.minimize, visible);
    }

    pub fn set_maximize_visible(&self, visible: bool) {
        self.set_control_visible(&self.maximize, visible);
    }

    /// Off, the minimize control shows disabled.
    pub fn set_minimize_enabled(&self, enabled: bool) {
        self.minimize.core().set_enabled(enabled);
    }

    /// Off, the maximize control shows disabled and a double click on the
    /// bar does nothing, for windows of a fixed size.
    pub fn set_maximize_enabled(&self, enabled: bool) {
        self.maximize.core().set_enabled(enabled);
    }

    /// Maximizes or restores the window, as a double click on the bar does,
    /// unless maximize is off or the window is full screen; for content
    /// that takes the bar's presses.
    pub fn toggle_maximized(&self) {
        let Some(window) = self.core.window() else { return };
        if window.states().fullscreen || !self.maximize.core().is_enabled() {
            return;
        }
        window.set_maximized(!window.states().maximized);
    }

    /// A dialog's controls: the close control alone, a plate always showing
    /// its cross, [`DIALOG_CLOSE_INSET`](window_controls::DIALOG_CLOSE_INSET)
    /// from the top and the start whatever the margin.
    pub fn set_close_only(&self, close_only: bool) {
        if self.close_only.replace(close_only) == close_only {
            return;
        }
        self.close.set_artwork(if close_only { Artwork::DialogClose } else { Artwork::Close });
        self.minimize.core().set_visible(!close_only);
        self.maximize.core().set_visible(!close_only);
        self.maximize.core().set_enabled(!close_only);
        self.core.request_layout();
    }

    /// From the top and the start: 4 unless set.
    pub fn set_button_margin(&self, margin: f64) {
        if self.button_margin.replace(margin) != margin {
            self.core.request_layout();
        }
    }

    /// The controls centred in the bar's height, keeping the start margin.
    pub fn set_buttons_centered(&self, centered: bool) {
        if self.buttons_centered.replace(centered) != centered {
            self.core.request_layout();
        }
    }

    /// The plates' side, [`BUTTON`](window_controls::BUTTON) unless set, for
    /// bars too low for full-size controls. Coloured dots keep the full
    /// size.
    pub fn set_button_size(&self, size: f64) {
        if self.button_size.replace(size) != size {
            self.core.request_layout();
        }
    }

    /// The content spans the whole bar and lies under the controls, for
    /// windows whose sidebar runs beneath them.
    pub fn set_content_under_buttons(&self, under: bool) {
        if self.content_under_buttons.replace(under) != under {
            self.core.request_layout();
        }
    }

    /// The controls in dark or light mode whatever the theme's, as over a
    /// dark picture; `None` follows the theme.
    pub fn set_dark_mode(&self, dark: Option<bool>) {
        for control in self.controls() {
            control.set_dark_mode(dark);
        }
    }

    /// The width the margin and the controls take, with the spacing after
    /// them, as of the last layout.
    pub fn leading_inset(&self) -> f64 {
        self.leading_inset.get()
    }

    /// The controls' top edge, as of the last layout, for content that
    /// lines up with them.
    pub fn buttons_top(&self) -> f64 {
        self.zone.core.geometry().y
    }

    fn set_control_visible(&self, control: &Rc<WindowControl>, visible: bool) {
        control.core().set_visible(visible);
        self.core.request_layout();
    }

    fn controls(&self) -> [&Rc<WindowControl>; 3] {
        [&self.close, &self.minimize, &self.maximize]
    }
}

impl View for WindowHeader {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let colored = Theme::with(|theme| theme.colored_window_controls);
        let close_only = self.close_only.get();
        let margin = self.button_margin.get();
        let bounds = self.core.local_rect();
        // Coloured dots keep one size in every window.
        let size = if close_only || colored { window_controls::BUTTON } else { self.button_size.get() };
        let spacing = if colored { window_controls::COLORED_SPACING } else { window_controls::SPACING };
        let slot_inset = (SLOT - size) / 2.0;
        let shown = || self.controls().into_iter().filter(|control| control.core().is_visible());
        let count = shown().count() as f64;
        let row = if count > 0.0 { count * size + (count - 1.0) * spacing } else { 0.0 };

        // The row starts on a whole logical pixel, a half rounding up, so a
        // fractional margin moves it by up to half a pixel; the top keeps
        // the margin as it is, or centres on a whole pixel.
        let (row_x, top) = if close_only {
            (window_controls::DIALOG_CLOSE_INSET, window_controls::DIALOG_CLOSE_INSET)
        } else {
            let top =
                if self.buttons_centered.get() { ((bounds.height - size) / 2.0).floor() } else { margin + slot_inset };
            ((margin + 0.5).floor() + slot_inset, top)
        };
        self.zone.core.set_geometry(RectF::new(row_x, top, row, size));
        let mut x = 0.0;
        for control in shown() {
            control.core().set_geometry(RectF::new(x, 0.0, size, size));
            x += size + spacing;
        }

        let leading_inset = row_x + row + spacing;
        self.leading_inset.set(leading_inset);
        let Some(content) = self.content.borrow().clone() else { return };
        // The content keeps the spacing after the row.
        content.core().set_geometry(if self.content_under_buttons.get() {
            bounds
        } else {
            RectF::new(leading_inset, 0.0, (bounds.width - leading_inset).max(0.0), bounds.height)
        });
    }

    fn pointer_press(&self, event: &PointerEvent) {
        let Some(window) = self.core.window() else { return };
        if event.button != MouseButton::Left || window.states().fullscreen {
            return;
        }
        if event.click_count == 2 {
            self.toggle_maximized();
        } else {
            window.start_move();
        }
    }
}

/// Holds the controls, so the pointer over any of them or the gaps between
/// them hovers the row as one.
struct ControlsZone {
    core: ViewCore,
    controls: [Rc<WindowControl>; 3],
}

impl ControlsZone {
    fn new(controls: [Rc<WindowControl>; 3]) -> Rc<ControlsZone> {
        let zone = new_view(|core| {
            core.set_tracks_hover(true);
            ControlsZone { core, controls }
        });
        for control in &zone.controls {
            zone.core.add_child(control.clone());
        }
        zone
    }
}

impl View for ControlsZone {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn hover_changed(&self) {
        let hovered = self.core.is_hovered();
        for control in &self.controls {
            control.set_group_hovered(hovered);
        }
    }
}

/// Whether `view` is a [`WindowHeader`].
pub fn is_window_header(view: &dyn View) -> bool {
    Any::type_id(view) == TypeId::of::<WindowHeader>()
}

/// Whether `view` lies inside a [`WindowHeader`] (not the header itself):
/// a press on such a view that moves the window drags it.
pub fn is_inside_header(view: &dyn View) -> bool {
    let mut current = view.core().parent();
    while let Some(ancestor) = current {
        if is_window_header(&*ancestor) {
            return true;
        }
        current = ancestor.core().parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use skia_safe as sk;

    use crate::geometry::{PointF, Rect};
    use crate::painter::Painter;
    use crate::view::{self, Container, ViewRc};
    use crate::wayland::{SurfaceEvent, SurfaceHandler, WindowStates};
    use crate::window::Window;
    use crate::window_controls::tests::write_raw;

    fn with_theme(colored: bool, dark: bool) {
        let base = if dark { Theme::dark() } else { Theme::light() };
        Theme::set_current(Theme { colored_window_controls: colored, ..base });
    }

    /// A header `width` wide, laid out.
    fn laid_out(header: &Rc<WindowHeader>, width: f64) {
        header.core().set_geometry(RectF::new(0.0, 0.0, width, header.height));
        header.layout();
    }

    /// A window holding the header across its top, laid out.
    fn window_with(header: &Rc<WindowHeader>, size: SizeF) -> Window {
        let window = Window::new();
        window.resize(size);
        window.set_content_view(header.as_view());
        view::layout_tree(&header.as_view());
        window
    }

    fn send(window: &Window, event: SurfaceEvent) {
        window.inner().surface_event(event);
    }

    fn click(window: &Window, at: PointF) {
        send(window, SurfaceEvent::PointerMotion(at));
        send(window, SurfaceEvent::PointerButton { button: MouseButton::Left, pressed: true, serial: 1 });
        send(window, SurfaceEvent::PointerButton { button: MouseButton::Left, pressed: false, serial: 2 });
    }

    fn configure(window: &Window, states: WindowStates) {
        send(window, SurfaceEvent::Configure { width: 0, height: 0, states });
    }

    /// The controls' row starts on a whole logical pixel, a half rounding
    /// up, while it keeps the fractional top margin. Plates sit 6 apart,
    /// coloured dots 1.
    #[test]
    fn controls_start_on_a_whole_pixel() {
        for colored in [false, true] {
            with_theme(colored, false);
            let spacing = if colored { 1.0 } else { 6.0 };
            let row = 3.0 * 22.0 + 2.0 * spacing;
            for (margin, row_x) in [(4.0, 9.0), (9.375, 14.0), (8.6, 14.0), (8.5, 14.0), (8.4, 13.0)] {
                let header = WindowHeader::new(48.0);
                let content = Container::new();
                header.set_content_view(content.as_view());
                header.set_button_margin(margin);
                laid_out(&header, 1100.0);
                assert_eq!(header.zone.core.geometry(), RectF::new(row_x, margin + 5.0, row, 22.0), "{margin}");
                let controls: Vec<RectF> = header.controls().iter().map(|control| control.core().geometry()).collect();
                assert_eq!(controls[0], RectF::new(0.0, 0.0, 22.0, 22.0));
                assert_eq!(controls[1].x, 22.0 + spacing);
                assert_eq!(controls[2].x, 44.0 + 2.0 * spacing);
                assert_eq!(content.core().geometry().x, row_x + row + spacing);
                assert_eq!(content.core().geometry().width, 1100.0 - (row_x + row + spacing));
                assert_eq!(header.leading_inset(), row_x + row + spacing);
                assert_eq!(header.buttons_top(), margin + 5.0);
            }
        }
        with_theme(false, false);
    }

    /// A low bar's smaller plates; coloured dots keep the full size there.
    #[test]
    fn dots_keep_their_size_in_a_low_bar() {
        for colored in [false, true] {
            with_theme(colored, false);
            let size: f64 = if colored { 22.0 } else { 16.0 };
            let header = WindowHeader::new(32.0);
            header.set_button_margin(0.0);
            header.set_buttons_centered(true);
            header.set_button_size(16.0);
            laid_out(&header, 600.0);
            assert_eq!(header.buttons_top(), ((32.0 - size) / 2.0).floor());
            for control in header.controls() {
                assert_eq!(control.core().geometry().size(), SizeF::new(size, size));
            }
        }
        with_theme(false, false);
    }

    /// Close, minimize and maximize from the start, 9 from it and 11 down
    /// in a bar of 44, 6 apart.
    #[test]
    fn centred_controls() {
        with_theme(false, false);
        let header = WindowHeader::new(44.0);
        header.set_buttons_centered(true);
        laid_out(&header, 300.0);
        assert_eq!(header.zone.core.geometry(), RectF::new(9.0, 11.0, 78.0, 22.0));
        let xs: Vec<f64> = header.controls().iter().map(|control| control.core().geometry().x).collect();
        assert_eq!(xs, [0.0, 28.0, 56.0]);
    }

    /// The default bar: the controls in the slot under a margin of 4.
    #[test]
    fn the_default_bar() {
        with_theme(false, false);
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        assert_eq!(header.size_hint(), SizeF::new(0.0, 40.0));
        laid_out(&header, 280.0);
        assert_eq!(header.zone.core.geometry(), RectF::new(9.0, 9.0, 78.0, 22.0));
        assert_eq!(header.leading_inset(), 93.0);
    }

    #[test]
    fn a_dialog_shows_its_close_alone_in_the_corner() {
        with_theme(false, false);
        let header = WindowHeader::new(window_controls::DIALOG_HEADER_HEIGHT);
        header.set_button_margin(8.0);
        header.set_close_only(true);
        laid_out(&header, 300.0);
        assert_eq!(header.zone.core.geometry(), RectF::new(10.0, 10.0, 22.0, 22.0));
        assert_eq!(header.close.artwork(), Artwork::DialogClose);
        assert!(!header.minimize.core().is_visible() && !header.maximize.core().is_visible());
        assert!(!header.maximize.core().is_enabled());
        assert_eq!(header.leading_inset(), 38.0);
        // Coloured dots leave a dialog's close a plate of full size.
        with_theme(true, false);
        header.set_button_size(16.0);
        header.layout();
        assert_eq!(header.zone.core.geometry(), RectF::new(10.0, 10.0, 22.0, 22.0));
        assert!(!header.close.state().is_dot());
        with_theme(false, false);
        header.set_close_only(false);
        header.layout();
        assert_eq!(header.close.artwork(), Artwork::Close);
        assert!(header.maximize.core().is_visible() && header.maximize.core().is_enabled());
    }

    #[test]
    fn hidden_controls_leave_no_gap() {
        with_theme(false, false);
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        header.set_minimize_visible(false);
        laid_out(&header, 300.0);
        assert_eq!(header.zone.core.geometry().width, 50.0);
        assert_eq!(header.maximize.core().geometry().x, 28.0);
    }

    #[test]
    fn content_under_the_controls_spans_the_bar() {
        with_theme(false, false);
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        let content = Container::new();
        header.set_content_view(content.as_view());
        header.set_content_under_buttons(true);
        laid_out(&header, 300.0);
        assert_eq!(content.core().geometry(), RectF::new(0.0, 0.0, 300.0, 40.0));
        // The controls stay over it, and over content set later.
        let replacement = Container::new();
        header.set_content_view(replacement.as_view());
        let children = header.core().children();
        assert_eq!(children.len(), 2);
        assert!(Rc::ptr_eq(&children[1], &header.zone.as_view()));
        assert!(content.core().parent().is_none());
        assert!(header.content_view().is_some_and(|view| Rc::ptr_eq(&view, &replacement.as_view())));
    }

    /// Plates light up one at a time; the gap between them lights neither.
    #[test]
    fn plates_hover_one_at_a_time() {
        with_theme(false, false);
        let header = WindowHeader::new(44.0);
        header.set_buttons_centered(true);
        let window = window_with(&header, SizeF::new(300.0, header.height));
        send(&window, SurfaceEvent::PointerEnter(PointF::new(48.0, 22.0)));
        assert!(!header.close.state().hovered && header.minimize.state().hovered);
        send(&window, SurfaceEvent::PointerMotion(PointF::new(34.0, 22.0)));
        assert!(header.controls().iter().all(|control| !control.state().hovered));
    }

    /// Dots show their glyphs across the whole row while the pointer is on
    /// it, gaps included.
    #[test]
    fn dots_light_up_with_their_row() {
        with_theme(true, false);
        let header = WindowHeader::new(44.0);
        header.set_buttons_centered(true);
        let window = window_with(&header, SizeF::new(300.0, header.height));
        for x in [31.5, 43.0, 66.0] {
            send(&window, SurfaceEvent::PointerMotion(PointF::new(x, 22.0)));
            assert!(header.controls().iter().all(|control| control.state().hovered), "{x}");
        }
        send(&window, SurfaceEvent::PointerMotion(PointF::new(200.0, 22.0)));
        assert!(header.controls().iter().all(|control| !control.state().hovered));
        with_theme(false, false);
    }

    #[test]
    fn close_asks_the_window_to_close() {
        with_theme(false, false);
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        let window = window_with(&header, SizeF::new(300.0, header.height));
        let asked = Rc::new(Cell::new(0));
        let counted = asked.clone();
        window.set_on_close_requested(move || counted.set(counted.get() + 1));
        click(&window, PointF::new(20.0, 20.0));
        assert_eq!(asked.get(), 1);
        // A press on a control that moves on drags the window instead.
        send(&window, SurfaceEvent::PointerMotion(PointF::new(20.0, 20.0)));
        send(&window, SurfaceEvent::PointerButton { button: MouseButton::Left, pressed: true, serial: 3 });
        send(&window, SurfaceEvent::PointerMotion(PointF::new(20.0, 40.0)));
        send(&window, SurfaceEvent::PointerButton { button: MouseButton::Left, pressed: false, serial: 4 });
        assert_eq!(asked.get(), 1);
        assert!(!header.close.state().pressed);
    }

    #[test]
    fn controls_follow_the_window() {
        with_theme(false, false);
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        let window = window_with(&header, SizeF::new(300.0, header.height));
        assert!(!header.close.state().active);
        assert_eq!(header.maximize.current_artwork(), Artwork::Maximize);
        configure(&window, WindowStates { activated: true, maximized: true, ..WindowStates::default() });
        assert!(header.close.state().active);
        assert_eq!(header.maximize.current_artwork(), Artwork::Restore);
        header.set_maximize_enabled(false);
        assert!(!header.maximize.state().enabled);
        header.set_dark_mode(Some(true));
        assert!(header.controls().iter().all(|control| control.state().dark));
        header.set_dark_mode(None);
        assert!(!header.close.state().dark);
    }

    #[test]
    fn views_inside_a_header_drag_the_window() {
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        let content = Container::new();
        let inner = Container::new();
        content.core().add_child(inner.as_view());
        header.set_content_view(content.as_view());
        let outside = Container::new();
        assert!(is_window_header(&*header));
        assert!(!is_window_header(&*content));
        let header_view: Rc<dyn View> = header.as_view();
        assert!(is_window_header(&*header_view));
        assert!(is_inside_header(&*header.close));
        assert!(is_inside_header(&*inner));
        assert!(!is_inside_header(&*header));
        assert!(!is_inside_header(&*outside));
    }

    /// The header and its children painted alone at `scale`, transparent
    /// around them.
    fn grab(header: &Rc<WindowHeader>, scale: f64) -> sk::Image {
        let geometry = header.core().geometry();
        let width = (geometry.width * scale).ceil() as i32;
        let height = (geometry.height * scale).ceil() as i32;
        let mut surface = sk::surfaces::raster_n32_premul((width, height)).expect("a raster surface");
        surface.canvas().clear(sk::Color::TRANSPARENT);
        {
            let mut painter = Painter::new(surface.canvas(), scale);
            painter.translate(PointF::new(-geometry.x, -geometry.y));
            view::paint_tree(&header.as_view(), &mut painter);
        }
        surface.image_snapshot()
    }

    #[test]
    fn paints_its_controls_where_they_lie() {
        with_theme(false, false);
        let header = WindowHeader::new(DEFAULT_HEIGHT);
        header.set_maximize_enabled(false);
        let _window = window_with(&header, SizeF::new(280.0, 40.0));
        let image = grab(&header, 2.0);
        assert_eq!((image.width(), image.height()), (560, 80));
        let alone = window_controls::render(&header.close.state(), 2.0).expect("a render");
        // The close control lies at (9, 9); a render leaves 5 around it.
        let pixels = window_controls::tests::bgra(&image);
        let reference = window_controls::tests::bgra(&alone);
        let area = Rect::new(8 * 2, 8 * 2, 24 * 2, 24 * 2);
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                let at = ((y * 560 + x) * 4) as usize;
                let from = (((y - 8) * 64 + (x - 8)) * 4) as usize;
                assert_eq!(pixels[at..at + 4], reference[from..from + 4], "{x},{y}");
            }
        }
    }

    /// Writes a header 280 by 40 with maximize off, in every look and at
    /// three scales, as raw premultiplied BGRA files (a little-endian width
    /// and height, then the rows) in `$DANPHE_RENDER_DIR`, for comparing
    /// with reference renders.
    #[test]
    #[ignore]
    fn write_renders() {
        let Some(directory) = std::env::var_os("DANPHE_RENDER_DIR") else { return };
        let directory = std::path::PathBuf::from(directory);
        for colored in [false, true] {
            for dark in [false, true] {
                for active in [false, true] {
                    for hover in ["none", "minimize"] {
                        for (scale, scale_name) in [(1.0, "1"), (1.25, "1.25"), (2.0, "2")] {
                            with_theme(colored, dark);
                            let header = WindowHeader::new(DEFAULT_HEIGHT);
                            header.set_maximize_enabled(false);
                            let window = window_with(&header, SizeF::new(280.0, 40.0));
                            configure(&window, WindowStates { activated: active, ..WindowStates::default() });
                            if hover == "minimize" {
                                let x = if colored { 9.0 + 23.0 + 11.0 } else { 9.0 + 28.0 + 11.0 };
                                send(&window, SurfaceEvent::PointerEnter(PointF::new(x, 20.0)));
                            }
                            let file = format!(
                                "header-{}-{}-{}-{hover}-{scale_name}.raw",
                                if colored { "colored" } else { "plate" },
                                if dark { "dark" } else { "light" },
                                if active { "active" } else { "inactive" },
                            );
                            write_raw(&directory.join(file), &grab(&header, scale));
                        }
                    }
                }
            }
        }
        with_theme(false, false);
    }
}
