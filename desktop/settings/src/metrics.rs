// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Spacing tokens for every page, on a 4 px grid. Pages use the semantic
//! names; retune the look here rather than at the use sites.

pub const XXS: f64 = 2.0;
pub const XS: f64 = 4.0;
pub const S: f64 = 8.0;
pub const M: f64 = 12.0;
pub const L: f64 = 16.0;
pub const XL: f64 = 24.0;
pub const XXL: f64 = 32.0;

pub const HEADER_TITLE_POINT_SIZE: f64 = 10.0;

/// The scroll area's margins and the rhythm between its sections.
pub const PAGE_MARGIN: f64 = XL;
/// Below the floating window header, which already has its own air.
pub const PAGE_TOP_MARGIN: f64 = M;
pub const SIDEBAR_TOP_MARGIN: f64 = S;
pub const SECTION_SPACING: f64 = XL;
/// Between a section's card and its label or footnote.
pub const SECTION_LABEL_SPACING: f64 = S;

pub const CARD_HORIZONTAL_PADDING: f64 = L;
pub const CARD_VERTICAL_PADDING: f64 = M;
pub const CARD_SPACING: f64 = M;

pub const ROW_HEIGHT: f64 = 44.0;
pub const CONTROL_ROW_HEIGHT: f64 = 52.0;
pub const TWO_LINE_ROW_HEIGHT: f64 = 56.0;
pub const ROW_SPACING: f64 = M;

pub const BUTTON_HEIGHT: f64 = 36.0;
pub const CONTROL_SPACING: f64 = S;
pub const TEXT_SPACING: f64 = XXS;
pub const TILE_SPACING: f64 = XL;
pub const FORM_COLUMN_SPACING: f64 = XL;
pub const FORM_ROW_SPACING: f64 = L;

/// The default width, which is also the widest a drag makes the sidebar.
pub const SIDEBAR_WIDTH: f64 = 216.0;
pub const SIDEBAR_MINIMUM_WIDTH: f64 = 180.0;
pub const SIDEBAR_MARGIN: f64 = M;
pub const SIDEBAR_ITEM_HEIGHT: f64 = 34.0;
/// The space above and below the 24 px icon tile.
pub const SIDEBAR_ITEM_PADDING: f64 = (SIDEBAR_ITEM_HEIGHT - 24.0) / 2.0;
pub const SIDEBAR_ITEM_SPACING: f64 = XXS;
pub const SIDEBAR_GROUP_SPACING: f64 = L;

pub const DIALOG_PADDING: f64 = L;
pub const DIALOG_SPACING: f64 = L;
pub const DIALOG_BUTTON_SPACING: f64 = S;
pub const DIALOG_WINDOW_BUTTONS_MARGIN: f64 = 0.0;

/// Font sizes are kept in points.
pub const fn points(point_size: f64) -> f64 {
    point_size * 4.0 / 3.0
}

/// How far each trailing glyph's drawing stops short of its box's end, as a
/// share of the box.
fn glyph_end_inset(name: &str) -> f64 {
    match name {
        "check" => 1.0 / 6.0,
        "info" => 1.0 / 8.0,
        "chevron-right" => 5.0 / 16.0,
        "chevron-down" | "chevron-up" => 3.0 / 16.0,
        "refresh" => 1.0 / 6.0,
        "stop" => 3.0 / 56.0,
        _ => 0.0,
    }
}

/// A row's last glyph takes this margin so its drawing, not its box, ends
/// where a switch does. Negative: the box reaches past the content edge.
pub fn trailing_glyph_margin(name: &str, box_width: f64, padding: f64) -> f64 {
    -(glyph_end_inset(name) * box_width + padding).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_tokens() {
        assert_eq!(SIDEBAR_ITEM_PADDING, 5.0);
        assert_eq!(points(10.0), 40.0 / 3.0);
    }

    #[test]
    fn trailing_margins() {
        assert_eq!(trailing_glyph_margin("check", 24.0, 0.0), -4.0);
        assert_eq!(trailing_glyph_margin("chevron-right", 16.0, 0.0), -5.0);
        assert_eq!(trailing_glyph_margin("chevron-down", 16.0, 1.0), -4.0);
        assert_eq!(trailing_glyph_margin("unknown", 22.0, 0.0), 0.0);
        assert_eq!(trailing_glyph_margin("info", 22.0, 0.0), -3.0);
    }
}
