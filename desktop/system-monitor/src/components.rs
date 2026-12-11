// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The pieces the pages are made of: plates, read-only rows in cards, the
//! labels over cards, and how text sits on the device pixel grid.

use std::cell::Cell;
use std::rc::Rc;

use danphe_ui::cell_layout::CellLayout;
use danphe_ui::colors::{ColorId, color};
use danphe_ui::geometry::RectF;
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::text::{Elide, TextAlignment};
use danphe_ui::view::{LayoutHints, ViewCore, ViewRc, downcast};
use danphe_ui::{Color, Label, Painter, SizeF, Theme, View, new_view};

const INSET: f64 = 16.0;
const SPACING: f64 = 12.0;

/// Point sizes in logical pixels.
pub fn points(size: f64) -> f64 {
    size * 4.0 / 3.0
}

/// The colour laid over the base, by the overlay's alpha; the base's alpha.
pub fn tint(base: Color, overlay: Color) -> Color {
    let alpha = f64::from(overlay.a) / 255.0;
    let mix = |from: u8, to: u8| (f64::from(from) + (f64::from(to) - f64::from(from)) * alpha).round() as u8;
    Color::new(mix(base.r, overlay.r), mix(base.g, overlay.g), mix(base.b, overlay.b), base.a)
}

/// A label of the point size (0 keeps the theme's) and weight.
pub fn make_label(text: &str, point_size: f64, weight: i32) -> Rc<Label> {
    let label = Label::new(text);
    if point_size > 0.0 {
        label.set_font_size(points(point_size));
    }
    label.set_weight(weight);
    label.set_color(None);
    label
}

/// A label added to the parent, as [`make_label`] makes it.
pub fn add_label(parent: &ViewCore, text: &str, point_size: f64, weight: i32, color: Option<Color>) -> Rc<Label> {
    let label = make_label(text, point_size, weight);
    label.set_color(color.map(Into::into));
    parent.add_child(label.as_view());
    label
}

/// The fill hints alone.
pub fn fill_width() -> LayoutHints {
    LayoutHints { fill_width: true, ..LayoutHints::default() }
}

/// What a text's place on its line is measured by, in logical pixels at
/// the label's scale.
#[derive(Copy, Clone, Debug, Default)]
pub struct TextMetrics {
    /// The top of the line to the baseline.
    pub ascent: f64,
    pub line_height: f64,
    /// The height of the capitals.
    pub cap_height: f64,
}

pub fn text_metrics(label: &Label) -> TextMetrics {
    // The size hint brings the label to its window's scale first.
    let line_height = label.size_hint().height;
    let size = label.core().geometry().size();
    label.with(|block| TextMetrics { ascent: block.baseline_offset(size), line_height, cap_height: block.cap_height() })
}

/// A logical length on the device pixel grid of the view's window.
pub fn snap_to_device(view: &ViewCore, value: f64) -> f64 {
    let scale = view.window().map_or(1.0, |window| window.scale());
    (value * scale).round() / scale
}

/// A rounded plate's look: its radius, colour (the theme's second
/// background unless set) and corners (the theme's unless set).
pub struct PlateStyle {
    radius: Cell<f64>,
    color: Cell<Option<Color>>,
    continuous: Cell<Option<bool>>,
}

impl PlateStyle {
    pub fn new(radius: f64) -> PlateStyle {
        PlateStyle { radius: Cell::new(radius), color: Cell::new(None), continuous: Cell::new(None) }
    }

    fn corners(&self) -> Corners {
        let continuous = self.continuous.get().unwrap_or_else(|| Theme::with(|theme| theme.continuous_corners));
        if continuous { Corners::Continuous } else { Corners::Circular }
    }

    pub fn paint(&self, painter: &mut Painter, rect: RectF) {
        let fill = self.color.get().unwrap_or_else(|| Theme::with(|theme| theme.second_background));
        painter.draw_rounded_rect(rect, RoundedShape::new(self.radius.get(), 0.0, self.corners()), fill, 0.0, Color::TRANSPARENT);
    }
}

/// A rounded plate in a colour.
pub struct Plate {
    core: ViewCore,
    pub style: PlateStyle,
}

impl Plate {
    pub fn new(radius: f64) -> Rc<Plate> {
        new_view(|core| Plate { core, style: PlateStyle::new(radius) })
    }

    pub fn set_radius(&self, radius: f64) {
        self.style.radius.set(radius);
        self.core.request_paint();
    }

    pub fn set_color(&self, color: Option<Color>) {
        self.style.color.set(color);
        self.core.request_paint();
    }

    pub fn set_continuous_corners(&self, continuous: Option<bool>) {
        self.style.continuous.set(continuous);
        self.core.request_paint();
    }
}

impl View for Plate {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        self.style.paint(painter, self.core.local_rect());
    }
}

/// One device pixel at any scale, across the bottom of its rect.
pub fn paint_separator(painter: &mut Painter, x: f64, bottom: f64, width: f64) {
    let height = 1.0 / painter.scale();
    painter.draw_rounded_rect(
        RectF::new(x, bottom - height, width, height),
        RoundedShape::new(0.0, 0.0, danphe_ui::painter::theme_corners()),
        color(ColorId::SEPARATOR),
        0.0,
        Color::TRANSPARENT,
    );
}

/// One read-only row of a ListCard: the label, then its value in
/// secondary text.
pub struct InfoRow {
    core: ViewCore,
    row: Rc<CellLayout>,
    text: Rc<Label>,
    value: Rc<Label>,
    separator: Cell<bool>,
}

