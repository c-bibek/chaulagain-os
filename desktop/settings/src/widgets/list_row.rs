// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One row of a list card. The press background fills the whole row and only
//! rounds the corners it shares with the card, which the row finds out from
//! its visible sibling rows; a separator runs between rows. Content goes
//! into the row after the label, a leading view before it, and details
//! unfold below the row while it is expanded.
//!
//! The rows that were subclasses in C++ (switch, text field, read-only value,
//! navigation) are kinds of this one; make them with [`ListRow::switch_row`],
//! [`ListRow::text_field_row`], [`ListRow::info_row`] and
//! [`ListRow::navigation_item`].

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_ui::animation::{Animation, Easing};
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::event::{FocusReason, KeyEvent, MouseButton, PointerEvent};
use danphe_ui::painter::{Painter, RoundedShape, theme_corners};
use danphe_ui::view::{LayoutHints, downcast, new_view_cyclic};
use danphe_ui::{
    BoxLayout, CellLayout, Color, Icon, Label, ListView, Margins, RectF, SizeF, Switch, TextField, Theme, View,
    ViewCore, keys,
};

use super::colors::ROW_HIGHLIGHT;
use crate::metrics;

/// Holds the details panel and shows as much of it as the row has unfolded.
struct DetailsClip {
    core: ViewCore,
}

impl View for DetailsClip {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let Some(content) = self.core.children().first().cloned() else {
            return;
        };
        let width = self.core.geometry().width;
        content.core().set_geometry(RectF::new(0.0, 0.0, width, content.height_for_width(width)));
    }
}

enum Kind {
    Plain,
    Switch(Rc<Switch>),
    TextField(Rc<TextField>),
    Info(Rc<Label>),
    Navigation(Rc<Label>),
}

/// The visible list rows around a row.
struct Neighbours {
    first: bool,
    last: bool,
    previous: Option<Rc<ListRow>>,
    next: Option<Rc<ListRow>>,
}

