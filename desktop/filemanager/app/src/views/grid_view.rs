// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The browser's icon grid. The columns follow the width as [`GridColumns`]
//! shares it, the rows the icon size and two lines of name; items are made
//! for the rows in sight only. An arranged folder puts each icon where its
//! layout places it instead, over its background.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_filemanager_core::dsstore::{Background, FolderLayout, read_folder_layout};
use danphe_filemanager_core::file_item::FileItem;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::preferences::Preferences;
use danphe_ui::colors::ColorRecipe;
use danphe_ui::event::{CONTROL, KeyEvent, ScrollEvent};
use danphe_ui::image::Image;
use danphe_ui::text::TextAlignment;
use danphe_ui::view::new_view;
use danphe_ui::{Color, Painter, PointF, RectF, SizeF, Theme, View, ViewCore, keys};

use super::folder_view::{FolderView, FolderViewLayout};
use super::icon_grid::{IconGrid, IconGridHost, IconItem, IconItemKind, centered_start};
use crate::style;

const SMALL_SPACING: f64 = 6.0;
const LARGE_SPACING: f64 = 12.0;
const MINIMUM_ICON_SIZE: f64 = 22.0;
// The narrowest cell, which holds a name of 100 px.
const MINIMUM_CELL_WIDTH: f64 = 104.0;
const LABEL_INSET: f64 = 4.0;
// A column takes its cell and 10 px; the width keeps another 6.
const COLUMN_SPACING: f64 = 10.0;
const END_MARGIN: f64 = 6.0;
// The title bar the platform's file manager counts in a window's bounds.
const STORED_TITLE_BAR_HEIGHT: f64 = 22.0;

fn overlaps(a: RectF, b: RectF) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

/// The columns of the browser's icon grid across a width: cells of a fixed
/// width, as many as fit with 10 px beside each, and the width left over
/// shared evenly among the gaps between them and at both ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridColumns {
    pub count: i32,
    pub cell_width: f64,
    pub gap: f64,
}

impl Default for GridColumns {
    fn default() -> Self {
        GridColumns { count: 1, cell_width: 104.0, gap: 0.0 }
    }
}

impl GridColumns {
    pub fn for_width(width: f64, icon_size: f64) -> GridColumns {
        let cell_width = MINIMUM_CELL_WIDTH.max((icon_size * 1.125 + 2.0).ceil());
        let count = 1.max(((width - END_MARGIN) / (cell_width + COLUMN_SPACING)).floor() as i32);
        let gap = 0.0f64.max((width - f64::from(count) * cell_width) / f64::from(count + 1));
        GridColumns { count, cell_width, gap }
    }

    /// The left edge of a column's cell, unrounded.
    pub fn x(&self, column: i32) -> f64 {
        self.gap + f64::from(column) * (self.cell_width + self.gap)
    }
}

/// A folder as its .DS_Store arranges it, with the picture behind the icons
/// decoded.
pub struct ArrangedFolder {
    pub url: String,
    pub layout: FolderLayout,
    pub picture: Image,
    /// Device pixels per point of the picture.
    pub picture_scale: f64,
}

impl ArrangedFolder {
    pub fn new(url: &str, layout: FolderLayout) -> ArrangedFolder {
        ArrangedFolder { url: url.to_owned(), layout, picture: Image::default(), picture_scale: 1.0 }
    }

    /// What the window shows under its title bar: the picture's size when it
    /// was made for the window, else the stored size less a title bar.
    pub fn content_size(&self) -> SizeF {
        let window = self.layout.window_size;
        if window.width <= 0.0 || window.height <= 0.0 {
            return SizeF::default();
        }
        if !self.picture.is_null() {
            let drawn = SizeF::new(
                f64::from(self.picture.width()) / self.picture_scale,
                f64::from(self.picture.height()) / self.picture_scale,
            );
            if (drawn.width - window.width).abs() < 1.0 && drawn.height <= window.height && window.height - drawn.height <= 40.0 {
                return drawn;
            }
        }
        SizeF::new(window.width, 1.0f64.max(window.height - STORED_TITLE_BAR_HEIGHT))
    }

