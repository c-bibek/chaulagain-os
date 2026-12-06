// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The toolkit's single-colour glyphs, built in: SVG drawings in
//! `currentColor`, tinted wherever they have coverage.

const GLYPHS: &[(&str, &[u8])] = &[
    ("angle-right", include_bytes!("glyphs/angle-right.svg")),
    ("audio-volume-high", include_bytes!("glyphs/audio-volume-high.svg")),
    ("audio-volume-zero", include_bytes!("glyphs/audio-volume-zero.svg")),
    ("check", include_bytes!("glyphs/check.svg")),
    ("chevron-down-small", include_bytes!("glyphs/chevron-down-small.svg")),
    ("chevron-down", include_bytes!("glyphs/chevron-down.svg")),
    ("chevron-left-small", include_bytes!("glyphs/chevron-left-small.svg")),
    ("chevron-left", include_bytes!("glyphs/chevron-left.svg")),
    ("chevron-right-small", include_bytes!("glyphs/chevron-right-small.svg")),
    ("chevron-right", include_bytes!("glyphs/chevron-right.svg")),
    ("chevron-up-small", include_bytes!("glyphs/chevron-up-small.svg")),
    ("chevron-up", include_bytes!("glyphs/chevron-up.svg")),
    ("clear", include_bytes!("glyphs/clear.svg")),
    ("close", include_bytes!("glyphs/close.svg")),
    ("folder", include_bytes!("glyphs/folder.svg")),
    ("grid", include_bytes!("glyphs/grid.svg")),
    ("image", include_bytes!("glyphs/image.svg")),
    ("info", include_bytes!("glyphs/info.svg")),
    ("list", include_bytes!("glyphs/list.svg")),
    ("lock", include_bytes!("glyphs/lock.svg")),
    ("network-vpn", include_bytes!("glyphs/network-vpn.svg")),
    ("network-wireless-connected-00", include_bytes!("glyphs/network-wireless-connected-00.svg")),
    ("network-wireless-connected-100", include_bytes!("glyphs/network-wireless-connected-100.svg")),
    ("network-wireless-connected-33", include_bytes!("glyphs/network-wireless-connected-33.svg")),
    ("network-wireless-connected-66", include_bytes!("glyphs/network-wireless-connected-66.svg")),
    ("network-wireless-disabled", include_bytes!("glyphs/network-wireless-disabled.svg")),
    ("network-wireless-hotspot", include_bytes!("glyphs/network-wireless-hotspot.svg")),
    ("refresh", include_bytes!("glyphs/refresh.svg")),
    ("search", include_bytes!("glyphs/search.svg")),
    ("sidebar", include_bytes!("glyphs/sidebar.svg")),
    ("stop", include_bytes!("glyphs/stop.svg")),
    ("window-add", include_bytes!("glyphs/window-add.svg")),
    ("window-close", include_bytes!("glyphs/window-close.svg")),
    ("window-control-close", include_bytes!("glyphs/window-control-close.svg")),
    ("window-control-dialog-close", include_bytes!("glyphs/window-control-dialog-close.svg")),
    ("window-control-maximize", include_bytes!("glyphs/window-control-maximize.svg")),
    ("window-control-minimize", include_bytes!("glyphs/window-control-minimize.svg")),
    ("window-control-restore", include_bytes!("glyphs/window-control-restore.svg")),
    ("window-maximize", include_bytes!("glyphs/window-maximize.svg")),
    ("window-menu", include_bytes!("glyphs/window-menu.svg")),
    ("window-minimize", include_bytes!("glyphs/window-minimize.svg")),
    ("window-restore", include_bytes!("glyphs/window-restore.svg")),
];

/// The built-in glyph named `name`, as SVG.
pub(super) fn find(name: &str) -> Option<&'static [u8]> {
    GLYPHS.iter().find(|(glyph, _)| *glyph == name).map(|(_, svg)| *svg)
}