impl InfoRow {
    pub fn new(text: &str, value: &str) -> Rc<InfoRow> {
        let row = CellLayout::row();
        row.set_spacing(SPACING);
        let text = Label::new(text);
        let value = Label::new(value);
        text.core().set_layout_hints(fill_width());
        value.set_text_alignment(TextAlignment::Right);
        value.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        row.core().add_child(text.as_view());
        row.core().add_child(value.as_view());
        let info = new_view(|core| InfoRow { core, row: row.clone(), text, value, separator: Cell::new(false) });
        info.core.add_child(row.as_view());
        info
    }

    pub fn set_text(&self, text: &str) {
        if text == self.text.text() {
            return;
        }
        self.text.set_text(text);
        self.core.request_layout();
    }

    pub fn set_value(&self, value: &str) {
        if value == self.value.text() {
            return;
        }
        self.value.set_text(value);
        self.core.request_layout();
    }

    pub fn value(&self) -> String {
        self.value.text()
    }

    pub fn set_value_elide(&self, elide: Elide) {
        self.value.set_elide(elide);
    }

    /// Drawn below every visible row but the card's last.
    pub fn set_separator_visible(&self, visible: bool) {
        if self.separator.replace(visible) != visible {
            self.core.request_paint();
        }
    }
}

impl View for InfoRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, 44.0)
    }

    fn layout(&self) {
        // Long values such as a hardware address would otherwise squeeze
        // the label out.
        let width = self.core.geometry().width;
        self.value.core().set_layout_hints(LayoutHints { maximum_width: (width * 0.65).round(), ..LayoutHints::default() });
        self.value.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        self.row.core().set_geometry(self.core.local_rect().adjusted(INSET, 0.0, -INSET, 0.0));
    }

    fn paint(&self, painter: &mut Painter) {
        if self.separator.get() {
            let geometry = self.core.geometry();
            paint_separator(painter, INSET, geometry.height, geometry.width - 2.0 * INSET);
        }
    }
}

/// A card of InfoRows: no inner padding, the rows carry their own.
pub struct ListCard {
    core: ViewCore,
    style: PlateStyle,
}

impl ListCard {
    pub fn new() -> Rc<ListCard> {
        let radius = Theme::with(|theme| theme.big_radius);
        new_view(|core| ListCard { core, style: PlateStyle::new(radius) })
    }

    pub fn add_row(&self, text: &str, value: &str) -> Rc<InfoRow> {
        let row = InfoRow::new(text, value);
        self.core.add_child(row.as_view());
        self.update_separators();
        row
    }

    /// After rows were shown or hidden.
    pub fn update_separators(&self) {
        let mut last = None;
        for child in self.core.children() {
            let Some(row) = downcast::<InfoRow>(&child) else { continue };
            if !row.core.is_visible() {
                continue;
            }
            row.set_separator_visible(true);
            last = Some(row);
        }
        if let Some(last) = last {
            last.set_separator_visible(false);
        }
        self.core.request_layout();
    }

    fn child_height(child: &std::rc::Rc<dyn View>, width: f64) -> f64 {
        let preferred = child.core().layout_hints().preferred_height;
        if preferred >= 0.0 { preferred } else { child.height_for_width(width) }
    }
}

impl View for ListCard {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.core
            .children()
            .iter()
            .filter(|child| child.core().is_visible())
            .map(|child| ListCard::child_height(child, width))
            .sum()
    }

    fn layout(&self) {
        let mut y = 0.0;
        let width = self.core.geometry().width;
        for child in self.core.children() {
            if !child.core().is_visible() {
                continue;
            }
            let height = ListCard::child_height(&child, width);
            child.core().set_geometry(RectF::new(0.0, y, width, height));
            y += height;
        }
    }

    fn paint(&self, painter: &mut Painter) {
        self.style.paint(painter, self.core.local_rect());
    }
}

/// Names the card below it; padded to the card's text edge.
pub struct SectionLabel {
    core: ViewCore,
    label: Rc<Label>,
}

impl SectionLabel {
    pub fn new(text: &str) -> Rc<SectionLabel> {
        let label = Label::new(text);
        label.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        let section = new_view(|core| SectionLabel { core, label: label.clone() });
        section.core.add_child(label.as_view());
        section
    }

    pub fn set_text(&self, text: &str) {
        if text == self.label.text() {
            return;
        }
        self.label.set_text(text);
        self.core.request_layout();
    }

    pub fn text(&self) -> String {
        self.label.text()
    }

    pub fn set_elide(&self, elide: Elide) {
        self.label.set_elide(elide);
    }
}

impl View for SectionLabel {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let label = self.label.size_hint();
        SizeF::new(label.width + 2.0 * INSET, label.height)
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.label.size_hint().height
    }

    fn layout(&self) {
        self.label.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        self.label.core().set_geometry(self.core.local_rect().adjusted(INSET, 0.0, -INSET, 0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tint_mixes_by_the_overlay_alpha() {
        let base = Color::rgb(0xFFFFFF);
        assert_eq!(tint(base, Color::rgb(0x000000).with_alpha(0.06)), Color::rgb(0xF0F0F0));
        assert_eq!(tint(base, Color::TRANSPARENT), base);
        assert_eq!(tint(Color::new(10, 20, 30, 40), Color::rgb(0x000000)), Color::new(0, 0, 0, 40));
    }
}
