// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Layouts that lay their children out in a row, a column or a grid:
//! implicit sizes are rounded up to whole pixels, positions are rounded,
//! and filling children share the space beyond their preferred sizes in
//! proportion to them. A child's [`LayoutHints`] give its preferred,
//! minimum and maximum sizes, `fill_width` and `fill_height`, the alignment
//! per axis (left and vertically centred by default) and margins.
//!
//! A nested layout fills, between the minimum and maximum its children take
//! unless its hints set them. Hidden children take no space.
//!
//! [`CellLayout`] is the view; a view of its own that lays its children out
//! this way holds a [`CellLayoutCore`] and returns it from
//! [`View::as_cell_layout`].

use std::cell::Cell;
use std::rc::Rc;

use crate::geometry::{Margins, RectF, SizeF};
use crate::view::{Alignment, LayoutHints, View, ViewCore, new_view};

/// Rounding as the layouts do it.
pub mod rounding {
    /// Rounds halves away from zero.
    pub fn half_away_from_zero(value: f64) -> f64 {
        if value >= 0.0 { (value + 0.5).floor() } else { (value - 0.5).ceil() }
    }

    /// Where centring anchors put an item of the extent in a parent of the
    /// extent: half the parent rounded less half the item rounded, halves
    /// away from zero.
    pub fn centered_start(parent_extent: f64, item_extent: f64) -> f64 {
        half_away_from_zero(parent_extent / 2.0) - half_away_from_zero(item_extent / 2.0)
    }
}

use rounding::half_away_from_zero as round_half_away;

const FLT_MAX: f64 = f32::MAX as f64;
const ITEM_SIZE_MAX: f64 = (1u32 << 24) as f64;

// std::clamp: the low bound when below it, else the high one when above it.
fn clamp(value: f64, low: f64, high: f64) -> f64 {
    if value < low {
        low
    } else if high < value {
        high
    } else {
        value
    }
}

/// What a row or column can take.
#[derive(Copy, Clone, Debug)]
struct Box {
    minimum: f64,
    preferred: f64,
    maximum: f64,
}

impl Default for Box {
    fn default() -> Self {
        Box { minimum: 0.0, preferred: 0.0, maximum: FLT_MAX }
    }
}

impl Box {
    // The tightest of both, for items sharing a row or column.
    fn combine(&mut self, other: &Box) {
        self.minimum = self.minimum.max(other.minimum);
        let max_max = if self.maximum == FLT_MAX && other.maximum != FLT_MAX {
            other.maximum
        } else if other.maximum == FLT_MAX && self.maximum != FLT_MAX {
            self.maximum
        } else {
            self.maximum.max(other.maximum)
        };
        self.maximum = self.minimum.max(max_max);
        self.preferred = clamp(self.preferred.max(other.preferred), self.minimum, self.maximum);
    }
}

/// A layout's minimum, preferred and maximum on one axis, its padding
/// included.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Extent {
    pub minimum: f64,
    pub preferred: f64,
    pub maximum: f64,
}

// The boxes and their spacing summed.
fn total_box(boxes: &[Box], spacing: f64) -> Box {
    let mut total = Box { minimum: 0.0, preferred: 0.0, maximum: 0.0 };
    for (i, item) in boxes.iter().enumerate() {
        let gap = if i == 0 { 0.0 } else { spacing };
        total.minimum += item.minimum + gap;
        total.preferred += item.preferred + gap;
        total.maximum += item.maximum + gap;
    }
    total
}

fn growth_factor_below_preferred_size(desired: f64, sum_available: f64, sum_desired: f64) -> f64 {
    desired * (sum_available / sum_desired).powf(desired / sum_desired)
}

