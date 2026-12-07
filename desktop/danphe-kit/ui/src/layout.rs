// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The plain layouts: [`BoxLayout`] lines its visible children up in one
//! direction ([`BoxLayout::column`], [`BoxLayout::row`]), and [`Grid`]
//! places them row by row in a fixed number of columns. Each only places
//! children in turn; [`crate::cell_layout`] has the layouts that round and
//! share space by preferred sizes.

use std::cell::Cell;
use std::rc::Rc;

use crate::geometry::{Margins, RectF, SizeF};
use crate::view::{Alignment, LayoutHints, View, ViewCore, new_view, preferred_size};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Direction {
    Horizontal,
    Vertical,
}

// Where a child of the given length starts in the given space.
fn aligned(alignment: Alignment, space: f64, length: f64) -> f64 {
    match alignment {
        Alignment::Center => (space - length) / 2.0,
        Alignment::End => space - length,
        _ => 0.0,
    }
}

struct Item {
    view: Rc<dyn View>,
    length: f64,
    cross_length: f64,
}

/// Lines up its visible children along one direction. Each gets its
/// preferred length; the space left over goes to the children that fill
/// that direction, by stretch. Across, a child fills or keeps its preferred
/// size, aligned.
pub struct BoxLayout {
    core: ViewCore,
    direction: Direction,
    spacing: Cell<f64>,
    margins: Cell<Margins>,
}

impl BoxLayout {
    pub fn new(direction: Direction) -> Rc<BoxLayout> {
        new_view(|core| BoxLayout { core, direction, spacing: Cell::new(0.0), margins: Cell::new(Margins::default()) })
    }

    /// Children one under another.
    pub fn column() -> Rc<BoxLayout> {
        BoxLayout::new(Direction::Vertical)
    }

    /// Children side by side.
    pub fn row() -> Rc<BoxLayout> {
        BoxLayout::new(Direction::Horizontal)
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    pub fn set_spacing(&self, spacing: f64) {
        if self.spacing.replace(spacing) != spacing {
            self.core.request_layout();
        }
    }

    pub fn spacing(&self) -> f64 {
        self.spacing.get()
    }

    pub fn set_margins(&self, margins: Margins) {
        if self.margins.replace(margins) != margins {
            self.core.request_layout();
        }
    }

    pub fn margins(&self) -> Margins {
        self.margins.get()
    }

    /// An empty child that fills the remaining space.
    pub fn add_stretch(&self, stretch: f64) -> Rc<dyn View> {
        let spacer: Rc<dyn View> = crate::view::Container::new();
        spacer.core().set_layout_hints(LayoutHints {
            fill_width: self.direction == Direction::Horizontal,
            fill_height: self.direction == Direction::Vertical,
            stretch,
            ..LayoutHints::default()
        });
        self.core.add_child(spacer.clone());
        spacer
    }

    fn cross_alignment(&self, view: &dyn View) -> Alignment {
        let alignment = view.core().layout_hints().alignment;
        if alignment != Alignment::Default {
            return alignment;
        }
        if self.direction == Direction::Vertical { Alignment::Start } else { Alignment::Center }
    }

    // Lengths along the layout before the leftover space is shared. A
    // negative width measures without a bound.
    fn measure(&self, width: f64) -> Vec<Item> {
        let margins = self.margins.get();
        let content_width = if width < 0.0 { -1.0 } else { (width - margins.horizontal()).max(0.0) };
        let mut items = Vec::new();
        for child in self.core.children() {
            if !child.core().is_visible() {
                continue;
            }
            let hints = child.core().layout_hints();
            let preferred = preferred_size(&*child);
            let mut item = Item { view: child.clone(), length: 0.0, cross_length: 0.0 };
            if self.direction == Direction::Vertical {
                let mut child_width = preferred.width;
                if content_width >= 0.0 {
                    child_width = if hints.fill_width { content_width } else { child_width.min(content_width) };
                }
                item.cross_length = child_width;
                item.length = if hints.preferred_height >= 0.0 {
                    hints.preferred_height
                } else {
                    child.height_for_width(child_width)
                };
            } else {
                item.length = preferred.width;
            }
            items.push(item);
        }
        items
    }

    fn distribute(&self, items: &mut [Item], available: f64) {
        if items.is_empty() {
            return;
        }
        let vertical = self.direction == Direction::Vertical;
        let mut used = self.spacing.get() * (items.len() - 1) as f64;
        let mut stretch = 0.0;
        for item in items.iter() {
            used += item.length;
            let hints = item.view.core().layout_hints();
            if if vertical { hints.fill_height } else { hints.fill_width } {
                stretch += hints.stretch;
            }
        }
        let leftover = available - used;
        if stretch <= 0.0 || leftover == 0.0 {
            return;
        }
        for item in items.iter_mut() {
            let hints = item.view.core().layout_hints();
            if if vertical { hints.fill_height } else { hints.fill_width } {
                item.length = (item.length + leftover * hints.stretch / stretch).max(0.0);
            }
        }
    }
}

impl View for BoxLayout {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let items = self.measure(-1.0);
        let spacing = self.spacing.get();
        let mut length = if items.is_empty() { 0.0 } else { spacing * (items.len() - 1) as f64 };
        let mut cross: f64 = 0.0;
        for item in &items {
            length += item.length;
            let item_cross = if self.direction == Direction::Vertical {
                item.cross_length
            } else {
                item.view.height_for_width(item.length)
            };
            cross = cross.max(item_cross);
        }
        let margins = self.margins.get();
        if self.direction == Direction::Vertical {
            SizeF::new(cross + margins.horizontal(), length + margins.vertical())
        } else {
            SizeF::new(length + margins.horizontal(), cross + margins.vertical())
        }
    }

