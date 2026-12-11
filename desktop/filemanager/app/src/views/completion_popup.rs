// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The folders completing what is typed into a path editor, in a popup under
//! it. The keys stay with the editor, which passes them on through
//! [`CompletionPopup::handle_key`].

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_filemanager_core::path_bar_model::PathCompletion;
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::event::{KeyEvent, PointerEvent, ScrollEvent};
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::scroll_bar::{Orientation, ScrollBar};
use danphe_ui::text::Elide;
use danphe_ui::view::new_view;
use danphe_ui::window::{PopupAnchor, PopupPlacement};
use danphe_ui::{Color, Label, Painter, RectF, SizeF, TextField, Theme, ThemeIcon, View, ViewCore, Window, keys};

use super::icon_grid::centered_start;

const MAXIMUM_ROWS: usize = 8;
const ROW_HEIGHT: f64 = 30.0;
const SPACING: f64 = 1.0;
const PADDING: f64 = 4.0;
// Above and below the rows: with the highlight's 1 px it leaves the same 7 px gap to the card as at the sides.
const VERTICAL_PADDING: f64 = 6.0;
// A menu item's row: padding 8, label padding 4, a 22 px icon, the highlight 3 px in and 1 px down;
// its radius is concentric with the card's, the card radius less the 7 px between them.
const ROW_PADDING: f64 = 8.0 + 4.0;
const ICON_SIZE: f64 = 22.0;
const HIGHLIGHT_INSET: f64 = 3.0;

struct State {
    model: RefCell<PathCompletion>,
    current_index: Cell<i32>,
    on_activated: RefCell<Option<Rc<dyn Fn(&str)>>>,
}

/// The rows, as menu items with a folder icon; a lit row follows the keys only.
struct CompletionList {
    core: ViewCore,
    state: Rc<State>,
    rows: RefCell<Vec<(Rc<Label>, Rc<ThemeIcon>)>>,
    bar: Rc<ScrollBar>,
    scroll: Cell<f64>,
    this: RefCell<Weak<CompletionList>>,
}

impl CompletionList {
    fn new(state: Rc<State>) -> Rc<CompletionList> {
        let bar = ScrollBar::new(Orientation::Vertical);
        // Always drawn on a list that scrolls, as in the ComboBox drop-down: the only sign there is more of it.
        bar.set_always_shown(true);
        // The list reaches the card's right edge, so the bar runs along it, its ends clear of the corners.
        let corner = ScrollBar::corner_padding(Theme::current().medium_radius);
        bar.set_padding(corner - VERTICAL_PADDING, corner - VERTICAL_PADDING);
        let list = new_view(|core| CompletionList {
            core,
            state,
            rows: RefCell::new(Vec::new()),
            bar: bar.clone(),
            scroll: Cell::new(0.0),
            this: RefCell::new(Weak::new()),
        });
        *list.this.borrow_mut() = Rc::downgrade(&list);
        list.core.add_child(bar.clone());
        let weak = Rc::downgrade(&list);
        bar.set_on_position_requested(move |position| {
            if let Some(list) = weak.upgrade() {
                list.scroll_by(position - list.scroll.get());
            }
        });
        list
    }

    fn rebuild(&self) {
        let count = self.state.model.borrow().count();
        {
            let mut rows = self.rows.borrow_mut();
            while rows.len() > count {
                if let Some((label, icon)) = rows.pop() {
                    let label: Rc<dyn View> = label;
                    let icon: Rc<dyn View> = icon;
                    self.core.take_child(&label);
                    self.core.take_child(&icon);
                }
            }
            while rows.len() < count {
                let icon = ThemeIcon::new("folder", ICON_SIZE);
                let label = Label::new("");
                label.set_elide(Elide::Right);
                self.core.add_child(icon.clone());
                self.core.add_child(label.clone());
                rows.push((label, icon));
            }
            let model = self.state.model.borrow();
            for (i, (label, _)) in rows.iter().enumerate() {
                label.set_text(model.name(i));
            }
        }
        let bar: Rc<dyn View> = self.bar.clone();
        self.core.raise_child(&bar);
        self.core.request_layout();
        self.core.request_paint();
    }

    fn content_height(&self) -> f64 {
        let count = self.state.model.borrow().count() as f64;
        count * (ROW_HEIGHT + SPACING) - if count > 0.0 { SPACING } else { 0.0 }
    }

    fn scroll_by(&self, delta: f64) {
        let maximum = (self.content_height() - self.core.geometry().height).max(0.0);
        self.scroll.set((self.scroll.get() + delta).clamp(0.0, maximum.max(0.0)));
        self.core.request_layout();
        self.core.request_paint();
    }

