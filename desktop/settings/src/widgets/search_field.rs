// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Settings' search field: the toolkit's pill at 28 high, its glyphs 8
//! from the ends and 4 from the text.

use std::rc::Rc;

use danphe_base::i18n::tr;
use danphe_ui::{SearchField, View};
use danphe_ui::view::LayoutHints;

use crate::metrics;

pub const HEIGHT: f64 = 28.0;

pub fn new() -> Rc<SearchField> {
    let field = SearchField::new(&tr("Search"));
    field.set_icon_metrics(metrics::S, metrics::XS, metrics::XS);
    field.core().set_layout_hints(LayoutHints { fill_width: true, preferred_height: HEIGHT, ..LayoutHints::default() });
    field
}