    /// The folder's arrangement with its picture decoded, or none when it
    /// keeps none; reads the disk, so it runs on the pool.
    pub fn read(url: &str, folder: &str) -> Option<ArrangedFolder> {
        let layout = read_folder_layout(folder)?;
        let mut arranged = ArrangedFolder::new(url, layout);
        if !arranged.layout.picture.is_empty() {
            arranged.picture = Image::from_file(&arranged.layout.picture);
            // A picture made for a dense screen is twice the window's size.
            let width = arranged.layout.window_size.width;
            if !arranged.picture.is_null() && width > 0.0 && f64::from(arranged.picture.width()) >= width * 1.5 {
                arranged.picture_scale = (f64::from(arranged.picture.width()) / width).round();
            }
        }
        Some(arranged)
    }
}

impl Clone for ArrangedFolder {
    fn clone(&self) -> ArrangedFolder {
        ArrangedFolder {
            url: self.url.clone(),
            layout: self.layout.clone(),
            picture: self.picture.clone(),
            picture_scale: self.picture_scale,
        }
    }
}

// The selection's ColorOverlay over a thumbnail: its rounded shape in the colour.
struct ThumbnailTint {
    core: ViewCore,
    radius: Cell<f64>,
}

impl ThumbnailTint {
    fn new() -> Rc<ThumbnailTint> {
        new_view(|core| ThumbnailTint { core, radius: Cell::new(0.0) })
    }

    fn set_radius(&self, radius: f64) {
        self.radius.set(radius);
        self.core.request_paint();
    }
}

impl View for ThumbnailTint {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        painter.draw_smooth_rectangle(
            self.core.local_rect(),
            self.radius.get(),
            Theme::current().highlight,
            0.0,
            Color::TRANSPARENT,
        );
    }
}

// One item's cell in the grid.
struct GridItem {
    grid: Weak<FolderGridView>,
    tint: RefCell<Option<Rc<ThumbnailTint>>>,
}

impl GridItem {
    fn update_thumbnail_tint(&self, item: &IconItem) {
        let Some(tint) = self.tint.borrow().clone() else { return };
        let thumbnail = item.thumbnail();
        let shown = thumbnail.core().is_visible();
        tint.core.set_visible(item.is_selected() && shown);
        if shown {
            let geometry = thumbnail.core().geometry();
            tint.core.set_geometry(geometry);
            tint.set_radius(geometry.height * 0.1);
            tint.core.set_opacity(0.5 * if item.is_hidden() { 0.5 } else { 1.0 });
        }
    }

    // The icon at the cell's start, the name after it, centred on the icon.
    fn layout_beside(&self, item: &IconItem, grid: &FolderGridView) {
        let icon_size = grid.icon_size.get();
        let icon_item_width = icon_size + LARGE_SPACING * 2.0;
        item.layout_icon(RectF::new(0.0, SMALL_SPACING, icon_item_width, icon_size), 16.0);
        self.update_thumbnail_tint(item);
        let label_width = (item.core().geometry().width - icon_item_width).max(0.0);
        let label_height = item.label().height_for_width(label_width);
        let y = SMALL_SPACING + (icon_size - label_height) / 2.0;
        let scale = item.core().window().map_or(1.0, |window| window.scale());
        item.label().core().set_geometry(RectF::new(icon_item_width, (y * scale).round() / scale, label_width, label_height));
    }
}

impl IconItemKind for GridItem {
    fn add_layers(&self, item: &Rc<IconItem>) {
        let tint = ThumbnailTint::new();
        tint.core.set_visible(false);
        item.core().add_child(tint.clone());
        *self.tint.borrow_mut() = Some(tint);
    }

    fn bind_item(&self, item: &IconItem, _file: &FileItem, row: i32) -> bool {
        let Some(grid) = self.grid.upgrade() else { return false };
        let name = grid.view.model().display_name(row);
        let label = item.label();
        let renamed = name != label.text();
        label.set_text(&name);
        label.set_font_size(grid.label_size());
        item.set_label_leading(grid.labels_beside());
        label.set_text_alignment(if grid.labels_beside() { TextAlignment::Left } else { TextAlignment::Center });
        label.set_maximum_line_count(if item.is_selected() { 3 } else { 2 });
        label.set_color(Some(ColorRecipe::from(if item.is_selected() {
            style::selected_text_color()
        } else {
            Theme::current().text
        })));
        renamed
    }

