// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Rows of name, dates, size and kind under a column header that sorts and
//! resizes; rows scroll beneath the header.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use danphe_base::Subscription;
use danphe_base::i18n::tr;
use danphe_filemanager_core::file_item::FileItemPtr;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::preferences::Preferences;
use danphe_filemanager_core::thumbnails;
use danphe_ui::bitmap::{Bitmap, Format};
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::event::{CursorShape, KeyEvent, MouseButton, PointerEvent, SHIFT};
use danphe_ui::icon::theme_icon_path;
use danphe_ui::image_view::FillMode;
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::path::Path;
use danphe_ui::text::{Elide, TextAlignment};
use danphe_ui::view::new_view;
use danphe_ui::image_view::ImageView;
use danphe_ui::{Color, Icon, IconImage, Label, Painter, PointF, RectF, SizeF, Theme, ThemeIcon, View, ViewCore, keys};

use super::folder_view::{FolderView, FolderViewLayout};
use super::icon_grid::centered_start;
use crate::colors::ALTERNATE_ROW;
use crate::style;

const SMALL_SPACING: f64 = 6.0;

/// The list's columns and their widths, which narrow windows drop before
/// they squeeze the name.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListColumns {
    pub available_width: f64,
    pub trash: bool,
    pub origin_width: f64,
    pub date_width: f64,
    pub size_width: f64,
    pub type_width: f64,
}

impl Default for ListColumns {
    fn default() -> Self {
        ListColumns { available_width: 0.0, trash: false, origin_width: 200.0, date_width: 180.0, size_width: 96.0, type_width: 150.0 }
    }
}

impl ListColumns {
    pub const MINIMUM_NAME_WIDTH: f64 = 180.0;
    pub const MINIMUM_WIDTH: f64 = 64.0;
    pub const CELL_PADDING: f64 = 10.0;
    pub const ICON_SIZE: i32 = 22;

    pub fn row_height() -> f64 {
        28.0f64.max((style::font_height() + 12.0).round())
    }

    pub fn header_height() -> f64 {
        26.0f64.max((style::font_height() + 10.0).round())
    }

    fn origin_required(&self) -> f64 {
        Self::MINIMUM_NAME_WIDTH + if self.trash { self.origin_width } else { 0.0 }
    }

    pub fn show_origin(&self) -> bool {
        self.trash && self.available_width >= self.origin_required()
    }

    pub fn show_date(&self) -> bool {
        (!self.trash || self.show_origin()) && self.available_width >= self.origin_required() + self.date_width
    }

    pub fn show_size(&self) -> bool {
        self.show_date() && self.available_width >= self.origin_required() + self.date_width + self.size_width
    }

    pub fn show_type(&self) -> bool {
        !self.trash
            && self.show_size()
            && self.available_width >= Self::MINIMUM_NAME_WIDTH + self.date_width + self.size_width + self.type_width
    }

    pub fn name_width(&self) -> f64 {
        self.available_width
            - if self.show_origin() { self.origin_width } else { 0.0 }
            - if self.show_date() { self.date_width } else { 0.0 }
            - if self.show_size() { self.size_width } else { 0.0 }
            - if self.show_type() { self.type_width } else { 0.0 }
    }

    pub fn origin_x(&self) -> f64 {
        self.name_width()
    }

    pub fn date_x(&self) -> f64 {
        self.origin_x() + if self.show_origin() { self.origin_width } else { 0.0 }
    }

    pub fn size_x(&self) -> f64 {
        self.date_x() + if self.show_date() { self.date_width } else { 0.0 }
    }

    pub fn type_x(&self) -> f64 {
        self.size_x() + if self.show_size() { self.size_width } else { 0.0 }
    }

    pub fn date_sort_mode(&self) -> i32 {
        if self.trash { 8 } else { 2 }
    }
}

// The columns that can be resized, by their leading edge.
const ORIGIN_COLUMN: i32 = 0;
const DATE_COLUMN: i32 = 1;
const SIZE_COLUMN: i32 = 2;
const TYPE_COLUMN: i32 = 3;

struct HeaderCell {
    x: f64,
    width: f64,
    visible: bool,
    title: String,
    sort_mode: i32,
    right: bool,
}

/// The column titles, which sort, and the handles between them, which
/// resize; it blocks the rows beneath it.
struct ListHeader {
    core: ViewCore,
    list: Weak<FolderListView>,
    titles: Vec<Rc<Label>>,
    chevrons: Vec<Rc<Icon>>,
    background: Cell<Option<Color>>,
    hover: Cell<PointF>,
    pressed: Cell<Option<PointF>>,
    dragging: Cell<i32>,
    start_width: Cell<f64>,
    start_x: Cell<f64>,
}

