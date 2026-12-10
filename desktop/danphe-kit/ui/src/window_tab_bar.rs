// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The document tab bar of the terminal, the text editor and the file
//! manager: tabs on a pill-shaped track, the current one raised on it; only
//! it or the hovered tab shows a close button. Tabs are dragged to reorder
//! them and dragged off the bar to detach them; a crowded bar scrolls
//! (wheel or touchpad), its strip clipped to the pill. The program owns the
//! documents: the bar reports what the person asked for and the program
//! changes the tabs.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::animation::{FrameClient, Ticker};
use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{KeyEvent, MouseButton, PointerEvent, ScrollEvent};
use crate::geometry::{Color, Margins, PointF, RectF, SizeF};
use crate::icon::IconLoader;
use crate::keys;
use crate::label::Label;
use crate::painter::{Corners, Painter, RoundedShape};
use crate::text::{Elide, TextAlignment};
use crate::text_field::TextField;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, downcast, new_view};
use crate::window::Window;
use crate::window_header::WindowHeader;

// The bar's timings and sizes.
const SLIDE_MS: i32 = 150;
const LAG_MS: i32 = 120;
const DRAG_THRESHOLD: f64 = 8.0;
const DETACH_DISTANCE: f64 = 16.0;
const AUTO_SCROLL_EDGE: f64 = 24.0;
// 8 px every 30 ms.
const AUTO_SCROLL_SPEED: f64 = 8.0 / 30.0;

fn out_cubic(t: f64) -> f64 {
    let u = 1.0 - t;
    1.0 - u * u * u
}

// A value easing from one number to another over a time on the frames.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
struct Tween {
    from: f64,
    to: f64,
    start_ns: u64,
    duration_ms: i32,
    active: bool,
}

impl Tween {
    fn at_rest(value: f64, now: u64) -> Tween {
        Tween { from: value, to: value, start_ns: now, duration_ms: 0, active: true }
    }

    fn value(&self, now: u64) -> f64 {
        if !self.active || self.duration_ms <= 0 || now <= self.start_ns {
            return if self.active && now <= self.start_ns { self.from } else { self.to };
        }
        let t = (now - self.start_ns) as f64 / (f64::from(self.duration_ms) * 1e6);
        if t >= 1.0 { self.to } else { self.from + (self.to - self.from) * out_cubic(t) }
    }

    fn start(&mut self, from: f64, to: f64, duration_ms: i32, now: u64) {
        *self = Tween { from, to, start_ns: now, duration_ms, active: true };
    }

    fn running(&self, now: u64) -> bool {
        self.active && self.duration_ms > 0 && now < self.start_ns + self.duration_ms as u64 * 1_000_000
    }
}

// Runs the bar on its window's frames, remembering the frame's time.
struct BarTicker {
    bar: Weak<WindowTabBar>,
    ticker: RefCell<Option<Ticker>>,
    frame_ns: Cell<u64>,
}

impl BarTicker {
    fn new(window: &Window, bar: Weak<WindowTabBar>) -> Rc<BarTicker> {
        let ticker = Rc::new(BarTicker { bar, ticker: RefCell::new(None), frame_ns: Cell::new(0) });
        let client: Weak<dyn FrameClient> = Rc::downgrade(&ticker) as Weak<dyn FrameClient>;
        *ticker.ticker.borrow_mut() = Some(Ticker::new(Some(window), client));
        ticker
    }

    fn window(&self) -> Option<Window> {
        self.ticker.borrow().as_ref().and_then(Ticker::window)
    }

    fn run(&self) {
        if let Some(ticker) = self.ticker.borrow().as_ref() {
            ticker.start();
        }
    }

    fn halt(&self) {
        if let Some(ticker) = self.ticker.borrow().as_ref() {
            ticker.stop();
        }
    }
}

impl FrameClient for BarTicker {
    fn tick(&self, frame_time_ns: u64) {
        self.frame_ns.set(frame_time_ns);
        if let Some(bar) = self.bar.upgrade() {
            bar.tick(frame_time_ns);
        }
    }
}

struct CloseButton {
    core: ViewCore,
    bar: Weak<WindowTabBar>,
    tab: Weak<Tab>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
}

impl View for CloseButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        self.core.is_visible()
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(bar) = self.bar.upgrade() else { return };
        let bounds = self.core.local_rect();
        let text = bar.text_color();
        if self.hovered.get() {
            let plate = if self.pressed.get() { text.with_alpha(0.16) } else { bar.hover_color() };
            painter.fill_rounded_rect(bounds, bounds.height / 2.0, plate, Corners::Circular);
        }
        let area = painter.snapped_rect(bounds);
        let Some(glyph) = IconLoader::with(|loader| loader.glyph("close", area.width, text, 1.0)) else { return };
        painter.save();
        painter.multiply_opacity(if self.hovered.get() { 1.0 } else { 0.6 });
        painter.draw_image_at(&glyph, area.x, area.y);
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
        self.pressed.set(event.button == MouseButton::Left);
        self.core.request_paint();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let clicked = self.pressed.replace(false) && self.core.local_rect().contains(event.position);
        self.core.request_paint();
        let (true, Some(bar), Some(tab)) = (clicked, self.bar.upgrade(), self.tab.upgrade()) else { return };
        let index = tab.index();
        let handler = bar.on_close_requested.borrow().clone();
        if let Some(handler) = handler {
            handler(index);
        }
    }
}

struct Tab {
    core: ViewCore,
    bar: Weak<WindowTabBar>,
    title: RefCell<String>,
    label: Rc<Label>,
    close: Rc<CloseButton>,
    editor: RefCell<Option<Rc<TextField>>>,
    modified: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    press_button: Cell<MouseButton>,
    press_x: Cell<f64>,
    press_y: Cell<f64>,
    did_drag: Cell<bool>,
    // Dragged, but a lone tab that may not move.
    held: Cell<bool>,
    detached: Cell<bool>,
    // The slot the tab stands for and the glide towards it.
    slot: Cell<f64>,
    last_slot: Cell<f64>,
    shift: Cell<Tween>,
    landing: Cell<bool>,
    placed: Cell<bool>,
}

impl Tab {
    fn new(bar: &Rc<WindowTabBar>, title: &str) -> Rc<Tab> {
        let label = Label::new(title);
        label.set_font_size(12.0);
        label.set_elide(Elide::Middle);
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        let tab = crate::view::new_view_cyclic(|core, this: &Weak<Tab>| {
            let close = new_view(|core| CloseButton {
                core,
                bar: Rc::downgrade(bar),
                tab: this.clone(),
                hovered: Cell::new(false),
                pressed: Cell::new(false),
            });
            Tab {
                core: core,
                bar: Rc::downgrade(bar),
                title: RefCell::new(title.to_owned()),
                label: label.clone(),
                close,
                editor: RefCell::new(None),
                modified: Cell::new(false),
                hovered: Cell::new(false),
                pressed: Cell::new(false),
                press_button: Cell::new(MouseButton::Left),
                press_x: Cell::new(0.0),
                press_y: Cell::new(0.0),
                did_drag: Cell::new(false),
                held: Cell::new(false),
                detached: Cell::new(false),
                slot: Cell::new(0.0),
                last_slot: Cell::new(0.0),
                shift: Cell::new(Tween::default()),
                landing: Cell::new(false),
                placed: Cell::new(false),
            }
        });
        tab.core.add_child(label.as_view());
        tab.core.add_child(tab.close.as_view());
        tab
    }