pub struct ListRow {
    core: ViewCore,
    kind: Kind,
    this: Weak<ListRow>,
    text: RefCell<String>,
    row: Rc<CellLayout>,
    leading_box: Rc<BoxLayout>,
    leading: RefCell<Option<Rc<dyn View>>>,
    label: Rc<Label>,
    details_clip: RefCell<Option<Rc<DetailsClip>>>,
    details: RefCell<Option<Rc<CellLayout>>>,
    details_animation: RefCell<Option<Animation>>,
    // 0 folded, 1 unfolded; animated between.
    unfolded: Cell<f64>,
    unfolded_from: Cell<f64>,
    expanded: Cell<bool>,
    interactive: Cell<bool>,
    highlight_on_press: Cell<bool>,
    separator_visible: Cell<bool>,
    content_above: Cell<bool>,
    pressed: Cell<bool>,
    minimum_row_height: Cell<f64>,
    label_bottom_margin: Cell<f64>,
    view: RefCell<Option<(Weak<ListView>, i32)>>,
    // Views at the end of the row whose box reaches past the content edge,
    // with how far, so their drawing ends where a switch does.
    trailing: RefCell<Vec<(Weak<dyn View>, f64)>>,
    on_clicked: RefCell<Option<Rc<dyn Fn()>>>,
    on_hovered_changed: RefCell<Option<Rc<dyn Fn()>>>,
    on_toggled: RefCell<Option<Rc<dyn Fn(bool)>>>,
    // Runs before the row lays out, for a row made of this one that sets its
    // content's hints from the row's width.
    layout_hook: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ListRow {
    pub fn new(text: &str) -> Rc<ListRow> {
        ListRow::make(text, Kind::Plain)
    }

    fn make(text: &str, kind: Kind) -> Rc<ListRow> {
        let row = CellLayout::row();
        row.set_spacing(metrics::ROW_SPACING);
        let leading_box = BoxLayout::row();
        leading_box.core().set_visible(false);
        let label = Label::new(text);
        // A window as narrow as half a screen wraps a long label beside its
        // control rather than cutting it.
        label.set_wrap(true);
        label.set_maximum_line_count(2);
        label.core().set_visible(!text.is_empty());
        row.core().add_child(leading_box.clone());
        row.core().add_child(label.clone());
        let list_row = new_view_cyclic(|core, this| ListRow {
            core,
            kind,
            this: this.clone(),
            text: RefCell::new(text.to_owned()),
            row: row.clone(),
            leading_box,
            leading: RefCell::new(None),
            label,
            details_clip: RefCell::new(None),
            details: RefCell::new(None),
            details_animation: RefCell::new(None),
            unfolded: Cell::new(0.0),
            unfolded_from: Cell::new(0.0),
            expanded: Cell::new(false),
            interactive: Cell::new(true),
            highlight_on_press: Cell::new(true),
            separator_visible: Cell::new(true),
            content_above: Cell::new(false),
            pressed: Cell::new(false),
            minimum_row_height: Cell::new(metrics::ROW_HEIGHT),
            label_bottom_margin: Cell::new(0.0),
            view: RefCell::new(None),
            trailing: RefCell::new(Vec::new()),
            on_clicked: RefCell::new(None),
            on_hovered_changed: RefCell::new(None),
            on_toggled: RefCell::new(None),
            layout_hook: RefCell::new(None),
        });
        list_row.core.add_child(row);
        list_row.update_label_hints();
        list_row.core.set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        list_row.core.set_tracks_hover(true);
        list_row
    }

    /// A row holding only a switch at its end, flush with the content edge;
    /// the row itself does not react to clicks.
    pub fn switch_row(text: &str) -> Rc<ListRow> {
        let toggle = Switch::new("");
        let row = ListRow::make(text, Kind::Switch(toggle.clone()));
        row.set_interactive(false);
        set_trailing_switch_padding(&toggle);
        row.row.core().add_child(toggle.clone());
        let weak = row.this.clone();
        toggle.set_on_toggled(move |checked| {
            let Some(row) = weak.upgrade() else { return };
            let handler = row.on_toggled.borrow().clone();
            if let Some(handler) = handler {
                handler(checked);
            }
        });
        row
    }

    /// A row whose value is typed into it: the label, then a text field of
    /// the given width without a frame, the card being one, its text against
    /// the row's end as a value's is. A press anywhere in the row goes to the
    /// field.
    pub fn text_field_row(text: &str, field_width: f64) -> Rc<ListRow> {
        let field = TextField::new("");
        let row = ListRow::make(text, Kind::TextField(field.clone()));
        row.set_interactive(false);
        field.set_frame_visible(false);
        field.set_right_aligned(true);
        field.set_text_margins(0.0, 0.0);
        row.row.core().add_child(field);
        row.set_field_width(field_width);
        row
    }

    /// A read-only row: the label, then its value in secondary text. Hidden
    /// while there is no value.
    pub fn info_row(text: &str, value: &str) -> Rc<ListRow> {
        let label = Label::new("");
        let row = ListRow::make(text, Kind::Info(label.clone()));
        row.set_interactive(false);
        label.set_color(Some(ColorRecipe::from(Theme::with(|theme| theme.disabled_text))));
        label.set_text_alignment(danphe_ui::text::TextAlignment::Right);
        label.set_wrap(true);
        label.set_maximum_line_count(2);
        row.row.core().add_child(label);
        row.set_value(value);
        row
    }

    /// A row that leads to another page.
    pub fn navigation_item(text: &str) -> Rc<ListRow> {
        let value = Label::new("");
        let row = ListRow::make(text, Kind::Navigation(value.clone()));
        value.core().set_visible(false);
        row.row.core().add_child(value);
        let chevron = TrailingIcon::new("chevron-right", 16.0);
        chevron.core().set_layout_hints(LayoutHints {
            preferred_width: 16.0,
            preferred_height: 16.0,
            ..LayoutHints::default()
        });
        chevron.icon().core().set_opacity(0.6);
        row.add_content_with_overhang(chevron.clone(), chevron.overhang());
        row
    }

    pub fn set_text(&self, text: &str) {
        if *self.text.borrow() == text {
            return;
        }
        *self.text.borrow_mut() = text.to_owned();
        self.label.set_text(text);
        self.label.core().set_visible(!text.is_empty());
    }

    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    /// Adds a view to the row after the label.
    pub fn add_content<T: View>(&self, view: Rc<T>) -> Rc<T> {
        self.row.core().add_child(view.clone());
        view
    }

    /// As [`ListRow::add_content`], for a view at the end of the row whose
    /// box reaches `overhang` past the content edge (the C++ trailing
    /// overhang), so its drawing, not its box, ends where a switch does.
    pub fn add_content_with_overhang<T: View>(&self, view: Rc<T>, overhang: f64) -> Rc<T> {
        let dynamic: Rc<dyn View> = view.clone();
        self.trailing.borrow_mut().push((Rc::downgrade(&dynamic), overhang));
        self.add_content(view)
    }

    pub fn content_row(&self) -> &Rc<CellLayout> {
        &self.row
    }

    pub fn set_content_spacing(&self, spacing: f64) {
        self.row.set_spacing(spacing);
    }

    /// Goes before the label: an icon, a colour swatch.
    pub fn set_leading_view(&self, view: Option<Rc<dyn View>>) {
        if let Some(old) = self.leading.borrow_mut().take() {
            self.leading_box.core().take_child(&old);
        }
        self.leading_box.core().set_visible(view.is_some());
        if let Some(view) = &view {
            self.leading_box.core().add_child(view.clone());
        }
        *self.leading.borrow_mut() = view;
    }

    /// A panel that unfolds below the row while the row is expanded.
    pub fn details(&self) -> Rc<CellLayout> {
        if let Some(details) = self.details.borrow().clone() {
            return details;
        }
        let clip = danphe_ui::new_view(|core| DetailsClip { core });
        clip.core.set_clips_children(true);
        let details = CellLayout::column();
        clip.core.add_child(details.clone());
        self.core.add_child(clip.clone());
        *self.details_clip.borrow_mut() = Some(clip);
        *self.details.borrow_mut() = Some(details.clone());
        details
    }

    pub fn set_expanded(&self, expanded: bool) {
        if expanded == self.expanded.get() {
            return;
        }
        self.expanded.set(expanded);
        let Some(window) = self.core.window() else {
            self.unfolded.set(if expanded { 1.0 } else { 0.0 });
            self.core.request_layout();
            return;
        };
        if self.details_animation.borrow().is_none() {
            let animation = Animation::new(Some(&window));
            animation.set_duration(Duration::from_millis(200));
            animation.set_easing(Easing::OutSine);
            let weak = self.this.clone();
            animation.set_on_update(move |value| {
                let Some(row) = weak.upgrade() else { return };
                let target = if row.expanded.get() { 1.0 } else { 0.0 };
                let from = row.unfolded_from.get();
                row.unfolded.set(from + (target - from) * value);
                row.core.request_layout();
            });
            *self.details_animation.borrow_mut() = Some(animation);
        }
        self.unfolded_from.set(self.unfolded.get());
        if let Some(animation) = self.details_animation.borrow().as_ref() {
            animation.start();
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded.get()
    }

    /// A row that only holds a control, such as a switch, neither highlights
    /// nor reacts to clicks.
    pub fn set_interactive(&self, interactive: bool) {
        self.interactive.set(interactive);
        if !interactive {
            self.set_pressed(false);
        }
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive.get()
    }

    /// Off for a row whose actions are buttons inside it.
    pub fn set_highlight_on_press(&self, highlight: bool) {
        self.highlight_on_press.set(highlight);
    }

    pub fn set_separator_visible(&self, visible: bool) {
        self.separator_visible.set(visible);
        self.core.request_paint();
    }

    /// Something other than list rows sits above this row in the card, so
    /// the row does not share the card's top corners.
    pub fn set_content_above(&self, content_above: bool) {
        self.content_above.set(content_above);
        self.core.request_paint();
    }

    pub fn set_minimum_row_height(&self, height: f64) {
        self.minimum_row_height.set(height);
        self.core.request_layout();
    }

    /// Lifts the label by half this, onto a control with captions hanging
    /// below it.
    pub fn set_label_bottom_margin(&self, margin: f64) {
        self.label_bottom_margin.set(margin);
        self.update_label_hints();
    }

    /// For a row a list view made: the view reuses rows, so they are not
    /// siblings in row order, and the row's neighbours come from the view.
    /// Call from the bind function with the row's index; `None` drops it.
    pub fn set_view_index(&self, view: Option<&Rc<ListView>>, index: i32) {
        *self.view.borrow_mut() = view.map(|view| (Rc::downgrade(view), index));
        self.core.request_paint();
    }

    pub fn is_highlighted(&self) -> bool {
        self.interactive.get() && self.highlight_on_press.get() && self.core.is_enabled() && self.pressed.get()
    }

    /// The row itself, without its details.
    pub fn row_height(&self) -> f64 {
        self.row_height_for_width(self.core.geometry().width)
    }

    pub fn set_on_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    /// `is_hovered()` changed: the pointer is over the row, whatever is under
    /// it inside the row.
    pub fn set_on_hovered_changed(&self, handler: impl Fn() + 'static) {
        *self.on_hovered_changed.borrow_mut() = Some(Rc::new(handler));
    }

    /// Switch rows: after the user flipped the switch.
    pub fn set_on_toggled(&self, handler: impl Fn(bool) + 'static) {
        *self.on_toggled.borrow_mut() = Some(Rc::new(handler));
    }

    /// Runs `hook` at the start of every layout of the row.
    pub fn set_layout_hook(&self, hook: impl Fn() + 'static) {
        *self.layout_hook.borrow_mut() = Some(Rc::new(hook));
    }

    /// Switch rows: the switch.
    pub fn control(&self) -> Option<&Rc<Switch>> {
        match &self.kind {
            Kind::Switch(toggle) => Some(toggle),
            _ => None,
        }
    }

    pub fn set_checked(&self, checked: bool) {
        if let Some(toggle) = self.control() {
            toggle.set_checked(checked);
        }
    }

    pub fn is_checked(&self) -> bool {
        self.control().is_some_and(|toggle| toggle.is_checked())
    }

    /// Text field rows: the field.
    pub fn field(&self) -> Option<&Rc<TextField>> {
        match &self.kind {
            Kind::TextField(field) => Some(field),
            _ => None,
        }
    }

    pub fn set_field_width(&self, width: f64) {
        if let Kind::TextField(field) = &self.kind {
            // The field's own height would make the row higher than its neighbours.
            field.core().set_layout_hints(LayoutHints {
                preferred_width: width,
                preferred_height: metrics::ROW_HEIGHT - metrics::CARD_VERTICAL_PADDING,
                ..LayoutHints::default()
            });
        }
    }

    /// Info rows and navigation items: the value; an info row is hidden
    /// while it has none.
    pub fn set_value(&self, value: &str) {
        match &self.kind {
            Kind::Info(label) => {
                self.core.set_visible(!value.is_empty());
                label.set_text(value);
            }
            Kind::Navigation(label) => {
                label.core().set_visible(!value.is_empty());
                label.set_text(value);
            }
            _ => {}
        }
    }

    fn update_label_hints(&self) {
        let mut hints = LayoutHints { fill_width: true, ..LayoutHints::default() };
        hints.margins.bottom = self.label_bottom_margin.get();
        self.label.core().set_layout_hints(hints);
    }

    fn row_height_for_width(&self, width: f64) -> f64 {
        let content = (width - 2.0 * metrics::CARD_HORIZONTAL_PADDING).max(0.0);
        self.minimum_row_height.get().max(self.row.height_for_width(content) + metrics::CARD_VERTICAL_PADDING)
    }

    fn details_height(&self, width: f64) -> f64 {
        let unfolded = self.unfolded.get();
        let Some(details) = self.details.borrow().clone() else {
            return 0.0;
        };
        if unfolded <= 0.0 {
            return 0.0;
        }
        details.height_for_width(width - 2.0 * metrics::CARD_HORIZONTAL_PADDING) * unfolded
    }

    fn neighbours(&self) -> Neighbours {
        let mut result = Neighbours { first: true, last: true, previous: None, next: None };
        let view = self.view.borrow().clone();
        if let Some((view, index)) = view {
            if let (Some(view), true) = (view.upgrade(), index >= 0) {
                let count = view.row_count() as i32;
                result.first = index == 0;
                result.last = index >= count - 1;
                if !result.first {
                    result.previous = view.item_for_row((index - 1) as usize).and_then(|item| downcast::<ListRow>(&item));
                }
                if !result.last {
                    result.next = view.item_for_row((index + 1) as usize).and_then(|item| downcast::<ListRow>(&item));
                }
                return result;
            }
        }
        result.first = !self.content_above.get();
        let Some(parent) = self.core.parent() else {
            return result;
        };
        let mut seen = false;
        for child in parent.core().children() {
            let Some(row) = downcast::<ListRow>(&child) else { continue };
            if !row.core.is_visible() {
                continue;
            }
            if std::ptr::eq(Rc::as_ptr(&row), self) {
                seen = true;
                continue;
            }
            if !seen {
                result.first = false;
                result.previous = Some(row);
            } else {
                result.last = false;
                result.next = Some(row);
                break;
            }
        }
        result
    }

    fn set_pressed(&self, pressed: bool) {
        if pressed == self.pressed.get() {
            return;
        }
        self.pressed.set(pressed);
        self.core.request_paint();
        // The separator above belongs to the previous row.
        if let Some(previous) = self.neighbours().previous {
            previous.core.request_paint();
        }
    }

    fn clicked(&self) {
        let handler = self.on_clicked.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }
}

impl View for ListRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let row = self.row.size_hint();
        SizeF::new(
            row.width + 2.0 * metrics::CARD_HORIZONTAL_PADDING,
            self.minimum_row_height.get().max(row.height + metrics::CARD_VERTICAL_PADDING),
        )
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.row_height_for_width(width) + self.details_height(width)
    }

