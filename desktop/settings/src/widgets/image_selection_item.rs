// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A choice shown as a preview over a caption, with a ring around the
//! preview while checked: a picture filling the preview inside the ring's
//! inset, or a view of its own size centred in it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_ui::cell_layout::rounding::centered_start;
use danphe_ui::colors::ColorRecipe;
use danphe_ui::event::{MouseButton, PointerEvent};
use danphe_ui::painter::{Painter, RoundedShape, theme_corners};
use danphe_ui::view::{Alignment, LayoutHints, ViewRc};
use danphe_ui::{CellLayout, Color, Label, Margins, RectF, SizeF, Theme, View, ViewCore, new_view};

use super::picture::Picture;
use crate::metrics;

/// The preview: a picture inside the ring's inset or a view of its own size
/// centred, and the ring while checked. The ring sits the inset outside the
/// picture; its radius grows by as much, so its corners stay concentric with
/// the picture's.
struct SelectionPreview {
    core: ViewCore,
    size: SizeF,
    inset: f64,
    picture: RefCell<Option<Rc<Picture>>>,
    icon: RefCell<Option<Rc<dyn View>>>,
    checked: Cell<bool>,
}

impl SelectionPreview {
    fn new(size: SizeF, inset: f64) -> Rc<SelectionPreview> {
        let preview = new_view(|core| SelectionPreview {
            core,
            size,
            inset,
            picture: RefCell::new(None),
            icon: RefCell::new(None),
            checked: Cell::new(false),
        });
        preview.core.set_layout_hints(LayoutHints {
            preferred_width: size.width,
            preferred_height: size.height,
            ..LayoutHints::default()
        });
        preview
    }

    fn set_picture(&self, path: &str) {
        let picture = Picture::new(path);
        self.core.add_child(picture.clone());
        *self.picture.borrow_mut() = Some(picture);
    }

    fn set_icon(&self, icon: Rc<dyn View>) {
        self.core.add_child(icon.clone());
        *self.icon.borrow_mut() = Some(icon);
    }

    fn set_checked(&self, checked: bool) {
        self.checked.set(checked);
        self.core.request_paint();
    }
}

impl View for SelectionPreview {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.size
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        if let Some(picture) = self.picture.borrow().as_ref() {
            picture.set_corner_radius(Theme::with(|theme| theme.big_radius));
            picture.core().set_geometry(bounds.shrunk(Margins::all(self.inset)));
        }
        if let Some(icon) = self.icon.borrow().as_ref() {
            let size = icon.size_hint();
            icon.core().set_geometry(RectF::new(
                centered_start(bounds.width, size.width),
                centered_start(bounds.height, size.height),
                size.width,
                size.height,
            ));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        if !self.checked.get() {
            return;
        }
        let (radius, highlight) = Theme::with(|theme| (theme.big_radius, theme.highlight));
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(radius, -self.inset, theme_corners()),
            Color { r: 0, g: 0, b: 0, a: 0 },
            2.0,
            highlight,
        );
    }
}

pub struct ImageSelectionItem {
    core: ViewCore,
    layout: Rc<CellLayout>,
    preview: Rc<SelectionPreview>,
    label: Rc<Label>,
    checked: Cell<bool>,
    pressed: Cell<bool>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ImageSelectionItem {
    /// A picture filling the preview inside the ring's inset.
    pub fn with_picture(path: &str, text: &str, preview_size: SizeF) -> Rc<ImageSelectionItem> {
        let preview = SelectionPreview::new(preview_size, 4.0);
        preview.set_picture(path);
        ImageSelectionItem::build(preview, text)
    }

    /// A view of its own size centred in the preview, such as an icon.
    pub fn with_icon(icon: Rc<dyn View>, text: &str, preview_size: SizeF, preview_inset: f64) -> Rc<ImageSelectionItem> {
        let preview = SelectionPreview::new(preview_size, preview_inset);
        preview.set_icon(icon);
        ImageSelectionItem::build(preview, text)
    }

    fn build(preview: Rc<SelectionPreview>, text: &str) -> Rc<ImageSelectionItem> {
        let layout = CellLayout::column();
        layout.core().add_child(preview.clone());
        layout.set_spacing(metrics::S);
        let label = Label::new(text);
        label.core().set_visible(!text.is_empty());
        label.core().set_layout_hints(LayoutHints { horizontal_alignment: Alignment::Center, ..LayoutHints::default() });
        layout.core().add_child(label.clone());
        let item = new_view(|core| ImageSelectionItem {
            core,
            layout: layout.clone(),
            preview,
            label,
            checked: Cell::new(false),
            pressed: Cell::new(false),
            on_clicked: RefCell::new(None),
        });
        item.core.add_child(layout.as_view());
        item
    }

    pub fn set_checked(&self, checked: bool) {
        if checked == self.checked.get() {
            return;
        }
        self.checked.set(checked);
        self.preview.set_checked(checked);
        self.core.request_layout();
    }

    pub fn is_checked(&self) -> bool {
        self.checked.get()
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }
}

impl View for ImageSelectionItem {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    // The item is as large as its layout.
    fn size_hint(&self) -> SizeF {
        self.layout.size_hint()
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.layout.height_for_width(width)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let (highlight, text) = Theme::with(|theme| (theme.highlight, theme.text));
        self.label.set_color(Some(ColorRecipe::from(if self.checked.get() { highlight } else { text })));
        self.layout.core().set_geometry(self.core.local_rect());
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(event.button == MouseButton::Left);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        if self.core.local_rect().contains(event.position) {
            let handler = self.on_clicked.borrow().clone();
            if let Some(handler) = handler {
                handler();
            }
        }
    }
}
