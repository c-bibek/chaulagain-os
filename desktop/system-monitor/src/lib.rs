// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Danphe System Monitor library, shared by the executable and tests.

pub mod applications;
pub mod chart_card;
pub mod colors;
pub mod components;
pub mod confirm_dialog;
pub mod history_graph;
pub mod main_window;
pub mod process_details;
pub mod processes_page;
pub mod resource_page;
pub mod summary_card;

/// Registers the monitor's palette and built-in vector glyphs.
pub fn register_assets() {
    colors::register();
    for (name, svg) in [
        ("cpu", include_str!("../icons/cpu.svg")),
        ("disk", include_str!("../icons/disk.svg")),
        ("gpu", include_str!("../icons/gpu.svg")),
        ("memory", include_str!("../icons/memory.svg")),
        ("network", include_str!("../icons/network.svg")),
        ("processes", include_str!("../icons/processes.svg")),
        ("quit", include_str!("../icons/quit.svg")),
    ] {
        danphe_ui::icon::Icon::register_glyph(name, svg);
    }
}
