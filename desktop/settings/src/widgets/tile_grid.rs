// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Choices in cells of one size, as many to a row as fit, each at the
//! cell's left and centred in its height, with some room below the last row.

use std::rc::Rc;

use danphe_ui::view::LayoutHints;
use danphe_ui::{RectF, SizeF, View, ViewCore, new_view};

pub struct TileGrid {
    core: ViewCore,
    cell: SizeF,
    bottom_margin: f64,
}

impl TileGrid {
    pub fn new(cell: SizeF, bottom_margin: f64) -> Rc<TileGrid> {
        let grid = new_view(|core| TileGrid { core, cell, bottom_margin });
        grid.core.set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        grid
    }

    fn columns(&self, width: f64) -> usize {
        ((width / self.cell.width).floor() as i64).max(1) as usize
    }

    fn visible_count(&self) -> usize {
        self.core.children().iter().filter(|child| child.core().is_visible()).count()
    }
}

impl View for TileGrid {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.cell.width, self.height_for_width(self.cell.width))
    }

    fn height_for_width(&self, width: f64) -> f64 {
        let count = self.visible_count();
        if count == 0 {
            return 0.0;
        }
        let columns = self.columns(width);
        let rows = count.div_ceil(columns);
        rows as f64 * self.cell.height + self.bottom_margin
    }

    fn layout(&self) {
        let per_row = self.columns(self.core.geometry().width);
        let mut index = 0;
        for child in self.core.children() {
            if !child.core().is_visible() {
                continue;
            }
            let size = child.size_hint();
            let x = (index % per_row) as f64 * self.cell.width;
            let y = (index / per_row) as f64 * self.cell.height + (self.cell.height - size.height) / 2.0;
            child.core().set_geometry(RectF::new(x, y, size.width, size.height));
            index += 1;
        }
    }
}
