// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The desktop's icons on fixed cells. The grid runs in stripes (columns, as
//! the desktop flows top to bottom) of `per_stripe` cells; cell = stripe *
//! per_stripe + pos. New icons take the rightmost stripe first, filled from
//! the top. Cells are kept by URL, saved as [stripes, per_stripe, then url,
//! stripe, pos for each icon].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::collator::Collator;
use danphe_base::signal::{Signal, Subscription};
use danphe_base::timer::Timer;
use danphe_base::url as base_url;

use crate::folder_contents::ContentsChange;
use crate::folder_model::{FolderModel, Status};
use crate::standard_folders::file_name;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

fn name_of(url: &str) -> String {
    match base_url::to_local_file(url) {
        Some(local) => file_name(&local.to_string_lossy()),
        None => file_name(url),
    }
}

// In the order the folder view lists names, not the order the folder was
// read in; names the collator equates ("a1", "a01") keep one fixed order.
fn sort_by_name(urls: &mut [String]) {
    let mut collator = Collator::default();
    collator.set_numeric_mode(true);
    urls.sort_by(|a, b| {
        let (name_a, name_b) = (name_of(a), name_of(b));
        collator.compare(&name_a, &name_b).then_with(|| name_a.as_bytes().cmp(name_b.as_bytes()))
    });
}

// As from_chars reads an int: all of the text, no plus sign.
fn number(text: &str) -> Option<i32> {
    if text.starts_with('+') {
        return None;
    }
    text.parse().ok()
}

// Which URL is on which cell, both ways.
#[derive(Clone, Default)]
struct Layout {
    urls: BTreeMap<i32, String>,
    cells: HashMap<String, i32>,
}

impl Layout {
    fn taken(&self, cell: i32) -> bool {
        self.urls.contains_key(&cell)
    }

    fn put(&mut self, cell: i32, url: &str) {
        self.urls.insert(cell, url.to_owned());
        self.cells.insert(url.to_owned(), cell);
    }

    fn take_url(&mut self, url: &str) {
        if let Some(cell) = self.cells.remove(url) {
            self.urls.remove(&cell);
        }
    }

    fn last(&self) -> i32 {
        self.urls.keys().next_back().copied().unwrap_or(-1)
    }
}

impl PartialEq for Layout {
    fn eq(&self, other: &Layout) -> bool {
        self.urls == other.urls
    }
}

pub struct Positioner {
    this: Weak<Positioner>,
    model: Rc<FolderModel>,
    stripes: Cell<i32>,
    per_stripe: Cell<i32>,
    layout: RefCell<Layout>,
    renames: RefCell<BTreeMap<String, String>>,
    positions: RefCell<Vec<String>>,
    defer_apply: Cell<bool>,
    deferred_moves: RefCell<Vec<(i32, i32)>>,
    save: Timer,
    subscriptions: RefCell<Vec<Subscription>>,

    /// Cells changed: icons came, went or moved.
    pub changed: Signal<()>,
    pub positions_changed: Signal<()>,
}