    fn index(&self) -> i32 {
        let Some(bar) = self.bar.upgrade() else { return -1 };
        let tabs = bar.tabs.borrow();
        tabs.iter().position(|tab| std::ptr::eq(&**tab, self)).map_or(-1, |index| index as i32)
    }

    fn set_title(&self, title: &str) {
        *self.title.borrow_mut() = title.to_owned();
        self.label.set_text(title);
        self.core.request_layout();
    }

    fn set_modified(&self, modified: bool) {
        self.modified.set(modified);
        self.core.request_paint();
    }

    fn hovered(&self) -> bool {
        self.hovered.get() || self.close.hovered.get()
    }

    fn raised(&self, bar: &WindowTabBar) -> bool {
        let i = self.index();
        i == bar.current.get() || i == bar.drag_index.get() || self.landing.get()
    }

    fn close_shown(&self, bar: &WindowTabBar) -> bool {
        let i = self.index();
        (i == bar.current.get() || self.hovered()) && bar.drag_index.get() < 0 && bar.editing.get() != i
    }

    fn update_look(&self, bar: &WindowTabBar) {
        let i = self.index();
        let selected = i == bar.current.get();
        self.label.set_weight(if selected { 500 } else { 400 });
        let text = bar.text_recipe();
        self.label.set_color(Some(if selected { text } else { with_alpha(text, 0.6) }));
        self.label.core().set_visible(bar.editing.get() != i);
        self.close.core.set_visible(self.close_shown(bar));
        self.core.request_paint();
    }

    fn start_editing(&self, bar: &Rc<WindowTabBar>) {
        let editor = self.editor.borrow().clone();
        let editor = match editor {
            Some(editor) => editor,
            None => {
                let editor = TextField::new("");
                editor.set_frame_visible(false);
                editor.set_fades_when_disabled(false);
                editor.set_text_margins(0.0, 0.0);
                editor.set_font_size(12.0);
                editor.set_context_menu_enabled(false);
                let (weak_bar, weak_tab) = (Rc::downgrade(bar), self.core.view().map(|view| Rc::downgrade(&view)));
                let weak_editor = Rc::downgrade(&editor);
                editor.set_on_accepted(move || {
                    let (Some(bar), Some(tab), Some(editor)) =
                        (weak_bar.upgrade(), weak_tab.as_ref().and_then(Weak::upgrade), weak_editor.upgrade())
                    else {
                        return;
                    };
                    let Some(tab) = downcast::<Tab>(&tab) else { return };
                    let i = tab.index();
                    let text = editor.text();
                    bar.editing.set(-1);
                    bar.update_slots();
                    let handler = bar.on_rename_requested.borrow().clone();
                    if let Some(handler) = handler {
                        handler(i, &text);
                    }
                });
                let (weak_bar, weak_tab) = (Rc::downgrade(bar), self.core.view().map(|view| Rc::downgrade(&view)));
                editor.set_on_editing_finished(move || {
                    let (Some(bar), Some(tab)) = (weak_bar.upgrade(), weak_tab.as_ref().and_then(Weak::upgrade)) else {
                        return;
                    };
                    let Some(tab) = downcast::<Tab>(&tab) else { return };
                    if bar.editing.get() == tab.index() {
                        bar.editing.set(-1);
                        bar.update_slots();
                    }
                });
                self.core.add_child(editor.as_view());
                *self.editor.borrow_mut() = Some(editor.clone());
                editor
            }
        };
        let text = bar.text_recipe();
        editor.set_text_color(Some(text));
        editor.set_selection_colors(Some(with_alpha(text, 0.25)), Some(text));
        editor.set_text(&self.title.borrow());
        editor.core().set_visible(true);
        editor.select_all();
        editor.core().set_focus(crate::event::FocusReason::Other);
        self.core.request_layout();
    }

    fn stop_editing(&self) {
        if let Some(editor) = self.editor.borrow().as_ref() {
            editor.core().set_visible(false);
        }
    }

    fn glide_from(&self, bar: &WindowTabBar, drawn_slot: f64, now: u64) {
        if bar.sliding() {
            let mut shift = self.shift.get();
            shift.start(drawn_slot - self.slot.get(), 0.0, SLIDE_MS, now);
            self.shift.set(shift);
        } else {
            self.shift.set(Tween::default());
            self.landing.set(false);
        }
        self.last_slot.set(self.slot.get());
    }

    fn drawn_slot(&self, now: u64) -> f64 {
        self.slot.get() + self.shift.get().value(now)
    }
}

// A tween's value scaled: a recipe at another alpha.
fn with_alpha(recipe: ColorRecipe, alpha: f64) -> ColorRecipe {
    match recipe {
        ColorRecipe::Fixed(color) => ColorRecipe::Fixed(color.with_alpha(alpha)),
        ColorRecipe::Same(id) => ColorRecipe::WithAlpha(id, alpha),
        other => ColorRecipe::Fixed(other.resolve().with_alpha(alpha)),
    }
}

