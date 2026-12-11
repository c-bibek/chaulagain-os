// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! What the browser's grid and the desktop share: icon items on cells, made
//! for the cells that show and reused for others.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use danphe_filemanager_core::file_item::FileItem;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::thumbnails;
use danphe_ui::bitmap::{Bitmap, Format};
use danphe_ui::colors::ColorRecipe;
use danphe_ui::icon::theme_icon_path;
use danphe_ui::image_view::FillMode;
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::path::Path;
use danphe_ui::text::{Elide, TextAlignment};
use danphe_ui::view::new_view;
use danphe_ui::image_view::ImageView;
use danphe_ui::{Label, Painter, PointF, RectF, SizeF, Theme, ThemeIcon, View, ViewCore};

use super::folder_view::{FolderView, FolderViewLayout};
use crate::style;

/// What an icon item asks of the view it sits in.
pub trait IconGridHost {
    fn model(&self) -> Rc<FolderModel>;
    fn icon_size(&self) -> f64;
    fn is_drop_target(&self, index: i32) -> bool;
    fn drop_target_allowed_for(&self, index: i32) -> bool;
    fn renaming_index(&self) -> i32;
}

/// What differs between the items of the grid and the desktop's.
pub trait IconItemKind {
    /// Layers between the icon's and the name's, added once.
    fn add_layers(&self, _item: &Rc<IconItem>) {}
    /// The rest of bind: the name's text and colour. Returns whether the name's text changed.
    fn bind_item(&self, item: &IconItem, file: &FileItem, row: i32) -> bool;
    fn layout(&self, item: &IconItem);
}

// An icon name the theme has, else the fallback, as IconItem's fallback.
fn icon_or_fallback(name: &str, fallback: &str, size: i32) -> String {
    if !name.is_empty() && theme_icon_path(name, size, 1.0).is_some() {
        name.to_owned()
    } else {
        fallback.to_owned()
    }
}

fn add_rounded_rect(path: &mut Path, rect: RectF, radius: f64) {
    // Quadratic corners.
    let r = radius.min(rect.width / 2.0).min(rect.height / 2.0);
    let (x, y, w, h) = (rect.x, rect.y, rect.width, rect.height);
    path.move_to(PointF::new(x + r, y));
    path.line_to(PointF::new(x + w - r, y));
    path.quad_to(PointF::new(x + w, y), PointF::new(x + w, y + r));
    path.line_to(PointF::new(x + w, y + h - r));
    path.quad_to(PointF::new(x + w, y + h), PointF::new(x + w - r, y + h));
    path.line_to(PointF::new(x + r, y + h));
    path.quad_to(PointF::new(x, y + h), PointF::new(x, y + h - r));
    path.line_to(PointF::new(x, y + r));
    path.quad_to(PointF::new(x, y), PointF::new(x + r, y));
    path.close();
}

// Neither side of a thumbnail is drawn shorter than this share of the box.
const THUMBNAIL_MINIMUM_SHARE: f64 = 1.0 / 3.0;

// The largest thumbnail the cache keeps.
const THUMBNAIL_MAXIMUM_REQUEST: f64 = 1024.0;

pub use danphe_ui::cell_layout::rounding::centered_start;

/// One item's cell: its icon or thumbnail with the link emblem, tinted when
/// selected, and its name under it, on a highlight when selected.
pub struct IconItem {
    core: ViewCore,
    host: Weak<dyn IconGridHost>,
    kind: Box<dyn IconItemKind>,
    selection_h_padding: f64,
    selection_v_padding: f64,

    index: Cell<i32>,
    row: Cell<i32>,
    selected: Cell<bool>,
    hidden: Cell<bool>,
    icon_item: Cell<RectF>,
    icon: Rc<ThemeIcon>,
    thumbnail: Rc<ImageView>,
    overlay: Rc<ThemeIcon>,
    label: Rc<Label>,
    emblem: Rc<ThemeIcon>,
    // The name starts at its box's start instead of its centre.
    label_leading: Cell<bool>,

