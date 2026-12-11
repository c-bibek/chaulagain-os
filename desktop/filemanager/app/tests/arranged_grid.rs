// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The icon grid of a folder a disk image arranges.

mod common;

use std::rc::Rc;

use common::{Directory, harness, ready, run_until, show_at, write_file};
use danphe_filemanager::style;
use danphe_filemanager::views::grid_view::{ArrangedFolder, FolderGridView};
use danphe_filemanager_core::dsstore::FolderLayout;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::preferences::{Preferences, sort_column};
use danphe_ui::geometry::{PointF, SizeF};
use danphe_ui::test_input::TestInput;
use danphe_ui::{Window, View};

fn empty_layout() -> FolderLayout {
    FolderLayout {
        window_size: SizeF::default(),
        icon_size: 0.0,
        text_size: 0.0,
        label_on_bottom: true,
        background: danphe_filemanager_core::dsstore::Background::Default,
        color: danphe_ui::Color::default(),
        picture: String::new(),
        positions: Default::default(),
    }
}

// A disk image's folder puts each icon's centre where its layout says, under
// the bars, and the icons it does not place below them.
#[test]
fn an_arranged_grid_places_icons_by_their_centres() {
    let harness = harness();
    let directory = Directory::new();
    for name in ["Applications", "Editor", "Read Me"] {
        assert!(write_file(&directory.file_path(name), "text\n"));
    }

    let folder = FolderModel::new(None, false);
    folder.set_sort_mode(sort_column::NAME);
    folder.set_sort_desc(false);
    folder.set_url(&directory.path());
    assert!(run_until(&harness.event_loop, || ready(&folder) && folder.count() == 3, 5000));

    let window = Window::new();
    let grid = FolderGridView::new(&folder);
    let view = grid.view().clone();
    window.set_content_view(view.clone());
    window.resize(SizeF::new(640.0, 480.0));
    show_at(&window, 640, 480);
    view.set_top_inset(40.0);
    let mut arranged = ArrangedFolder::new("", empty_layout());
    arranged.layout.icon_size = 128.0;
    arranged.layout.positions.insert("Editor".to_owned(), PointF::new(160.0, 190.0));
    arranged.layout.positions.insert("Applications".to_owned(), PointF::new(480.0, 190.0));
    let arranged = Rc::new(arranged);
    grid.set_arrangement(Some(arranged.clone()));
    assert_eq!(grid.icon_size(), 128.0);

    let centre = |index: i32| {
        let cell = grid.cell_rect(index);
        PointF::new(cell.x + cell.width / 2.0, cell.y + 6.0 + 64.0)
    };
    // Sorted by name: Applications, Editor, Read Me.
    TestInput::layout(&window);
    assert_eq!(centre(0).x, 480.0);
    assert_eq!(centre(0).y, 40.0 + 190.0);
    assert_eq!(centre(1).x, 160.0);
    assert!(grid.cell_rect(2).y >= grid.cell_rect(0).y + grid.cell_rect(0).height);

    // The names at the stored text size: two lines of it under the icons.
    let mut larger = (*arranged).clone();
    larger.layout.text_size = 16.0;
    let larger = Rc::new(larger);
    grid.set_arrangement(Some(larger.clone()));
    TestInput::layout(&window);
    assert!((grid.cell_height() - (128.0 + style::font_height_at(16.0) * 2.0 + 24.0)).abs() < 1e-9);
    assert_eq!(centre(1).x, 160.0);

    // Beside the icons: the icon's centre where the layout says, the name
    // after it, two lines high at most.
    let mut beside = (*larger).clone();
    beside.layout.label_on_bottom = false;
    grid.set_arrangement(Some(Rc::new(beside)));
    TestInput::layout(&window);
    assert_eq!(grid.cell_rect(1).x + 12.0 + 64.0, 160.0);
    assert_eq!(grid.cell_rect(1).width, 128.0 + 24.0 + 104.0);
    assert!((grid.cell_height() - (128.0f64.max(style::font_height_at(16.0) * 2.0) + 12.0)).abs() < 1e-9);

    // Back to the grid: the preference's size again.
    grid.set_arrangement(None);
    assert_eq!(grid.icon_size(), Preferences::instance().grid_icon_size());
    TestInput::layout(&window);
    assert_eq!(grid.cell_rect(0).y, grid.top_margin());
}
