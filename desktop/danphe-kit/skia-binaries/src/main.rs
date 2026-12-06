// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Nothing to run: building this makes the Skia libraries and bindings
//! that scripts/pack-skia.sh packs.

fn main() {
    let _ = skia_safe::Color::BLACK;
}