impl ListHeader {
    fn new(list: Weak<FolderListView>) -> Rc<ListHeader> {
        let titles: Vec<Rc<Label>> = (0..5)
            .map(|_| {
                let title = Label::new("");
                title.set_elide(Elide::Right);
                title
            })
            .collect();
        let chevrons: Vec<Rc<Icon>> = (0..5).map(|_| Icon::new("chevron-up", 12.0)).collect();
        let header = new_view(|core| ListHeader {
            core,
            list,
            titles: titles.clone(),
            chevrons: chevrons.clone(),
            background: Cell::new(None),
            hover: Cell::new(PointF::new(-100.0, -100.0)),
            pressed: Cell::new(None),
            dragging: Cell::new(-1),
            start_width: Cell::new(0.0),
            start_x: Cell::new(0.0),
        });
        header.core.set_name("listHeader");
        for i in 0..5 {
            header.core.add_child(titles[i].clone());
            header.core.add_child(chevrons[i].clone());
        }
        header
    }

    fn set_background(&self, color: Option<Color>) {
        self.background.set(color);
    }

    fn cells(&self, columns: &ListColumns) -> Vec<HeaderCell> {
        let c = columns;
        vec![
            HeaderCell { x: 0.0, width: c.name_width(), visible: true, title: tr("Name"), sort_mode: 0, right: false },
            HeaderCell {
                x: c.origin_x(),
                width: c.origin_width,
                visible: c.show_origin(),
                title: tr("Original Location"),
                sort_mode: 7,
                right: false,
            },
            HeaderCell {
                x: c.date_x(),
                width: c.date_width,
                visible: c.show_date(),
                title: if c.trash { tr("Date Deleted") } else { tr("Date Modified") },
                sort_mode: c.date_sort_mode(),
                right: false,
            },
            HeaderCell { x: c.size_x(), width: c.size_width, visible: c.show_size(), title: tr("Size"), sort_mode: 1, right: true },
            HeaderCell { x: c.type_x(), width: c.type_width, visible: c.show_type(), title: tr("Kind"), sort_mode: 3, right: false },
        ]
    }

    fn edges(columns: &ListColumns) -> [(f64, bool); 4] {
        [
            (columns.origin_x(), columns.show_origin()),
            (columns.date_x(), columns.show_date()),
            (columns.size_x(), columns.show_size()),
            (columns.type_x(), columns.show_type()),
        ]
    }

    // The resize handle under a point: 9 px around a column's leading edge.
    fn handle_at(&self, list: &FolderListView, point: PointF) -> i32 {
        let columns = list.columns.get();
        let left = list.left_margin();
        for (i, (x, shown)) in Self::edges(&columns).iter().enumerate() {
            if *shown && (point.x - (left + x)).abs() <= 4.5 {
                return i as i32;
            }
        }
        -1
    }

    fn widths(columns: &ListColumns) -> [f64; 4] {
        [columns.origin_width, columns.date_width, columns.size_width, columns.type_width]
    }
}

impl View for ListHeader {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn cursor_shape(&self) -> CursorShape {
        let Some(list) = self.list.upgrade() else { return CursorShape::Default };
        if self.handle_at(&list, self.hover.get()) >= 0 || self.dragging.get() >= 0 {
            CursorShape::ResizeHorizontal
        } else {
            CursorShape::Default
        }
    }