    drop_target: Cell<bool>,
    drop_allowed: Cell<bool>,
    icon_size: Cell<f64>,
    wants_thumbnail: Cell<bool>,
    path: RefCell<String>,
    modified: Cell<i64>,
    thumbnail_box: Cell<SizeF>,
    thumbnail_request: Cell<SizeF>,
    image: RefCell<Bitmap>,
    weak_self: RefCell<Weak<IconItem>>,
}

impl IconItem {
    /// The selection behind the name reaches the padding past each line.
    pub fn new(
        host: Weak<dyn IconGridHost>,
        selection_h_padding: f64,
        selection_v_padding: f64,
        kind: Box<dyn IconItemKind>,
    ) -> Rc<IconItem> {
        let icon = ThemeIcon::new("", 32.0);
        let thumbnail = ImageView::new("");
        thumbnail.set_fill_mode(FillMode::PreserveAspectCrop);
        thumbnail.core().set_visible(false);
        let emblem = ThemeIcon::new("emblem-symbolic-link", 16.0);
        emblem.set_image_provider_lookup(true);
        emblem.core().set_visible(false);
        // Over the emblem as well: the overlay's source is the whole icon item.
        let overlay = ThemeIcon::new("", 32.0);
        overlay.core().set_visible(false);
        let label = Label::new("");
        label.set_wrap(true);
        label.set_text_alignment(TextAlignment::Center);
        label.set_elide(Elide::Right);

        let item = new_view(|core| IconItem {
            core,
            host,
            kind,
            selection_h_padding,
            selection_v_padding,
            index: Cell::new(-1),
            row: Cell::new(-1),
            selected: Cell::new(false),
            hidden: Cell::new(false),
            icon_item: Cell::new(RectF::default()),
            icon: icon.clone(),
            thumbnail: thumbnail.clone(),
            overlay: overlay.clone(),
            label: label.clone(),
            emblem: emblem.clone(),
            label_leading: Cell::new(false),
            drop_target: Cell::new(false),
            drop_allowed: Cell::new(false),
            icon_size: Cell::new(0.0),
            wants_thumbnail: Cell::new(false),
            path: RefCell::new(String::new()),
            modified: Cell::new(0),
            thumbnail_box: Cell::new(SizeF::default()),
            thumbnail_request: Cell::new(SizeF::default()),
            image: RefCell::new(Bitmap::default()),
            weak_self: RefCell::new(Weak::new()),
        });
        *item.weak_self.borrow_mut() = Rc::downgrade(&item);
        item.core.add_child(icon);
        item.core.add_child(thumbnail);
        item.core.add_child(emblem);
        item.core.add_child(overlay);
        item.kind.add_layers(&item);
        item.core.add_child(label);
        item
    }

    pub fn icon(&self) -> &Rc<ThemeIcon> {
        &self.icon
    }