impl View for Tab {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        // A title long enough to reach the close button keeps clear of it
        // whether or not the button shows, so hovering never elides it
        // again.
        let margin = if self.label.size_hint().width > bounds.width - 56.0 { 28.0 } else { 12.0 };
        self.label.core().set_geometry(RectF::new(margin, 0.0, (bounds.width - 2.0 * margin).max(0.0), bounds.height));
        self.close.core.set_geometry(RectF::new(8.0, ((bounds.height - 16.0) / 2.0).round(), 16.0, 16.0));
        if let Some(editor) = self.editor.borrow().as_ref() {
            editor.core().set_geometry(RectF::new(16.0, 0.0, (bounds.width - 32.0).max(0.0), bounds.height));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(bar) = self.bar.upgrade() else { return };
        let i = self.index();
        let bounds = self.core.local_rect();
        let pill = bounds.adjusted(2.0, 2.0, -2.0, -2.0);
        let selected = self.raised(&bar);
        let mut fill = Color::TRANSPARENT;
        if selected {
            fill = bar.selected_color();
        } else if self.pressed.get() && bar.pressed_feedback.get() {
            fill = bar.text_color().with_alpha(0.10);
        } else if self.hovered() || i == bar.spring_load.get() {
            fill = bar.hover_color();
        }
        if fill.a > 0 {
            let edge = if selected { bar.colors().get(ColorId::WINDOW_TAB_BAR_SELECTED_EDGE) } else { Color::TRANSPARENT };
            painter.draw_smooth_rectangle(pill, pill.height / 2.0, fill, if edge.a > 0 { 1.0 } else { 0.0 }, edge);
        }
        // Between two resting tabs only; a raised or hovered pill has its
        // own edge.
        let current = bar.current.get();
        if !bar.sliding() && i < bar.count() - 1 && i != current && !self.hovered() && current != i + 1 {
            painter.fill_rect(
                RectF::new(bounds.width - 1.0, ((bounds.height - 14.0) / 2.0).round(), 1.0, 14.0),
                bar.separator_color(),
            );
        }
        // The editor's dot, in the close button's place.
        if self.modified.get() && !self.close_shown(&bar) && bar.editing.get() != i {
            let button = self.close.core.geometry();
            painter.fill_ellipse(RectF::new(button.x + 4.0, button.y + 4.0, 8.0, 8.0), bar.text_color().with_alpha(0.6));
        }
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        if let Some(bar) = self.bar.upgrade() {
            bar.update_slots();
        }
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        if let Some(bar) = self.bar.upgrade() {
            bar.update_slots();
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        let Some(bar) = self.bar.upgrade() else { return };
        self.press_button.set(event.button);
        self.pressed.set(true);
        self.did_drag.set(false);
        self.detached.set(false);
        let in_bar = bar.core.map_from_window(self.core.map_to_window(event.position));
        self.press_x.set(in_bar.x - bar.track_insets.get().left + bar.scroll_x.get());
        self.press_y.set(in_bar.y);
        self.core.request_paint();
    }

    fn pointer_move(&self, event: &PointerEvent) {
        let Some(bar) = self.bar.upgrade() else { return };
        if !self.pressed.get()
            || self.press_button.get() != MouseButton::Left
            || self.detached.get()
            || bar.editing.get() == self.index()
        {
            return;
        }
        let in_bar = bar.core.map_from_window(self.core.map_to_window(event.position));
        let x = in_bar.x - bar.track_insets.get().left + bar.scroll_x.get();
        let y = in_bar.y;
        if !self.did_drag.get()
            && ((x - self.press_x.get()).abs() > DRAG_THRESHOLD || (y - self.press_y.get()).abs() > DRAG_THRESHOLD)
        {
            self.did_drag.set(true);
            self.held.set(bar.count() == 1 && !bar.lone_tab_draggable.get());
            if !self.held.get() {
                bar.begin_drag(self.index(), self.press_x.get());
            }
        }
        if self.did_drag.get() && (y < -DETACH_DISTANCE || y > bar.core.local_rect().height + DETACH_DISTANCE) {
            self.did_drag.set(false);
            self.detached.set(true);
            bar.detach(self.index(), self.core.map_to_window(event.position));
            return;
        }
        if self.did_drag.get() && !self.held.get() {
            bar.update_drag(x - bar.scroll_x.get());
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let Some(bar) = self.bar.upgrade() else { return };
        self.pressed.set(false);
        self.core.request_paint();
        if self.detached.get() {
            // The press ended on the bar: the tab stays.
            bar.cancel_detach();
            return;
        }
        if self.did_drag.replace(false) {
            if !self.held.get() {
                bar.end_drag(true);
            }
            return;
        }
        if !self.core.local_rect().contains(event.position) || event.button != self.press_button.get() {
            return;
        }
        let i = self.index();
        match event.button {
            MouseButton::Middle => {
                let handler = bar.on_close_requested.borrow().clone();
                if let Some(handler) = handler {
                    handler(i);
                }
            }
            MouseButton::Right => {
                let handler = bar.on_context_menu_requested.borrow().clone();
                if let Some(handler) = handler {
                    handler(i, self.core.map_to_window(event.position));
                }
            }
            MouseButton::Left => {
                bar.set_current_index(i);
                let handler = bar.on_current_changed.borrow().clone();
                if let Some(handler) = handler {
                    handler(i);
                }
            }
            _ => {}
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        let editing = self.editor.borrow().as_ref().is_some_and(|editor| editor.core().is_visible());
        if event.key == keys::ESCAPE && editing {
            if let Some(bar) = self.bar.upgrade() {
                bar.editing.set(-1);
                bar.update_slots();
            }
            return true;
        }
        false
    }
}

// The track and the tabs, clipped to the pill while crowded.
struct Strip {
    core: ViewCore,
    bar: Weak<WindowTabBar>,
}

impl View for Strip {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(bar) = self.bar.upgrade() else { return };
        let width = bar.track_width_tween.get().value(bar.now());
        let track = RectF::new(-bar.scroll_x.get(), 0.0, width, self.core.local_rect().height);
        painter.draw_smooth_rectangle(track, track.height / 2.0, bar.track_color(), 0.0, Color::TRANSPARENT);
    }

    fn scroll(&self, event: &ScrollEvent) -> bool {
        let Some(bar) = self.bar.upgrade() else { return false };
        if bar.content_width() <= self.core.local_rect().width || bar.drag_index.get() >= 0 {
            return false;
        }
        // Either direction moves the strip: a wheel turns vertically.
        let delta = if event.delta_x.abs() > event.delta_y.abs() { event.delta_x } else { event.delta_y };
        bar.set_scroll(bar.scroll_x.get() + delta);
        true
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left || event.click_count != 2 {
            return;
        }
        let mut current = self.core.parent();
        while let Some(view) = current {
            if let Some(header) = downcast::<WindowHeader>(&view) {
                header.toggle_maximized();
                return;
            }
            current = view.core().parent();
        }
    }
}

// A tab dragged in from another window.
struct Ghost {
    core: ViewCore,
    label: Rc<Label>,
    fill: Cell<Color>,
    border: Cell<Color>,
}

impl Ghost {
    fn new() -> Rc<Ghost> {
        let label = Label::new("");
        label.set_font_size(12.0);
        label.set_weight(500);
        label.set_elide(Elide::Middle);
        label.set_text_alignment(TextAlignment::Center);
        label.set_vertically_centered(true);
        let ghost = new_view(|core| Ghost {
            core,
            label: label.clone(),
            fill: Cell::new(Color::TRANSPARENT),
            border: Cell::new(Color::TRANSPARENT),
        });
        ghost.core.add_child(label.as_view());
        ghost
    }

    fn set(&self, title: &str, fill: Color, border: Color, text: Color) {
        self.label.set_text(title);
        self.label.set_color(Some(text.into()));
        self.fill.set(fill);
        self.border.set(border);
        self.core.request_paint();
    }
}

impl View for Ghost {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.label.core().set_geometry(self.core.local_rect().adjusted(12.0, 0.0, -12.0, 0.0));
    }

    fn paint(&self, painter: &mut Painter) {
        let pill = self.core.local_rect().adjusted(2.0, 2.0, -2.0, -2.0);
        painter.draw_rounded_rect(
            pill,
            RoundedShape::new(pill.height / 2.0, 0.0, Corners::Circular),
            self.fill.get(),
            1.0,
            self.border.get(),
        );
    }
}

type IndexHandler = RefCell<Option<Rc<dyn Fn(i32)>>>;
type PointHandler = RefCell<Option<Rc<dyn Fn(i32, PointF)>>>;

pub struct WindowTabBar {
    core: ViewCore,
    this: RefCell<Weak<WindowTabBar>>,
    strip: Rc<Strip>,
    ghost: Rc<Ghost>,
    tabs: RefCell<Vec<Rc<Tab>>>,
    ticker: RefCell<Option<Rc<BarTicker>>>,
    current: Cell<i32>,
    dark_mode: Cell<Option<bool>>,
    text_color: Cell<Option<ColorRecipe>>,
    minimum_tab_width: Cell<f64>,
    maximum_tab_width: Cell<f64>,
    track_insets: Cell<Margins>,
    pressed_feedback: Cell<bool>,
    lone_tab_draggable: Cell<bool>,
    spring_load: Cell<i32>,

    scroll_x: Cell<f64>,
    slot_width: Cell<Tween>,
    track_width_tween: Cell<Tween>,
    settle_until: Cell<u64>,
    last_tick_ns: Cell<u64>,
    laid_out_width: Cell<f64>,

    drag_index: Cell<i32>,
    drop_index: Cell<i32>,
    drag_x: Cell<f64>,
    pointer_x: Cell<f64>,
    grab_offset: Cell<f64>,
    drag_lag: Cell<Tween>,
    leaving: Cell<i32>,

    incoming: Cell<bool>,
    incoming_title: RefCell<String>,
    incoming_x: Cell<f64>,
    arrival_slot: Cell<f64>,

    editing: Cell<i32>,