    fn layout(&self) {
        let Some(list) = self.list.upgrade() else { return };
        let (text, disabled_text, font_point_size) =
            Theme::with(|theme| (theme.text, theme.disabled_text, theme.font_point_size));
        let c = list.columns.get();
        let sort_mode = list.view.model().sort_mode();
        let descending = list.view.model().sort_desc();
        let height = self.core.geometry().height;
        let all = self.cells(&c);
        for (i, cell) in all.iter().enumerate() {
            let title = &self.titles[i];
            let chevron = &self.chevrons[i];
            let sorted = sort_mode == cell.sort_mode;
            title.core().set_visible(cell.visible);
            chevron.core().set_visible(cell.visible && sorted);
            if !cell.visible {
                continue;
            }
            title.set_text(&cell.title);
            title.set_font_size((font_point_size * 0.92 * 100.0).round() / 100.0 * 4.0 / 3.0);
            title.set_weight(if sorted { 600 } else { 400 });
            let color = if sorted { text } else { disabled_text };
            title.set_color(Some(ColorRecipe::from(color)));
            chevron.set_icon_name(if descending { "chevron-down" } else { "chevron-up" });
            chevron.set_color(Some(ColorRecipe::from(color)));

            let spacing = 4.0;
            let room = cell.width - ListColumns::CELL_PADDING * 2.0;
            let chevron_width = if sorted { 12.0 + spacing } else { 0.0 };
            let hint = title.size_hint();
            let title_width = hint.width.min(room - chevron_width);
            let row_width = (hint.width + chevron_width).min(room);
            let row_x = if cell.right {
                ListColumns::CELL_PADDING.max(cell.width - ListColumns::CELL_PADDING - row_width)
            } else {
                ListColumns::CELL_PADDING
            };
            let x = list.left_margin() + cell.x + row_x;
            title.core().set_geometry(RectF::new(x, centered_start(height, hint.height), title_width.max(0.0), hint.height));
            chevron.core().set_geometry(RectF::new(x + title_width + spacing, centered_start(height, 12.0), 12.0, 12.0));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let Some(list) = self.list.upgrade() else { return };
        if let Some(background) = self.background.get() {
            painter.fill_rect(self.core.local_rect(), background);
        }
        let left = list.left_margin();
        let right = list.right_margin();
        let geometry = self.core.geometry();
        painter.draw_rounded_rect(
            RectF::new(left, geometry.height - 1.0, geometry.width - left - right, 1.0),
            RoundedShape::new(0.0, 0.0, Corners::Circular),
            color(ColorId::HEADER_SEPARATOR),
            0.0,
            Color::TRANSPARENT,
        );

        // The handles' dividers, snapped so every one is as wide.
        let c = list.columns.get();
        let height = geometry.height;
        for (i, (edge, shown)) in Self::edges(&c).iter().enumerate() {
            if !*shown {
                continue;
            }
            let active = self.handle_at(&list, self.hover.get()) == i as i32 || self.dragging.get() == i as i32;
            let x = left + edge - 4.5;
            let line_height = height * 0.5;
            painter.draw_rounded_rect(
                RectF::new(x + centered_start(9.0, 1.0), centered_start(height, line_height), 1.0, line_height),
                RoundedShape::new(0.0, 0.0, Corners::Circular),
                style::text_alpha(if active { 0.3 } else { 0.12 }),
                0.0,
                Color::TRANSPARENT,
            );
        }
    }

    fn hover_move(&self, event: &PointerEvent) {
        self.hover.set(event.position);
        self.core.request_paint();
    }

    fn pointer_leave(&self) {
        self.hover.set(PointF::new(-100.0, -100.0));
        self.core.request_paint();
    }

    fn pointer_move(&self, event: &PointerEvent) {
        self.hover.set(event.position);
        let dragging = self.dragging.get();
        if dragging < 0 {
            self.core.request_paint();
            return;
        }
        let Some(list) = self.list.upgrade() else { return };
        let c = list.columns.get();
        let widths = Self::widths(&c);
        let delta = self.start_x.get() - event.position.x;
        let maximum = (widths[dragging as usize] + c.name_width() - ListColumns::MINIMUM_NAME_WIDTH).floor();
        list.set_column_width(
            dragging,
            ListColumns::MINIMUM_WIDTH.max(maximum.min((self.start_width.get() + delta).round())),
            false,
        );
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(list) = self.list.upgrade() else { return };
        let handle = self.handle_at(&list, event.position);
        if handle >= 0 {
            let c = list.columns.get();
            let widths = Self::widths(&c);
            if event.click_count == 2 {
                let defaults = [200.0, 180.0, 96.0, 150.0];
                list.set_column_width(handle, defaults[handle as usize], true);
                return;
            }
            self.dragging.set(handle);
            self.start_width.set(widths[handle as usize]);
            self.start_x.set(event.position.x);
            return;
        }
        self.pressed.set(Some(event.position));
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let Some(list) = self.list.upgrade() else { return };
        let dragging = self.dragging.get();
        if dragging >= 0 {
            let c = list.columns.get();
            let widths = Self::widths(&c);
            list.set_column_width(dragging, widths[dragging as usize], true);
            self.dragging.set(-1);
            self.core.request_paint();
            return;
        }
        let Some(pressed) = self.pressed.take() else { return };
        let x = event.position.x - list.left_margin();
        let px = pressed.x - list.left_margin();
        for cell in self.cells(&list.columns.get()) {
            if cell.visible && x >= cell.x && x < cell.x + cell.width && px >= cell.x && px < cell.x + cell.width {
                list.sort_by(cell.sort_mode);
                return;
            }
        }
    }

    fn scroll(&self, _event: &danphe_ui::event::ScrollEvent) -> bool {
        false
    }
}

// Neither side of a thumbnail is drawn shorter than this share of the box.
const THUMBNAIL_MINIMUM_SHARE: f64 = 1.0 / 3.0;

// The largest thumbnail the cache keeps.
const THUMBNAIL_MAXIMUM_REQUEST: f64 = 1024.0;

/// One item's row in the list.
struct ListRow {
    core: ViewCore,
    list: Weak<FolderListView>,
    this: RefCell<Weak<ListRow>>,
    index: Cell<i32>,
    item: RefCell<Option<FileItemPtr>>,
    selected: Cell<bool>,
    previous_selected: Cell<bool>,
    next_selected: Cell<bool>,
    drop_target: Cell<bool>,
    drop_allowed: Cell<bool>,
    wants_thumbnail: Cell<bool>,
    bound_columns: Cell<ListColumns>,
    image_key: RefCell<String>,
    thumbnail_box: Cell<SizeF>,
    thumbnail_request: Cell<SizeF>,
    image: RefCell<Bitmap>,
    icon: Rc<IconImage>,
    thumbnail: Rc<ImageView>,
    emblem: Rc<ThemeIcon>,
    name: Rc<Label>,
    // Original location, size, kind, date.
    columns: Vec<Rc<Label>>,
}

impl ListRow {
    fn new(list: Weak<FolderListView>) -> Rc<ListRow> {
        let icon = IconImage::new("", 0);
        let thumbnail = ImageView::new("");
        thumbnail.set_fill_mode(FillMode::PreserveAspectCrop);
        thumbnail.core().set_visible(false);
        let emblem = ThemeIcon::new("emblem-symbolic-link", 12.0);
        emblem.set_image_provider_lookup(true);
        let name = Label::new("");
        name.set_elide(Elide::Middle);
        let columns: Vec<Rc<Label>> = (0..4)
            .map(|_| {
                let label = Label::new("");
                label.set_elide(Elide::Right);
                label
            })
            .collect();
        columns[1].set_text_alignment(TextAlignment::Right);
        columns[0].set_elide(Elide::Middle);
        let row = new_view(|core| ListRow {
            core,
            list,
            this: RefCell::new(Weak::new()),
            index: Cell::new(-1),
            item: RefCell::new(None),
            selected: Cell::new(false),
            previous_selected: Cell::new(false),
            next_selected: Cell::new(false),
            drop_target: Cell::new(false),
            drop_allowed: Cell::new(false),
            wants_thumbnail: Cell::new(false),
            bound_columns: Cell::new(ListColumns::default()),
            image_key: RefCell::new(String::new()),
            thumbnail_box: Cell::new(SizeF::default()),
            thumbnail_request: Cell::new(SizeF::default()),
            image: RefCell::new(Bitmap::default()),
            icon: icon.clone(),
            thumbnail: thumbnail.clone(),
            emblem: emblem.clone(),
            name: name.clone(),
            columns: columns.clone(),
        });
        *row.this.borrow_mut() = Rc::downgrade(&row);
        row.core.add_child(icon);
        row.core.add_child(thumbnail);
        row.core.add_child(emblem);
        row.core.add_child(name);
        for label in &columns {
            row.core.add_child(label.clone());
        }
        row
    }