impl Positioner {
    pub fn new(model: &Rc<FolderModel>) -> Rc<Positioner> {
        let positioner = Rc::new_cyclic(|this| Positioner {
            this: this.clone(),
            model: model.clone(),
            stripes: Cell::new(0),
            per_stripe: Cell::new(0),
            layout: RefCell::new(Layout::default()),
            renames: RefCell::new(BTreeMap::new()),
            positions: RefCell::new(Vec::new()),
            defer_apply: Cell::new(false),
            deferred_moves: RefCell::new(Vec::new()),
            save: Timer::new(),
            subscriptions: RefCell::new(Vec::new()),
            changed: Signal::new(),
            positions_changed: Signal::new(),
        });
        positioner.save.set_single_shot(true);
        positioner.save.set_interval(Duration::from_millis(0));
        let weak = positioner.this.clone();
        positioner.save.set_on_timeout(move || {
            if let Some(positioner) = weak.upgrade() {
                positioner.save_positions();
            }
        });

        let mut subscriptions = Vec::new();
        let weak = positioner.this.clone();
        subscriptions.push(model.rows_changed.connect(move |change: &ContentsChange| {
            if let Some(positioner) = weak.upgrade() {
                positioner.contents_changed(change);
            }
        }));
        let weak = positioner.this.clone();
        subscriptions.push(model.status_changed.connect(move |_| {
            if let Some(positioner) = weak.upgrade() {
                if positioner.model.status() != Status::Listing {
                    positioner.listed();
                }
            }
        }));
        let weak = positioner.this.clone();
        subscriptions.push(model.url_changed.connect(move |_| {
            if let Some(positioner) = weak.upgrade() {
                positioner.reset();
            }
        }));
        // A rename keeps the icon where it is, under its new URL.
        let weak = positioner.this.clone();
        subscriptions.push(model.renaming.connect(move |(from, to): &(String, String)| {
            if let Some(positioner) = weak.upgrade() {
                positioner.renames.borrow_mut().insert(from.clone(), to.clone());
            }
        }));
        let weak = positioner.this.clone();
        subscriptions.push(model.rename_failed.connect(move |(from, to): &(String, String)| {
            if let Some(positioner) = weak.upgrade() {
                let mut renames = positioner.renames.borrow_mut();
                if renames.get(from).is_some_and(|expected| expected == to) {
                    renames.remove(from);
                }
            }
        }));
        *positioner.subscriptions.borrow_mut() = subscriptions;
        positioner.place_all_by_default();
        positioner
    }

    pub fn set_grid(&self, stripes: i32, per_stripe: i32) {
        if stripes == self.stripes.get() && per_stripe == self.per_stripe.get() {
            return;
        }

        // A change not saved yet is saved against the grid it was made on.
        if self.save.is_active() {
            self.save.stop();
            self.save_positions();
        }
        self.stripes.set(stripes);
        self.per_stripe.set(per_stripe);

        // Without a saved layout every icon sits on its default cell, which depends on the grid.
        if self.positions.borrow().is_empty() {
            if !self.defer_apply.get() {
                self.place_all_by_default();
            }
        } else if self.grid_cells() > 0 && !self.layout.borrow().urls.is_empty() {
            self.apply_positions();
        }
        self.changed.fire();
    }

    pub fn stripes(&self) -> i32 {
        self.stripes.get()
    }

    pub fn per_stripe(&self) -> i32 {
        self.per_stripe.get()
    }

    /// One past the last cell in use: the cells a view lays out.
    pub fn cell_count(&self) -> i32 {
        self.layout.borrow().last() + 1
    }

    /// The model row on a cell, or -1 for a blank one.
    pub fn row_at(&self, cell: i32) -> i32 {
        match self.layout.borrow().urls.get(&cell) {
            Some(url) => self.model.row_for_url(url),
            None => -1,
        }
    }

    pub fn cell_of_row(&self, row: i32) -> i32 {
        match self.model.item(row) {
            Some(item) => self.cell_of_url(&item.url),
            None => -1,
        }
    }

    pub fn cell_of_url(&self, url: &str) -> i32 {
        self.layout.borrow().cells.get(url).copied().unwrap_or(-1)
    }

    pub fn is_blank(&self, cell: i32) -> bool {
        self.row_at(cell) < 0
    }

    /// The saved layout; applied once the folder is listed.
    pub fn positions(&self) -> Vec<String> {
        self.positions.borrow().clone()
    }

    // Zero while the view has not reported its grid yet.
    fn grid_cells(&self) -> i32 {
        if self.stripes.get() > 0 && self.per_stripe.get() > 0 { self.stripes.get() * self.per_stripe.get() } else { 0 }
    }

    // Outside the grid an icon would sit off screen.
    fn inside_grid(&self, cell: i32) -> bool {
        cell >= 0 && (self.grid_cells() == 0 || cell < self.grid_cells())
    }

