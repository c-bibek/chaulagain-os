// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The rounded shapes Danphe draws its controls with, in device pixels:
//!
//! - [`rounded_rect_path`]: a rounded rect outline with circular or
//!   continuous corners, for clips, gradients and shadows;
//! - [`draw_rounded_shape`]: a rounded rect snapped to whole pixels, with
//!   an inset and a border, its corners' coverage computed per pixel;
//! - [`draw_smooth_rounded_rectangle`]: an antialiased rounded rect drawn
//!   as vertex geometry, wherever it lies.
//!
//! The painter (see [`crate::painter::Painter`]) is the usual way in.

mod continuous;
mod rounded;
mod smooth;

pub use continuous::rounded_rect_path;
pub use rounded::{RoundedShapeSpec, draw_rounded_shape};
pub use smooth::draw_smooth_rounded_rectangle;

/// As the standard library's clamp, without its panic on bounds that cross,
/// for both precisions.
fn clamp<T: PartialOrd>(value: T, low: T, high: T) -> T {
    if value < low {
        low
    } else if high < value {
        high
    } else {
        value
    }
}

/// The larger, or the first when neither is.
fn max<T: PartialOrd>(a: T, b: T) -> T {
    if a < b { b } else { a }
}

/// The smaller, or the first when neither is.
fn min<T: PartialOrd>(a: T, b: T) -> T {
    if b < a { b } else { a }
}