    fn label_box(&self) -> RectF {
        self.name.core().geometry()
    }

    fn bind(&self, index: i32) {
        let Some(list) = self.list.upgrade() else { return };
        let model = list.view.model().clone();
        let Some(item) = model.item(index) else { return };
        let c = list.columns.get();
        let selected = model.is_selected(index);
        let previous_selected = selected && index > 0 && model.is_selected(index - 1);
        let next_selected = selected && index + 1 < model.count() && model.is_selected(index + 1);
        let drop_target = list.view.drop_target_index() == index;
        let drop_allowed = drop_target && list.view.drop_target_allowed();
        let thumbnail = model.shows_thumbnail(index);
        // What the row's own layout and paint go by; its child views ask for theirs.
        let same_item = self.item.borrow().as_ref().is_some_and(|bound| Arc::ptr_eq(bound, &item));
        let changed = index != self.index.get()
            || !same_item
            || selected != self.selected.get()
            || previous_selected != self.previous_selected.get()
            || next_selected != self.next_selected.get()
            || drop_target != self.drop_target.get()
            || drop_allowed != self.drop_allowed.get()
            || thumbnail != self.wants_thumbnail.get()
            || c != self.bound_columns.get();
        if index != self.index.get() {
            self.index.set(index);
            self.image_key.borrow_mut().clear();
            *self.image.borrow_mut() = Bitmap::default();
        }
        *self.item.borrow_mut() = Some(item.clone());
        self.selected.set(selected);
        self.previous_selected.set(previous_selected);
        self.next_selected.set(next_selected);
        self.drop_target.set(drop_target);
        self.drop_allowed.set(drop_allowed);
        self.wants_thumbnail.set(thumbnail);
        self.bound_columns.set(c);

        let theme = Theme::current();
        let primary = if selected { style::selected_text_color() } else { theme.text };
        let secondary = if selected { style::selected_text_color() } else { theme.disabled_text };
        let text_opacity = if item.is_hidden { 0.6 } else { 1.0 };

        let mut icon = item.icon_name.clone();
        if icon.is_empty() || theme_icon_path(&icon, 96, 1.0).is_none() {
            icon = if item.is_dir { "folder".to_owned() } else { "unknown".to_owned() };
        }
        if icon != self.icon.name() {
            self.icon.set_name(&icon);
        }
        self.emblem.core().set_visible(item.is_link && !item.is_application);
        self.name.set_text(&item.name);
        self.name.set_color(Some(ColorRecipe::from(primary)));
        self.name.core().set_opacity(text_opacity);
        self.name.core().set_visible(list.renaming_index() != index);

        let texts = [
            if c.show_origin() { model.original_path_text(index) } else { String::new() },
            model.file_size_text(index),
            model.file_type_text(index),
            if c.trash { model.deleted_date_text(index) } else { model.modified_date_text(index) },
        ];
        for i in 0..4 {
            self.columns[i].set_text(&texts[i]);
            self.columns[i].set_color(Some(ColorRecipe::from(secondary)));
            self.columns[i].core().set_opacity(text_opacity);
        }
        if !changed {
            return;
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    fn layout_thumbnail(&self, box_rect: RectF, scale: f64) {
        let item = self.item.borrow().clone();
        let Some(item) = item.filter(|_| self.wants_thumbnail.get()) else {
            self.thumbnail.core().set_visible(false);
            return;
        };
        // Twice the box, as the row's sourceSize asks.
        let width = (box_rect.width * 2.0 * scale).round() as i32;
        let height = (box_rect.height * 2.0 * scale).round() as i32;
        let key = format!("{}\n{}", item.path, item.modified);
        let wanted = SizeF::new(f64::from(width), f64::from(height));
        if key != *self.image_key.borrow() || self.thumbnail_box.get() != wanted {
            *self.image_key.borrow_mut() = key;
            self.thumbnail_box.set(wanted);
            self.thumbnail_request.set(wanted);
            *self.image.borrow_mut() = Bitmap::default();
            self.load_thumbnail();
        }
        if self.image.borrow().is_null() {
            self.thumbnail.core().set_visible(false);
            return;
        }

        // PreserveAspectFit, centred in the box, then widened or heightened
        // to the minimum: a picture too narrow or too flat for it is cropped
        // about its centre.
        let (image_width, image_height) = {
            let image = self.image.borrow();
            (f64::from(image.width()), f64::from(image.height()))
        };
        let fit = (box_rect.width / image_width).min(box_rect.height / image_height);
        let fitted_width = image_width * fit;
        let fitted_height = image_height * fit;
        let w = fitted_width.max(box_rect.width * THUMBNAIL_MINIMUM_SHARE);
        let h = fitted_height.max(box_rect.height * THUMBNAIL_MINIMUM_SHARE);
        self.thumbnail.core().set_geometry(RectF::new(
            box_rect.x + (box_rect.width - w) / 2.0,
            box_rect.y + (box_rect.height - h) / 2.0,
            w,
            h,
        ));

        // A cropped picture is drawn larger than it fits the box: a larger
        // thumbnail keeps it sharp, up to the largest the cache has.
        let thumbnail_box = self.thumbnail_box.get();
        let crop = (w / fitted_width).max(h / fitted_height);
        let limit = THUMBNAIL_MAXIMUM_REQUEST / thumbnail_box.width.max(thumbnail_box.height);
        let grow = 1.0f64.max(crop.min(limit));
        let request = SizeF::new((thumbnail_box.width * grow).round(), (thumbnail_box.height * grow).round());
        if request != self.thumbnail_request.get() {
            self.thumbnail_request.set(request);
            self.load_thumbnail();
        }

        self.thumbnail.set_corner_radius(3.0, Corners::Circular);
        self.thumbnail.core().set_opacity(if item.is_hidden { 0.5 } else { 1.0 });
        self.thumbnail.core().set_visible(true);
    }

    // The picture shown stays until the requested size arrives.
    fn load_thumbnail(&self) {
        let Some(item) = self.item.borrow().clone() else { return };
        let request = self.thumbnail_request.get();
        let (width, height) = (request.width as i32, request.height as i32);
        let cached = thumbnails::cached(&item.path, item.modified, width, height);
        if !cached.is_null() {
            *self.image.borrow_mut() = cached;
            self.apply_image();
            return;
        }

        let weak = self.this.borrow().clone();
        let key = self.image_key.borrow().clone();
        thumbnails::load(&item.path, item.modified, width, height, move |image| {
            let Some(row) = weak.upgrade() else { return };
            if image.is_null()
                || key != *row.image_key.borrow()
                || row.thumbnail_request.get() != SizeF::new(f64::from(width), f64::from(height))
            {
                return;
            }
            *row.image.borrow_mut() = image.clone();
            row.apply_image();
            row.core.request_layout();
        });
    }

    fn apply_image(&self) {
        let image = self.image.borrow();
        if image.is_null() {
            return;
        }
        let image = image.converted(Format::Argb32Premultiplied);
        let words: Vec<u32> =
            image.bits().chunks_exact(4).map(|bytes| u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])).collect();
        self.thumbnail.set_pixels(image.width(), image.height(), &words, image.stride(), true, 1.0);
    }
}

impl View for ListRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let Some(list) = self.list.upgrade() else { return };
        let c = list.columns.get();
        let height = self.core.geometry().height;
        let size = f64::from(ListColumns::ICON_SIZE);
        let icon = RectF::new(ListColumns::CELL_PADDING, centered_start(height, size), size, size);
        self.icon.core().set_geometry(icon);
        // The theme's 96 px picture, drawn small, picks the full-colour variant.
        let scale = self.core.window().map_or(1.0, |window| window.scale());
        self.icon.set_pixels((96.0 * 1.0f64.max(scale.ceil())).round() as i32);
        let hidden = self.item.borrow().as_ref().is_some_and(|item| item.is_hidden);
        self.icon.core().set_opacity(if hidden { 0.5 } else { 1.0 });
        self.layout_thumbnail(icon, scale);
        self.icon.core().set_visible(!self.thumbnail.core().is_visible());
        self.emblem.core().set_geometry(RectF::new(icon.x + icon.width - 12.0 + 2.0, icon.y + icon.height - 12.0 + 2.0, 12.0, 12.0));