    // The rightmost stripe from the top, then the one to its left; past the grid,
    // or with no grid yet, the cells simply follow on.
    fn default_cell(&self, ordinal: i32) -> i32 {
        if ordinal >= self.grid_cells() {
            return ordinal;
        }

        let stripe = self.stripes.get() - 1 - ordinal / self.per_stripe.get();
        stripe * self.per_stripe.get() + ordinal % self.per_stripe.get()
    }

    // The first free default cell, else the first gap, else the cell after the last.
    fn first_free_cell(&self, layout: &Layout) -> i32 {
        for ordinal in 0..self.grid_cells() {
            let cell = self.default_cell(ordinal);
            if !layout.taken(cell) {
                return cell;
            }
        }

        let mut cell = 0;
        while layout.taken(cell) {
            cell += 1;
        }
        cell
    }

    // The free grid cell closest to (stripe, pos), the lower one on a tie; -1 when
    // the grid is full or unknown.
    fn nearest_free_cell(&self, layout: &Layout, stripe: i32, pos: i32) -> i32 {
        let mut nearest = -1;
        let mut nearest_distance = 0;
        for cell in 0..self.grid_cells() {
            if layout.taken(cell) {
                continue;
            }

            let ds = cell / self.per_stripe.get() - stripe;
            let dp = cell % self.per_stripe.get() - pos;
            let distance = ds * ds + dp * dp;
            if nearest < 0 || distance < nearest_distance {
                nearest = cell;
                nearest_distance = distance;
            }
        }
        nearest
    }

    // `from` itself when free, else the next free cell after it, wrapping inside
    // the grid; past the last cell when the grid is full.
    fn next_free_cell(&self, layout: &Layout, from: i32) -> i32 {
        let mut from = from;
        let cells = self.grid_cells();
        if cells == 0 || !layout.taken(from) {
            while layout.taken(from) {
                from += 1;
            }
            return from;
        }

        for step in 0..cells {
            let cell = (from + step) % cells;
            if !layout.taken(cell) {
                return cell;
            }
        }
        layout.last() + 1
    }

    fn place_all_by_default(&self) {
        let mut urls: Vec<String> =
            (0..self.model.count()).filter_map(|row| self.model.item(row)).map(|item| item.url.clone()).collect();
        sort_by_name(&mut urls);

        let mut layout = Layout::default();
        for (ordinal, url) in urls.iter().enumerate() {
            layout.put(self.default_cell(ordinal as i32), url);
        }
        *self.layout.borrow_mut() = layout;
    }

    /// Every icon on its default cell, the saved layout forgotten.
    pub fn reset(&self) {
        self.save.stop();
        self.renames.borrow_mut().clear();
        self.deferred_moves.borrow_mut().clear();
        self.place_all_by_default();
        if !self.positions.borrow().is_empty() {
            self.positions.borrow_mut().clear();
            self.positions_changed.fire();
        }
        self.changed.fire();
    }

    fn contents_changed(&self, change: &ContentsChange) {
        // The saved layout is applied to the whole listing once it is complete.
        if self.defer_apply.get() {
            return;
        }
        if change.removed.is_empty() && change.added.is_empty() && change.renamed.is_empty() {
            return;
        }

        for (from, to) in &change.renamed {
            self.renames.borrow_mut().remove(from);
            let cell = self.cell_of_url(from);
            if cell < 0 {
                continue;
            }

            let mut layout = self.layout.borrow_mut();
            layout.take_url(from);
            layout.take_url(to);
            layout.put(cell, to);
        }

        let mut carried: BTreeSet<String> = BTreeSet::new();
        for url in &change.removed {
            let cell = self.cell_of_url(url);
            if cell < 0 {
                continue;
            }

            self.layout.borrow_mut().take_url(url);
            let rename = self.renames.borrow_mut().remove(url);
            if let Some(rename) = rename {
                self.layout.borrow_mut().put(cell, &rename);
                carried.insert(rename);
            }
        }

        let mut added = change.added.clone();
        sort_by_name(&mut added);

        let fresh = self.layout.borrow().urls.is_empty();
        let mut ordinal = 0;
        for url in &added {
            if carried.contains(url) || self.layout.borrow().cells.contains_key(url) {
                continue;
            }

            // A cell asked for up front, such as a new folder on the clicked cell,
            // wins over the default order as long as it is in the grid and blank.
            let mut cell = self.model.new_document_cell(&name_of(url));
            if cell >= 0 && (!self.inside_grid(cell) || self.layout.borrow().taken(cell)) {
                cell = -1;
            }
            let mut layout = self.layout.borrow_mut();
            if cell < 0 {
                cell = if fresh { self.default_cell(ordinal) } else { self.first_free_cell(&layout) };
            }
            if layout.taken(cell) {
                cell = self.first_free_cell(&layout);
            }

            layout.put(cell, url);
            ordinal += 1;
        }

        self.changed.fire();
        self.save.start();
    }