    fn height_for_width(&self, width: f64) -> f64 {
        let mut items = self.measure(width);
        let margins = self.margins.get();
        if self.direction == Direction::Vertical {
            let mut height = if items.is_empty() { 0.0 } else { self.spacing.get() * (items.len() - 1) as f64 };
            for item in &items {
                height += item.length;
            }
            return height + margins.vertical();
        }
        self.distribute(&mut items, width - margins.horizontal());
        let mut height: f64 = 0.0;
        for item in &items {
            let hints = item.view.core().layout_hints();
            height = height.max(if hints.preferred_height >= 0.0 {
                hints.preferred_height
            } else {
                item.view.height_for_width(item.length)
            });
        }
        height + margins.vertical()
    }

    fn layout(&self) {
        let content = self.core.local_rect().shrunk(self.margins.get());
        let mut items = self.measure(self.core.geometry().width);
        let vertical = self.direction == Direction::Vertical;
        self.distribute(&mut items, if vertical { content.height } else { content.width });

        let spacing = self.spacing.get();
        let mut position = if vertical { content.y } else { content.x };
        for item in &items {
            let view = &item.view;
            let hints = view.core().layout_hints();
            if vertical {
                let width = item.cross_length;
                let x = content.x + aligned(self.cross_alignment(&**view), content.width, width);
                view.core().set_geometry(RectF::new(x, position, width, item.length));
            } else {
                let mut height = content.height;
                if !hints.fill_height {
                    height = if hints.preferred_height >= 0.0 {
                        hints.preferred_height
                    } else {
                        view.height_for_width(item.length)
                    };
                    height = height.min(content.height);
                }
                let y = content.y + aligned(self.cross_alignment(&**view), content.height, height);
                view.core().set_geometry(RectF::new(position, y, item.length, height));
            }
            position += item.length + spacing;
        }
    }
}

struct Tracks {
    widths: Vec<f64>,
    heights: Vec<f64>,
}

/// Places its visible children row by row in a fixed number of columns. A
/// column is as wide as its widest child and a row as tall as its tallest;
/// columns or rows with a filling child share the space left over.
pub struct Grid {
    core: ViewCore,
    columns: Cell<usize>,
    column_spacing: Cell<f64>,
    row_spacing: Cell<f64>,
    margins: Cell<Margins>,
}