    fn layout(&self, item: &IconItem) {
        let Some(grid) = self.grid.upgrade() else { return };
        let width = item.core().geometry().width;
        let icon_size = grid.icon_size.get();
        let cell_width = grid.cell_width();
        if grid.labels_beside() {
            self.layout_beside(item, &grid);
            return;
        }
        let icon_item_width = (icon_size + LARGE_SPACING * 2.0).min(cell_width);
        item.layout_icon(RectF::new(centered_start(width, icon_item_width), SMALL_SPACING, icon_item_width, icon_size), 16.0);
        self.update_thumbnail_tint(item);

        let label_width = cell_width - LABEL_INSET;
        let label_height = item.label().height_for_width(label_width);
        item.label().core().set_geometry(RectF::new(
            centered_start(width, label_width),
            SMALL_SPACING + icon_size + SMALL_SPACING,
            label_width,
            label_height,
        ));
    }
}

pub struct FolderGridView {
    view: Rc<FolderView>,
    this: RefCell<Weak<FolderGridView>>,
    grid: IconGrid,
    columns: Cell<GridColumns>,
    cell_height: Cell<f64>,
    icon_size: Cell<f64>,
    arrangement: RefCell<Option<Rc<ArrangedFolder>>>,
    arranged_cells: RefCell<Vec<RectF>>,
    arranged_picture: RefCell<Option<skia_safe::Image>>,
    _preferences: RefCell<Option<Subscription>>,
}

impl FolderGridView {
    pub fn new(model: &Rc<FolderModel>) -> Rc<FolderGridView> {
        let view = FolderView::new(model);
        view.core().set_name("FolderGridView");
        let grid = Rc::new(FolderGridView {
            grid: IconGrid::new(&view),
            view,
            this: RefCell::new(Weak::new()),
            columns: Cell::new(GridColumns::default()),
            cell_height: Cell::new(0.0),
            icon_size: Cell::new(Preferences::instance().grid_icon_size()),
            arrangement: RefCell::new(None),
            arranged_cells: RefCell::new(Vec::new()),
            arranged_picture: RefCell::new(None),
            _preferences: RefCell::new(None),
        });
        *grid.this.borrow_mut() = Rc::downgrade(&grid);
        let layout: Rc<dyn FolderViewLayout> = grid.clone();
        grid.view.set_layout_impl(&layout);
        grid.update_metrics();
        grid
    }

    pub fn view(&self) -> &Rc<FolderView> {
        &self.view
    }

    pub fn icon_size(&self) -> f64 {
        self.icon_size.get()
    }

    pub fn set_icon_size(&self, size: f64) {
        if self.icon_size.get() == size || self.arrangement.borrow().is_some() {
            return;
        }
        self.icon_size.set(size);
        Preferences::instance().set_grid_icon_size(size);
        self.view.core().request_layout();
    }

    /// None for the plain grid.
    pub fn set_arrangement(&self, arrangement: Option<Rc<ArrangedFolder>>) {
        let same = match (&*self.arrangement.borrow(), &arrangement) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        if same {
            return;
        }
        let size = match &arrangement {
            Some(arranged) if arranged.layout.icon_size > 0.0 => arranged.layout.icon_size,
            _ => Preferences::instance().grid_icon_size(),
        };
        *self.arranged_picture.borrow_mut() = arrangement.as_ref().and_then(|arranged| arranged.picture.to_sk_image());
        *self.arrangement.borrow_mut() = arrangement;
        self.icon_size.set(size);
        self.arranged_cells.borrow_mut().clear();
        self.grid.recycle_items(|_| false);
        self.view.core().request_layout();
        self.view.core().request_paint();
    }

    pub fn arrangement(&self) -> Option<Rc<ArrangedFolder>> {
        self.arrangement.borrow().clone()
    }

    /// The names' text size the arrangement asks for; 0 follows the theme.
    pub fn label_size(&self) -> f64 {
        self.arrangement.borrow().as_ref().map_or(0.0, |arranged| arranged.layout.text_size)
    }

    /// Names beside the icons, as an arrangement may ask.
    pub fn labels_beside(&self) -> bool {
        self.arrangement.borrow().as_ref().is_some_and(|arranged| !arranged.layout.label_on_bottom)
    }

    pub fn increase_icon_size(&self) {
        let maximum = f64::from(Preferences::instance().maximum_icon_size());
        let size = self.icon_size.get();
        self.set_icon_size(if size >= maximum { maximum } else { maximum.min(size + size * 0.1) });
    }

    pub fn decrease_icon_size(&self) {
        let size = self.icon_size.get();
        self.set_icon_size(if size <= MINIMUM_ICON_SIZE { MINIMUM_ICON_SIZE } else { MINIMUM_ICON_SIZE.max(size - size * 0.1) });
    }