    on_current_changed: IndexHandler,
    on_close_requested: IndexHandler,
    on_move_requested: RefCell<Option<Rc<dyn Fn(i32, i32)>>>,
    on_detach_requested: PointHandler,
    on_rename_requested: RefCell<Option<Rc<dyn Fn(i32, &str)>>>,
    on_context_menu_requested: PointHandler,
}

impl WindowTabBar {
    pub fn new() -> Rc<WindowTabBar> {
        let bar = crate::view::new_view_cyclic(|core, this: &Weak<WindowTabBar>| {
            let strip = new_view(|core| {
                core.set_clips_children(true);
                // The track around and after the tabs is the header's.
                core.set_moves_window(true);
                Strip { core, bar: this.clone() }
            });
            WindowTabBar {
                core: core,
                this: RefCell::new(this.clone()),
                strip,
                ghost: Ghost::new(),
                tabs: RefCell::new(Vec::new()),
                ticker: RefCell::new(None),
                current: Cell::new(0),
                dark_mode: Cell::new(None),
                text_color: Cell::new(None),
                minimum_tab_width: Cell::new(140.0),
                maximum_tab_width: Cell::new(220.0),
                track_insets: Cell::new(Margins::default()),
                pressed_feedback: Cell::new(false),
                lone_tab_draggable: Cell::new(true),
                spring_load: Cell::new(-1),
                scroll_x: Cell::new(0.0),
                slot_width: Cell::new(Tween::default()),
                track_width_tween: Cell::new(Tween::default()),
                settle_until: Cell::new(0),
                last_tick_ns: Cell::new(0),
                laid_out_width: Cell::new(-1.0),
                drag_index: Cell::new(-1),
                drop_index: Cell::new(-1),
                drag_x: Cell::new(0.0),
                pointer_x: Cell::new(0.0),
                grab_offset: Cell::new(0.0),
                drag_lag: Cell::new(Tween::default()),
                leaving: Cell::new(-1),
                incoming: Cell::new(false),
                incoming_title: RefCell::new(String::new()),
                incoming_x: Cell::new(0.0),
                arrival_slot: Cell::new(-1.0),
                editing: Cell::new(-1),
                on_current_changed: RefCell::new(None),
                on_close_requested: RefCell::new(None),
                on_move_requested: RefCell::new(None),
                on_detach_requested: RefCell::new(None),
                on_rename_requested: RefCell::new(None),
                on_context_menu_requested: RefCell::new(None),
            }
        });
        bar.core.add_child(bar.strip.as_view());
        bar.strip.core.add_child(bar.ghost.as_view());
        bar.ghost.core.set_visible(false);
        bar
    }

    /// A tab clicked.
    pub fn set_on_current_changed(&self, handler: impl Fn(i32) + 'static) {
        *self.on_current_changed.borrow_mut() = Some(Rc::new(handler));
    }