impl Grid {
    pub fn new(columns: usize) -> Rc<Grid> {
        new_view(|core| Grid {
            core,
            columns: Cell::new(columns.max(1)),
            column_spacing: Cell::new(0.0),
            row_spacing: Cell::new(0.0),
            margins: Cell::new(Margins::default()),
        })
    }

    pub fn set_columns(&self, columns: usize) {
        if self.columns.replace(columns.max(1)) != columns.max(1) {
            self.core.request_layout();
        }
    }

    pub fn columns(&self) -> usize {
        self.columns.get()
    }

    pub fn set_column_spacing(&self, spacing: f64) {
        if self.column_spacing.replace(spacing) != spacing {
            self.core.request_layout();
        }
    }

    pub fn set_row_spacing(&self, spacing: f64) {
        if self.row_spacing.replace(spacing) != spacing {
            self.core.request_layout();
        }
    }

    pub fn set_margins(&self, margins: Margins) {
        if self.margins.replace(margins) != margins {
            self.core.request_layout();
        }
    }

    fn visible_children(&self) -> Vec<Rc<dyn View>> {
        self.core.children().into_iter().filter(|child| child.core().is_visible()).collect()
    }

    // Column widths and row heights. A negative width measures without a
    // bound.
    fn measure(&self, width: f64) -> Tracks {
        let views = self.visible_children();
        let columns = self.columns.get();
        let rows = views.len().div_ceil(columns);
        let mut tracks = Tracks { widths: vec![0.0; columns], heights: vec![0.0; rows] };
        let mut fills = vec![false; columns];

        for (i, view) in views.iter().enumerate() {
            let column = i % columns;
            tracks.widths[column] = tracks.widths[column].max(preferred_size(&**view).width);
            if view.core().layout_hints().fill_width {
                fills[column] = true;
            }
        }

        let filling = fills.iter().filter(|fill| **fill).count();
        if width >= 0.0 && filling > 0 {
            let mut used = self.column_spacing.get() * (columns - 1) as f64;
            for column_width in &tracks.widths {
                used += column_width;
            }
            let share = (width - self.margins.get().horizontal() - used) / filling as f64;
            for column in 0..columns {
                if fills[column] {
                    tracks.widths[column] = (tracks.widths[column] + share).max(0.0);
                }
            }
        }

        for (i, view) in views.iter().enumerate() {
            let row = i / columns;
            let column_width = tracks.widths[i % columns];
            let hints = view.core().layout_hints();
            let child_width =
                if hints.fill_width { column_width } else { preferred_size(&**view).width.min(column_width) };
            let height =
                if hints.preferred_height >= 0.0 { hints.preferred_height } else { view.height_for_width(child_width) };
            tracks.heights[row] = tracks.heights[row].max(height);
        }
        tracks
    }
}

