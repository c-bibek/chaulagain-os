// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PDF reading, text extraction, searching, links, outlines and rendering
//! over PDFium's C API.

pub mod document;
mod ffi;
mod system_fonts;

pub use document::{
    Bitmap, Character, Destination, Document, DocumentOpening, DocumentStatus, Link, Match, OutlineItem, PageText,
};