    /// Its close button, or a middle click.
    pub fn set_on_close_requested(&self, handler: impl Fn(i32) + 'static) {
        *self.on_close_requested.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_move_requested(&self, handler: impl Fn(i32, i32) + 'static) {
        *self.on_move_requested.borrow_mut() = Some(Rc::new(handler));
    }

    /// Dragged 16 px above or below the bar; the point is the pointer in
    /// the window. The press goes on, so a drag can start from it.
    pub fn set_on_detach_requested(&self, handler: impl Fn(i32, PointF) + 'static) {
        *self.on_detach_requested.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_rename_requested(&self, handler: impl Fn(i32, &str) + 'static) {
        *self.on_rename_requested.borrow_mut() = Some(Rc::new(handler));
    }

    /// A right click on a tab, the pointer in the window: the program opens
    /// its menu.
    pub fn set_on_context_menu_requested(&self, handler: impl Fn(i32, PointF) + 'static) {
        *self.on_context_menu_requested.borrow_mut() = Some(Rc::new(handler));
    }

    fn rc(&self) -> Option<Rc<WindowTabBar>> {
        self.this.borrow().upgrade()
    }

    fn tab(&self, index: i32) -> Option<Rc<Tab>> {
        if index < 0 {
            return None;
        }
        self.tabs.borrow().get(index as usize).cloned()
    }

    fn now(&self) -> u64 {
        self.ticker.borrow().as_ref().map_or(0, |ticker| ticker.frame_ns.get())
    }

    // The bar's own colour mode's colours.
    fn colors(&self) -> Rc<ColorProvider> {
        ColorProvider::for_mode(self.dark_mode.get().unwrap_or_else(|| Theme::with(|theme| theme.dark_mode)))
    }

    fn text_color(&self) -> Color {
        self.text_color.get().map_or_else(|| Theme::with(|theme| theme.text), ColorRecipe::resolve)
    }

    fn text_recipe(&self) -> ColorRecipe {
        self.text_color.get().unwrap_or(ColorRecipe::Same(ColorId::TEXT))
    }

    fn track_color(&self) -> Color {
        self.colors().get(ColorId::WINDOW_TAB_BAR_TRACK)
    }

    fn selected_color(&self) -> Color {
        self.colors().get(ColorId::WINDOW_TAB_BAR_SELECTED)
    }

    fn hover_color(&self) -> Color {
        self.text_color().with_alpha(0.05)
    }

    fn separator_color(&self) -> Color {
        self.text_color().with_alpha(0.12)
    }

    pub fn count(&self) -> i32 {
        self.tabs.borrow().len() as i32
    }

    pub fn tab_title(&self, index: i32) -> String {
        self.tab(index).map(|tab| tab.title.borrow().clone()).unwrap_or_default()
    }

    fn slot_count(&self) -> i32 {
        self.count() + i32::from(self.incoming.get()) - i32::from(self.leaving.get() >= 0)
    }

    fn tab_width(&self) -> f64 {
        let slots = self.slot_count();
        if slots <= 0 {
            return 0.0;
        }
        let width = (self.core.local_rect().width - self.track_insets.get().horizontal()).max(0.0);
        let mut each = width / f64::from(slots);
        if self.maximum_tab_width.get() > 0.0 {
            each = each.min(self.maximum_tab_width.get());
        }
        each.max(self.minimum_tab_width.get())
    }

    fn content_width(&self) -> f64 {
        self.tab_width() * f64::from(self.slot_count())
    }

    /// The track's width now, in the bar: an editor's "+" sits after it.
    pub fn track_width(&self) -> f64 {
        // At rest it follows the bar's width at once, before the bar lays
        // out.
        if self.sliding() { self.track_width_tween.get().value(self.now()) } else { self.content_width() }
    }

    fn sliding(&self) -> bool {
        self.drag_index.get() >= 0 || self.incoming.get() || self.now() < self.settle_until.get()
    }

    fn restart_settle(&self) {
        // Every edge of a drag restarts it first: glides that follow the
        // edge would otherwise still see no sliding and jump.
        self.settle_until.set(self.now() + SLIDE_MS as u64 * 1_000_000);
    }

    fn slot_for(&self, index: i32) -> f64 {
        if self.incoming.get() {
            return f64::from(index + i32::from(index >= self.incoming_index()));
        }
        let leaving = self.leaving.get();
        if leaving >= 0 {
            return f64::from(index - i32::from(index > leaving));
        }
        let drag = self.drag_index.get();
        if drag < 0 || index == drag {
            return f64::from(index);
        }
        let without = index - i32::from(index > drag);
        f64::from(without + i32::from(without >= self.drop_index.get()))
    }

    /// Where an incoming tab would drop, or -1.
    pub fn incoming_index(&self) -> i32 {
        if !self.incoming.get() {
            return -1;
        }
        let width = self.tab_width().max(1.0);
        let at = ((self.incoming_x.get() - self.track_insets.get().left + self.scroll_x.get()) / width - 0.5).round();
        (at as i32).clamp(0, self.count())
    }

    pub fn insert_tab(&self, index: i32, title: &str) {
        let Some(this) = self.rc() else { return };
        let index = index.clamp(0, self.count());
        let tab = Tab::new(&this, title);
        self.strip.core.add_child(tab.as_view());
        // The ghost stays above the tabs.
        self.strip.core.raise_child(&self.ghost.as_view());
        self.tabs.borrow_mut().insert(index as usize, tab.clone());
        if self.current.get() >= index && self.count() > 1 {
            self.current.set(self.current.get() + 1);
        }
        if self.leaving.get() >= index {
            self.leaving.set(self.leaving.get() + 1);
        }
        // A rename or a drag stays with its tab.
        if self.editing.get() >= index {
            self.editing.set(self.editing.get() + 1);
        }
        if self.drag_index.get() >= index {
            self.drag_index.set(self.drag_index.get() + 1);
            self.drop_index.set((self.drop_index.get() + 1).clamp(0, self.count() - 1));
        }
        tab.slot.set(self.slot_for(index));
        tab.last_slot.set(tab.slot.get());
        // A tab dropped in from another window glides from where it was
        // drawn.
        if self.arrival_slot.get() >= 0.0 {
            tab.landing.set(true);
            let mut shift = Tween::default();
            shift.start(self.arrival_slot.get() - tab.slot.get(), 0.0, SLIDE_MS, self.now());
            tab.shift.set(shift);
            self.arrival_slot.set(-1.0);
        }
        tab.placed.set(true);
        self.update_slots();
    }

    pub fn remove_tab(&self, index: i32) {
        if index < 0 || index >= self.count() {
            return;
        }
        let tab = self.tabs.borrow_mut().remove(index as usize);
        let leaving = self.leaving.get();
        if leaving == index {
            self.leaving.set(-1);
        } else if leaving > index {
            self.leaving.set(leaving - 1);
        }
        let editing = self.editing.get();
        if editing == index {
            self.editing.set(-1);
        } else if editing > index {
            self.editing.set(editing - 1);
        }
        let drag = self.drag_index.get();
        if drag == index {
            self.drag_index.set(-1);
            self.drop_index.set(-1);
        } else if drag > index {
            self.drag_index.set(drag - 1);
            self.drop_index.set((self.drop_index.get() - 1).clamp(0, self.count() - 1));
        } else if drag >= 0 {
            self.drop_index.set(self.drop_index.get().clamp(0, self.count() - 1));
        }
        let current = self.current.get();
        if current > index || (current == index && current >= self.count()) {
            self.current.set((current - 1).max(0));
        }
        self.strip.core.take_child(&tab.as_view());
        self.update_slots();
    }

    /// Moves a tab, as after the move handler; the tabs glide while a drag
    /// settles and jump otherwise.
    pub fn move_tab(&self, from: i32, to: i32) {
        let count = self.count();
        if from < 0 || from >= count || to < 0 || to >= count || from == to {
            return;
        }
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.remove(from as usize);
            tabs.insert(to as usize, tab);
        }
        let current = self.current.get();
        if current == from {
            self.current.set(to);
        } else if from < current && to >= current {
            self.current.set(current - 1);
        } else if from > current && to <= current {
            self.current.set(current + 1);
        }
        self.update_slots();
    }

    pub fn set_tab_title(&self, index: i32, title: &str) {
        if let Some(tab) = self.tab(index) {
            tab.set_title(title);
        }
    }

    /// The editor's dot in the close button's place: shown while the tab is
    /// modified and its close button is not.
    pub fn set_tab_modified(&self, index: i32, modified: bool) {
        if let Some(tab) = self.tab(index) {
            tab.set_modified(modified);
        }
    }

    pub fn current_index(&self) -> i32 {
        self.current.get()
    }

    /// Scrolls the tab into view; tells no one.
    pub fn set_current_index(&self, index: i32) {
        if index < 0 || index >= self.count() {
            return;
        }
        self.current.set(index);
        if self.drag_index.get() < 0 {
            self.ensure_visible(index);
        }
        self.update_slots();
    }

    /// The colours follow this: the bar may sit on a colour scheme rather
    /// than the theme.
    pub fn set_dark_mode(&self, dark: Option<bool>) {
        self.dark_mode.set(dark);
        self.update_slots();
        self.core.request_paint();
    }

    pub fn set_text_color(&self, color: Option<ColorRecipe>) {
        self.text_color.set(color);
        self.update_slots();
        self.core.request_paint();
    }

    /// The terminal and the editor: 140 to 220; the file manager: at least
    /// 140 and no maximum (0).
    pub fn set_tab_width_range(&self, minimum: f64, maximum: f64) {
        if minimum == self.minimum_tab_width.get() && maximum == self.maximum_tab_width.get() {
            return;
        }
        self.minimum_tab_width.set(minimum);
        self.maximum_tab_width.set(maximum);
        self.core.request_layout();
    }

    /// The track inside the bar, as the file manager's 6, 4, 40, 4.
    pub fn set_track_insets(&self, insets: Margins) {
        if self.track_insets.replace(insets) != insets {
            self.core.request_layout();
        }
    }

    /// A pressed tab darkens.
    pub fn set_pressed_feedback(&self, pressed: bool) {
        self.pressed_feedback.set(pressed);
    }

    /// Off, a lone tab stays put when dragged along the bar; pulled off the
    /// bar it still asks to detach.
    pub fn set_lone_tab_draggable(&self, draggable: bool) {
        self.lone_tab_draggable.set(draggable);
    }

    /// A tab lit with the hover colour while a file drag waits over it; -1
    /// for none.
    pub fn set_spring_load_index(&self, index: i32) {
        if self.spring_load.replace(index) == index {
            return;
        }
        for tab in self.tabs.borrow().iter() {
            tab.core.request_paint();
        }
    }

    /// A tab's rect in the bar's coordinates, as drawn now.
    pub fn tab_rect(&self, index: i32) -> RectF {
        let Some(tab) = self.tab(index) else { return RectF::default() };
        let geometry = tab.core.geometry();
        let strip = self.strip.core.geometry();
        RectF::new(geometry.x + strip.x, geometry.y + strip.y, geometry.width, geometry.height)
    }

    /// The tab under a point of the bar, or -1.
    pub fn index_at_position(&self, position: PointF) -> i32 {
        (0..self.count()).find(|&i| i != self.leaving.get() && self.tab_rect(i).contains(position)).unwrap_or(-1)
    }

    /// A title editor over the tab; Return asks to rename, Escape or the
    /// focus leaving gives up.
    pub fn start_rename(&self, index: i32) {
        let Some(this) = self.rc() else { return };
        let Some(tab) = self.tab(index) else { return };
        if let Some(editing) = self.tab(self.editing.get()) {
            editing.stop_editing();
        }
        self.editing.set(index);
        self.ensure_visible(index);
        tab.start_editing(&this);
        self.update_slots();
    }

    /// A tab dragged over the bar from another window, drawn at `x` (bar
    /// coordinates) with the others making room where it would drop.
    pub fn begin_incoming(&self, title: &str, x: f64) {
        self.restart_settle();
        *self.incoming_title.borrow_mut() = title.to_owned();
        self.incoming_x.set(x);
        self.incoming.set(true);
        self.ghost.set(title, self.selected_color(), self.separator_color(), self.text_color());
        self.ghost.core.set_visible(true);
        self.update_slots();
    }

    pub fn set_incoming_x(&self, x: f64) {
        self.incoming_x.set(x);
        self.update_slots();
    }

    /// Dropped, the next inserted tab glides from where the ghost was.
    pub fn end_incoming(&self, dropped: bool) {
        self.restart_settle();
        let width = self.slot_width.get().value(self.now()).max(1.0);
        let scroll = self.scroll_x.get();
        self.arrival_slot.set(if dropped { self.ghost.core.geometry().x / width + scroll / width } else { -1.0 });
        self.incoming.set(false);
        self.ghost.core.set_visible(false);
        self.update_slots();
    }

    /// A tab pulled off the bar stays hidden until removed, or comes back
    /// with this when the detach did not happen.
    pub fn cancel_detach(&self) {
        if self.leaving.get() < 0 {
            return;
        }
        self.restart_settle();
        self.leaving.set(-1);
        self.update_slots();
    }

    fn ensure_visible(&self, index: i32) {
        if index < 0 || index >= self.count() {
            return;
        }
        let width = self.tab_width();
        let left = f64::from(index) * width;
        let viewport = self.strip.core.geometry().width;
        let mut x = self.scroll_x.get();
        if left < x {
            x = left;
        } else if left + width > x + viewport {
            x = left + width - viewport;
        }
        self.set_scroll(x);
    }

    fn set_scroll(&self, x: f64) {
        let limit = (self.content_width() - self.strip.core.geometry().width).max(0.0);
        let clamped = x.max(0.0).min(limit);
        if clamped == self.scroll_x.get() {
            return;
        }
        self.scroll_x.set(clamped);
        self.place_tabs();
        self.strip.core.request_paint();
    }

    fn begin_drag(&self, index: i32, press_x: f64) {
        self.restart_settle();
        self.grab_offset.set(press_x - f64::from(index) * self.tab_width());
        self.drag_index.set(index);
        self.drop_index.set(index);
        // A dragged tab is shown first, as a pressed one is.
        if self.current.get() != index {
            self.current.set(index);
            let handler = self.on_current_changed.borrow().clone();
            if let Some(handler) = handler {
                handler(index);
            }
        }
        self.update_drag(press_x - self.scroll_x.get());
        // From its slot, rather than jumping the drag threshold at once.
        let mut lag = self.drag_lag.get();
        lag.start(f64::from(index) * self.tab_width() - self.drag_x.get(), 0.0, LAG_MS, self.now());
        self.drag_lag.set(lag);
        self.update_slots();
    }

    fn update_drag(&self, x: f64) {
        self.pointer_x.set(x);
        let width = self.tab_width();
        let first = self.scroll_x.get();
        // Whole in view; at an end the others scroll under it.
        let high = first + (self.strip.core.geometry().width - width).max(0.0);
        self.drag_x.set((x + first - self.grab_offset.get()).max(first).min(high));
        self.drop_index.set(((self.drag_x.get() / width.max(1.0)).round() as i32).clamp(0, self.count() - 1));
        self.update_slots();
    }

    fn end_drag(&self, moved: bool) {
        let (from, to) = (self.drag_index.get(), self.drop_index.get());
        self.restart_settle();
        if let Some(tab) = self.tab(from) {
            // Let go, it glides from under the pointer into its slot.
            tab.landing.set(true);
            let now = self.now();
            let width = self.slot_width.get().value(now).max(1.0);
            let mut shift = tab.shift.get();
            shift.start((self.drag_x.get() + self.drag_lag.get().value(now)) / width - tab.slot.get(), 0.0, SLIDE_MS, now);
            tab.shift.set(shift);
            tab.last_slot.set(tab.slot.get());
        }
        self.drag_index.set(-1);
        self.drop_index.set(-1);
        self.update_slots();
        if moved && from >= 0 {
            let handler = self.on_move_requested.borrow().clone();
            if let Some(handler) = handler {
                handler(from, to);
            }
        }
    }

    fn detach(&self, index: i32, window_position: PointF) {
        // The rest close up behind it before the program lets it go.
        self.restart_settle();
        self.leaving.set(index);
        self.drag_index.set(-1);
        self.drop_index.set(-1);
        self.update_slots();
        let handler = self.on_detach_requested.borrow().clone();
        if let Some(handler) = handler {
            handler(index, window_position);
        }
    }

    fn update_slots(&self) {
        let t = self.now();
        // The slot width and the track follow the tab width, eased while
        // sliding.
        let width = self.tab_width();
        let mut slot_width = self.slot_width.get();
        if slot_width.to != width {
            if self.sliding() && slot_width.active {
                let value = slot_width.value(t);
                slot_width.start(value, width, SLIDE_MS, t);
            } else {
                slot_width = Tween::at_rest(width, t);
            }
            self.slot_width.set(slot_width);
        }
        let track = self.content_width();
        let mut track_width = self.track_width_tween.get();
        if track_width.to != track {
            if self.sliding() && track_width.active {
                let value = track_width.value(t);
                track_width.start(value, track, SLIDE_MS, t);
            } else {
                track_width = Tween::at_rest(track, t);
            }
            self.track_width_tween.set(track_width);
        }
        let tabs = self.tabs.borrow().clone();
        for (i, tab) in tabs.iter().enumerate() {
            let slot = self.slot_for(i as i32);
            if slot != tab.slot.get() {
                let drawn = tab.last_slot.get() + tab.shift.get().value(t);
                tab.slot.set(slot);
                tab.glide_from(self, drawn, t);
            }
            tab.update_look(self);
        }
        self.place_tabs();
        self.schedule_ticks();
        self.core.request_paint();
        self.strip.core.request_paint();
    }

    fn place_tabs(&self) {
        let t = self.now();
        let width = self.slot_width.get().value(t);
        let height = self.strip.core.geometry().height;
        let scroll = self.scroll_x.get();
        let tabs = self.tabs.borrow().clone();
        for (i, tab) in tabs.iter().enumerate() {
            let i = i as i32;
            let x = if i == self.drag_index.get() {
                self.drag_x.get() + self.drag_lag.get().value(t)
            } else {
                tab.drawn_slot(t) * width
            };
            tab.core.set_geometry(RectF::new(x - scroll, 0.0, width, height));
            // Not hidden: hiding would cancel the press a window drag goes
            // on with.
            tab.core.set_opacity(if i == self.leaving.get() { 0.0 } else { 1.0 });
        }
        if self.incoming.get() {
            let ghost_x = (self.incoming_x.get() - self.track_insets.get().left + scroll - width / 2.0)
                .min((self.content_width() - width).max(0.0))
                .max(0.0);
            self.ghost.core.set_geometry(RectF::new(ghost_x - scroll, 0.0, width, height));
        }
        // Crowded, the strip is clipped to the pill of the track.
        self.strip.core.set_child_clip_radius(if self.content_width() > self.strip.core.geometry().width {
            height / 2.0
        } else {
            0.0
        });
    }

    fn schedule_ticks(&self) {
        let Some(window) = self.core.window() else { return };
        let stale = self.ticker.borrow().as_ref().is_none_or(|ticker| !ticker.window().is_some_and(|w| w.same(&window)));
        if stale {
            let ticker = BarTicker::new(&window, self.this.borrow().clone());
            // The new ticker starts from the frame time the old one saw.
            if let Some(old) = self.ticker.borrow().as_ref() {
                ticker.frame_ns.set(old.frame_ns.get());
            }
            *self.ticker.borrow_mut() = Some(ticker);
        }
        if let Some(ticker) = self.ticker.borrow().as_ref() {
            ticker.run();
        }
    }

    fn tick(&self, t: u64) {
        // A tab held near an end of a crowded bar scrolls the hidden tabs in.
        let strip_width = self.strip.core.geometry().width;
        if self.drag_index.get() >= 0 && self.content_width() > strip_width {
            let last = self.last_tick_ns.get();
            let elapsed_ms = if last != 0 && t > last { (t - last) as f64 / 1e6 } else { 0.0 };
            let pointer = self.pointer_x.get();
            let delta = if pointer < AUTO_SCROLL_EDGE {
                -AUTO_SCROLL_SPEED * elapsed_ms
            } else if pointer > strip_width - AUTO_SCROLL_EDGE {
                AUTO_SCROLL_SPEED * elapsed_ms
            } else {
                0.0
            };
            if delta != 0.0 {
                self.set_scroll(self.scroll_x.get() + delta);
                self.update_drag(pointer);
            }
        }
        self.last_tick_ns.set(t);
        let mut moving = self.drag_index.get() >= 0 || t < self.settle_until.get() || self.incoming.get();
        moving = moving
            || self.slot_width.get().running(t)
            || self.track_width_tween.get().running(t)
            || self.drag_lag.get().running(t);
        let tabs = self.tabs.borrow().clone();
        for tab in &tabs {
            if tab.shift.get().running(t) {
                moving = true;
            } else if tab.landing.replace(false) {
                tab.core.request_paint();
            }
        }
        self.place_tabs();
        for tab in &tabs {
            tab.update_look(self);
        }
        self.strip.core.request_paint();
        if !moving {
            if let Some(ticker) = self.ticker.borrow().as_ref() {
                ticker.halt();
            }
            self.last_tick_ns.set(0);
        }
    }
}

impl View for WindowTabBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, 30.0)
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        let insets = self.track_insets.get();
        self.strip.core.set_geometry(RectF::new(
            insets.left,
            insets.top,
            (bounds.width - insets.horizontal()).max(0.0),
            (bounds.height - insets.vertical()).max(0.0),
        ));
        self.set_scroll(self.scroll_x.get());
        // A narrower bar would otherwise leave the current tab cut off at an
        // end.
        if bounds.width != self.laid_out_width.get() {
            self.laid_out_width.set(bounds.width);
            if self.drag_index.get() < 0 {
                self.ensure_visible(self.current.get());
            }
        }
        if !self.sliding() {
            let now = self.now();
            self.slot_width.set(Tween::at_rest(self.tab_width(), now));
            self.track_width_tween.set(Tween::at_rest(self.content_width(), now));
        }
        self.place_tabs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation;
    use crate::event::NO_MODIFIER;
    use crate::test_input::TestInput;