impl View for Grid {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let tracks = self.measure(-1.0);
        let mut width = self.margins.get().horizontal() + self.column_spacing.get() * (self.columns.get() - 1) as f64;
        for column_width in &tracks.widths {
            width += column_width;
        }
        SizeF::new(width, self.height_for_width(width))
    }

    fn height_for_width(&self, width: f64) -> f64 {
        let tracks = self.measure(width);
        let mut height = self.margins.get().vertical();
        if !tracks.heights.is_empty() {
            height += self.row_spacing.get() * (tracks.heights.len() - 1) as f64;
        }
        for row_height in &tracks.heights {
            height += row_height;
        }
        height
    }

    fn layout(&self) {
        let margins = self.margins.get();
        let content = self.core.local_rect().shrunk(margins);
        let views = self.visible_children();
        let columns = self.columns.get();
        let width = self.core.geometry().width;
        let mut tracks = self.measure(width);

        // Rows holding a child that fills its height share the height left over.
        let mut fills = vec![false; tracks.heights.len()];
        for (i, view) in views.iter().enumerate() {
            if view.core().layout_hints().fill_height {
                fills[i / columns] = true;
            }
        }
        let filling = fills.iter().filter(|fill| **fill).count();
        if filling > 0 {
            let used = self.height_for_width(width) - margins.vertical();
            let share = (content.height - used) / filling as f64;
            for (row, fill) in fills.iter().enumerate() {
                if *fill {
                    tracks.heights[row] = (tracks.heights[row] + share).max(0.0);
                }
            }
        }

        let mut y = content.y;
        for (row, row_height) in tracks.heights.iter().enumerate() {
            let mut x = content.x;
            for column in 0..columns {
                let index = row * columns + column;
                let Some(view) = views.get(index) else { break };
                let hints = view.core().layout_hints();
                let cell_width = tracks.widths[column];
                let cell_height = *row_height;
                let width = if hints.fill_width { cell_width } else { preferred_size(&**view).width.min(cell_width) };
                let mut height = cell_height;
                if !hints.fill_height {
                    height = if hints.preferred_height >= 0.0 {
                        hints.preferred_height
                    } else {
                        view.height_for_width(width)
                    };
                    height = height.min(cell_height);
                }
                let horizontal = if hints.alignment == Alignment::Default { Alignment::Start } else { hints.alignment };
                view.core().set_geometry(RectF::new(
                    x + aligned(horizontal, cell_width, width),
                    y + aligned(Alignment::Center, cell_height, height),
                    width,
                    height,
                ));
                x += cell_width + self.column_spacing.get();
            }
            y += row_height + self.row_spacing.get();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::ViewRc;

    // A view of a fixed size hint.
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
        view.layout();
    }

    #[test]
    fn a_column_stacks_and_shares_what_is_left() {
        let column = BoxLayout::column();
        column.set_spacing(4.0);
        column.set_margins(Margins::all(10.0));
        let (a, b) = (fixed(50.0, 20.0), fixed(80.0, 30.0));
        b.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        column.core().add_child(a.as_view());
        column.core().add_child(b.as_view());
        let stretch = column.add_stretch(1.0);
        assert_eq!(column.size_hint(), SizeF::new(100.0, 78.0));
        assert_eq!(column.height_for_width(300.0), 78.0);
        lay_out(&column.as_view(), SizeF::new(200.0, 200.0));
        assert_eq!(a.core().geometry(), RectF::new(10.0, 10.0, 50.0, 20.0));
        assert_eq!(b.core().geometry(), RectF::new(10.0, 34.0, 180.0, 30.0));
        assert_eq!(stretch.core().geometry(), RectF::new(10.0, 68.0, 0.0, 122.0));
    }

    #[test]
    fn a_row_centres_across() {
        let row = BoxLayout::row();
        row.set_spacing(8.0);
        let (a, b) = (fixed(40.0, 10.0), fixed(60.0, 30.0));
        row.core().add_child(a.as_view());
        row.core().add_child(b.as_view());
        assert_eq!(row.size_hint(), SizeF::new(108.0, 30.0));
        lay_out(&row.as_view(), SizeF::new(150.0, 30.0));
        assert_eq!(a.core().geometry(), RectF::new(0.0, 10.0, 40.0, 10.0));
        assert_eq!(b.core().geometry(), RectF::new(48.0, 0.0, 60.0, 30.0));
    }

    #[test]
    fn a_grid_places_row_by_row() {
        let grid = Grid::new(2);
        grid.set_column_spacing(5.0);
        grid.set_row_spacing(5.0);
        let views: Vec<_> = [(30.0, 10.0), (20.0, 12.0), (10.0, 8.0)].iter().map(|(w, h)| fixed(*w, *h)).collect();
        for view in &views {
            grid.core().add_child(view.as_view());
        }
        assert_eq!(grid.size_hint(), SizeF::new(55.0, 25.0));
        lay_out(&grid.as_view(), SizeF::new(55.0, 25.0));
        assert_eq!(views[1].core().geometry(), RectF::new(35.0, 0.0, 20.0, 12.0));
        assert_eq!(views[2].core().geometry(), RectF::new(0.0, 17.0, 10.0, 8.0));
    }
}
