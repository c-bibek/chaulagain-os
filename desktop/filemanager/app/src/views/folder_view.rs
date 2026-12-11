// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the icon grid and the list share: presses, selection, the rubber band
//! and its autoscroll, drags out and drops in, keys, and the inline rename.
//! Positions are in the view's coordinates unless named content positions,
//! which scroll with the items.
//!
//! The view holds a kit scroll view and the scrolled area; the grid, the list
//! and the desktop's grid implement [`FolderViewLayout`], the part that
//! differs, and the view asks them.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Signal;
use danphe_base::Subscription;
use danphe_base::event_loop::post;
use danphe_base::url;
use danphe_filemanager_core::file_item::FileItemPtr;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_ui::bitmap::{Bitmap, Format};
use danphe_ui::bitmap_painter::BitmapPainter;
use danphe_ui::clipboard::MimeData;
use danphe_ui::colors::color;
use danphe_ui::drag::{
    ASK_ACTION, COPY_ACTION, DragEvent, DragSource, DropAction, DropOffer, MOVE_ACTION, NO_ACTION, taken_drop_action,
};
use danphe_ui::event::{CONTROL, FocusReason, KeyEvent, MouseButton, PointerEvent, SHIFT, ScrollEvent};
use danphe_ui::scroll_bar::ScrollBar;
use danphe_ui::view::new_view_cyclic;
use danphe_ui::{PointF, RectF, ScrollView, SizeF, View, ViewCore, keys, new_view};

use super::rename_editor::RenameEditor;
use crate::colors::{RUBBER_BAND_BORDER, RUBBER_BAND_FILL};
use crate::frame_ticker::FrameTicker;
use crate::style;

// How far the pointer moves before a press becomes a drag.
const START_DRAG_DISTANCE: f64 = 10.0;
const DRAG_SCROLL_RAMP: f64 = 180.0;
const DRAG_SCROLL_MAX_SPEED: f64 = 560.0;

/// The part of a folder view that differs between the grid, the list and the
/// desktop's grid.
pub trait FolderViewLayout {
    /// The item index under a content position, or -1.
    fn index_at(&self, content: PointF) -> i32;
    /// An item's model row; the desktop's free cells map otherwise.
    fn row_of(&self, index: i32) -> i32 {
        index
    }
    /// The item index of a model row, -1 when it has none.
    fn index_of_row(&self, row: i32) -> i32 {
        row
    }
    /// Whether the content position lands on the item's icon or name.
    fn hits_item(&self, index: i32, content: PointF) -> bool;
    /// The folder row a drop at a content position goes into, -1 for the folder shown.
    fn drop_row_at(&self, content: PointF) -> i32;
    /// The cell a new file or a drop at a content position lands on, -1 where
    /// files have no fixed cells.
    fn cell_at(&self, _content: PointF) -> i32 {
        -1
    }
    /// Selects what the band (content coordinates) covers.
    fn rectangle_select(&self, band: RectF);
    /// The item rect a rename edits over, in the view's coordinates.
    fn label_rect(&self, index: i32) -> Option<RectF>;
    /// Whether the rename editor centres on the label.
    fn centered_rename(&self) -> bool {
        false
    }
    /// The labels' pixel size (0 for the theme's) and weight, which the editor takes.
    fn label_pixel_size(&self) -> f64 {
        0.0
    }
    fn label_weight(&self) -> i32 {
        400
    }
    fn update_items(&self);
    /// The arrow keys and the rest of the navigation; true when taken.
    fn navigate(&self, event: &KeyEvent) -> bool;
    fn minimum_content_height(&self) -> f64;
    /// Pixels from the band's edge to the view's edges where autoscroll starts.
    fn drag_scroll_edge(&self, rubber_band: bool) -> f64 {
        if rubber_band { 24.0 } else { 48.0 }
    }
    /// Whether the content scrolls while dragging over the edges.
    fn auto_scrolls(&self) -> bool {
        true
    }
    /// Each item view made for an index, for the drag image.
    fn for_each_item_view(&self, _visit: &mut dyn FnMut(i32, Rc<dyn View>)) {}
    /// The item rect the drag image of an item covers, content coordinates.
    fn drag_rect(&self, _index: i32) -> Option<RectF> {
        None
    }
    /// Keeps the item clear of the bars over the top.
    fn reveal_index(&self, index: i32);
    /// Where the visible rows start: under the bars and any column header.
    fn header_height(&self) -> f64;
    /// The items take their text from the model again.
    fn retranslate(&self) {
        self.update_items();
    }
    /// Called before the view lays out, to set what its layout goes by.
    fn before_layout(&self) {}
    /// Called after the view placed its scroll view.
    fn after_layout(&self) {}
    /// Called before the item views are told the selection, hover or drop target changed.
    fn state_changed(&self) {
        self.update_items();
    }
    /// A scroll event before the view scrolls; true takes it.
    fn scroll_filter(&self, _event: &ScrollEvent) -> bool {
        false
    }
    /// Paints behind the items.
    fn paint_background(&self, _painter: &mut danphe_ui::Painter) {}
}

/// The scrolled area: as tall as the items need, at least the view's height,
/// so a press anywhere in the view lands here.
struct Content {
    core: ViewCore,
    view: Weak<FolderView>,
}

impl View for Content {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.view.upgrade().map_or(0.0, |view| view.minimum_content_height())
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if let Some(view) = self.view.upgrade() {
            view.pointer_pressed(event);
        }
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if let Some(view) = self.view.upgrade() {
            view.pointer_moved(event);
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if let Some(view) = self.view.upgrade() {
            view.pointer_released(event);
        }
    }

    fn pointer_enter(&self) {
        if let Some(view) = self.view.upgrade() {
            view.pointer_inside.set(true);
        }
    }

    fn pointer_leave(&self) {
        if let Some(view) = self.view.upgrade() {
            view.pointer_inside.set(false);
            view.pointer_left();
        }
    }

    // Keys go up to the view itself, the content's parent: not forwarded, or it would hear each twice.
    fn layout(&self) {
        if let Some(view) = self.view.upgrade() {
            view.update_items();
        }
    }
}