// Positions and sizes of rows or columns sharing the target size, one cell
// per item, without spans, and stretch factors left unset.
fn calculate_geometries(boxes: &[Box], spacing: f64, target_size: f64) -> (Vec<f64>, Vec<f64>) {
    let n = boxes.len();
    let mut positions = vec![0.0; n];
    let mut sizes = vec![0.0; n];
    if n == 0 {
        return (positions, sizes);
    }

    let total = total_box(boxes, spacing);
    let target_size = total.minimum.max(target_size);
    let steal_box = |which: u8, positions: &mut Vec<f64>, sizes: &mut Vec<f64>| {
        let mut offset = 0.0;
        for i in 0..n {
            if i > 0 {
                offset += spacing;
            }
            positions[i] = offset;
            sizes[i] = match which {
                0 => boxes[i].minimum,
                1 => boxes[i].preferred,
                _ => boxes[i].maximum,
            };
            offset += sizes[i];
        }
    };

    let mut new_sizes = vec![0.0; n];
    let mut factors = vec![0.0; n];
    let mut sum_factors = 0.0;
    let sum_available;

    if target_size < total.preferred {
        steal_box(0, &mut positions, &mut sizes);
        sum_available = target_size - total.minimum;
        if sum_available > 0.0 {
            let sum_desired = total.preferred.min(ITEM_SIZE_MAX) - total.minimum;
            for i in 0..n {
                let desired = boxes[i].preferred.min(ITEM_SIZE_MAX) - boxes[i].minimum;
                factors[i] = growth_factor_below_preferred_size(desired, sum_available, sum_desired);
                sum_factors += factors[i];
            }
            for i in 0..n {
                new_sizes[i] =
                    sizes[i] + if sum_factors > 0.0 { sum_available * factors[i] / sum_factors } else { 0.0 };
            }
        }
    } else {
        let larger_than_maximum = target_size > total.maximum;
        if larger_than_maximum {
            steal_box(2, &mut positions, &mut sizes);
            sum_available = target_size - total.maximum;
        } else {
            steal_box(1, &mut positions, &mut sizes);
            sum_available = target_size - total.preferred;
        }

        if sum_available > 0.0 {
            let mut sum_current_available = sum_available;
            let mut something_has_a_maximum_size = false;
            for i in 0..n {
                // Past every maximum the cells still grow, up to the rows'
                // own maximum, which nothing sets; their items stay put.
                let box_size = if larger_than_maximum { boxes[i].maximum } else { boxes[i].preferred };
                let desired = (if larger_than_maximum { FLT_MAX } else { boxes[i].maximum }) - box_size;
                if desired == 0.0 {
                    new_sizes[i] = sizes[i];
                    factors[i] = 0.0;
                } else {
                    // Without stretch factors, growth follows the current size.
                    factors[i] = if sizes[i] == 0.0 { 1.0 } else { sizes[i] };
                    sum_factors += factors[i];
                    if desired < sum_current_available {
                        something_has_a_maximum_size = true;
                    }
                    new_sizes[i] = -1.0;
                }
            }

            let mut keep_going = something_has_a_maximum_size;
            while keep_going {
                keep_going = false;
                for i in 0..n {
                    if new_sizes[i] >= 0.0 {
                        continue;
                    }
                    let max_box_size = boxes[i]
                        .minimum
                        .max((if larger_than_maximum { FLT_MAX } else { boxes[i].maximum }).floor());
                    let avail = sum_current_available * factors[i] / sum_factors;
                    if sizes[i] + avail >= max_box_size {
                        new_sizes[i] = max_box_size;
                        sum_current_available -= max_box_size - sizes[i];
                        sum_factors -= factors[i];
                        keep_going = sum_current_available > 0.0;
                        if !keep_going {
                            break;
                        }
                    }
                }
            }
            for i in 0..n {
                if new_sizes[i] < 0.0 {
                    new_sizes[i] = sizes[i]
                        + if sum_factors == 0.0 { 0.0 } else { sum_current_available * factors[i] / sum_factors };
                }
            }
        }
    }

    if sum_available > 0.0 {
        let mut offset = 0.0;
        for i in 0..n {
            let delta = new_sizes[i] - sizes[i];
            positions[i] += offset;
            sizes[i] += delta;
            offset += delta;
        }
    }

    // Positions and sizes snapped to whole pixels.
    for i in 0..n {
        let old = positions[i];
        positions[i] = round_half_away(old);
        let delta = positions[i] - old;
        sizes[i] -= delta;
        if i > 0 {
            sizes[i - 1] += delta;
        }
    }
    sizes[n - 1] = target_size - positions[n - 1];
    for i in 0..n {
        sizes[i] = boxes[i].minimum.max(round_half_away(sizes[i]));
    }
    (positions, sizes)
}

// A padded layout stands for the item it is anchored in, not a layout.
fn nested_layout(view: &dyn View) -> Option<&CellLayoutCore> {
    view.as_cell_layout().filter(|layout| layout.padding() == Margins::default())
}

// A nested layout fills unless told otherwise.
fn fills(hints: &LayoutHints, nested: bool, horizontal: bool) -> bool {
    (if horizontal { hints.fill_width } else { hints.fill_height }) || nested
}