    fn reveal(&self, row: i32) {
        let top = f64::from(row) * (ROW_HEIGHT + SPACING);
        let height = self.core.geometry().height;
        if top < self.scroll.get() {
            self.scroll.set(top);
        } else if top + ROW_HEIGHT > self.scroll.get() + height {
            self.scroll.set(top + ROW_HEIGHT - height);
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    fn reset_scroll(&self) {
        self.scroll.set(0.0);
    }
}

impl View for CompletionList {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let (highlighted_text, text, medium_spacing) =
            Theme::with(|theme| (theme.highlighted_text, theme.text, theme.medium_spacing));
        let geometry = self.core.geometry();
        let width = geometry.width - PADDING;
        let scroll = self.scroll.get();
        for (i, (label, icon)) in self.rows.borrow().iter().enumerate() {
            let y = i as f64 * (ROW_HEIGHT + SPACING) - scroll;
            let lit = i as i32 == self.state.current_index.get();
            icon.core().set_geometry(RectF::new(ROW_PADDING, y + ((ROW_HEIGHT - ICON_SIZE) / 2.0).round(), ICON_SIZE, ICON_SIZE));
            icon.set_color(if lit { Some(ColorRecipe::from(highlighted_text)) } else { None });
            let x = ROW_PADDING + ICON_SIZE + medium_spacing;
            let hint = label.size_hint();
            label.set_color(Some(ColorRecipe::from(if lit { highlighted_text } else { text })));
            label.core().set_geometry(RectF::new(
                x,
                y + centered_start(ROW_HEIGHT, hint.height),
                (width - x - 8.0).max(0.0),
                hint.height,
            ));
        }
        self.bar.core().set_geometry(RectF::new(geometry.width - ScrollBar::THICKNESS, 0.0, ScrollBar::THICKNESS, geometry.height));
        self.bar.set_range(geometry.height, self.content_height(), scroll);
    }

    fn paint(&self, painter: &mut Painter) {
        let current = self.state.current_index.get();
        if current < 0 {
            return;
        }
        let theme = Theme::current();
        let y = f64::from(current) * (ROW_HEIGHT + SPACING) - self.scroll.get();
        let width = self.core.geometry().width - PADDING;
        painter.draw_rounded_rect(
            RectF::new(HIGHLIGHT_INSET, y + 1.0, width - HIGHLIGHT_INSET * 2.0, ROW_HEIGHT - 2.0),
            RoundedShape::new(theme.medium_radius - PADDING - HIGHLIGHT_INSET, 0.0, Corners::Circular),
            color(ColorId::MENU_HIGHLIGHT),
            0.0,
            Color::TRANSPARENT,
        );
    }

    fn scroll(&self, event: &ScrollEvent) -> bool {
        self.scroll_by(event.delta_y);
        true
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let row = ((event.position.y + self.scroll.get()) / (ROW_HEIGHT + SPACING)).floor() as i32;
        let path = {
            let model = self.state.model.borrow();
            if row >= 0 && (row as usize) < model.count() { Some(model.path(row)) } else { None }
        };
        if let Some(path) = path {
            let handler = self.state.on_activated.borrow().clone();
            if let Some(handler) = handler {
                handler(&path);
            }
        }
    }
}

/// The popup's body: the rounded card and the list in it. The compositor
/// shadows and outlines the card, declared as the window's blur body; a
/// self-drawn shadow would leave the margin to its popup frame.
struct CompletionCard {
    core: ViewCore,
    list: Rc<CompletionList>,
}

impl View for CompletionCard {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        self.list.core().set_geometry(rect.adjusted(PADDING, VERTICAL_PADDING, 0.0, -VERTICAL_PADDING));
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(theme.medium_radius, 0.0, Corners::Circular),
            theme.second_background,
            0.0,
            Color::TRANSPARENT,
        );
    }
}

pub struct CompletionPopup {
    editor: Rc<TextField>,
    state: Rc<State>,
    active: Cell<bool>,
    edited: Cell<bool>,
    dismissed: Cell<bool>,
    window: RefCell<Option<Window>>,
    list: RefCell<Option<Rc<CompletionList>>>,
}

impl CompletionPopup {
    pub fn new(editor: &Rc<TextField>) -> CompletionPopup {
        CompletionPopup {
            editor: editor.clone(),
            state: Rc::new(State {
                model: RefCell::new(PathCompletion::new()),
                current_index: Cell::new(-1),
                on_activated: RefCell::new(None),
            }),
            active: Cell::new(false),
            edited: Cell::new(false),
            dismissed: Cell::new(false),
            window: RefCell::new(None),
            list: RefCell::new(None),
        }
    }

    pub fn set_on_activated(&self, handler: impl Fn(&str) + 'static) {
        *self.state.on_activated.borrow_mut() = Some(Rc::new(handler));
    }

    fn shown(&self) -> bool {
        self.active.get()
            && self.editor.core().is_visible()
            && self.editor.core().has_focus()
            && self.edited.get()
            && !self.dismissed.get()
            && self.state.model.borrow().count() > 0
    }

    /// The user changed the text; active while it holds a path.
    pub fn edited(&self, active: bool) {
        self.active.set(active);
        self.edited.set(true);
        self.dismissed.set(false);
        self.update();
    }

    /// Any change of the text.
    pub fn text_changed(&self) {
        self.state.current_index.set(-1);
        self.update();
    }