    fn listed(&self) {
        if self.defer_apply.get() || self.positions.borrow().len() >= 5 {
            self.apply_positions();
        }

        let moves = std::mem::take(&mut *self.deferred_moves.borrow_mut());
        if !moves.is_empty() {
            self.move_cells(&moves);
        }
    }

    pub fn set_positions(&self, positions: Vec<String>) {
        if positions == *self.positions.borrow() {
            return;
        }

        self.save.stop();
        *self.positions.borrow_mut() = positions;
        self.positions_changed.fire();
        self.apply_positions();
    }

    fn apply_positions(&self) {
        if self.model.status() == Status::Listing {
            self.defer_apply.set(true);
            return;
        }

        let deferred = self.defer_apply.replace(false);
        let mut restored = Layout::default();
        if !self.restore(&mut restored) {
            // Nothing to apply: whatever came while waiting gets default cells.
            if deferred {
                self.place_all_by_default();
                self.changed.fire();
            }
            return;
        }

        // A reflow onto another grid is not saved; only file changes and moves are.
        if restored != *self.layout.borrow() {
            *self.layout.borrow_mut() = restored;
            self.changed.fire();
        }
    }

    // The listed files on the cells the saved layout gives them, on the current grid.
    fn restore(&self, layout: &mut Layout) -> bool {
        let positions = self.positions.borrow().clone();
        if positions.len() < 5 || (positions.len() - 2) % 3 != 0 {
            return false;
        }
        let Some(saved_stripes) = number(&positions[0]).filter(|stripes| *stripes > 0) else { return false };

        let listed: BTreeSet<String> =
            (0..self.model.count()).filter_map(|row| self.model.item(row)).map(|item| item.url.clone()).collect();

        struct Record {
            url: String,
            stripe: i32,
            pos: i32,
        }
        let mut displaced: Vec<Record> = Vec::new();

        let mut at = 2;
        while at + 2 < positions.len() {
            let url = &positions[at];
            let stripe = number(&positions[at + 1]);
            let pos = number(&positions[at + 2]);
            at += 3;
            let (Some(stripe), Some(pos)) = (stripe, pos) else { continue };
            if !listed.contains(url) || layout.cells.contains_key(url) {
                continue;
            }

            // Kept at the same distance from the right edge when the grid's width changes.
            let record = Record { url: url.clone(), stripe: stripe + self.stripes.get() - saved_stripes, pos };
            let fits = self.grid_cells() > 0
                && record.stripe >= 0
                && record.stripe < self.stripes.get()
                && record.pos >= 0
                && record.pos < self.per_stripe.get();
            let cell = if fits { record.stripe * self.per_stripe.get() + record.pos } else { -1 };
            if cell < 0 || layout.taken(cell) {
                displaced.push(record);
                continue;
            }
            layout.put(cell, url);
        }

        // A record that no longer fits, or lost its cell, stays near where it was.
        for record in &displaced {
            if layout.cells.contains_key(&record.url) {
                continue;
            }

            let stripe = record.stripe.clamp(0, 0.max(self.stripes.get() - 1));
            let pos = record.pos.clamp(0, 0.max(self.per_stripe.get() - 1));
            let cell = self.nearest_free_cell(layout, stripe, pos);
            let target = if cell >= 0 { cell } else { self.first_free_cell(layout) };
            layout.put(target, &record.url);
        }

        // Files without a record fill the free cells by name.
        let mut unrecorded: Vec<String> = listed.iter().filter(|url| !layout.cells.contains_key(*url)).cloned().collect();
        sort_by_name(&mut unrecorded);
        for url in &unrecorded {
            // A renamed file has no record under its new URL but already has a cell.
            let current = self.cell_of_url(url);
            let keep = current >= 0 && self.inside_grid(current) && !layout.taken(current);
            let target = if keep { current } else { self.first_free_cell(layout) };
            layout.put(target, url);
        }
        true
    }