        let name_x = icon.x + size + SMALL_SPACING + 2.0;
        let name_right = c.name_width() - ListColumns::CELL_PADDING;
        let name_hint = self.name.size_hint();
        self.name.core().set_geometry(RectF::new(
            name_x,
            centered_start(height, name_hint.height),
            (name_right - name_x).max(0.0),
            name_hint.height,
        ));
        let cells = [(c.origin_x(), c.origin_width), (c.size_x(), c.size_width), (c.type_x(), c.type_width), (c.date_x(), c.date_width)];
        let shown = [c.show_origin(), c.show_size(), c.show_type(), c.show_date()];
        for i in 0..4 {
            let label = &self.columns[i];
            label.core().set_visible(shown[i]);
            let hint = label.size_hint();
            label.core().set_geometry(RectF::new(
                cells[i].0 + ListColumns::CELL_PADDING,
                centered_start(height, hint.height),
                (cells[i].1 - ListColumns::CELL_PADDING * 2.0).max(0.0),
                hint.height,
            ));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let rect = self.core.local_rect();
        let radius = 6.0;
        if self.drop_target.get() {
            let color = if self.drop_allowed.get() { theme.highlight } else { style::DANGER };
            painter.draw_rounded_rect(
                rect,
                RoundedShape::new(radius, 0.0, Corners::Circular),
                style::with_alpha(color, 0.16),
                2.0,
                color,
            );
            return;
        }

        let mut fill = Color { r: 0, g: 0, b: 0, a: 0 };
        if self.selected.get() {
            fill = theme.highlight;
        } else if self.index.get() % 2 == 1 {
            fill = color(ALTERNATE_ROW);
        }
        if fill.a == 0 {
            return;
        }

        // Adjacent selected rows read as one block: only the outer corners round.
        let mut path = Path::new();
        let top = if self.previous_selected.get() { 0.0 } else { radius };
        let bottom = if self.next_selected.get() { 0.0 } else { radius };
        let (x, y, w, h) = (rect.x, rect.y, rect.width, rect.height);
        path.move_to(PointF::new(x + top, y));
        path.line_to(PointF::new(x + w - top, y));
        if top > 0.0 {
            path.arc_to(RectF::new(x + w - 2.0 * top, y, 2.0 * top, 2.0 * top), 90.0, -90.0);
        }
        path.line_to(PointF::new(x + w, y + h - bottom));
        if bottom > 0.0 {
            path.arc_to(RectF::new(x + w - 2.0 * bottom, y + h - 2.0 * bottom, 2.0 * bottom, 2.0 * bottom), 0.0, -90.0);
        }
        path.line_to(PointF::new(x + bottom, y + h));
        if bottom > 0.0 {
            path.arc_to(RectF::new(x, y + h - 2.0 * bottom, 2.0 * bottom, 2.0 * bottom), 270.0, -90.0);
        }
        path.line_to(PointF::new(x, y + top));
        if top > 0.0 {
            path.arc_to(RectF::new(x, y, 2.0 * top, 2.0 * top), 180.0, -90.0);
        }
        path.close();
        painter.fill_path(&path, fill);
    }
}