    struct Hosted {
        window: Window,
        bar: Rc<WindowTabBar>,
        time: Cell<u64>,
    }

    impl Hosted {
        fn new(width: f64, tabs: i32) -> Hosted {
            animation::set_manual_frames(true);
            let bar = WindowTabBar::new();
            let window = Window::new();
            window.resize(SizeF::new(width, 30.0));
            window.set_content_view(bar.as_view());
            TestInput::configure(&window, 0, 0, TestInput::active_states());
            TestInput::layout(&window);
            for i in 0..tabs {
                bar.insert_tab(i, &format!("Tab {i}"));
            }
            let hosted = Hosted { window, bar, time: Cell::new(1_000_000_000) };
            hosted.frames(1);
            hosted
        }

        // Frames of 16 ms on the window's clock.
        fn frames(&self, count: usize) {
            for _ in 0..count {
                self.time.set(self.time.get() + 16_666_667);
                TestInput::layout(&self.window);
                animation::run_frame(&self.window, self.time.get());
                TestInput::layout(&self.window);
            }
        }
    }

    impl Drop for Hosted {
        fn drop(&mut self) {
            animation::set_manual_frames(false);
        }
    }

    // WindowTabBarTest.TabsShareTheWidthBetweenTheLimits
    #[test]
    fn tabs_share_the_width_between_the_limits() {
        let wide = Hosted::new(900.0, 3);
        // 300 each would be over the 220 maximum.
        assert_eq!(wide.bar.tab_rect(1).x, 220.0);
        assert_eq!(wide.bar.tab_rect(1).width, 220.0);
        assert_eq!(wide.bar.track_width(), 660.0);

        let narrow = Hosted::new(300.0, 3);
        // 100 each would be under the 140 minimum: the strip scrolls.
        assert_eq!(narrow.bar.tab_rect(0).width, 140.0);
        assert_eq!(narrow.bar.track_width(), 420.0);

        // The file manager's: no maximum, a track inset.
        let manager = Hosted::new(900.0, 3);
        manager.bar.set_tab_width_range(140.0, 0.0);
        manager.bar.set_track_insets(Margins::new(6.0, 4.0, 40.0, 4.0));
        manager.frames(1);
        assert_eq!(manager.bar.tab_rect(0).width, (900.0 - 46.0) / 3.0);
        assert_eq!(manager.bar.tab_rect(0).x, 6.0);
        assert_eq!(manager.bar.tab_rect(0).y, 4.0);
    }