    pub fn columns(&self) -> i32 {
        self.columns.get().count
    }

    pub fn cell_width(&self) -> f64 {
        self.columns.get().cell_width
    }

    pub fn cell_height(&self) -> f64 {
        self.cell_height.get()
    }

    /// The top margin under the bars.
    pub fn top_margin(&self) -> f64 {
        self.view.top_inset() + 6.0
    }

    pub fn bottom_margin(&self) -> f64 {
        6.0 + self.view.bottom_inset()
    }

    fn scale(&self) -> f64 {
        self.view.core().window().map_or(1.0, |window| window.scale())
    }

    fn update_metrics(&self) {
        let from_columns = self.columns.get().count;
        let from_row_height = self.cell_height.get();

        let icon_size = self.icon_size.get();
        let mut columns = GridColumns::for_width(self.view.core().geometry().width, icon_size);
        let line_height = if self.label_size() > 0.0 { style::font_height_at(self.label_size()) } else { style::font_height() };
        self.cell_height.set(icon_size + line_height * 2.0 + LARGE_SPACING * 2.0);
        if self.labels_beside() {
            columns.cell_width = icon_size + LARGE_SPACING * 2.0 + MINIMUM_CELL_WIDTH;
            self.cell_height.set(icon_size.max(line_height * 2.0) + SMALL_SPACING * 2.0);
        }
        self.columns.set(columns);

        if self.arrangement.borrow().is_some() {
            self.arrange_cells();
            return;
        }
        if from_row_height > 0.0 {
            self.reflow(from_columns, from_row_height);
        }
    }

    // Each index's cell as the arrangement places it; the items it does not
    // place in rows under the others.
    fn arrange_cells(&self) {
        let model = self.view.model().clone();
        let count = model.count();
        let scale = self.scale();
        let Some(arrangement) = self.arrangement.borrow().clone() else { return };
        let columns = self.columns.get();
        let cell_height = self.cell_height.get();
        let icon_size = self.icon_size.get();
        let mut cells = vec![RectF::default(); count.max(0) as usize];
        // The layout places icon centres from the content's top left, which
        // starts under the bars.
        let top = self.view.top_inset();
        let mut bottom = top;
        let mut unplaced: Vec<i32> = Vec::new();
        for index in 0..count {
            let file = model.item(self.row_of(index));
            let found = file.as_ref().and_then(|file| arrangement.layout.positions.get(&file.name));
            let Some(found) = found else {
                unplaced.push(index);
                continue;
            };
            // The icon's centre: the cell's when names are under the icons.
            let icon_centre = if self.labels_beside() { icon_size / 2.0 + LARGE_SPACING } else { columns.cell_width / 2.0 };
            let x = ((found.x - icon_centre) * scale).round() / scale;
            let y = ((top + found.y - SMALL_SPACING - icon_size / 2.0) * scale).round() / scale;
            cells[index as usize] = RectF::new(x, y, columns.cell_width, cell_height);
            bottom = bottom.max(y + cell_height);
        }
        for (i, &index) in unplaced.iter().enumerate() {
            let column = i as i32 % columns.count;
            let row = i as i32 / columns.count;
            let x = (columns.x(column) * scale).floor() / scale;
            cells[index as usize] = RectF::new(x, bottom + f64::from(row) * cell_height, columns.cell_width, cell_height);
        }
        *self.arranged_cells.borrow_mut() = cells;
    }

    fn arranged_index_at(&self, content: PointF) -> i32 {
        // Later cells are drawn over earlier ones.
        let cells = self.arranged_cells.borrow();
        for index in (0..cells.len()).rev() {
            if cells[index].contains(content) {
                return index as i32;
            }
        }
        -1
    }

    // A new icon size moves every row; the one at the top of the view stays
    // there instead of whatever lands under it. A new column count alone
    // keeps the scroll offset.
    fn reflow(&self, from_columns: i32, from_row_height: f64) {
        let cell_height = self.cell_height.get();
        if from_columns <= 0 || from_row_height <= 0.0 || from_row_height == cell_height {
            return;
        }

        // The offset of the view's top below the first row, in content
        // coordinates, which start at the first row.
        let top = self.view.scroll_position().y - self.top_margin() + self.view.header_height();
        if top <= 0.0 {
            return;
        }
        let row = (top / from_row_height).floor() as i32;
        let within = (top - f64::from(row) * from_row_height) * cell_height / from_row_height;
        let y = (f64::from(row) * f64::from(from_columns) / f64::from(self.columns.get().count)).floor() * cell_height + within
            - self.view.header_height();
        // The content height changes with the new metrics: lay it out first.
        self.view.scroll_view().layout();
        self.view.set_scroll_position(PointF::new(0.0, (y + self.top_margin()).max(0.0)));
    }