    pub fn thumbnail(&self) -> &Rc<ImageView> {
        &self.thumbnail
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    pub fn is_selected(&self) -> bool {
        self.selected.get()
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden.get()
    }

    pub fn set_label_leading(&self, leading: bool) {
        self.label_leading.set(leading);
    }

    pub fn index(&self) -> i32 {
        self.index.get()
    }

    fn host(&self) -> Option<Rc<dyn IconGridHost>> {
        self.host.upgrade()
    }

    pub fn bind(&self, index: i32, row: i32) {
        let Some(host) = self.host() else { return };
        let model = host.model();
        let Some(item) = model.item(row) else { return };
        let fresh = index != self.index.get() || row != self.row.get();
        self.index.set(index);
        self.row.set(row);

        let icon_size = host.icon_size();
        let selected = model.is_selected(row);
        let drop_target = host.is_drop_target(index);
        let drop_allowed = host.drop_target_allowed_for(index);
        let label_shown = host.renaming_index() != index;
        // What the item's own layout and paint go by; its child views ask for theirs.
        let mut changed = fresh
            || selected != self.selected.get()
            || item.is_hidden != self.hidden.get()
            || drop_target != self.drop_target.get()
            || drop_allowed != self.drop_allowed.get()
            || icon_size != self.icon_size.get()
            || label_shown != self.label.core().is_visible();
        self.selected.set(selected);
        self.hidden.set(item.is_hidden);
        self.drop_target.set(drop_target);
        self.drop_allowed.set(drop_allowed);
        self.icon_size.set(icon_size);

        let fallback = if item.is_dir { "folder" } else { "unknown" };
        let icon = icon_or_fallback(&item.icon_name, fallback, icon_size as i32);
        if icon != self.icon.icon_name() {
            self.icon.set_icon_name(&icon);
            self.overlay.set_icon_name(&icon);
            changed = true;
        }
        self.icon.set_size(icon_size);
        self.overlay.set_size(icon_size);
        self.overlay.set_color(Some(ColorRecipe::from(Theme::current().highlight)));

        let thumbnail = model.shows_thumbnail(row);
        if fresh
            || thumbnail != self.wants_thumbnail.get()
            || item.modified != self.modified.get()
            || item.path != *self.path.borrow()
        {
            self.wants_thumbnail.set(thumbnail);
            self.modified.set(item.modified);
            *self.path.borrow_mut() = item.path.clone();
            *self.image.borrow_mut() = Bitmap::default();
            self.thumbnail_box.set(SizeF::default());
            changed = true;
        }

        self.emblem.core().set_visible(item.is_link && !item.is_application);
        self.label.core().set_opacity(if self.hidden.get() { 0.8 } else { 1.0 });
        self.label.core().set_visible(label_shown);
        if self.kind.bind_item(self, &item, row) {
            changed = true;
        }
        if !changed {
            return;
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    /// The icon, or the thumbnail as drawn, in item coordinates.
    pub fn icon_rect(&self) -> RectF {
        if self.thumbnail.core().is_visible() {
            return self.thumbnail.core().geometry();
        }
        self.icon.core().geometry()
    }

    /// The name as drawn, narrower than its box when it is short.
    pub fn label_rect(&self) -> RectF {
        let box_rect = self.label.core().geometry();
        let width = self.painted_width();
        RectF::new(
            if self.label_leading.get() { box_rect.x } else { box_rect.x + (box_rect.width - width) / 2.0 },
            box_rect.y,
            width,
            box_rect.height,
        )
    }

    pub fn label_box(&self) -> RectF {
        self.label.core().geometry()
    }

    pub fn contains_point(&self, point: PointF) -> bool {
        let inside = |rect: RectF| {
            point.x >= rect.x && point.y >= rect.y && point.x <= rect.x + rect.width && point.y <= rect.y + rect.height
        };
        inside(self.icon_rect()) || inside(self.label_rect())
    }

    pub fn intersects_rect(&self, rect: RectF) -> bool {
        let intersects = |other: RectF| {
            other.x < rect.x + rect.width
                && rect.x < other.x + other.width
                && other.y < rect.y + rect.height
                && rect.y < other.y + other.height
        };
        intersects(self.icon_rect()) || intersects(self.label_rect())
    }

    /// Places the icon or thumbnail in the icon box, the emblem at its corner.
    pub fn layout_icon(&self, icon_item: RectF, emblem_size: f64) {
        self.icon_item.set(icon_item);
        let icon_size = self.host().map_or(0.0, |host| host.icon_size());
        let icon_rect = RectF::new(
            icon_item.x + centered_start(icon_item.width, icon_size),
            icon_item.y,
            icon_size,
            icon_size,
        );
        self.icon.core().set_geometry(icon_rect);
        self.overlay.core().set_geometry(icon_rect);
        let hidden = self.hidden.get();
        self.icon.core().set_opacity(if hidden { 0.5 } else { 1.0 });
        self.overlay.core().set_opacity(0.5 * if hidden { 0.5 } else { 1.0 });

        self.layout_thumbnail();
        let thumbnail_shown = self.thumbnail.core().is_visible();
        self.icon.core().set_visible(!thumbnail_shown);
        self.overlay.core().set_visible(self.selected.get() && !thumbnail_shown);

        let anchor = if thumbnail_shown { self.thumbnail.core().geometry() } else { icon_rect };
        self.emblem.set_size(emblem_size);
        self.emblem.core().set_geometry(RectF::new(
            anchor.x + anchor.width - emblem_size,
            anchor.y + anchor.height - emblem_size,
            emblem_size,
            emblem_size,
        ));
        self.emblem.core().set_opacity(if hidden { 0.5 } else { 1.0 });
    }

    fn painted_width(&self) -> f64 {
        let size = self.label.core().geometry().size();
        let mut width: f64 = 0.0;
        for line in 0.. {
            let Some(geometry) = self.label.with(|block| block.line_geometry(line, size)) else { break };
            width = width.max(geometry.width);
        }
        width.min(size.width)
    }

    // The thumbnail fills the icon box less 6 px at the top and sides, keeping
    // its aspect, cut to a tenth of its height at the corners. A picture too
    // narrow or too flat for the minimum is cropped about its centre.
    fn layout_thumbnail(&self) {
        if !self.wants_thumbnail.get() {
            self.thumbnail.core().set_visible(false);
            return;
        }

        let icon_item = self.icon_item.get();
        let box_rect = RectF::new(icon_item.x + 6.0, icon_item.y + 6.0, icon_item.width - 12.0, icon_item.height - 6.0);
        let scale = self.core.window().map_or(1.0, |window| window.scale());
        // The size an Image asks its provider for: its logical size, rounded, at the scale.
        let width = (box_rect.width.round() * scale).round() as i32;
        let height = (box_rect.height.round() * scale).round() as i32;
        if width <= 0 || height <= 0 {
            self.thumbnail.core().set_visible(false);
            return;
        }

        let wanted = SizeF::new(f64::from(width), f64::from(height));
        if self.thumbnail_box.get() != wanted {
            self.thumbnail_box.set(wanted);
            self.thumbnail_request.set(wanted);
            *self.image.borrow_mut() = Bitmap::default();
            self.load_thumbnail(scale);
        }

        let (image_width, image_height) = {
            let image = self.image.borrow();
            if image.is_null() {
                (0.0, 0.0)
            } else {
                (f64::from(image.width()) / scale, f64::from(image.height()) / scale)
            }
        };
        if self.image.borrow().is_null() {
            self.thumbnail.core().set_visible(false);
            return;
        }

        // PreserveAspectFit, centred in the box, then widened or heightened to
        // the minimum.
        let fit = (box_rect.width / image_width).min(box_rect.height / image_height);
        let fitted_width = box_rect.width.min(image_width * fit);
        let fitted_height = box_rect.height.min(image_height * fit);
        let painted_width = fitted_width.max(box_rect.width * THUMBNAIL_MINIMUM_SHARE);
        let painted_height = fitted_height.max(box_rect.height * THUMBNAIL_MINIMUM_SHARE);
        self.thumbnail.core().set_geometry(RectF::new(
            box_rect.x + (box_rect.width - painted_width) / 2.0,
            box_rect.y + (box_rect.height - painted_height) / 2.0,
            painted_width,
            painted_height,
        ));

        // A cropped picture is drawn larger than it fits the box: a larger
        // thumbnail keeps it sharp, up to the largest the cache has.
        let thumbnail_box = self.thumbnail_box.get();
        let crop = (painted_width / fitted_width).max(painted_height / fitted_height);
        let limit = THUMBNAIL_MAXIMUM_REQUEST / thumbnail_box.width.max(thumbnail_box.height);
        let grow = 1.0f64.max(crop.min(limit));
        let request = SizeF::new((thumbnail_box.width * grow).round(), (thumbnail_box.height * grow).round());
        if request != self.thumbnail_request.get() {
            self.thumbnail_request.set(request);
            self.load_thumbnail(scale);
        }

        self.thumbnail.set_corner_radius(painted_height * 0.1, Corners::Circular);
        self.thumbnail.core().set_opacity(if self.hidden.get() { 0.5 } else { 1.0 });
        self.thumbnail.core().set_visible(true);
    }

    // The picture shown stays until the requested size arrives.
    fn load_thumbnail(&self, scale: f64) {
        let request = self.thumbnail_request.get();
        let (width, height) = (request.width as i32, request.height as i32);
        let path = self.path.borrow().clone();
        let modified = self.modified.get();
        let cached = thumbnails::cached(&path, modified, width, height);
        if !cached.is_null() {
            *self.image.borrow_mut() = cached;
            self.apply_image(scale);
            return;
        }

        let weak = self.weak_self.borrow().clone();
        let wanted_path = path.clone();
        thumbnails::load(&path, modified, width, height, move |image| {
            let Some(item) = weak.upgrade() else { return };
            if image.is_null()
                || wanted_path != *item.path.borrow()
                || modified != item.modified.get()
                || item.thumbnail_request.get() != SizeF::new(f64::from(width), f64::from(height))
            {
                return;
            }
            *item.image.borrow_mut() = image.clone();
            item.apply_image(scale);
            item.core.request_layout();
        });
    }

    fn apply_image(&self, scale: f64) {
        let image = self.image.borrow();
        if image.is_null() {
            return;
        }
        let image = image.converted(Format::Argb32Premultiplied);
        let words: Vec<u32> =
            image.bits().chunks_exact(4).map(|bytes| u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])).collect();
        self.thumbnail.set_pixels(image.width(), image.height(), &words, image.stride(), true, scale);
    }
}

impl View for IconItem {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.kind.layout(self);
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        if self.drop_target.get() {
            let icon_item = self.icon_item.get();
            let width = icon_item.width.max(self.painted_width());
            let height = icon_item.height + self.label.core().geometry().height + 12.0;
            let color = if self.drop_allowed.get() { theme.highlight } else { style::DANGER };
            painter.draw_rounded_rect(
                RectF::new((self.core.geometry().width - width) / 2.0, icon_item.y, width, height),
                RoundedShape::new(theme.medium_radius, 0.0, Corners::Circular),
                style::with_alpha(color, 0.16),
                2.0,
                color,
            );
        }