pub struct FolderListView {
    view: Rc<FolderView>,
    this: RefCell<Weak<FolderListView>>,
    columns: Cell<ListColumns>,
    header: Rc<ListHeader>,
    rows: RefCell<BTreeMap<i32, Rc<ListRow>>>,
    spare: RefCell<Vec<Rc<ListRow>>>,
    _preferences: RefCell<Option<Subscription>>,
}

impl FolderListView {
    pub fn new(model: &Rc<FolderModel>) -> Rc<FolderListView> {
        let view = FolderView::new(model);
        view.core().set_name("FolderListView");
        let list = new_view_list(view);
        list
    }

    pub fn view(&self) -> &Rc<FolderView> {
        &self.view
    }

    pub fn columns(&self) -> ListColumns {
        self.columns.get()
    }

    pub fn left_margin(&self) -> f64 {
        6.0
    }

    pub fn right_margin(&self) -> f64 {
        12.0
    }

    /// The content's top above the first row: under the bars and the header.
    pub fn top_margin(&self) -> f64 {
        self.header_height() + 2.0
    }

    pub fn bottom_margin(&self) -> f64 {
        6.0 + self.view.bottom_inset()
    }

    pub fn row_rect(&self, index: i32) -> RectF {
        RectF::new(
            self.left_margin(),
            self.top_margin() + f64::from(index) * ListColumns::row_height(),
            self.columns.get().available_width,
            ListColumns::row_height(),
        )
    }