    /// The cell sits on whole device pixels.
    pub fn cell_rect(&self, index: i32) -> RectF {
        if self.arrangement.borrow().is_some() {
            let cells = self.arranged_cells.borrow();
            return if index >= 0 && (index as usize) < cells.len() { cells[index as usize] } else { RectF::default() };
        }
        let columns = self.columns.get();
        let column = index % columns.count;
        let row = index / columns.count;
        let scale = self.scale();
        // The gaps are a fraction of a pixel wide; each cell sits on whole device pixels.
        let x = (columns.x(column) * scale).floor() / scale;
        RectF::new(x, self.top_margin() + f64::from(row) * self.cell_height.get(), columns.cell_width, self.cell_height.get())
    }

    // The column under a content x, or -1 in a gap or past the last column.
    fn column_at(&self, x: f64) -> i32 {
        let columns = self.columns.get();
        let pitch = columns.cell_width + columns.gap;
        let column = ((x - columns.gap) / pitch).floor() as i32;
        if column < 0 || column >= columns.count || x - columns.x(column) >= columns.cell_width {
            return -1;
        }
        column
    }

    fn navigate_arranged(&self, dx: i32, dy: i32, modifiers: u32) -> bool {
        let cells = self.arranged_cells.borrow().clone();
        let count = cells.len() as i32;
        if count <= 0 {
            return true;
        }
        let from = self.view.keyboard_index(dx + dy > 0);
        let mut next = -1;
        if from < 0 {
            next = 0;
        } else {
            // The nearest cell whose centre lies that way, along the key's axis first.
            let origin = cells[from as usize];
            let from_x = origin.x + origin.width / 2.0;
            let from_y = origin.y + origin.height / 2.0;
            let mut best = 0.0;
            for index in 0..count {
                let cell = cells[index as usize];
                let ax = cell.x + cell.width / 2.0 - from_x;
                let ay = cell.y + cell.height / 2.0 - from_y;
                let along = if dx != 0 { ax * f64::from(dx) } else { ay * f64::from(dy) };
                let across = if dx != 0 { ay.abs() } else { ax.abs() };
                if index == from || along <= 0.0 || self.view.model().is_blank(self.row_of(index)) {
                    continue;
                }
                let distance = along + across * 2.0;
                if next < 0 || distance < best {
                    next = index;
                    best = distance;
                }
            }
        }
        if next < 0 {
            return true;
        }
        self.view.set_current_index(next);
        self.view.update_selection(modifiers);
        true
    }
}

impl IconGridHost for FolderGridView {
    fn model(&self) -> Rc<FolderModel> {
        self.view.model().clone()
    }

    fn icon_size(&self) -> f64 {
        self.icon_size.get()
    }

    fn is_drop_target(&self, index: i32) -> bool {
        self.view.drop_target_index() == index
    }

    fn drop_target_allowed_for(&self, index: i32) -> bool {
        self.is_drop_target(index) && self.view.drop_target_allowed()
    }

    fn renaming_index(&self) -> i32 {
        if self.view.is_renaming() { self.view.current_index() } else { -1 }
    }
}

impl FolderViewLayout for FolderGridView {
    fn index_at(&self, content: PointF) -> i32 {
        if self.arrangement.borrow().is_some() {
            return self.arranged_index_at(content);
        }
        let y = content.y - self.top_margin();
        let column = self.column_at(content.x);
        if column < 0 || y < 0.0 {
            return -1;
        }
        let row = (y / self.cell_height.get()).floor() as i32;
        let index = row * self.columns.get().count + column;
        if index < self.view.model().count() { index } else { -1 }
    }

    fn hits_item(&self, index: i32, content: PointF) -> bool {
        self.grid.hits_item(index, content, self.cell_rect(index))
    }

    fn drop_row_at(&self, content: PointF) -> i32 {
        self.grid.drop_row_at(self, content)
    }