// The item's box on one axis, its margins included; `constraint` is the
// width a height is measured for.
fn item_box(view: &dyn View, layout: Option<&CellLayoutCore>, horizontal: bool, constraint: f64) -> Box {
    let hints = view.core().layout_hints();
    let mut minimum = if horizontal { hints.minimum_width } else { hints.minimum_height };
    let mut preferred = if horizontal { hints.preferred_width } else { hints.preferred_height };
    let mut maximum = if horizontal { hints.maximum_width } else { hints.maximum_height };
    let margins = if horizontal { hints.margins.horizontal() } else { hints.margins.vertical() };
    let margins_across = if horizontal { 0.0 } else { hints.margins.horizontal() };

    // Normalized as far as set.
    if minimum >= 0.0 && maximum >= 0.0 && minimum > maximum {
        minimum = maximum;
    }
    if preferred >= 0.0 {
        if minimum >= 0.0 && preferred < minimum {
            preferred = minimum;
        }
        if maximum >= 0.0 && preferred > maximum {
            preferred = maximum;
        }
    }

    // A nested layout's implicit minimum and maximum are what its children
    // take.
    let mut extent = Extent::default();
    if let Some(layout) = layout {
        extent = if horizontal {
            layout.horizontal_extent(view.core())
        } else {
            layout.vertical_extent(view.core(), if constraint >= 0.0 { (constraint - margins_across).max(0.0) } else { -1.0 })
        };
    }
    if maximum < 0.0 {
        maximum = if layout.is_some() { extent.maximum } else { f64::INFINITY };
    }
    maximum = maximum.max(preferred).max(minimum);
    if minimum < 0.0 && layout.is_some() {
        minimum = extent.minimum;
    }
    minimum = minimum.max(0.0);
    if preferred >= 0.0 {
        minimum = minimum.min(preferred);
    }
    minimum = minimum.min(maximum);
    if preferred < 0.0 {
        let mut implicit = extent.preferred;
        if layout.is_none() {
            implicit = if horizontal {
                view.size_hint().width
            } else {
                view.height_for_width(if constraint >= 0.0 {
                    (constraint - margins_across).max(0.0)
                } else {
                    view.size_hint().width
                })
            };
        }
        let fallback = if horizontal { hints.fallback_width } else { hints.fallback_height };
        preferred = if implicit > 0.0 { implicit.ceil() } else { fallback.max(0.0) };
    }
    preferred = clamp(preferred, minimum, maximum);

    let mut item = Box { minimum: minimum + margins, preferred: preferred + margins, maximum: maximum + margins };
    if !fills(&hints, layout.is_some(), horizontal) {
        item.minimum = item.preferred;
        item.maximum = item.preferred;
    }
    // An unset maximum stays infinite, which Box::combine keeps apart from
    // the FLT_MAX of an empty row.
    item.minimum = item.minimum.ceil();
    item
}