    // WindowTabBarTest.ClicksSelectCloseAndOpenMenus
    #[test]
    fn clicks_select_close_and_open_menus() {
        let hosted = Hosted::new(660.0, 3);
        let (current, closed, menu) = (Rc::new(Cell::new(-1)), Rc::new(Cell::new(-1)), Rc::new(Cell::new(-1)));
        let (c, d, m) = (current.clone(), closed.clone(), menu.clone());
        hosted.bar.set_on_current_changed(move |index| c.set(index));
        hosted.bar.set_on_close_requested(move |index| d.set(index));
        hosted.bar.set_on_context_menu_requested(move |index, _| m.set(index));
        TestInput::click(&hosted.window, PointF::new(330.0, 15.0), MouseButton::Left);
        assert_eq!(current.get(), 1);
        assert_eq!(hosted.bar.current_index(), 1);
        TestInput::click(&hosted.window, PointF::new(550.0, 15.0), MouseButton::Middle);
        assert_eq!(closed.get(), 2);
        TestInput::click(&hosted.window, PointF::new(100.0, 15.0), MouseButton::Right);
        assert_eq!(menu.get(), 0);
        // The current tab's close button: 8 px from its start, 16 wide.
        closed.set(-1);
        hosted.frames(1);
        TestInput::move_pointer(&hosted.window, PointF::new(220.0 + 16.0, 15.0));
        TestInput::click(&hosted.window, PointF::new(220.0 + 16.0, 15.0), MouseButton::Left);
        assert_eq!(closed.get(), 1);
    }

    // WindowTabBarTest.DraggingReordersAndTheTabsGlide
    #[test]
    fn dragging_reorders_and_the_tabs_glide() {
        let hosted = Hosted::new(660.0, 3);
        let moved = Rc::new(Cell::new((-1, -1)));
        let into = moved.clone();
        hosted.bar.set_on_move_requested(move |from, to| into.set((from, to)));
        TestInput::press(&hosted.window, PointF::new(100.0, 15.0), MouseButton::Left);
        TestInput::move_pointer(&hosted.window, PointF::new(130.0, 15.0));
        TestInput::move_pointer(&hosted.window, PointF::new(350.0, 15.0));
        hosted.frames(20);
        // The second tab made room on the left: it glided into slot 0.
        assert!(hosted.bar.tab_rect(1).x.abs() <= 0.5, "{}", hosted.bar.tab_rect(1).x);
        TestInput::release(&hosted.window, PointF::new(350.0, 15.0), MouseButton::Left);
        assert_eq!(moved.get(), (0, 1));
        hosted.bar.move_tab(0, 1);
        hosted.frames(20);
        assert_eq!(hosted.bar.tab_title(1), "Tab 0");
        assert!((hosted.bar.tab_rect(1).x - 220.0).abs() <= 0.5);
    }