    fn label_rect(&self, index: i32) -> Option<RectF> {
        self.grid.label_rect(index, self.cell_rect(index))
    }

    fn centered_rename(&self) -> bool {
        true
    }

    fn label_pixel_size(&self) -> f64 {
        self.label_size()
    }

    fn for_each_item_view(&self, visit: &mut dyn FnMut(i32, Rc<dyn View>)) {
        self.grid.for_each_item_view(visit);
    }

    fn drag_rect(&self, index: i32) -> Option<RectF> {
        Some(self.cell_rect(index))
    }

    fn header_height(&self) -> f64 {
        self.view.top_inset()
    }

    fn before_layout(&self) {
        self.update_metrics();
    }

    fn minimum_content_height(&self) -> f64 {
        let height = self.view.core().geometry().height;
        if self.arrangement.borrow().is_some() {
            let bottom = self.arranged_cells.borrow().iter().fold(0.0f64, |bottom, cell| bottom.max(cell.y + cell.height));
            return height.max(bottom + self.bottom_margin());
        }
        let count = self.view.model().count();
        let columns = self.columns.get().count;
        let rows = (count + columns - 1) / columns;
        height.max(self.top_margin() + f64::from(rows) * self.cell_height.get() + self.bottom_margin())
    }

    fn rectangle_select(&self, band: RectF) {
        let model = self.view.model().clone();
        if self.arrangement.borrow().is_some() {
            let cells = self.arranged_cells.borrow().clone();
            let mut indices = Vec::new();
            for (index, cell) in cells.iter().enumerate() {
                let index = index as i32;
                if model.is_blank(self.row_of(index)) || !overlaps(*cell, band) {
                    continue;
                }
                let item = self.grid.item_for(index);
                if item.is_none_or(|item| item.intersects_rect(RectF::new(band.x - cell.x, band.y - cell.y, band.width, band.height))) {
                    indices.push(index);
                }
            }
            self.view.apply_rectangle_selection(&indices);
            return;
        }
        let count = model.count();
        let columns = self.columns.get();
        let cell_height = self.cell_height.get();
        let cell_width = columns.cell_width - 2.0 * SMALL_SPACING;
        let cell_inner_height = cell_height - 2.0 * SMALL_SPACING;
        let pitch = columns.cell_width + columns.gap;
        let x = band.x;
        let y = band.y - self.top_margin();
        let per_stripe = columns.count;
        let stripes = (count + per_stripe - 1) / per_stripe;
        let first_column = 0.max(((x - columns.gap) / pitch).floor() as i32 - 1);
        let last_column = ((x + band.width - columns.gap) / pitch).floor() as i32 + 1;
        let first_row = 0.max((y / cell_height).floor() as i32 - 1);
        let last_row = (stripes - 1).min(((y + band.height) / cell_height).floor() as i32 + 1);
        let last_cell = (per_stripe - 1).min(last_column);

        let mut indices = Vec::new();
        for stripe in first_row..=last_row {
            for cell in first_column..=last_cell {
                let index = stripe * per_stripe + cell;
                if index >= count {
                    break;
                }
                if model.is_blank(self.row_of(index)) {
                    continue;
                }

                let cell_x = columns.x(cell) + SMALL_SPACING;
                let cell_y = f64::from(stripe) * cell_height + SMALL_SPACING;
                // The cell first, which is cheaper than the item.
                if cell_x >= x + band.width || x >= cell_x + cell_width || cell_y >= y + band.height || y >= cell_y + cell_inner_height {
                    continue;
                }

                // An item answers for its icon and name; one not made has its cell.
                let item = self.grid.item_for(index);
                let item_cell = self.cell_rect(index);
                if item.is_none_or(|item| {
                    item.intersects_rect(RectF::new(band.x - item_cell.x, band.y - item_cell.y, band.width, band.height))
                }) {
                    indices.push(index);
                }
            }
        }
        self.view.apply_rectangle_selection(&indices);
    }

    fn reveal_index(&self, index: i32) {
        if index < 0 {
            return;
        }
        let cell = self.cell_rect(index);
        let geometry = self.view.core().geometry();
        let top = self.view.scroll_position().y + self.view.header_height();
        let bottom = self.view.scroll_position().y + geometry.height - self.bottom_margin();
        if cell.y < top {
            self.view.set_content_y(cell.y - self.view.header_height());
        } else if cell.y + cell.height > bottom {
            self.view.set_content_y(cell.y + cell.height - geometry.height + self.bottom_margin());
        }
    }