        // The selection behind the name: a rounded box per line, bridged
        // where lines meet.
        if self.selected.get() && self.label.core().is_visible() {
            let h_padding = self.selection_h_padding;
            let v_padding = self.selection_v_padding;
            let box_rect = self.label.core().geometry();
            let origin = PointF::new(box_rect.x - h_padding, box_rect.y - v_padding);
            let mut path = Path::new();
            let mut previous: Option<RectF> = None;
            let size = box_rect.size();
            for line in 0.. {
                let Some(geometry) = self.label.with(|block| block.line_geometry(line, size)) else { break };
                let line_width = geometry.width.min(box_rect.width).max(0.0);
                let rect = RectF::new(
                    if self.label_leading.get() { 0.0 } else { (box_rect.width - line_width) / 2.0 },
                    geometry.top,
                    line_width,
                    geometry.height,
                );
                if rect.width <= 0.0 || rect.height <= 0.0 {
                    continue;
                }
                add_rounded_rect(
                    &mut path,
                    RectF::new(origin.x + rect.x, origin.y + rect.y, rect.width + h_padding * 2.0, rect.height + v_padding * 2.0),
                    4.0,
                );
                if let Some(previous) = previous {
                    let left = previous.x.max(rect.x);
                    let right = (previous.x + previous.width).min(rect.x + rect.width) + h_padding * 2.0;
                    let boundary = rect.y + v_padding;
                    if right > left {
                        path.add_rect(RectF::new(origin.x + left, origin.y + boundary - 2.0, right - left, 4.0));
                    }
                }
                previous = Some(rect);
            }
            painter.fill_path(&path, theme.highlight);
        }
    }
}