    fn accepts_pointer(&self) -> bool {
        self.interactive.get() || matches!(self.kind, Kind::TextField(_))
    }

    fn accepts_focus(&self) -> bool {
        self.interactive.get()
    }

    fn layout(&self) {
        let hook = self.layout_hook.borrow().clone();
        if let Some(hook) = hook {
            hook();
        }
        match &self.kind {
            Kind::Info(value) => {
                // Long values such as a processor name would otherwise squeeze the label out.
                value.set_color(Some(ColorRecipe::from(Theme::with(|theme| theme.disabled_text))));
                let cap = (self.core.geometry().width * 0.65).round();
                if value.core().layout_hints().maximum_width != cap {
                    value.core().set_layout_hints(LayoutHints { maximum_width: cap, ..LayoutHints::default() });
                }
            }
            Kind::Navigation(value) => {
                value.set_color(Some(ColorRecipe::from(Theme::with(|theme| theme.disabled_text))));
                let cap = self.core.geometry().width / 2.0;
                if value.core().layout_hints().maximum_width != cap {
                    value.core().set_layout_hints(LayoutHints { maximum_width: cap, ..LayoutHints::default() });
                }
            }
            _ => {}
        }
        // The last item's right margin, when it reaches past the content edge
        // so its drawing ends where a switch does.
        let children = self.row.core().children();
        if let Some(last) = children.iter().rev().find(|child| child.core().is_visible()) {
            let overhang = self
                .trailing
                .borrow()
                .iter()
                .find(|(view, _)| view.upgrade().is_some_and(|view| Rc::ptr_eq(&view, last)))
                .map(|(_, overhang)| *overhang);
            if let Some(overhang) = overhang {
                let mut hints = last.core().layout_hints();
                if hints.margins.right != -overhang {
                    hints.margins.right = -overhang;
                    last.core().set_layout_hints(hints);
                }
            }
        }
        // On top of the label's own fade while disabled.
        let (text, disabled) = Theme::with(|theme| (theme.text, theme.disabled_text));
        self.label.set_color(Some(ColorRecipe::from(if self.core.is_enabled() { text } else { disabled })));
        let width = self.core.geometry().width;
        let row_height = self.row_height_for_width(width);
        let content_width = (width - 2.0 * metrics::CARD_HORIZONTAL_PADDING).max(0.0);
        self.row.core().set_geometry(RectF::new(metrics::CARD_HORIZONTAL_PADDING, 0.0, content_width, row_height));
        if let Some(clip) = self.details_clip.borrow().as_ref() {
            clip.core.set_visible(self.unfolded.get() > 0.0);
            clip.core.set_geometry(RectF::new(
                metrics::CARD_HORIZONTAL_PADDING,
                row_height,
                content_width,
                self.details_height(width),
            ));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let big_radius = Theme::with(|theme| theme.big_radius);
        let around = self.neighbours();
        let width = self.core.geometry().width;
        let row_height = self.row.core().geometry().height;
        let unfolded = self.details_clip.borrow().as_ref().map_or(0.0, |clip| clip.core.geometry().height);

        // One shape only: overlapping translucent pieces would darken where they
        // meet. Corners that meet a neighbouring row, or the row's own unfolded
        // details, are pushed outside the clip.
        if self.is_highlighted() {
            let radius = big_radius;
            let top = if around.first { 0.0 } else { -radius };
            let bottom = if around.last && !self.expanded.get() { row_height } else { row_height + radius };
            painter.save();
            painter.clip(RectF::new(0.0, 0.0, width, row_height));
            painter.draw_rounded_rect(
                RectF::new(0.0, top, width, bottom - top),
                RoundedShape::new(radius, 0.0, theme_corners()),
                color(ROW_HIGHLIGHT),
                0.0,
                Color::TRANSPARENT,
            );
            painter.restore();
        }

        // A highlight hides the separators it touches, as the translucent fill
        // would otherwise show them through.
        if self.separator_visible.get()
            && !around.last
            && !(self.is_highlighted() && unfolded == 0.0)
            && !around.next.as_ref().is_some_and(|next| next.is_highlighted())
        {
            let height = self.core.geometry().height;
            // One device pixel at any scale.
            let pixel = 1.0 / painter.scale();
            painter.draw_rounded_rect(
                RectF::new(metrics::CARD_HORIZONTAL_PADDING, height - pixel, width - 2.0 * metrics::CARD_HORIZONTAL_PADDING, pixel),
                RoundedShape::new(0.0, 0.0, theme_corners()),
                color(ColorId::SEPARATOR),
                0.0,
                Color::TRANSPARENT,
            );
        }
    }

    fn enabled_changed(&self) {
        self.core.request_layout();
    }

    fn hover_changed(&self) {
        let handler = self.on_hovered_changed.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if let Kind::TextField(field) = &self.kind {
            if event.button == MouseButton::Left && field.core().is_visible() {
                field.core().set_focus(FocusReason::Mouse);
            }
            return;
        }
        if event.button != MouseButton::Left || event.position.y >= self.row.core().geometry().height {
            return;
        }
        self.set_pressed(true);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if matches!(self.kind, Kind::TextField(_)) || !self.pressed.get() {
            return;
        }
        self.set_pressed(false);
        let area = RectF::new(0.0, 0.0, self.core.geometry().width, self.row.core().geometry().height);
        if area.contains(event.position) {
            self.core.set_focus(FocusReason::Mouse);
            self.clicked();
        }
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        if !self.interactive.get() {
            return false;
        }
        if event.key == keys::SPACE || event.key == keys::RETURN || event.key == keys::KEYPAD_ENTER {
            self.clicked();
            return true;
        }
        false
    }
}

/// A switch with `right padding: 0` at the end of a row: its 8 px left
/// padding, then the indicator flush with the content edge.
pub fn set_trailing_switch_padding(toggle: &Switch) {
    toggle.set_padding(Margins::new(8.0, 0.0, 0.0, 0.0));
}

/// One of the toolkit's glyphs at the end of a row.
pub struct TrailingIcon {
    core: ViewCore,
    icon: Rc<Icon>,
    size: f64,
    overhang: f64,
}

impl TrailingIcon {
    pub fn new(name: &str, size: f64) -> Rc<TrailingIcon> {
        let icon = Icon::new(name, size);
        let view = danphe_ui::new_view(|core| TrailingIcon {
            core,
            icon: icon.clone(),
            size,
            overhang: -metrics::trailing_glyph_margin(name, size, 0.0),
        });
        view.core.add_child(icon);
        view
    }

    pub fn icon(&self) -> &Rc<Icon> {
        &self.icon
    }

    /// For [`ListRow::add_content_with_overhang`].
    pub fn overhang(&self) -> f64 {
        self.overhang
    }
}

impl View for TrailingIcon {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size, self.size)
    }

    fn layout(&self) {
        self.icon.core().set_geometry(RectF::new(0.0, (self.core.geometry().height - self.size) / 2.0, self.size, self.size));
    }
}


