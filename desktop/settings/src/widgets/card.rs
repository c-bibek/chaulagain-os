// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A rounded panel on a page in the second background colour: a column
//! whose rows are its children. A list card holds list rows edge to edge,
//! without padding, so a row's press background reaches the card's edge and
//! its corners follow the card's.

use std::rc::Rc;

use danphe_ui::cell_layout::{CellLayoutCore, Flow};
use danphe_ui::painter::{Painter, RoundedShape, theme_corners};
use danphe_ui::view::LayoutHints;
use danphe_ui::{Color, Margins, SizeF, Theme, View, ViewCore, new_view};

use crate::metrics;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CardStyle {
    Padded,
    List,
}

pub struct Card {
    core: ViewCore,
    layout: CellLayoutCore,
}

impl Card {
    pub fn new(style: CardStyle) -> Rc<Card> {
        let card = new_view(|core| Card { core, layout: CellLayoutCore::new(Flow::Column, 1) });
        match style {
            CardStyle::Padded => {
                card.layout.set_padding(
                    &card.core,
                    Margins::new(
                        metrics::CARD_HORIZONTAL_PADDING,
                        metrics::CARD_VERTICAL_PADDING,
                        metrics::CARD_HORIZONTAL_PADDING,
                        metrics::CARD_VERTICAL_PADDING,
                    ),
                );
                card.layout.set_spacing(&card.core, metrics::CARD_SPACING);
            }
            CardStyle::List => card.layout.set_spacing(&card.core, 0.0),
        }
        card.core.set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        card
    }

    pub fn set_spacing(&self, spacing: f64) {
        self.layout.set_spacing(&self.core, spacing);
    }

    pub fn set_padding(&self, padding: Margins) {
        self.layout.set_padding(&self.core, padding);
    }
}

impl View for Card {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.layout.size_hint(&self.core)
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.layout.height_for_width(&self.core, width)
    }

    fn layout(&self) {
        self.layout.layout(&self.core);
    }

    fn as_cell_layout(&self) -> Option<&CellLayoutCore> {
        Some(&self.layout)
    }

    fn paint(&self, painter: &mut Painter) {
        let (radius, fill) = Theme::with(|theme| (theme.big_radius, theme.second_background));
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(radius, 0.0, theme_corners()),
            fill,
            0.0,
            Color::TRANSPARENT,
        );
    }
}
