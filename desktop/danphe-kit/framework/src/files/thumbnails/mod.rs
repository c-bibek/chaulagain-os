// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Freedesktop thumbnails: the shared cache in ~/.cache/thumbnails, font
//! previews, and external thumbnailers.

mod thumbnail_cache;
mod thumbnailers;

pub use thumbnail_cache::{Thumbnail, ThumbnailCache, md5_hex, set_thumbnail_cache_root};