/// The rubber band: a square-cornered rectangle in the base colour, faded out
/// over 150 ms once closed.
pub struct RubberBand {
    core: ViewCore,
    desktop: bool,
    fade: RefCell<Option<FrameTicker>>,
    start: Cell<u64>,
}

impl RubberBand {
    fn new(desktop: bool) -> Rc<RubberBand> {
        let band = new_view(|core| RubberBand { core, desktop, fade: RefCell::new(None), start: Cell::new(0) });
        band.core.set_name("rubberBand");
        band
    }

    fn close(self: &Rc<Self>, done: impl FnOnce() + 'static) {
        let Some(window) = self.core.window() else {
            done();
            return;
        };
        let ticker = FrameTicker::new(&window);
        self.start.set(0);
        let weak = Rc::downgrade(self);
        let done = RefCell::new(Some(done));
        ticker.set_on_tick(move |now| {
            let Some(band) = weak.upgrade() else { return };
            if band.start.get() == 0 {
                band.start.set(now);
            }
            let t = (now - band.start.get()) as f64 / 150e6;
            band.core.set_opacity(1.0 - style::bezier(0.4, 0.0, 1.0, 1.0, t.min(1.0)));
            if t >= 1.0 {
                if let Some(fade) = band.fade.borrow().as_ref() {
                    fade.stop();
                }
                if let Some(done) = done.borrow_mut().take() {
                    post(done);
                }
            }
        });
        ticker.start();
        *self.fade.borrow_mut() = Some(ticker);
    }
}

impl View for RubberBand {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut danphe_ui::Painter) {
        // The desktop's band: white over the wallpaper in either mode.
        let white = danphe_ui::Color::rgb(0xffffff);
        let fill = if self.desktop { style::with_alpha(white, 0.12) } else { color(RUBBER_BAND_FILL) };
        let border = if self.desktop { style::with_alpha(white, 0.7) } else { color(RUBBER_BAND_BORDER) };

        // Each edge snaps on its own: a shape snap keeps the size, which would
        // shift the edge held at the press as the other one moves.
        let boxed = painter.device_rect(self.core.local_rect());
        if boxed.width <= 0 || boxed.height <= 0 {
            return;
        }
        if boxed.width > 2 && boxed.height > 2 {
            painter.fill_device_rounded_rect(
                danphe_ui::geometry::Rect::new(boxed.x + 1, boxed.y + 1, boxed.width - 2, boxed.height - 2),
                0.0,
                fill,
            );
        }
        painter.stroke_device_rounded_rect(boxed, 0.0, border, 1.0);
    }
}

pub struct FolderView {
    core: ViewCore,
    this: Weak<FolderView>,
    model: Rc<FolderModel>,
    scroll: Rc<ScrollView>,
    content: Rc<Content>,
    layout_impl: RefCell<Option<Weak<dyn FolderViewLayout>>>,
    top_inset: Cell<f64>,
    bottom_inset: Cell<f64>,

    current_index: Cell<i32>,
    pending_reveal: Cell<i32>,
    chooser: Cell<bool>,
    chooser_multiple: Cell<bool>,
    desktop_style: Cell<bool>,
    drag_index: Cell<i32>,
    rename_position: Cell<PointF>,
    drag_grab: Cell<PointF>,
    anchor_index: Cell<i32>,
    hovered_index: Cell<i32>,
    pressed_index: Cell<i32>,
    drop_target_index: Cell<i32>,
    drop_target_allowed: Cell<bool>,
    press_active: Cell<bool>,
    ctrl_pressed: Cell<bool>,
    shift_pressed: Cell<bool>,
    press: Cell<Option<PointF>>,
    content_press: Cell<Option<PointF>>,
    last_mouse: Cell<PointF>,
    pointer_inside: Cell<bool>,

    rubber_band: RefCell<Option<Rc<RubberBand>>>,
    cached_rectangle_selection: RefCell<Vec<i32>>,
    cached_rectangle_selection_mode: Cell<i32>,

    drag_position_y: Cell<f64>,
    drag_scroll_direction: Cell<i32>,
    drag_scroll_elapsed: Cell<f64>,
    drag_scroll_velocity: Cell<f64>,
    drag_scroll_active: Cell<bool>,
    last_tick_ns: Cell<u64>,
    ticker: RefCell<Option<FrameTicker>>,

    // The drag over the view and what it carries.
    drop_urls: RefCell<Vec<String>>,
    drop_urls_known: Cell<bool>,
    drop_source_actions: Cell<u32>,

    editor: RefCell<Option<Rc<RenameEditor>>>,
    subscriptions: RefCell<Vec<Subscription>>,

    /// The context menu for the selection, or the folder without one.
    on_context_menu: RefCell<Option<Rc<dyn Fn(PointF)>>>,
    /// A double click on an item, instead of opening the selection; its model row.
    on_activated: RefCell<Option<Rc<dyn Fn(i32)>>>,
    /// A key the view does not take.
    on_key_pressed: RefCell<Option<Rc<dyn Fn(&KeyEvent) -> bool>>>,
    pub current_index_changed: Signal<()>,
}