    pub fn reset(&self) {
        self.edited.set(false);
        self.dismissed.set(false);
        self.state.current_index.set(-1);
        self.update();
    }

    pub fn hide(&self) {
        *self.window.borrow_mut() = None;
        *self.list.borrow_mut() = None;
    }

    fn update(&self) {
        // Empty while not editing, so the next edit lists the folders afresh.
        let text = if self.edited.get() && self.active.get() { self.editor.text() } else { String::new() };
        self.state.model.borrow_mut().set_text(&text);
        if !self.shown() {
            self.hide();
            return;
        }

        let Some(parent) = self.editor.core().window() else { return };
        let width = self.editor.core().geometry().width;
        let count = self.state.model.borrow().count();
        let list_height = count.min(MAXIMUM_ROWS) as f64 * (ROW_HEIGHT + SPACING) - SPACING;
        let size = SizeF::new(width, list_height + VERTICAL_PADDING * 2.0);
        let existing = self.window.borrow().clone();
        match existing {
            None => {
                let origin = self.editor.core().map_to_window(danphe_ui::PointF::new(0.0, 0.0));
                let placement = PopupPlacement {
                    anchor_rect: RectF::new(origin.x, origin.y + self.editor.core().geometry().height + 3.0, 1.0, 1.0),
                    anchor: PopupAnchor::TopLeft,
                    gravity: PopupAnchor::BottomRight,
                    flip_y: false,
                    ..PopupPlacement::default()
                };
                let window = Window::create_popup(&parent, placement, false);
                let list = CompletionList::new(self.state.clone());
                // Rows scrolled past the list's ends stay out of the padding and the corners.
                list.core.set_clips_children(true);
                let card = new_view(|core| CompletionCard { core, list: list.clone() });
                card.core.add_child(list.clone());
                window.set_content_view(card);
                window.set_background_color(Some(ColorRecipe::from(Color { r: 0, g: 0, b: 0, a: 0 })));
                window.resize(size);
                window.set_background_blur(RectF::new(0.0, 0.0, size.width, size.height), Theme::current().medium_radius);
                list.rebuild();
                window.show();
                *self.list.borrow_mut() = Some(list);
                *self.window.borrow_mut() = Some(window);
            }
            Some(window) => {
                window.resize(size);
                window.set_background_blur(RectF::new(0.0, 0.0, size.width, size.height), Theme::current().medium_radius);
                if let Some(list) = self.list.borrow().as_ref() {
                    list.reset_scroll();
                    list.rebuild();
                }
            }
        }
    }

    fn move_by(&self, step: i32) {
        let count = self.state.model.borrow().count() as i32;
        let current = self.state.current_index.get();
        let index = if current < 0 { if step > 0 { 0 } else { count - 1 } } else { current + step };
        self.state.current_index.set(index.clamp(0, count - 1));
        if let Some(list) = self.list.borrow().as_ref() {
            list.reveal(self.state.current_index.get());
            list.core.request_layout();
        }
    }

    // Tab takes the lit folder, or as much as all the folders share; a single
    // folder gets its slash so the next level lists at once.
    fn complete(&self) {
        let current = self.state.current_index.get();
        let (single, mut text) = {
            let model = self.state.model.borrow();
            let single = current >= 0 || model.count() == 1;
            let text = if current >= 0 { model.completion(current) } else { model.common_completion() };
            (single, text)
        };
        if single {
            text.push('/');
        }
        self.editor.set_text(&text);
        self.editor.set_cursor_position(text.len());
        self.edited.set(true);
        self.dismissed.set(false);
        self.update();
    }

    /// Whether the key was for the list.
    pub fn handle_key(&self, event: &KeyEvent, active: bool) -> bool {
        self.active.set(active);
        if !self.active.get() || !self.edited.get() || self.state.model.borrow().count() == 0 {
            return false;
        }

        match event.key {
            keys::TAB => {
                self.complete();
                true
            }
            keys::DOWN => {
                if self.dismissed.get() {
                    self.dismissed.set(false);
                    self.update();
                    return true;
                }
                self.move_by(1);
                true
            }
            keys::UP => {
                if !self.shown() {
                    return false;
                }
                self.move_by(-1);
                true
            }
            keys::PAGE_DOWN | keys::PAGE_UP => {
                if !self.shown() {
                    return false;
                }
                let rows = MAXIMUM_ROWS as i32 - 1;
                self.move_by(if event.key == keys::PAGE_DOWN { rows } else { -rows });
                true
            }
            keys::RETURN | keys::KEYPAD_ENTER => {
                let current = self.state.current_index.get();
                if !self.shown() || current < 0 {
                    return false;
                }
                let path = self.state.model.borrow().path(current);
                let handler = self.state.on_activated.borrow().clone();
                if let Some(handler) = handler {
                    handler(&path);
                }
                true
            }
            keys::ESCAPE => {
                if !self.shown() {
                    return false;
                }
                self.dismissed.set(true);
                self.hide();
                true
            }
            _ => false,
        }
    }
}
