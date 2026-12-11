// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The desktop's icons on their cells.

mod common;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use common::{Directory, Session, event_loop, run_until, url, write_file};
use danphe_base::EventLoop;
use danphe_filemanager_core::folder_model::{FolderModel, Status};
use danphe_filemanager_core::positioner::{Direction, Positioner};

struct Desktop {
    model: Rc<FolderModel>,
    positioner: Rc<Positioner>,
}

impl Desktop {
    fn new(directory: &Directory) -> Desktop {
        let model = FolderModel::new(None, true);
        let positioner = Positioner::new(&model);
        model.set_sort_mode(-1);
        model.set_url(&url(&directory.path()));
        Desktop { model, positioner }
    }

    fn listed(&self, event_loop: &EventLoop, count: i32) -> bool {
        run_until(
            event_loop,
            || self.model.status() == Status::Ready && self.model.count() == count && self.positioner.cell_count() > 0,
            5000,
        )
    }

    fn cell_of(&self, directory: &Directory, name: &str) -> i32 {
        self.positioner.cell_of_url(&url(&directory.file_path(name)))
    }
}

fn files(directory: &Directory, names: &[&str]) {
    for name in names {
        write_file(&directory.file_path(name), "text\n");
    }
}

// New icons fill the rightmost column from the top, then the one beside it.
#[test]
fn default_cells_start_at_the_right() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a", "b", "c"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(4, 2);
    assert!(desktop.listed(&event_loop, 3));
    let mut cells: Vec<i32> = ["a", "b", "c"].iter().map(|name| desktop.cell_of(&directory, name)).collect();
    cells.sort();
    // Column 3 is cells 6 and 7, column 2 cells 4 and 5.
    assert_eq!(cells, vec![4, 6, 7]);
}

#[test]
fn saved_layout_keeps_the_distance_from_the_right_edge() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a", "b"]);
    let a = url(&directory.file_path("a"));
    let b = url(&directory.file_path("b"));
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(4, 3);
    assert!(desktop.listed(&event_loop, 2));
    // Saved on a grid of 4 columns: a in column 1 row 2, b in column 3 row 0.
    let saved = ["4", "3", &a, "1", "2", &b, "3", "0"].map(str::to_owned).to_vec();
    desktop.positioner.set_positions(saved);
    assert_eq!(desktop.positioner.cell_of_url(&a), 3 + 2);
    assert_eq!(desktop.positioner.cell_of_url(&b), 3 * 3);

    // Two columns more: both move right with the edge.
    desktop.positioner.set_grid(6, 3);
    assert_eq!(desktop.positioner.cell_of_url(&a), 3 * 3 + 2);
    assert_eq!(desktop.positioner.cell_of_url(&b), 5 * 3);
}

#[test]
fn moves_avoid_taken_cells_and_are_saved() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a", "b"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 2));
    let a = desktop.cell_of(&directory, "a");
    let b = desktop.cell_of(&directory, "b");

    desktop.positioner.move_cells(&[(a, 0)]);
    assert_eq!(desktop.cell_of(&directory, "a"), 0);
    // Onto a taken cell: the next blank one.
    desktop.positioner.move_cells(&[(b, 0)]);
    assert_eq!(desktop.cell_of(&directory, "b"), 1);

    let saved = Rc::new(RefCell::new(false));
    let flag = saved.clone();
    let _subscription = desktop.positioner.positions_changed.connect(move |_| *flag.borrow_mut() = true);
    assert!(run_until(&event_loop, || *saved.borrow(), 5000));
    let positions = desktop.positioner.positions();
    assert_eq!(positions.len(), 8);
    assert_eq!(positions[0], "3");
    assert_eq!(positions[1], "3");
}

#[test]
fn nearest_item_follows_the_arrows() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a", "b", "c"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 3));
    desktop.positioner.move_cells(&[
        (desktop.cell_of(&directory, "a"), 0),
        (desktop.cell_of(&directory, "b"), 1),
        (desktop.cell_of(&directory, "c"), 4),
    ]);
    // Cells 0 and 1 share a column: the next one down is 1.
    assert_eq!(desktop.positioner.nearest_item(0, Direction::Right), 1);
    assert_eq!(desktop.positioner.nearest_item(1, Direction::Down), 4);
    assert_eq!(desktop.positioner.nearest_item(4, Direction::Up), 1);
}

#[test]
fn new_files_take_free_cells() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 1));
    assert_eq!(desktop.cell_of(&directory, "a"), 6);
    files(&directory, &["b"]);
    desktop.model.refresh();
    assert!(run_until(&event_loop, || desktop.cell_of(&directory, "b") >= 0, 5000));
    assert_eq!(desktop.cell_of(&directory, "b"), 7);
}

// A new folder or file from the menu goes on the cell that was right-clicked.
#[test]
fn new_document_takes_the_clicked_cell() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 1));
    assert_eq!(desktop.cell_of(&directory, "a"), 6);

    let moved: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let target = moved.clone();
    let _subscription =
        desktop.model.items_moved.connect(move |(_, _, urls): &(i32, i32, Vec<String>)| *target.borrow_mut() = urls.clone());
    desktop.model.set_new_document_position(40, 300, 1);
    desktop.model.new_text_file();
    desktop.model.refresh();
    assert!(run_until(&event_loop, || !moved.borrow().is_empty(), 5000));
    assert_eq!(desktop.cell_of(&directory, "New Text"), 1);
    // The view is asked to put it under the click as well, which finds it there.
    assert_eq!(*moved.borrow(), vec![url(&directory.file_path("New Text"))]);
}

