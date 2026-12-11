// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use danphe_filemanager::views::grid_view::GridColumns;

// The left edges of the icons in the first row, in whole pixels.
fn icon_edges(width: f64, icon_size: f64) -> Vec<i32> {
    let columns = GridColumns::for_width(width, icon_size);
    (0..columns.count).map(|column| (columns.x(column) + (columns.cell_width - icon_size) / 2.0).floor() as i32).collect()
}

// A column is added once the width reaches it, and the icons spread out
// again from the narrowest gaps.
#[test]
fn adds_a_column_at_each_step() {
    assert_eq!(icon_edges(575.0, 64.0), vec![51, 187, 323, 459]);
    assert_eq!(icon_edges(576.0, 64.0), vec![29, 142, 256, 369, 482]);
    assert_eq!(icon_edges(689.0, 64.0), vec![48, 180, 312, 444, 576]);
    assert_eq!(icon_edges(690.0, 64.0), vec![29, 142, 256, 369, 483, 596]);
    assert_eq!(icon_edges(347.0, 64.0), vec![66, 216]);
    assert_eq!(icon_edges(348.0, 64.0), vec![29, 142, 255]);
}

// Small icons keep the cell a name needs; large ones widen it.
#[test]
fn cell_width_follows_large_icons() {
    assert_eq!(GridColumns::for_width(800.0, 32.0).cell_width, 104.0);
    assert_eq!(GridColumns::for_width(800.0, 64.0).cell_width, 104.0);
    assert_eq!(GridColumns::for_width(800.0, 96.0).cell_width, 110.0);
    assert_eq!(GridColumns::for_width(800.0, 128.0).cell_width, 146.0);
    assert_eq!(GridColumns::for_width(629.0, 128.0).count, 3);
    assert_eq!(GridColumns::for_width(630.0, 128.0).count, 4);
}

// One column at least, however narrow.
#[test]
fn keeps_one_column() {
    let columns = GridColumns::for_width(80.0, 64.0);
    assert_eq!(columns.count, 1);
    assert!(columns.gap >= 0.0);
}