    /// Pairs of cells: each icon on the first moves to the second, the next
    /// free one when that is taken, -1 for the first free cell.
    pub fn move_cells(&self, moves: &[(i32, i32)]) {
        // The rows are about to change under the cells.
        if self.model.status() == Status::Listing {
            *self.deferred_moves.borrow_mut() = moves.to_vec();
            return;
        }

        // Every moving icon leaves its cell before any lands, so icons dragged
        // together can take each other's cells.
        {
            let mut layout = self.layout.borrow_mut();
            let mut moving: Vec<(String, i32)> = Vec::new();
            for &(from, to) in moves {
                if let Some(url) = layout.urls.get(&from) {
                    if from != to {
                        moving.push((url.clone(), to));
                    }
                }
            }
            for (url, _) in &moving {
                layout.take_url(url);
            }
            for (url, to) in &moving {
                let cell = if *to < 0 { self.first_free_cell(&layout) } else { self.next_free_cell(&layout, *to) };
                layout.put(cell, url);
            }
        }

        self.changed.fire();
        self.save.start();
    }

    /// The icon nearest the cell in a direction, or -1.
    pub fn nearest_item(&self, cell: i32, direction: Direction) -> i32 {
        let layout = self.layout.borrow();
        if layout.urls.is_empty() {
            return -1;
        }
        if cell < 0 {
            return layout.urls.keys().next().copied().unwrap_or(-1);
        }
        let per_stripe = self.per_stripe.get();
        if per_stripe <= 0 {
            return -1;
        }

        // (x, y) on a grid of per_stripe columns; the view maps its arrows into it.
        let vertical = direction == Direction::Up || direction == Direction::Down;
        let sign = if direction == Direction::Right || direction == Direction::Down { 1 } else { -1 };
        let x = cell % per_stripe;
        let y = cell / per_stripe;

        // Closest first, then one in line with the cell, then the lower cell.
        let mut nearest = -1;
        let mut nearest_score = (0, false, 0);
        for &candidate in layout.urls.keys() {
            let cx = candidate % per_stripe;
            let cy = candidate / per_stripe;
            let ahead = sign * if vertical { cy - y } else { cx - x };
            if ahead <= 0 {
                continue;
            }

            let score = ((cx - x).abs() + (cy - y).abs(), if vertical { cx != x } else { cy != y }, candidate);
            if nearest < 0 || score < nearest_score {
                nearest = candidate;
                nearest_score = score;
            }
        }
        nearest
    }

    fn save_positions(&self) {
        let mut positions: Vec<String> = Vec::new();
        {
            let layout = self.layout.borrow();
            if !layout.urls.is_empty() && self.per_stripe.get() > 0 {
                positions.push(self.stripes.get().to_string());
                positions.push(self.per_stripe.get().to_string());
                // In cell order, so an unchanged desktop saves the same list.
                for (cell, url) in &layout.urls {
                    positions.push(url.clone());
                    positions.push((cell / self.per_stripe.get()).to_string());
                    positions.push((cell % self.per_stripe.get()).to_string());
                }
            }
        }

        if positions != *self.positions.borrow() {
            *self.positions.borrow_mut() = positions;
            self.positions_changed.fire();
        }
    }
}