    // WindowTabBarTest.DraggingOffTheBarDetaches
    #[test]
    fn dragging_off_the_bar_detaches() {
        let hosted = Hosted::new(660.0, 3);
        let detached = Rc::new(Cell::new(-1));
        let into = detached.clone();
        hosted.bar.set_on_detach_requested(move |index, _| into.set(index));
        TestInput::press(&hosted.window, PointF::new(300.0, 15.0), MouseButton::Left);
        TestInput::move_pointer(&hosted.window, PointF::new(320.0, 15.0));
        TestInput::move_pointer(&hosted.window, PointF::new(320.0, 70.0));
        assert_eq!(detached.get(), 1);
        hosted.frames(20);
        // The others closed up: two slots.
        assert_eq!(hosted.bar.track_width(), 440.0);
        hosted.bar.remove_tab(1);
        hosted.frames(20);
        assert_eq!(hosted.bar.count(), 2);
        assert!((hosted.bar.tab_rect(1).x - 220.0).abs() <= 0.5);
    }

    // WindowTabBarTest.ALoneTabCanStayPut
    #[test]
    fn a_lone_tab_can_stay_put() {
        let hosted = Hosted::new(660.0, 1);
        hosted.bar.set_lone_tab_draggable(false);
        let detached = Rc::new(Cell::new(-1));
        let moved = Rc::new(Cell::new(false));
        let (d, m) = (detached.clone(), moved.clone());
        hosted.bar.set_on_detach_requested(move |index, _| d.set(index));
        hosted.bar.set_on_move_requested(move |_, _| m.set(true));
        let x = hosted.bar.tab_rect(0).x;
        TestInput::press(&hosted.window, PointF::new(100.0, 15.0), MouseButton::Left);
        TestInput::move_pointer(&hosted.window, PointF::new(130.0, 15.0));
        TestInput::move_pointer(&hosted.window, PointF::new(300.0, 15.0));
        hosted.frames(20);
        assert_eq!(hosted.bar.tab_rect(0).x, x);
        TestInput::move_pointer(&hosted.window, PointF::new(300.0, 70.0));
        assert_eq!(detached.get(), 0);
        TestInput::release(&hosted.window, PointF::new(300.0, 70.0), MouseButton::Left);
        assert!(!moved.get());
    }

    // WindowTabBarTest.IncomingTabsMakeRoom
    #[test]
    fn incoming_tabs_make_room() {
        let hosted = Hosted::new(900.0, 2);
        hosted.bar.begin_incoming("Other", 230.0);
        hosted.frames(20);
        assert_eq!(hosted.bar.incoming_index(), 1);
        assert!((hosted.bar.tab_rect(1).x - 440.0).abs() <= 0.5);
        hosted.bar.end_incoming(true);
        hosted.bar.insert_tab(1, "Other");
        hosted.frames(20);
        assert_eq!(hosted.bar.tab_title(1), "Other");
        assert!((hosted.bar.tab_rect(1).x - 220.0).abs() <= 0.5);
        assert_eq!(hosted.bar.index_at_position(PointF::new(300.0, 15.0)), 1);
    }

    // WindowTabBarTest.RenamesInPlace
    #[test]
    fn renames_in_place() {
        let hosted = Hosted::new(660.0, 2);
        let renamed = Rc::new(RefCell::new(String::new()));
        let into = renamed.clone();
        hosted.bar.set_on_rename_requested(move |_, title| *into.borrow_mut() = title.to_owned());
        TestInput::set_keyboard_focus(&hosted.window, true);
        hosted.bar.start_rename(1);
        hosted.frames(1);
        TestInput::type_text(&hosted.window, "logs");
        TestInput::type_key(&hosted.window, keys::RETURN, NO_MODIFIER, "\r");
        assert_eq!(*renamed.borrow(), "logs");
    }

    // WindowTabBarTest.RenameAndDragFollowTheirTabWhenOthersGo
    #[test]
    fn rename_and_drag_follow_their_tab_when_others_go() {
        let hosted = Hosted::new(660.0, 3);
        let closed = Rc::new(Cell::new(-1));
        let into = closed.clone();
        hosted.bar.set_on_close_requested(move |index| into.set(index));
        TestInput::set_keyboard_focus(&hosted.window, true);
        hosted.bar.start_rename(1);
        hosted.frames(1);
        hosted.bar.remove_tab(0);
        hosted.frames(20);
        // The other tab, made current, shows its close button.
        TestInput::click(&hosted.window, PointF::new(330.0, 15.0), MouseButton::Left);
        assert_eq!(hosted.bar.current_index(), 1);
        hosted.frames(1);
        TestInput::move_pointer(&hosted.window, PointF::new(220.0 + 16.0, 15.0));
        TestInput::click(&hosted.window, PointF::new(220.0 + 16.0, 15.0), MouseButton::Left);
        assert_eq!(closed.get(), 1);

        let dragged = Hosted::new(660.0, 3);
        let moved = Rc::new(Cell::new((-1, -1)));
        let into = moved.clone();
        dragged.bar.set_on_move_requested(move |from, to| into.set((from, to)));
        TestInput::press(&dragged.window, PointF::new(550.0, 15.0), MouseButton::Left);
        TestInput::move_pointer(&dragged.window, PointF::new(530.0, 15.0));
        TestInput::move_pointer(&dragged.window, PointF::new(520.0, 15.0));
        dragged.bar.remove_tab(0);
        TestInput::release(&dragged.window, PointF::new(520.0, 15.0), MouseButton::Left);
        assert_eq!(moved.get().0, 1);
        assert_eq!(dragged.bar.current_index(), 1);
    }

    // WindowTabBarTest.CrowdedStripScrolls
    #[test]
    fn crowded_strip_scrolls() {
        let hosted = Hosted::new(300.0, 5);
        hosted.bar.set_current_index(4);
        hosted.frames(1);
        // The last tab in view at the right end.
        assert!((hosted.bar.tab_rect(4).x + 140.0 - 300.0).abs() <= 0.5);
        let event = ScrollEvent { delta_y: -1000.0, precise: true, ..ScrollEvent::default() };
        TestInput::scroll(&hosted.window, PointF::new(150.0, 15.0), event);
        hosted.frames(1);
        assert!(hosted.bar.tab_rect(0).x.abs() <= 0.5);
    }

    // WindowTest.TabBarTrackDoubleClickTogglesMaximized
    #[test]
    #[ignore = "a window without a compositor keeps no maximized state yet; the window's port brings it"]
    fn track_double_click_toggles_maximized() {
        let header = WindowHeader::new(40.0);
        let bar = WindowTabBar::new();
        header.set_content_view(bar.as_view());
        let window = Window::new();
        window.resize(SizeF::new(900.0, 300.0));
        window.set_content_view(header.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        bar.insert_tab(0, "Tab");
        TestInput::layout(&window);
        assert!(bar.core().geometry().x + bar.track_width() < 850.0);
        TestInput::click(&window, PointF::new(850.0, 20.0), MouseButton::Left);
        TestInput::click(&window, PointF::new(850.0, 20.0), MouseButton::Left);
        assert!(window.states().maximized);
    }
}