impl FolderView {
    pub fn new(model: &Rc<FolderModel>) -> Rc<FolderView> {
        let scroll = ScrollView::new();
        let view = new_view_cyclic(|core, this: &Weak<FolderView>| {
            let content = new_view(|core| Content { core, view: this.clone() });
            FolderView {
                core,
                this: this.clone(),
                model: model.clone(),
                scroll: scroll.clone(),
                content,
                layout_impl: RefCell::new(None),
                top_inset: Cell::new(0.0),
                bottom_inset: Cell::new(0.0),
                current_index: Cell::new(-1),
                pending_reveal: Cell::new(-1),
                chooser: Cell::new(false),
                chooser_multiple: Cell::new(false),
                desktop_style: Cell::new(false),
                drag_index: Cell::new(-1),
                rename_position: Cell::new(PointF::default()),
                drag_grab: Cell::new(PointF::default()),
                anchor_index: Cell::new(0),
                hovered_index: Cell::new(-1),
                pressed_index: Cell::new(-1),
                drop_target_index: Cell::new(-1),
                drop_target_allowed: Cell::new(false),
                press_active: Cell::new(false),
                ctrl_pressed: Cell::new(false),
                shift_pressed: Cell::new(false),
                press: Cell::new(None),
                content_press: Cell::new(None),
                last_mouse: Cell::new(PointF::new(-1.0, -1.0)),
                pointer_inside: Cell::new(false),
                rubber_band: RefCell::new(None),
                cached_rectangle_selection: RefCell::new(Vec::new()),
                cached_rectangle_selection_mode: Cell::new(-1),
                drag_position_y: Cell::new(-1.0),
                drag_scroll_direction: Cell::new(0),
                drag_scroll_elapsed: Cell::new(0.0),
                drag_scroll_velocity: Cell::new(0.0),
                drag_scroll_active: Cell::new(false),
                last_tick_ns: Cell::new(0),
                ticker: RefCell::new(None),
                drop_urls: RefCell::new(Vec::new()),
                drop_urls_known: Cell::new(false),
                drop_source_actions: Cell::new(0),
                editor: RefCell::new(None),
                subscriptions: RefCell::new(Vec::new()),
                on_context_menu: RefCell::new(None),
                on_activated: RefCell::new(None),
                on_key_pressed: RefCell::new(None),
                current_index_changed: Signal::new(),
            }
        });
        view.scroll.set_content_view(view.content.clone());
        view.content.core.set_name("content");
        view.core.add_child(view.scroll.clone());
        view.core.set_clips_children(true);

        let weak = Rc::downgrade(&view);
        view.scroll.set_on_scrolled({
            let weak = weak.clone();
            move || {
                if let Some(view) = weak.upgrade() {
                    view.position_changed();
                }
            }
        });
        view.scroll.set_on_laid_out({
            let weak = weak.clone();
            move || {
                if let Some(view) = weak.upgrade() {
                    view.scroll_laid_out();
                }
            }
        });
        view.scroll.set_scroll_filter({
            let weak = weak.clone();
            move |event| weak.upgrade().and_then(|view| view.layout_ref()).is_some_and(|layout| layout.scroll_filter(event))
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(model.selection_changed.connect({
            let weak = weak.clone();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.state_changed();
                }
            }
        }));
        subscriptions.push(model.rows_changed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(view) = weak.upgrade() else { return };
                if view.current_index.get() >= view.model.count() {
                    view.current_index.set(-1);
                }
                view.hovered_index.set(-1);
                view.content.core.request_layout();
                view.core.request_layout();
                view.update_items();
            }
        }));
        subscriptions.push(model.row_data_changed.connect({
            let weak = weak.clone();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.update_items();
                }
            }
        }));
        // The dragged items are blank on the desktop until the drag ends, which
        // comes after a drop into the same view has moved them.
        subscriptions.push(model.dragging_changed.connect({
            let weak = weak.clone();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.update_items();
                }
            }
        }));
        // The rows may have just arrived, in a window not yet laid out: the item
        // is revealed on the next layout, against the content size it gives.
        subscriptions.push(model.scroll_to_item.connect({
            let weak = weak.clone();
            move |row| {
                let Some(view) = weak.upgrade() else { return };
                let index = view.index_of_row(*row);
                view.set_current_index(index);
                view.pending_reveal.set(view.current_index.get());
                view.core.request_layout();
            }
        }));
        subscriptions.push(model.request_rename.connect({
            let weak = weak.clone();
            move |_| {
                let Some(view) = weak.upgrade() else { return };
                // The model's current item, such as a folder just made, is the one renamed.
                let row = view.model.current_index();
                if row >= 0 && view.model.is_selected(row) {
                    let index = view.index_of_row(row);
                    view.set_current_index(index);
                }
                view.rename();
            }
        }));
        *view.subscriptions.borrow_mut() = subscriptions;
        view
    }

    /// Attaches the concrete view: the grid, the list or the desktop's grid.
    pub fn set_layout_impl(&self, layout: &Rc<dyn FolderViewLayout>) {
        *self.layout_impl.borrow_mut() = Some(Rc::downgrade(layout));
    }

    fn layout_ref(&self) -> Option<Rc<dyn FolderViewLayout>> {
        self.layout_impl.borrow().as_ref().and_then(Weak::upgrade)
    }

    pub fn model(&self) -> &Rc<FolderModel> {
        &self.model
    }

    pub fn scroll_view(&self) -> &Rc<ScrollView> {
        &self.scroll
    }

    /// The scrolled area, which takes the keys.
    pub fn content_view(&self) -> Rc<dyn View> {
        self.content.clone()
    }

    pub fn set_bottom_corner_radius(&self, radius: f64) {
        self.scroll.set_bottom_corner_radius(radius);
    }

    /// Bars floating over the view's top, which the items scroll beneath.
    pub fn set_top_inset(&self, inset: f64) {
        if self.top_inset.get() == inset {
            return;
        }
        self.top_inset.set(inset);
        self.update_bar_padding();
        self.core.request_layout();
        self.content.core.request_layout();
    }

    pub fn top_inset(&self) -> f64 {
        self.top_inset.get()
    }

    /// A strip over the bottom, such as the search path strip.
    pub fn set_bottom_inset(&self, inset: f64) {
        if self.bottom_inset.get() == inset {
            return;
        }
        self.bottom_inset.set(inset);
        self.update_bar_padding();
        self.core.request_layout();
        self.content.core.request_layout();
    }

    pub fn bottom_inset(&self) -> f64 {
        self.bottom_inset.get()
    }

    /// Where the visible rows start: under the bars and any column header.
    pub fn header_height(&self) -> f64 {
        self.layout_ref().map_or(self.top_inset.get(), |layout| layout.header_height())
    }

    fn update_bar_padding(&self) {
        self.scroll.set_vertical_bar_padding(
            self.header_height() + ScrollBar::INSET,
            self.bottom_inset.get() + ScrollBar::INSET,
        );
    }

    pub fn current_index(&self) -> i32 {
        self.current_index.get()
    }

    /// The current item's model row, or -1.
    pub fn current_row(&self) -> i32 {
        let index = self.current_index.get();
        if index < 0 { -1 } else { self.row_of(index) }
    }

    /// A key from elsewhere, such as the preview, as if pressed in the view.
    pub fn send_key(&self, event: &KeyEvent) -> bool {
        self.key_press(event)
    }

    pub fn set_current_index(&self, index: i32) {
        if self.current_index.get() == index {
            return;
        }
        self.current_index.set(index);
        self.current_index_changed.fire();
        if index >= 0 {
            self.reveal_index(index);
        }
    }

    pub fn reveal_index(&self, index: i32) {
        if let Some(layout) = self.layout_ref() {
            layout.reveal_index(index);
        }
    }

    pub fn reset(&self) {
        self.press_active.set(false);
        self.current_index.set(-1);
        self.pending_reveal.set(-1);
        self.anchor_index.set(0);
        self.cancel_rename();
        self.hovered_index.set(-1);
        self.pressed_index.set(-1);
        self.content_press.set(None);
    }

    /// The items take their text from the model again; an open rename stays.
    pub fn retranslate(&self) {
        match self.layout_ref() {
            Some(layout) => layout.retranslate(),
            None => self.update_items(),
        }
        self.core.request_layout();
    }

    pub fn is_renaming(&self) -> bool {
        self.editor.borrow().is_some()
    }

    pub fn editor(&self) -> Option<Rc<RenameEditor>> {
        self.editor.borrow().clone()
    }

    pub fn rename(&self) {
        let index = self.current_index.get();
        if index < 0 || self.is_renaming() {
            return;
        }
        // What the selection allows now, as the menu would see it.
        self.model.prepare_context_menu();
        if !self.model.action("rename").enabled {
            return;
        }
        let Some(layout) = self.layout_ref() else { return };
        let row = self.row_of(index);
        let item = self.model.item(row);
        let label = layout.label_rect(index);
        let (Some(item), Some(label)) = (item, label) else { return };

        let editor = RenameEditor::new(&item.name, self.model.file_extension_boundary(row), layout.centered_rename());
        *self.editor.borrow_mut() = Some(editor.clone());
        editor.set_font(layout.label_pixel_size(), layout.label_weight());
        // The row moves if files come or go while the name is typed.
        let weak = self.this.clone();
        let item_url = item.url.clone();
        editor.set_on_submitted(move |name| {
            let Some(view) = weak.upgrade() else { return };
            let current = view.model.row_for_url(&item_url);
            if current >= 0 {
                view.model.rename(current, name);
            }
        });
        let weak = self.this.clone();
        editor.set_on_finished(move || {
            let Some(view) = weak.upgrade() else { return };
            let editor = view.editor.borrow_mut().take();
            view.content.core.set_focus(FocusReason::Other);
            view.update_items();
            // Not from inside the editor's own key or focus handling.
            if let Some(editor) = editor {
                let as_view: Rc<dyn View> = editor.clone();
                view.core.take_child(&as_view);
                post(move || drop(editor));
            }
        });
        self.rename_position.set(self.scroll.scroll_position());
        editor.set_target(label, self.core.geometry().width);
        self.core.add_child(editor.clone());
        editor.begin();
        self.update_items();
    }

    pub fn cancel_rename(&self) {
        let editor = self.editor.borrow().clone();
        if let Some(editor) = editor {
            editor.cancel();
        }
    }

    /// Lays out now, for a scroll offset to be applied against the new content size.
    pub fn force_layout(&self) {
        self.layout();
        self.scroll.layout();
    }

    /// The scroll offset in content coordinates, as the history keeps it.
    pub fn content_y(&self) -> f64 {
        self.scroll.scroll_position().y
    }

    pub fn scroll_position(&self) -> PointF {
        self.scroll.scroll_position()
    }

    pub fn set_scroll_position(&self, position: PointF) {
        self.scroll.set_scroll_position(position);
    }

    pub fn set_content_y(&self, y: f64) {
        let maximum = self.maximum_content_y();
        let x = self.scroll.scroll_position().x;
        self.scroll.set_scroll_position(PointF::new(x, y.clamp(0.0, maximum.max(0.0))));
    }

    pub fn maximum_content_y(&self) -> f64 {
        (self.scroll.content_size().height - self.core.geometry().height).max(0.0)
    }

    pub fn content_size(&self) -> SizeF {
        self.scroll.content_size()
    }

    pub fn set_on_context_menu(&self, handler: impl Fn(PointF) + 'static) {
        *self.on_context_menu.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_activated(&self, handler: impl Fn(i32) + 'static) {
        *self.on_activated.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_key_pressed(&self, handler: impl Fn(&KeyEvent) -> bool + 'static) {
        *self.on_key_pressed.borrow_mut() = Some(Rc::new(handler));
    }

    /// The file dialog's list: one item at a time unless multiple, no
    /// drags, drops or rubber band, and presses on empty space do nothing.
    pub fn set_chooser_mode(&self, multiple: bool) {
        self.chooser.set(true);
        self.chooser_multiple.set(multiple);
    }

    /// The desktop's look for the rubber band, over the wallpaper.
    pub fn set_desktop_style(&self, desktop: bool) {
        self.desktop_style.set(desktop);
    }

    pub fn row_of(&self, index: i32) -> i32 {
        self.layout_ref().map_or(index, |layout| layout.row_of(index))
    }

    pub fn index_of_row(&self, row: i32) -> i32 {
        self.layout_ref().map_or(row, |layout| layout.index_of_row(row))
    }

    pub fn update_items(&self) {
        if let Some(layout) = self.layout_ref() {
            layout.update_items();
        }
    }

    fn state_changed(&self) {
        match self.layout_ref() {
            Some(layout) => layout.state_changed(),
            None => self.update_items(),
        }
    }

    fn minimum_content_height(&self) -> f64 {
        self.layout_ref().map_or(self.core.geometry().height, |layout| layout.minimum_content_height())
    }

    // The view's own size less the scroll bar, in which the items lay out.
    pub fn viewport_width(&self) -> f64 {
        self.core.geometry().width
    }

    pub fn viewport_height(&self) -> f64 {
        self.core.geometry().height
    }

    pub fn to_content(&self, view: PointF) -> PointF {
        self.content.core.map_from_window(self.core.map_to_window(view))
    }

    pub fn from_content(&self, content: PointF) -> PointF {
        self.core.map_from_window(self.content.core.map_to_window(content))
    }

    pub fn hovered_index(&self) -> i32 {
        self.hovered_index.get()
    }

    pub fn pressed_index(&self) -> i32 {
        self.pressed_index.get()
    }

    pub fn drop_target_index(&self) -> i32 {
        self.drop_target_index.get()
    }

    pub fn drop_target_allowed(&self) -> bool {
        self.drop_target_allowed.get()
    }

    pub fn anchor_index(&self) -> i32 {
        self.anchor_index.get()
    }

    pub fn set_anchor_index(&self, index: i32) {
        self.anchor_index.set(index);
    }

    pub fn ctrl_pressed(&self) -> bool {
        self.ctrl_pressed.get()
    }

    pub fn shift_pressed(&self) -> bool {
        self.shift_pressed.get()
    }

    pub fn rubber_band_active(&self) -> bool {
        self.rubber_band.borrow().is_some()
    }

    /// The item a running drag of this view started on.
    pub fn drag_index(&self) -> i32 {
        self.drag_index.get()
    }

    /// The press in content coordinates a running drag of this view started at.
    pub fn drag_grab(&self) -> PointF {
        self.drag_grab.get()
    }

    /// Selects the items from one index to another, as a Shift range.
    pub fn select_range(&self, from: i32, to: i32) {
        self.model.set_range_selected(self.row_of(from), self.row_of(to));
    }

    pub fn update_selection(&self, modifiers: u32) {
        if modifiers & SHIFT != 0 && (!self.chooser.get() || self.chooser_multiple.get()) {
            self.select_range(self.anchor_index.get(), self.current_index.get());
        } else {
            self.model.clear_selection();
            self.model.set_selected(self.row_of(self.current_index.get()));
        }
    }

    /// The index the arrow keys move from: the current item while it is
    /// selected, otherwise the selection's last item going forward and its
    /// first going back, as a band or the model may have selected it.
    pub fn keyboard_index(&self, forward: bool) -> i32 {
        let current = self.current_index.get();
        if current >= 0 && self.model.is_selected(self.row_of(current)) {
            return current;
        }
        let mut found = -1;
        for row in self.model.selected_rows() {
            let index = self.index_of_row(row);
            if index < 0 {
                continue;
            }
            if found < 0 || (if forward { index > found } else { index < found }) {
                found = index;
            }
        }
        if found >= 0 { found } else { current }
    }

    pub fn apply_rectangle_selection(&self, indices: &[i32]) {
        // Ctrl toggles what the band covers against the selection it started
        // from, Shift adds to it.
        let mode = if self.ctrl_pressed.get() {
            2
        } else if self.shift_pressed.get() {
            1
        } else {
            0
        };
        // Pointer moves far outnumber changes to what the band covers.
        if mode == self.cached_rectangle_selection_mode.get() && *self.cached_rectangle_selection.borrow() == indices {
            return;
        }
        *self.cached_rectangle_selection.borrow_mut() = indices.to_vec();
        self.cached_rectangle_selection_mode.set(mode);
        let rows: Vec<i32> = indices.iter().map(|&index| self.row_of(index)).collect();
        self.model.update_selection(&rows, mode == 2, mode == 1);
    }

    fn position_changed(&self) {
        // A scroll ends a rename; a layout that leaves the offset alone does not.
        let position = self.scroll.scroll_position();
        let before = self.rename_position.get();
        if position.x != before.x || position.y != before.y {
            self.cancel_rename();
        }
        self.rename_position.set(position);
        if self.rubber_band_active() {
            self.update_rubber_band(self.last_mouse.get());
        } else if self.pointer_inside.get() {
            self.hover(self.last_mouse.get());
        }
        self.update_items();
    }

    fn scroll_laid_out(&self) {
        let pending = self.pending_reveal.get();
        if pending >= 0 && self.core.geometry().height > 0.0 {
            self.pending_reveal.set(-1);
            self.reveal_index(pending);
        }
        self.update_items();
    }

    fn hover(&self, view: PointF) {
        let mut hovered = -1;
        if view.y >= self.header_height() {
            let content = self.to_content(view);
            if let Some(layout) = self.layout_ref() {
                let index = layout.index_at(content);
                if index >= 0 && layout.hits_item(index, content) && !self.model.is_blank(self.row_of(index)) {
                    hovered = index;
                }
            }
        }
        if hovered != self.hovered_index.get() {
            self.hovered_index.set(hovered);
            self.state_changed();
        }
    }

    fn pointer_left(&self) {
        if self.rubber_band_active() {
            return;
        }
        if self.hovered_index.get() >= 0 {
            self.hovered_index.set(-1);
            self.state_changed();
        }
    }

    fn open_context_menu(&self, view: PointF) {
        // A new folder or file belongs on the cell that was right-clicked.
        let cell = self.layout_ref().map_or(-1, |layout| layout.cell_at(self.to_content(view)));
        if cell >= 0 {
            self.model.set_new_document_position(view.x.round() as i32, view.y.round() as i32, cell);
        }
        self.model.prepare_context_menu();
        let handler = self.on_context_menu.borrow().clone();
        if let Some(handler) = handler {
            handler(self.core.map_to_window(view));
        }
    }

    fn pointer_pressed(&self, event: &PointerEvent) {
        let view = self.from_content(event.position);
        self.content.core.set_focus(FocusReason::Mouse);

        let editor = self.editor.borrow().clone();
        if let Some(editor) = editor {
            if !editor.commit() {
                return;
            }
        }

        // Modifiers pressed while another window had focus never reached the keys.
        self.ctrl_pressed.set(event.modifiers & CONTROL != 0);
        self.shift_pressed.set(event.modifiers & SHIFT != 0);
        if self.chooser.get() && !self.chooser_multiple.get() {
            self.ctrl_pressed.set(false);
            self.shift_pressed.set(false);
        }

        // Hover goes stale when the wheel scrolls under a still pointer.
        self.hover(view);

        self.press_active.set(true);
        self.press.set(Some(view));
        self.content_press.set(Some(event.position));

        let right = event.button == MouseButton::Right;
        let hovered = self.hovered_index.get();
        if hovered >= 0 {
            self.pressed_index.set(hovered);
            let row = self.row_of(hovered);

            // Moving the current index here would move the anchor of a Shift range.
            if !self.shift_pressed.get() {
                self.set_current_index(self.pressed_index.get());
            }

            if self.shift_pressed.get() && self.current_index.get() != -1 {
                self.select_range(self.anchor_index.get(), hovered);
            } else {
                // Ctrl keeps the rest of the selection.
                if !self.ctrl_pressed.get() && !self.model.is_selected(row) {
                    self.model.clear_selection();
                }
                if self.ctrl_pressed.get() {
                    self.model.toggle_selected(row);
                } else {
                    self.model.set_selected(row);
                }
            }

            if right {
                self.clear_press_state();
                self.open_context_menu(view);
            }
        } else if self.chooser.get() {
            // The chooser's rows take presses; the space under them does nothing.
            self.clear_press_state();
            return;
        } else {
            // A press on empty space clears the selection, unless a band started
            // with a modifier is to build on it.
            if !self.ctrl_pressed.get() && !self.shift_pressed.get() {
                self.set_current_index(-1);
                self.model.clear_selection();
            }
            if right {
                self.clear_press_state();
                self.open_context_menu(view);
            }
        }

        if event.click_count == 2 && event.button == MouseButton::Left && self.pressed_index.get() >= 0 {
            let activated = self.on_activated.borrow().clone();
            match activated {
                Some(handler) => handler(self.row_of(self.pressed_index.get())),
                None => self.model.open_selected(),
            }
        }
    }

    fn pointer_moved(&self, event: &PointerEvent) {
        let view = self.from_content(event.position);
        self.last_mouse.set(view);
        self.ctrl_pressed.set(event.modifiers & CONTROL != 0);
        self.shift_pressed.set(event.modifiers & SHIFT != 0);

        // No hover highlight follows the pointer while the band is out.
        if self.rubber_band_active() {
            self.update_rubber_band(view);
            self.update_drag_scroll_position(view.y);
            return;
        }

        self.hover(view);

        let Some(press) = self.press.get() else { return };
        if !self.press_active.get() || self.chooser.get() {
            return;
        }
        if (view.x - press.x).abs() < START_DRAG_DISTANCE && (view.y - press.y).abs() < START_DRAG_DISTANCE {
            return;
        }

        let pressed = self.pressed_index.get();
        if pressed >= 0 && self.model.is_selected(self.row_of(pressed)) {
            self.start_drag(view);
            self.clear_press_state();
            return;
        }

        if self.is_renaming() {
            return;
        }

        self.model.pin_selection();
        self.hovered_index.set(-1);
        let band = RubberBand::new(self.desktop_style.get());
        *self.rubber_band.borrow_mut() = Some(band.clone());
        self.content.core.add_child(band);
        // Otherwise the band first shows on the next move, a step behind.
        self.update_rubber_band(view);
        self.update_drag_scroll_position(view.y);
        self.state_changed();
    }

    fn pointer_released(&self, _event: &PointerEvent) {
        // A plain click inside a multiple selection narrows it to that item.
        let pressed = self.pressed_index.get();
        if pressed >= 0
            && !self.rubber_band_active()
            && !self.shift_pressed.get()
            && !self.ctrl_pressed.get()
            && !self.model.dragging()
        {
            self.model.clear_selection();
            self.model.set_selected(self.row_of(pressed));
        }
        self.press_canceled();
    }

    fn clear_press_state(&self) {
        self.press_active.set(false);
        self.pressed_index.set(-1);
        self.press.set(None);
    }

    fn press_canceled(&self) {
        self.stop_drag_scroll();

        let band = self.rubber_band.borrow_mut().take();
        if let Some(band) = band {
            let weak = self.this.clone();
            let for_close = band.clone();
            band.close(move || {
                let Some(view) = weak.upgrade() else { return };
                let gone: Rc<dyn View> = for_close.clone();
                view.content.core.take_child(&gone);
                post(move || drop(gone));
            });
            self.cached_rectangle_selection.borrow_mut().clear();
            self.cached_rectangle_selection_mode.set(-1);
            self.model.unpin_selection();
            self.state_changed();
        }

        self.clear_press_state();
    }

    fn update_rubber_band(&self, view: PointF) {
        let band = self.rubber_band.borrow().clone();
        let (Some(band), Some(press)) = (band, self.content_press.get()) else { return };

        let position = self.to_content(view);
        let content = self.content.core.geometry().size();
        let geometry = self.core.geometry();
        let scroll = self.scroll.scroll_position();
        let left: f64 = 0.0;
        let right = geometry.width.max(content.width);
        let top: f64 = 0.0;
        let bottom = content.height.max(scroll.y + geometry.height);

        let (x, width);
        if position.x < press.x {
            x = left.max(position.x);
            width = (x - press.x).abs();
        } else {
            x = press.x;
            width = (right - x).min((x - position.x).abs());
        }

        let (y, height);
        if position.y < press.y {
            y = top.max(position.y);
            height = (y - press.y).abs();
        } else {
            y = press.y;
            height = (bottom - y).min((y - position.y).abs());
        }

        // At least a pixel, or it shows nothing and matches nothing.
        let rect = RectF::new(x, y, width.max(1.0), height.max(1.0));
        band.core.set_geometry(rect);
        let as_view: Rc<dyn View> = band.clone();
        self.content.core.raise_child(&as_view);
        if let Some(layout) = self.layout_ref() {
            layout.rectangle_select(rect);
        }
    }

    fn ensure_ticker(&self) {
        if self.ticker.borrow().is_some() {
            return;
        }
        let Some(window) = self.core.window() else { return };
        let ticker = FrameTicker::new(&window);
        let weak = self.this.clone();
        ticker.set_on_tick(move |now| {
            if let Some(view) = weak.upgrade() {
                view.auto_scroll(now);
            }
        });
        *self.ticker.borrow_mut() = Some(ticker);
    }

    /// Drags from elsewhere in the window (the header, the tab bar), at a
    /// point in this view's coordinates.
    pub fn update_drag_scroll_position(&self, y: f64) {
        self.drag_position_y.set(y);
        self.drag_scroll_active.set(true);

        let edge = self.layout_ref().map_or(48.0, |layout| layout.drag_scroll_edge(self.rubber_band_active()));
        let direction = if y < self.header_height() + edge {
            -1
        } else if y > self.core.geometry().height - edge {
            1
        } else {
            0
        };
        if direction == self.drag_scroll_direction.get() {
            return;
        }

        self.drag_scroll_direction.set(direction);
        self.drag_scroll_elapsed.set(0.0);
        self.drag_scroll_velocity.set(0.0);
        self.last_tick_ns.set(0);
        self.ensure_ticker();
        let auto = self.layout_ref().is_none_or(|layout| layout.auto_scrolls());
        if let Some(ticker) = self.ticker.borrow().as_ref() {
            if direction != 0 && auto {
                ticker.start();
            } else {
                ticker.stop();
            }
        }
    }

    pub fn stop_drag_scroll(&self) {
        self.drag_position_y.set(-1.0);
        self.drag_scroll_direction.set(0);
        self.drag_scroll_elapsed.set(0.0);
        self.drag_scroll_velocity.set(0.0);
        self.drag_scroll_active.set(false);
        if let Some(ticker) = self.ticker.borrow().as_ref() {
            ticker.stop();
        }
    }

    fn auto_scroll(&self, now: u64) {
        let direction = self.drag_scroll_direction.get();
        if !self.drag_scroll_active.get() || direction == 0 {
            return;
        }

        let last = self.last_tick_ns.get();
        let frame_time = if last != 0 { (now - last) as f64 / 1e9 } else { 1.0 / 60.0 };
        self.last_tick_ns.set(now);
        // A stalled frame must not jump the view.
        let interval = (frame_time * 1000.0).min(50.0);
        self.drag_scroll_elapsed.set(self.drag_scroll_elapsed.get() + interval);
        let maximum = self.maximum_content_y();
        let edge = self.layout_ref().map_or(48.0, |layout| layout.drag_scroll_edge(self.rubber_band_active()));
        let position_y = self.drag_position_y.get();
        let distance = if direction < 0 {
            self.header_height() + edge - position_y
        } else {
            position_y - (self.core.geometry().height - edge)
        };
        let edge_progress = (distance / edge).clamp(0.0, 1.0);
        let ramp_progress = (self.drag_scroll_elapsed.get() / DRAG_SCROLL_RAMP).clamp(0.0, 1.0);
        let ramp = 1.0 - (1.0 - ramp_progress).powi(3);
        let target = DRAG_SCROLL_MAX_SPEED * edge_progress.powf(1.5) * ramp;

        // Eases a quarter of the way per 16 ms frame at any refresh rate.
        let velocity = self.drag_scroll_velocity.get();
        let velocity = velocity + (target - velocity) * (1.0 - 0.75f64.powf(interval / 16.0));
        self.drag_scroll_velocity.set(velocity);
        let position = self.scroll.scroll_position();
        let next = position.y + direction as f64 * velocity * interval / 1000.0;
        self.scroll.set_scroll_position(PointF::new(position.x, next.clamp(0.0, maximum)));
    }

    /// The drop's drop-actions answer, NO_ACTION when it is refused.
    pub fn update_drop_target(&self, urls: &[String], source_actions: u32, position: PointF) -> u32 {
        let geometry = self.core.geometry();
        if position.x < 0.0 || position.y < 0.0 || position.x > geometry.width || position.y > geometry.height {
            self.clear_drop_target();
            return NO_ACTION;
        }
        let Some(layout) = self.layout_ref() else { return NO_ACTION };

        let content = self.to_content(position);
        let index = layout.index_at(content);
        let row = layout.drop_row_at(content);
        let item: Option<FileItemPtr> = if index >= 0 { self.model.item(layout.row_of(index)) } else { None };
        let dragged = self.model.dragging() && item.is_some() && self.model.is_selected(layout.row_of(index));
        let target = if row >= 0
            && item.as_ref().is_some_and(|item| item.is_dir)
            && !self.model.is_blank(layout.row_of(index))
            && !dragged
        {
            index
        } else {
            -1
        };
        let answer = self.model.drop_actions(urls, row, source_actions);
        let allowed = answer != NO_ACTION;
        if target != self.drop_target_index.get() || allowed != self.drop_target_allowed.get() {
            self.drop_target_index.set(target);
            self.drop_target_allowed.set(allowed);
            self.state_changed();
        }
        answer
    }

    pub fn clear_drop_target(&self) {
        if self.drop_target_index.get() < 0 && !self.drop_target_allowed.get() {
            return;
        }
        self.drop_target_index.set(-1);
        self.drop_target_allowed.set(false);
        self.state_changed();
    }

    pub fn drop_at(&self, urls: &[String], action: u32, position: PointF) {
        let Some(layout) = self.layout_ref() else { return };
        let content = self.to_content(position);
        let row = layout.drop_row_at(content);
        if !self.model.can_drop_urls(urls, row, action) {
            self.clear_drop_target();
            return;
        }
        // Files dropped between icons land on the cell under the pointer.
        let cell = if row == -1 { layout.cell_at(content) } else { -1 };
        if cell >= 0 {
            self.model.set_new_document_position(position.x.round() as i32, position.y.round() as i32, cell);
        }
        self.model.drop_urls(urls, row, action, position.x.round() as i32, position.y.round() as i32);
        self.clear_drop_target();
    }

    fn start_drag(&self, view: PointF) {
        let urls = self.model.selected_urls();
        if urls.is_empty() {
            return;
        }

        let mut source = DragSource::default();
        source.mime_types = vec!["text/uri-list".to_owned()];
        let shared = urls.clone();
        source.data = Some(Box::new(move |_| {
            let mut mime = MimeData::new();
            mime.set_urls(&shared);
            mime.data("text/uri-list").map(<[u8]>::to_vec).unwrap_or_default()
        }));
        source.actions = COPY_ACTION | MOVE_ACTION | ASK_ACTION;
        let weak = self.this.clone();
        source.on_finished = Some(Box::new(move |_: DropAction| {
            if let Some(view) = weak.upgrade() {
                view.model.set_dragging(false);
            }
        }));

        // The selected items as drawn, where they are relative to the pointer.
        let window = self.core.window();
        let scale = window.as_ref().map_or(1.0, |window| if window.scale() > 0.0 { window.scale() } else { 1.0 });
        let mut parts: Vec<(RectF, Bitmap)> = Vec::new();
        let mut bounds: Option<RectF> = None;
        if let Some(layout) = self.layout_ref() {
            layout.for_each_item_view(&mut |index, item| {
                let row = self.row_of(index);
                if row < 0 || !self.model.is_selected(row) || self.model.is_blank(row) || !item.core().is_visible() {
                    return;
                }
                let rect = item.core().geometry();
                let image = crate::grab::grab(&item, scale);
                if image.is_null() {
                    return;
                }
                parts.push((rect, image));
                bounds = Some(match bounds {
                    None => rect,
                    Some(bounds) => {
                        let left = bounds.x.min(rect.x);
                        let top = bounds.y.min(rect.y);
                        let right = (bounds.x + bounds.width).max(rect.x + rect.width);
                        let bottom = (bounds.y + bounds.height).max(rect.y + rect.height);
                        RectF::new(left, top, right - left, bottom - top)
                    }
                });
            });
        }
        if let Some(bounds) = bounds {
            let mut icon = Bitmap::new(
                (bounds.width * scale).ceil() as i32,
                (bounds.height * scale).ceil() as i32,
                Format::Argb32Premultiplied,
            );
            icon.fill(0);
            {
                let mut painter = BitmapPainter::new(&mut icon);
                // On whole device pixels, so each snapshot is copied, not resampled.
                for (rect, image) in &parts {
                    painter.draw_bitmap_at(
                        danphe_base::geometry::PointF::new(
                            ((rect.x - bounds.x) * scale).round(),
                            ((rect.y - bounds.y) * scale).round(),
                        ),
                        image,
                    );
                }
            }
            let press = self.content_press.get().unwrap_or_else(|| self.to_content(view));
            source.icon = icon;
            source.icon_scale = scale;
            source.hot_spot = PointF::new(press.x - bounds.x, press.y - bounds.y);
        }

        // Where the drag was grabbed, for a drop back into this view.
        self.drag_index.set(self.pressed_index.get());
        self.drag_grab.set(self.content_press.get().unwrap_or_else(|| self.to_content(view)));
        self.model.set_dragging(true);
        if !self.content.core.start_drag(source) {
            self.model.set_dragging(false);
        }
    }
}

// A refused drop is still taken, and does nothing, as the highlight shows.
fn taken_when_refused(answer: u32, source_actions: u32) -> u32 {
    if answer != NO_ACTION {
        return answer;
    }
    if source_actions & MOVE_ACTION != 0 {
        return MOVE_ACTION;
    }
    source_actions & COPY_ACTION
}

impl View for FolderView {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.scroll.core().set_geometry(self.core.local_rect());
        if let Some(layout) = self.layout_ref() {
            layout.before_layout();
        }
        self.update_bar_padding();
        if let Some(layout) = self.layout_ref() {
            layout.after_layout();
        }
    }

    fn paint(&self, painter: &mut danphe_ui::Painter) {
        if let Some(layout) = self.layout_ref() {
            layout.paint_background(painter);
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if event.key == style::key::CONTROL_L || event.key == style::key::CONTROL_R {
            self.ctrl_pressed.set(true);
            return false;
        }
        if event.key == style::key::SHIFT_L || event.key == style::key::SHIFT_R {
            self.shift_pressed.set(true);
            let index = self.keyboard_index(false);
            if index != -1 {
                self.anchor_index.set(index);
            }
            return false;
        }
        let handler = self.on_key_pressed.borrow().clone();
        if handler.is_some_and(|handler| handler(event)) {
            return true;
        }
        if event.key == keys::ESCAPE && !self.is_renaming() {
            self.model.clear_selection();
            return false;
        }
        if !self.is_renaming() && self.layout_ref().is_some_and(|layout| layout.navigate(event)) {
            return true;
        }
        false
    }

    fn key_release(&self, event: &KeyEvent) -> bool {
        if event.key == style::key::CONTROL_L || event.key == style::key::CONTROL_R {
            self.ctrl_pressed.set(false);
        } else if event.key == style::key::SHIFT_L || event.key == style::key::SHIFT_R {
            self.shift_pressed.set(false);
            self.anchor_index.set(0);
        }
        false
    }

    fn can_drop(&self, offer: &dyn DropOffer) -> bool {
        !self.chooser.get() && offer.has_mime_type("text/uri-list")
    }

    fn drag_enter(&self, event: &DragEvent) {
        self.drop_urls.borrow_mut().clear();
        self.drop_urls_known.set(false);
        if let Some(offer) = &event.offer {
            self.drop_source_actions.set(offer.source_actions());
            let weak = self.this.clone();
            offer.read(
                "text/uri-list",
                Box::new(move |data| {
                    let Some(view) = weak.upgrade() else { return };
                    let mut mime = MimeData::new();
                    mime.set_data("text/uri-list", data);
                    *view.drop_urls.borrow_mut() = mime.urls();
                    view.drop_urls_known.set(true);
                }),
            );
        }
        self.update_drag_scroll_position(event.position.y);
    }

    fn drag_update(&self, event: &DragEvent) -> u32 {
        self.update_drag_scroll_position(event.position.y);
        if !self.drop_urls_known.get() {
            return MOVE_ACTION;
        }
        let urls = self.drop_urls.borrow().clone();
        let source_actions = self.drop_source_actions.get();
        taken_when_refused(self.update_drop_target(&urls, source_actions, event.position), source_actions)
    }

    fn drag_leave(&self) {
        self.stop_drag_scroll();
        self.clear_drop_target();
    }

    fn drop(&self, event: &DragEvent) -> u32 {
        self.stop_drag_scroll();
        let urls = self.drop_urls.borrow().clone();
        let source_actions = self.drop_source_actions.get();
        let row = self.layout_ref().map_or(-1, |layout| layout.drop_row_at(self.to_content(event.position)));
        let answer = self.model.drop_actions(&urls, row, source_actions);
        let picked = event.offer.as_ref().map_or(NO_ACTION, |offer| offer.action());
        let action = taken_drop_action(taken_when_refused(answer, source_actions), picked);
        self.drop_at(&urls, action, event.position);
        action
    }
}

/// The decoded URLs of a `text/uri-list` payload, as dropped.
pub fn urls_of(data: &[u8]) -> Vec<String> {
    let mut mime = MimeData::new();
    mime.set_data("text/uri-list", data.to_vec());
    mime.urls()
}

/// A local file's URL.
pub fn file_url(path: &str) -> String {
    url::from_local_file(path)
}