/// The items of a grid: made for the cells in sight and reused for others.
pub struct IconGrid {
    view: Rc<FolderView>,
    items: RefCell<BTreeMap<i32, Rc<IconItem>>>,
    spare: RefCell<Vec<Rc<IconItem>>>,
}

impl IconGrid {
    pub fn new(view: &Rc<FolderView>) -> IconGrid {
        IconGrid { view: view.clone(), items: RefCell::new(BTreeMap::new()), spare: RefCell::new(Vec::new()) }
    }

    pub fn item_for(&self, index: i32) -> Option<Rc<IconItem>> {
        self.items.borrow().get(&index).cloned()
    }

    /// Sets aside the items whose index fails `keep`.
    pub fn recycle_items(&self, keep: impl Fn(i32) -> bool) {
        let mut items = self.items.borrow_mut();
        let gone: Vec<i32> = items.keys().copied().filter(|&index| !keep(index)).collect();
        for index in gone {
            if let Some(item) = items.remove(&index) {
                item.core.set_visible(false);
                self.spare.borrow_mut().push(item);
            }
        }
    }

    /// Binds the index's item, made or reused when it has none.
    pub fn show_item(&self, index: i32, cell: RectF, row: i32, make: impl FnOnce() -> Rc<IconItem>) {
        let item = match self.item_for(index) {
            Some(item) => item,
            None => {
                let spare = self.spare.borrow_mut().pop();
                let item = match spare {
                    Some(item) => {
                        item.core.set_visible(true);
                        item
                    }
                    None => {
                        let made = make();
                        self.view.content_view().core().add_child(made.clone());
                        made
                    }
                };
                self.items.borrow_mut().insert(index, item.clone());
                item
            }
        };
        item.core.set_geometry(cell);
        item.bind(index, row);
    }