    fn update_items(&self) {
        let model = self.view.model().clone();
        let count = model.count();
        let geometry = self.view.core().geometry();
        let top = self.view.scroll_position().y;
        let bottom = top + geometry.height;
        if self.arrangement.borrow().is_some() {
            if self.arranged_cells.borrow().len() as i32 != count {
                self.arrange_cells();
            }
            let visible = RectF::new(0.0, top, geometry.width, geometry.height);
            let cells = self.arranged_cells.borrow().clone();
            self.grid.recycle_items(|index| index >= 0 && (index as usize) < cells.len() && overlaps(cells[index as usize], visible));
            for index in 0..count {
                if overlaps(cells[index as usize], visible) {
                    self.show(index);
                }
            }
            return;
        }
        let (mut first, mut last) = (0, 0);
        let cell_height = self.cell_height.get();
        if count > 0 && cell_height > 0.0 {
            let columns = self.columns.get().count;
            let first_row = 0.max(((top - self.top_margin()) / cell_height).floor() as i32);
            let last_row = 0.max(((bottom - self.top_margin()) / cell_height).ceil() as i32);
            first = count.min(first_row * columns);
            last = count.min(last_row * columns);
        }

        self.grid.recycle_items(|index| index >= first && index < last);
        for index in first..last {
            self.show(index);
        }
    }

    fn navigate(&self, event: &KeyEvent) -> bool {
        if self.arrangement.borrow().is_some() {
            return match event.key {
                keys::LEFT => self.navigate_arranged(-1, 0, event.modifiers),
                keys::RIGHT => self.navigate_arranged(1, 0, event.modifiers),
                keys::UP => self.navigate_arranged(0, -1, event.modifiers),
                keys::DOWN => self.navigate_arranged(0, 1, event.modifiers),
                _ => false,
            };
        }
        if (event.key == '=' as u32 || event.key == '+' as u32) && event.modifiers & CONTROL != 0 {
            self.increase_icon_size();
            return true;
        }
        if event.key == '-' as u32 && event.modifiers & CONTROL != 0 {
            self.decrease_icon_size();
            return true;
        }

        let columns = self.columns.get().count;
        let step = match event.key {
            keys::LEFT => -1,
            keys::RIGHT => 1,
            keys::UP => -columns,
            keys::DOWN => columns,
            _ => return false,
        };

        let count = self.view.model().count();
        if count <= 0 {
            return true;
        }
        // A packed grid: plain index arithmetic, nothing past either end.
        let from = self.view.keyboard_index(step > 0);
        let next = if from < 0 { 0 } else { from + step };
        if next < 0 || next >= count {
            return true;
        }
        self.view.set_current_index(next);
        self.view.update_selection(event.modifiers);
        true
    }

    fn scroll_filter(&self, event: &ScrollEvent) -> bool {
        if event.modifiers & CONTROL != 0 && self.arrangement.borrow().is_none() {
            if event.delta_y < 0.0 || event.value120_y < 0 {
                self.increase_icon_size();
            } else {
                self.decrease_icon_size();
            }
            return true;
        }
        false
    }

    fn paint_background(&self, painter: &mut Painter) {
        let Some(arrangement) = self.arrangement.borrow().clone() else { return };
        let layout = &arrangement.layout;
        let origin = PointF::new(0.0, self.view.top_inset() - self.view.scroll_position().y);
        if layout.background == Background::Color {
            painter.fill_rect(self.view.core().local_rect(), layout.color);
        } else if let Some(picture) = self.arranged_picture.borrow().as_ref() {
            painter.draw_image(
                picture,
                RectF::new(
                    origin.x,
                    origin.y,
                    f64::from(arrangement.picture.width()) / arrangement.picture_scale,
                    f64::from(arrangement.picture.height()) / arrangement.picture_scale,
                ),
            );
        }
    }
}

impl FolderGridView {
    fn row_of(&self, index: i32) -> i32 {
        index
    }

    fn show(&self, index: i32) {
        let cell = self.cell_rect(index);
        let weak = self.this.borrow().clone();
        let host: Weak<dyn IconGridHost> = weak.clone();
        self.grid.show_item(index, cell, self.row_of(index), move || {
            IconItem::new(host, SMALL_SPACING / 2.0, 0.5, Box::new(GridItem { grid: weak, tint: RefCell::new(None) }))
        });
    }
}