    pub fn renaming_index(&self) -> i32 {
        if self.view.is_renaming() { self.view.current_index() } else { -1 }
    }

    fn load_columns(&self) {
        let preferences = Preferences::instance();
        let mut columns = self.columns.get();
        columns.origin_width = preferences.list_origin_column_width();
        columns.date_width = preferences.list_date_column_width();
        columns.size_width = preferences.list_size_column_width();
        columns.type_width = preferences.list_type_column_width();
        self.columns.set(columns);
    }

    pub fn sort_by(&self, mode: i32) {
        let preferences = Preferences::instance();
        let trash = self.columns.get().trash;
        let current = if trash { preferences.trash_sort_mode() } else { preferences.sort_mode() };
        let current_desc = if trash { preferences.trash_sort_desc() } else { preferences.sort_desc() };
        // Newest first is the useful default for dates.
        let descending = if current == mode { !current_desc } else { mode == self.columns.get().date_sort_mode() };
        if trash {
            preferences.set_trash_sort(mode, descending);
        } else {
            preferences.set_sort(mode, descending);
        }
    }

    pub fn set_column_width(&self, column: i32, width: f64, save: bool) {
        let mut columns = self.columns.get();
        match column {
            ORIGIN_COLUMN => columns.origin_width = width,
            DATE_COLUMN => columns.date_width = width,
            SIZE_COLUMN => columns.size_width = width,
            TYPE_COLUMN => columns.type_width = width,
            _ => {}
        }
        self.columns.set(columns);
        if save {
            Preferences::instance().set_list_column_widths(
                columns.origin_width,
                columns.date_width,
                columns.size_width,
                columns.type_width,
            );
        }
        self.view.core().request_layout();
        self.header.core.request_layout();
        self.header.core.request_paint();
        self.update_items();
    }

    fn move_current_index(&self, index: i32, modifiers: u32) {
        let model = self.view.model();
        if model.count() == 0 || self.view.is_renaming() {
            return;
        }
        let index = index.clamp(0, model.count() - 1);
        if modifiers & SHIFT == 0 || self.view.current_index() == -1 {
            self.view.set_anchor_index(index);
        }
        self.view.set_current_index(index);
        self.view.update_selection(modifiers);
        self.reveal_index(index);
    }
}

fn new_view_list(view: Rc<FolderView>) -> Rc<FolderListView> {
    let list = Rc::new_cyclic(|this: &Weak<FolderListView>| FolderListView {
        header: ListHeader::new(this.clone()),
        view,
        this: RefCell::new(this.clone()),
        columns: Cell::new(ListColumns::default()),
        rows: RefCell::new(BTreeMap::new()),
        spare: RefCell::new(Vec::new()),
        _preferences: RefCell::new(None),
    });
    list.load_columns();
    list.view.core().add_child(list.header.clone());
    let weak = Rc::downgrade(&list);
    let subscription = Preferences::instance().changed.connect(move |_| {
        let Some(list) = weak.upgrade() else { return };
        list.load_columns();
        list.view.core().request_layout();
    });
    *list._preferences.borrow_mut() = Some(subscription);
    let layout: Rc<dyn FolderViewLayout> = list.clone();
    list.view.set_layout_impl(&layout);
    list
}

impl FolderViewLayout for FolderListView {
    fn header_height(&self) -> f64 {
        self.view.top_inset() + ListColumns::header_height()
    }

    fn before_layout(&self) {
        let mut columns = self.columns.get();
        columns.available_width = (self.view.core().geometry().width - self.left_margin() - self.right_margin()).max(0.0);
        columns.trash = self.view.model().is_trash();
        self.columns.set(columns);
    }

    fn after_layout(&self) {
        let header = &self.header;
        header.set_background(if self.view.top_inset() > 0.0 { None } else { Some(Theme::current().second_background) });
        header.core.set_geometry(RectF::new(0.0, self.view.top_inset(), self.view.core().geometry().width, ListColumns::header_height()));
        let as_view: Rc<dyn View> = header.clone();
        self.view.core().raise_child(&as_view);
        header.core.request_layout();
    }

    fn minimum_content_height(&self) -> f64 {
        self.view.core().geometry().height.max(
            self.top_margin() + f64::from(self.view.model().count()) * ListColumns::row_height() + self.bottom_margin(),
        )
    }

    fn index_at(&self, content: PointF) -> i32 {
        let y = content.y - self.top_margin();
        let x = content.x - self.left_margin();
        if y < 0.0 || x < 0.0 || x > self.columns.get().available_width {
            return -1;
        }
        let index = (y / ListColumns::row_height()).floor() as i32;
        if index < self.view.model().count() { index } else { -1 }
    }