// A taken cell first gives way to the default order; the view's follow-up move
// then takes the next blank cell after the clicked one, down the column.
#[test]
fn new_document_on_a_taken_cell_goes_to_the_next_blank_one() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a", "b"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 2));
    desktop.positioner.move_cells(&[(desktop.cell_of(&directory, "a"), 0), (desktop.cell_of(&directory, "b"), 3)]);
    assert_eq!(desktop.cell_of(&directory, "a"), 0);
    assert_eq!(desktop.cell_of(&directory, "b"), 3);

    desktop.model.set_new_document_position(10, 10, 3);
    desktop.model.new_text_file();
    desktop.model.refresh();
    assert!(run_until(&event_loop, || desktop.cell_of(&directory, "New Text") >= 0, 5000));
    assert_eq!(desktop.cell_of(&directory, "New Text"), 6);

    desktop.positioner.move_cells(&[(6, 3)]);
    assert_eq!(desktop.cell_of(&directory, "New Text"), 4);
}

// A cell outside the grid is not kept: the default order applies.
#[test]
fn new_document_outside_the_grid_takes_the_default_cell() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 1));
    desktop.model.set_new_document_position(10, 10, 9);
    desktop.model.new_text_file();
    desktop.model.refresh();
    assert!(run_until(&event_loop, || desktop.cell_of(&directory, "New Text") >= 0, 5000));
    assert_eq!(desktop.cell_of(&directory, "New Text"), 7);
}

// A drop between icons reserves the cell under the pointer for its first file.
#[test]
fn reserved_cell_takes_the_dropped_file() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 1));
    desktop.model.reserve_cell("dropped", 2);
    files(&directory, &["dropped"]);
    desktop.model.refresh();
    assert!(run_until(&event_loop, || desktop.cell_of(&directory, "dropped") >= 0, 5000));
    assert_eq!(desktop.cell_of(&directory, "dropped"), 2);
}

// Without a saved layout the default cells go by name, whatever order the
// folder lists the files in.
#[test]
fn default_cells_follow_names() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["a", "b", "c", "d"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 2);
    assert!(desktop.listed(&event_loop, 4));
    assert_eq!(desktop.cell_of(&directory, "a"), 4);
    assert_eq!(desktop.cell_of(&directory, "b"), 5);
    assert_eq!(desktop.cell_of(&directory, "c"), 2);
    assert_eq!(desktop.cell_of(&directory, "d"), 3);
}

// Files the saved layout has no record of fill the default cells in name
// order: the rightmost column from the top, then the one to its left.
#[test]
fn unrecorded_files_fill_from_the_right() {
    let event_loop = event_loop();
    let directory = Directory::new();
    files(&directory, &["d", "c", "b", "a"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 2);
    assert!(desktop.listed(&event_loop, 4));
    let c = url(&directory.file_path("c"));
    desktop.positioner.set_positions(["3", "2", &c, "2", "0"].map(str::to_owned).to_vec());
    assert_eq!(desktop.cell_of(&directory, "c"), 4);
    assert_eq!(desktop.cell_of(&directory, "a"), 5);
    assert_eq!(desktop.cell_of(&directory, "b"), 2);
    assert_eq!(desktop.cell_of(&directory, "d"), 3);
}

// A rename that never happened leaves no record: the old file going later
// does not hand its cell, not even for a moment, to the file that has the
// name it asked for.
#[test]
fn failed_rename_is_forgotten() {
    let event_loop = event_loop();
    let _session = Session::without_daemon(&event_loop);
    let directory = Directory::new();
    files(&directory, &["a", "z"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 2));
    let cell = desktop.cell_of(&directory, "z");

    let failed = Rc::new(RefCell::new(false));
    let flag = failed.clone();
    let _rename_failed = desktop.model.rename_failed.connect(move |_| *flag.borrow_mut() = true);
    // There is no operations daemon, so the rename fails.
    desktop.model.rename(desktop.model.row_for_url(&url(&directory.file_path("a"))), "z");
    assert!(run_until(&event_loop, || *failed.borrow(), 5000));

    let cells: Rc<RefCell<BTreeSet<i32>>> = Rc::new(RefCell::new(BTreeSet::new()));
    let (collected, positioner, z) = (cells.clone(), desktop.positioner.clone(), url(&directory.file_path("z")));
    let _changed = desktop.positioner.changed.connect(move |_| {
        collected.borrow_mut().insert(positioner.cell_of_url(&z));
    });
    std::fs::remove_file(directory.file_path("a")).unwrap();
    assert!(run_until(&event_loop, || desktop.model.count() == 1, 5000));
    assert_eq!(*cells.borrow(), BTreeSet::from([cell]));
}

// A rename keeps the icon on its cell, even when the listing shows the file
// under its new name in the row it had.
#[test]
fn rename_keeps_the_cell() {
    let event_loop = event_loop();
    let Some(_session) = Session::with_daemon(&event_loop) else { return };
    danphe_filemanager_core::operations::OperationsClient::instance();

    let directory = Directory::new();
    files(&directory, &["a", "b"]);
    let desktop = Desktop::new(&directory);
    desktop.positioner.set_grid(3, 3);
    assert!(desktop.listed(&event_loop, 2));
    desktop.positioner.move_cells(&[(desktop.cell_of(&directory, "a"), 0)]);
    assert_eq!(desktop.cell_of(&directory, "a"), 0);

    let row = desktop.model.row_for_url(&url(&directory.file_path("a")));
    desktop.model.rename(row, "c");
    // The new name shows before the folder is listed again.
    assert_eq!(desktop.model.display_name(row), "c");
    assert!(run_until(&event_loop, || desktop.model.row_for_url(&url(&directory.file_path("c"))) >= 0, 5000));
    assert_eq!(desktop.cell_of(&directory, "c"), 0);
    assert_eq!(desktop.cell_of(&directory, "a"), -1);
    assert_eq!(desktop.model.count(), 2);
}