    pub fn hits_item(&self, index: i32, content: PointF, cell: RectF) -> bool {
        match self.item_for(index) {
            Some(item) => item.contains_point(PointF::new(content.x - cell.x, content.y - cell.y)),
            None => false,
        }
    }

    /// Only a folder's icon and name take a drop, so the rest of every cell
    /// still reaches the folder shown when icons fill it.
    pub fn drop_row_at(&self, layout: &dyn FolderViewLayout, content: PointF) -> i32 {
        let index = layout.index_at(content);
        if index < 0 {
            return -1;
        }
        let row = layout.row_of(index);
        let model = self.view.model();
        if model.is_blank(row) {
            return -1;
        }
        match model.item(row) {
            Some(item) if item.is_dir => {
                if layout.hits_item(index, content) {
                    row
                } else {
                    -1
                }
            }
            _ => -1,
        }
    }

    pub fn label_rect(&self, index: i32, cell: RectF) -> Option<RectF> {
        let item = self.item_for(index)?;
        let label = item.label_box();
        let origin = self.view.from_content(PointF::new(cell.x + label.x, cell.y + label.y));
        Some(RectF::new(origin.x, origin.y, label.width, label.height))
    }

    pub fn for_each_item_view(&self, visit: &mut dyn FnMut(i32, Rc<dyn View>)) {
        let items: Vec<(i32, Rc<IconItem>)> = self.items.borrow().iter().map(|(&index, item)| (index, item.clone())).collect();
        for (index, item) in items {
            visit(index, item);
        }
    }

    pub fn shown_items(&self) -> Vec<(i32, Rc<IconItem>)> {
        self.items.borrow().iter().map(|(&index, item)| (index, item.clone())).collect()
    }
}