// The width an item of this horizontal box takes in its cell, its margins
// included: a filling item takes the cell up to its maximum.
fn item_width(hints: &LayoutHints, nested: bool, item: &Box, cell_width: f64) -> f64 {
    (if fills(hints, nested, true) { item.maximum } else { item.preferred }).min(cell_width)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Flow {
    Row,
    Column,
    Grid,
}

struct Cell_ {
    view: Rc<dyn View>,
    row: usize,
    column: usize,
}

#[derive(Default)]
struct Geometry {
    x: Vec<f64>,
    widths: Vec<f64>,
    y: Vec<f64>,
    heights: Vec<f64>,
    horizontal: Extent,
    vertical: Extent,
    // Per cell: the width and height its item takes, margins included.
    item_widths: Vec<f64>,
    item_heights: Vec<f64>,
}

/// The cell layout's rules and settings, for a view that lays out its
/// children by them.
pub struct CellLayoutCore {
    flow: Flow,
    columns: Cell<i32>,
    row_spacing: Cell<f64>,
    column_spacing: Cell<f64>,
    padding: Cell<Margins>,
}

impl CellLayoutCore {
    /// 5 between children by default; `columns` counts for a grid, and
    /// below 1 keeps it in one row.
    pub fn new(flow: Flow, columns: i32) -> CellLayoutCore {
        CellLayoutCore {
            flow,
            columns: Cell::new(columns),
            row_spacing: Cell::new(5.0),
            column_spacing: Cell::new(5.0),
            padding: Cell::new(Margins::default()),
        }
    }

    pub fn flow(&self) -> Flow {
        self.flow
    }

    pub fn set_spacing(&self, view: &ViewCore, spacing: f64) {
        if spacing == self.row_spacing.get() && spacing == self.column_spacing.get() {
            return;
        }
        self.row_spacing.set(spacing);
        self.column_spacing.set(spacing);
        view.request_layout();
    }

    pub fn set_row_spacing(&self, view: &ViewCore, spacing: f64) {
        if self.row_spacing.replace(spacing) != spacing {
            view.request_layout();
        }
    }

    pub fn set_column_spacing(&self, view: &ViewCore, spacing: f64) {
        if self.column_spacing.replace(spacing) != spacing {
            view.request_layout();
        }
    }

    /// Children lay out in the rect less the padding, as a layout anchored
    /// with margins in a padded item: inside another layout a padded one is
    /// that item, filling only as its hints say.
    pub fn set_padding(&self, view: &ViewCore, padding: Margins) {
        if self.padding.replace(padding) != padding {
            view.request_layout();
        }
    }

    pub fn padding(&self) -> Margins {
        self.padding.get()
    }

    pub fn set_columns(&self, view: &ViewCore, columns: i32) {
        if self.columns.replace(columns) != columns {
            view.request_layout();
        }
    }

    fn cells(&self, view: &ViewCore) -> Vec<Cell_> {
        let columns = self.columns.get();
        let mut cells = Vec::new();
        let mut index = 0usize;
        for child in view.children() {
            if !child.core().is_visible() {
                continue;
            }
            let (row, column) = match self.flow {
                Flow::Row => (0, index),
                Flow::Column => (index, 0),
                Flow::Grid if columns > 0 => (index / columns as usize, index % columns as usize),
                Flow::Grid => (0, index),
            };
            cells.push(Cell_ { view: child, row, column });
            index += 1;
        }
        cells
    }

    // Columns and rows for the size inside the padding; negative lengths
    // measure preferred. Without `place`, only the extents and the column
    // widths are filled in.
    fn solve(&self, cells: &[Cell_], width: f64, height: f64, place: bool) -> Geometry {
        let padding = self.padding.get();
        let mut geometry = Geometry::default();
        let mut rows = 0;
        let mut columns = 0;
        for cell in cells {
            rows = rows.max(cell.row + 1);
            columns = columns.max(cell.column + 1);
        }

        // Columns first; heights are measured at the column widths.
        let mut item_boxes = Vec::with_capacity(cells.len());
        let mut column_boxes = vec![Box::default(); columns];
        for cell in cells {
            let item = item_box(&*cell.view, nested_layout(&*cell.view), true, -1.0);
            column_boxes[cell.column].combine(&item);
            item_boxes.push(item);
        }
        let horizontal = total_box(&column_boxes, self.column_spacing.get());
        geometry.horizontal = Extent {
            minimum: horizontal.minimum + padding.horizontal(),
            preferred: horizontal.preferred + padding.horizontal(),
            maximum: horizontal.maximum + padding.horizontal(),
        };
        (geometry.x, geometry.widths) = calculate_geometries(
            &column_boxes,
            self.column_spacing.get(),
            if width < 0.0 { horizontal.preferred } else { width },
        );

        let mut row_boxes = vec![Box::default(); rows];
        if place {
            geometry.item_widths = vec![0.0; cells.len()];
            geometry.item_heights = vec![0.0; cells.len()];
        }
        for (i, cell) in cells.iter().enumerate() {
            let nested = nested_layout(&*cell.view);
            let hints = cell.view.core().layout_hints();
            let width = item_width(&hints, nested.is_some(), &item_boxes[i], geometry.widths[cell.column]);
            let item = item_box(&*cell.view, nested, false, width);
            row_boxes[cell.row].combine(&item);
            if place {
                geometry.item_widths[i] = width;
                geometry.item_heights[i] =
                    if fills(&hints, nested.is_some(), false) { item.maximum } else { item.preferred };
            }
        }
        let vertical = total_box(&row_boxes, self.row_spacing.get());
        geometry.vertical = Extent {
            minimum: vertical.minimum + padding.vertical(),
            preferred: vertical.preferred + padding.vertical(),
            maximum: vertical.maximum + padding.vertical(),
        };
        if place {
            (geometry.y, geometry.heights) = calculate_geometries(
                &row_boxes,
                self.row_spacing.get(),
                if height < 0.0 { vertical.preferred } else { height },
            );
        }
        geometry
    }

    pub fn horizontal_extent(&self, view: &ViewCore) -> Extent {
        let cells = self.cells(view);
        if cells.is_empty() {
            let padding = self.padding.get().horizontal();
            return Extent { minimum: padding, preferred: padding, maximum: padding };
        }
        self.solve(&cells, -1.0, -1.0, false).horizontal
    }

    /// Heights at the width; a negative width measures at the preferred
    /// one.
    pub fn vertical_extent(&self, view: &ViewCore, width: f64) -> Extent {
        let cells = self.cells(view);
        let padding = self.padding.get();
        if cells.is_empty() {
            return Extent { minimum: padding.vertical(), preferred: padding.vertical(), maximum: padding.vertical() };
        }
        let width = if width < 0.0 { -1.0 } else { (width - padding.horizontal()).max(0.0) };
        self.solve(&cells, width, -1.0, false).vertical
    }

    /// The implicit size: the children's preferred total.
    pub fn size_hint(&self, view: &ViewCore) -> SizeF {
        SizeF::new(self.horizontal_extent(view).preferred, self.vertical_extent(view, -1.0).preferred)
    }

    pub fn height_for_width(&self, view: &ViewCore, width: f64) -> f64 {
        self.vertical_extent(view, width).preferred
    }

    /// Places the view's children in its rect.
    pub fn layout(&self, view: &ViewCore) {
        let cells = self.cells(view);
        if cells.is_empty() {
            return;
        }
        let padding = self.padding.get();
        let bounds = view.local_rect();
        let geometry = self.solve(
            &cells,
            (bounds.width - padding.horizontal()).max(0.0),
            (bounds.height - padding.vertical()).max(0.0),
            true,
        );

        for (i, cell) in cells.iter().enumerate() {
            let hints = cell.view.core().layout_hints();
            let cell_x = geometry.x[cell.column];
            let cell_y = geometry.y[cell.row];
            let cell_width = geometry.widths[cell.column];
            let cell_height = geometry.heights[cell.row];

            // A filling item takes its cell up to its maximum, another its
            // preferred size.
            let width = geometry.item_widths[i];
            let height = geometry.item_heights[i].min(cell_height);

            let mut x = cell_x;
            let mut y = cell_y;
            match hints.horizontal_alignment {
                Alignment::Center => x += (cell_width - width) / 2.0,
                Alignment::End => x += cell_width - width,
                _ => {}
            }
            match hints.vertical_alignment {
                Alignment::Start => {}
                Alignment::End => y += cell_height - height,
                _ => y += (cell_height - height) / 2.0,
            }
            // Cell positions round, then the item's margins come off; the
            // padding is the anchors' margins, not rounded.
            x = round_half_away(x) + padding.left;
            y = round_half_away(y) + padding.top;
            cell.view.core().set_geometry(RectF::new(
                x + hints.margins.left,
                y + hints.margins.top,
                (width - hints.margins.horizontal()).max(0.0),
                (height - hints.margins.vertical()).max(0.0),
            ));
        }
    }
}

/// A row, a column or a grid of children, laid out by [`CellLayoutCore`].
pub struct CellLayout {
    core: ViewCore,
    layout: CellLayoutCore,
}

impl CellLayout {
    pub fn new(flow: Flow, columns: i32) -> Rc<CellLayout> {
        new_view(|core| CellLayout { core, layout: CellLayoutCore::new(flow, columns) })
    }

    /// Children side by side.
    pub fn row() -> Rc<CellLayout> {
        CellLayout::new(Flow::Row, -1)
    }

    /// Children one under another.
    pub fn column() -> Rc<CellLayout> {
        CellLayout::new(Flow::Column, 1)
    }

    /// Children left to right, a new row after every `columns` of them;
    /// below 1 keeps them in one row.
    pub fn grid(columns: i32) -> Rc<CellLayout> {
        CellLayout::new(Flow::Grid, columns)
    }

    pub fn set_spacing(&self, spacing: f64) {
        self.layout.set_spacing(&self.core, spacing);
    }

    pub fn set_row_spacing(&self, spacing: f64) {
        self.layout.set_row_spacing(&self.core, spacing);
    }

    pub fn set_column_spacing(&self, spacing: f64) {
        self.layout.set_column_spacing(&self.core, spacing);
    }

    pub fn set_padding(&self, padding: Margins) {
        self.layout.set_padding(&self.core, padding);
    }

    pub fn padding(&self) -> Margins {
        self.layout.padding()
    }

    /// For a grid.
    pub fn set_columns(&self, columns: i32) {
        self.layout.set_columns(&self.core, columns);
    }

    pub fn horizontal_extent(&self) -> Extent {
        self.layout.horizontal_extent(&self.core)
    }

    pub fn vertical_extent(&self, width: f64) -> Extent {
        self.layout.vertical_extent(&self.core, width)
    }
}

impl View for CellLayout {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.layout.size_hint(&self.core)
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.layout.height_for_width(&self.core, width)
    }

    fn layout(&self) {
        self.layout.layout(&self.core);
    }

    fn as_cell_layout(&self) -> Option<&CellLayoutCore> {
        Some(&self.layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::ViewRc;

    struct Fixed {
        core: ViewCore,
        size: SizeF,
    }

    impl View for Fixed {
        fn core(&self) -> &ViewCore {
            &self.core
        }

        fn size_hint(&self) -> SizeF {
            self.size
        }
    }

    fn fixed(width: f64, height: f64) -> Rc<Fixed> {
        new_view(|core| Fixed { core, size: SizeF::new(width, height) })
    }

    fn lay_out(view: &Rc<dyn View>, size: SizeF) {
        view.core().set_geometry(RectF::from_size(size));
        crate::view::layout_tree(view);
    }

    #[test]
    fn rounds_half_away_from_zero() {
        assert_eq!(rounding::half_away_from_zero(2.5), 3.0);
        assert_eq!(rounding::half_away_from_zero(-2.5), -3.0);
        assert_eq!(rounding::half_away_from_zero(2.49), 2.0);
        assert_eq!(rounding::centered_start(101.0, 20.0), 41.0);
    }

    #[test]
    fn a_column_fills_its_width_and_stacks_with_spacing() {
        let column = CellLayout::column();
        column.set_padding(Margins::all(16.0));
        column.set_spacing(16.0);
        let (a, b) = (fixed(120.4, 20.2), fixed(60.0, 35.0));
        a.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        column.core().add_child(a.as_view());
        column.core().add_child(b.as_view());
        // Implicit sizes round up.
        assert_eq!(column.size_hint(), SizeF::new(121.0 + 32.0, 21.0 + 16.0 + 35.0 + 32.0));
        lay_out(&column.as_view(), SizeF::new(420.0, 104.0));
        assert_eq!(a.core().geometry(), RectF::new(16.0, 16.0, 388.0, 21.0));
        // Not filling: its preferred width, at the left, centred vertically
        // in its row.
        assert_eq!(b.core().geometry(), RectF::new(16.0, 53.0, 60.0, 35.0));
    }

    #[test]
    fn a_nested_row_fills_and_aligns_its_buttons_at_the_end() {
        let column = CellLayout::column();
        let row = CellLayout::row();
        row.set_spacing(8.0);
        row.core().set_layout_hints(LayoutHints { horizontal_alignment: Alignment::End, ..LayoutHints::default() });
        let (cancel, ok) = (fixed(64.0, 32.0), fixed(112.0, 32.0));
        row.core().add_child(cancel.as_view());
        row.core().add_child(ok.as_view());
        column.core().add_child(row.as_view());
        let wide = fixed(300.0, 10.0);
        wide.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        column.core().add_child(wide.as_view());
        assert_eq!(row.horizontal_extent(), Extent { minimum: 184.0, preferred: 184.0, maximum: 184.0 });
        lay_out(&column.as_view(), SizeF::new(388.0, 47.0));
        // The row takes its children's width at most, against the end.
        assert_eq!(row.core().geometry(), RectF::new(204.0, 0.0, 184.0, 32.0));
        assert_eq!(cancel.core().geometry(), RectF::new(0.0, 0.0, 64.0, 32.0));
        assert_eq!(ok.core().geometry(), RectF::new(72.0, 0.0, 112.0, 32.0));
    }

    #[test]
    fn shrinks_filling_items_below_their_preferred_size() {
        let row = CellLayout::row();
        row.set_spacing(0.0);
        let (a, b) = (fixed(200.0, 10.0), fixed(100.0, 10.0));
        for view in [&a, &b] {
            view.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
            row.core().add_child(view.as_view());
        }
        lay_out(&row.as_view(), SizeF::new(150.0, 10.0));
        let (ga, gb) = (a.core().geometry(), b.core().geometry());
        assert_eq!(ga.x, 0.0);
        assert_eq!(ga.width + gb.width, 150.0);
        assert!(ga.width > gb.width);
        assert_eq!(gb.x, ga.width);
    }
}