    fn hits_item(&self, index: i32, content: PointF) -> bool {
        self.index_at(content) == index
    }

    fn drop_row_at(&self, content: PointF) -> i32 {
        // A file's row passes the drop on to the folder around it.
        let index = self.index_at(content);
        if index < 0 || self.view.model().is_blank(index) {
            return -1;
        }
        match self.view.model().item(index) {
            Some(item) if item.is_dir => index,
            _ => -1,
        }
    }

    fn rectangle_select(&self, band: RectF) {
        let row_height = ListColumns::row_height();
        let y = band.y - self.top_margin();
        let first = 0.max((y / row_height).floor() as i32);
        let last = (self.view.model().count() - 1).min(((y + band.height) / row_height).floor() as i32);
        let indices: Vec<i32> = (first..=last).collect();
        self.view.apply_rectangle_selection(&indices);
    }

    fn label_rect(&self, index: i32) -> Option<RectF> {
        let row = self.rows.borrow().get(&index).cloned()?;
        let rect = self.row_rect(index);
        let label = row.label_box();
        let origin = self.view.from_content(PointF::new(rect.x + label.x, rect.y + label.y));
        Some(RectF::new(origin.x, origin.y, label.width, label.height))
    }

    fn retranslate(&self) {
        self.update_items();
        self.header.core.request_layout();
    }

    fn reveal_index(&self, index: i32) {
        if index < 0 || index >= self.view.model().count() {
            return;
        }
        let row = self.row_rect(index);
        let geometry = self.view.core().geometry();
        let scroll = self.view.scroll_position();
        let visible_top = scroll.y + self.view.header_height();
        let visible_bottom = scroll.y + geometry.height - self.bottom_margin();
        if row.y < visible_top {
            self.view.set_content_y(row.y - self.view.header_height());
        } else if row.y + row.height > visible_bottom {
            self.view.set_content_y(row.y + row.height - geometry.height + self.bottom_margin());
        }
    }

    fn navigate(&self, event: &KeyEvent) -> bool {
        let row_height = ListColumns::row_height();
        let page = 1.max(((self.view.core().geometry().height - self.view.header_height()) / row_height).floor() as i32 - 1);
        let view = &self.view;
        match event.key {
            keys::HOME => self.move_current_index(0, event.modifiers),
            keys::END => self.move_current_index(view.model().count() - 1, event.modifiers),
            keys::PAGE_UP => self.move_current_index(0.max(view.keyboard_index(false)) - page, event.modifiers),
            keys::PAGE_DOWN => self.move_current_index(view.keyboard_index(true) + page, event.modifiers),
            keys::UP => {
                let from = view.keyboard_index(false);
                self.move_current_index(if from == -1 { 0 } else { from - 1 }, event.modifiers)
            }
            keys::DOWN => self.move_current_index(view.keyboard_index(true) + 1, event.modifiers),
            _ => return false,
        }
        true
    }

    fn update_items(&self) {
        let content = self.view.content_view();
        let row_height = ListColumns::row_height();
        let model = self.view.model().clone();
        let count = model.count();
        let geometry = self.view.core().geometry();
        let top = self.view.scroll_position().y - self.top_margin();
        let bottom = top + geometry.height;
        let first = ((top / row_height).floor() as i32).clamp(0, count);
        let last = ((bottom / row_height).ceil() as i32).clamp(0, count);

        {
            let mut rows = self.rows.borrow_mut();
            let gone: Vec<i32> = rows.keys().copied().filter(|&index| index < first || index >= last).collect();
            for index in gone {
                if let Some(row) = rows.remove(&index) {
                    row.core.set_visible(false);
                    self.spare.borrow_mut().push(row);
                }
            }
        }

        for index in first..last {
            let existing = self.rows.borrow().get(&index).cloned();
            let row = match existing {
                Some(row) => row,
                None => {
                    let spare = self.spare.borrow_mut().pop();
                    let row = match spare {
                        Some(row) => {
                            row.core.set_visible(true);
                            row
                        }
                        None => {
                            let row = ListRow::new(self.this.borrow().clone());
                            content.core().add_child(row.clone());
                            row
                        }
                    };
                    self.rows.borrow_mut().insert(index, row.clone());
                    row
                }
            };
            row.core.set_geometry(self.row_rect(index));
            row.bind(index);
        }
    }

    fn for_each_item_view(&self, visit: &mut dyn FnMut(i32, Rc<dyn View>)) {
        let rows: Vec<(i32, Rc<ListRow>)> = self.rows.borrow().iter().map(|(&index, row)| (index, row.clone())).collect();
        for (index, row) in rows {
            visit(index, row);
        }
    }

    fn drag_rect(&self, index: i32) -> Option<RectF> {
        Some(self.row_rect(index))
    }
}
