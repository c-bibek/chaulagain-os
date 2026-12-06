// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Where a line may wrap: a pair table tailoring of UAX #14 (revision 37)
//! rather than ICU's rule set. Korean breaks at spaces, numbers stay whole
//! (LB25), and a line may also end after any breakable white space, so "a
//! Tunnelled .conf" can wrap before ".conf".
//!
//! Positions are UTF-16 code units, one entry per position, the end
//! included; an entry set allows a break before that position.

use std::sync::OnceLock;

use super::icu::{self, category, east_asian_width, line_break as lb};

/// Line break classes: the pair table's rows first, then those resolved
/// before the table is asked.
mod class {
    pub const OP: u8 = 0;
    pub const CL: u8 = 1;
    pub const CP: u8 = 2;
    pub const QU: u8 = 3;
    pub const QU_PI: u8 = 4;
    pub const QU_PF: u8 = 5;
    pub const GL: u8 = 6;
    pub const NS: u8 = 7;
    pub const EX: u8 = 8;
    pub const SY: u8 = 9;
    pub const IS: u8 = 10;
    pub const PR: u8 = 11;
    pub const PO: u8 = 12;
    pub const NU: u8 = 13;
    pub const AL: u8 = 14;
    pub const HL: u8 = 15;
    pub const ID: u8 = 16;
    pub const IN: u8 = 17;
    pub const HY: u8 = 18;
    pub const BA: u8 = 19;
    pub const BB: u8 = 20;
    pub const B2: u8 = 21;
    pub const ZW: u8 = 22;
    pub const CM: u8 = 23;
    pub const WJ: u8 = 24;
    pub const H2: u8 = 25;
    pub const H3: u8 = 26;
    pub const JL: u8 = 27;
    pub const JV: u8 = 28;
    pub const JT: u8 = 29;
    pub const RI: u8 = 30;
    pub const CB: u8 = 31;
    pub const EB: u8 = 32;
    pub const EM: u8 = 33;
    pub const ZWJ: u8 = 34;
    pub const SA: u8 = 35;
    pub const SG: u8 = 36;
    pub const SP: u8 = 37;
    pub const CR: u8 = 38;
    pub const LF: u8 = 39;
    pub const BK: u8 = 40;
}

use class::*;

/// What the table allows between a pair.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Pair {
    /// Never.
    Pb,
    /// Always.
    Db,
    /// Only after spaces.
    Ib,
    /// A combining mark: after spaces it breaks, else it takes the class
    /// before it.
    Ci,
    /// As Ci, without the break after spaces.
    Cp,
    /// Never after a Hebrew letter and a hyphen, else always.
    Hh,
    /// Only before wide characters or after spaces (LB30).
    Iw,
}

use Pair::{Cp as CP_, Db as DB, Hh as HH, Ib as IB, Ci as CI, Iw as IW, Pb as PB};

const TABLE_SIZE: usize = ZWJ as usize;

/// Rows: the class before; columns: the class after.
#[rustfmt::skip]
const PAIRS: [[Pair; TABLE_SIZE]; TABLE_SIZE] = [
    /*            OP  CL  CP  QU  Pi  Pf  GL  NS  EX  SY  IS  PR  PO  NU  AL  HL  ID  IN  HY  BA  BB  B2  ZW  CM  WJ  H2  H3  JL  JV  JT  RI  CB  EB  EM */
    /* OP */   [ PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, CP_,PB, PB, PB, PB, PB, PB, PB, PB, PB, PB ],
    /* CL */   [ DB, PB, PB, IB, IB, PB, IB, PB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* CP */   [ DB, PB, PB, IB, IB, PB, IB, PB, PB, PB, PB, DB, DB, IB, IB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* QU */   [ IB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB ],
    /* Pi */   [ PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, PB, CP_,PB, PB, PB, PB, PB, PB, PB, PB, PB, PB ],
    /* Pf */   [ IB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB ],
    /* GL */   [ IB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB ],
    /* NS */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* EX */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* SY */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, DB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* IS */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, IB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* PR */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, IB, IB, IB, IB, IB, IB, IB, DB, DB, PB, CI, PB, IB, IB, IB, IB, IB, DB, DB, IB, IB ],
    /* PO */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, IB, IB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* NU */   [ IW, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* AL */   [ IW, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* HL */   [ IW, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, DB, IB, CI, CI, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* ID */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* IN */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* HY */   [ HH, PB, PB, IB, IB, PB, HH, IB, PB, PB, PB, HH, HH, IB, HH, HH, HH, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB ],
    /* BA */   [ HH, PB, PB, IB, IB, PB, HH, IB, PB, PB, PB, HH, HH, HH, HH, HH, HH, IB, IB, IB, HH, HH, PB, CI, PB, HH, HH, HH, HH, HH, HH, DB, DB, DB ],
    /* BB */   [ IB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, DB, IB, IB ],
    /* B2 */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, DB, PB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* ZW */   [ DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* CM */   [ IB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, IB, IB, IB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* WJ */   [ IB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, IB, PB, CI, PB, IB, IB, IB, IB, IB, IB, IB, IB, IB ],
    /* H2 */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, IB, IB, DB, DB, DB, DB ],
    /* H3 */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, IB, DB, DB, DB, DB ],
    /* JL */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, IB, IB, IB, IB, DB, DB, DB, DB, DB ],
    /* JV */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, IB, IB, DB, DB, DB, DB ],
    /* JT */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, IB, DB, DB, DB, DB ],
    /* RI */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, DB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, IB, DB, DB, DB ],
    /* CB */   [ DB, PB, PB, IB, IB, PB, IB, DB, PB, PB, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
    /* EB */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, IB ],
    /* EM */   [ DB, PB, PB, IB, IB, PB, IB, IB, PB, PB, PB, DB, IB, DB, DB, DB, DB, IB, IB, IB, DB, DB, PB, CI, PB, DB, DB, DB, DB, DB, DB, DB, DB, DB ],
];

/// LB25's number state: what kind of character came last in a number, and
/// what the next one does to it.
#[derive(Copy, Clone, PartialEq, Eq)]
enum NumberKind {
    Other,
    PrefixPostfix,
    OpenHyphen,
    Digit,
    Separator,
    Close,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum NumberStep {
    None,
    Start,
    Continue,
    Break,
}

fn number_step(last: NumberKind, current: NumberKind) -> NumberStep {
    use NumberKind::*;
    use NumberStep::{Break as B, Continue as C, None as N, Start as S};
    let row = match last {
        Other => [N, S, S, S, N, N],
        PrefixPostfix => [N, S, C, C, N, N],
        OpenHyphen => [N, S, S, C, N, N],
        Digit => [B, B, B, C, C, C],
        Separator => [B, B, B, C, C, C],
        Close => [B, C, B, B, B, B],
    };
    row[current as usize]
}

fn number_kind(class: u8, character_category: i8) -> NumberKind {
    match class {
        // An ambiguous maths symbol in a number counts as a separator.
        AL if character_category == category::MATH_SYMBOL => NumberKind::Separator,
        PR | PO => NumberKind::PrefixPostfix,
        OP | HY => NumberKind::OpenHyphen,
        NU => NumberKind::Digit,
        SY | IS => NumberKind::Separator,
        CL | CP => NumberKind::Close,
        _ => NumberKind::Other,
    }
}

#[derive(Copy, Clone)]
struct Properties {
    class: u8,
    category: i8,
    east_asian_width: i32,
    pictographic: bool,
}

/// ICU's class, with NL as BK, CJ as NS, the virama classes as marks, and
/// AI, XX and the rest as letters.
fn class_of(c: u32) -> u8 {
    match icu::int_property(c, icu::PROPERTY_LINE_BREAK) {
        lb::OPEN_PUNCTUATION => OP,
        lb::CLOSE_PUNCTUATION => CL,
        lb::CLOSE_PARENTHESIS => CP,
        lb::QUOTATION => QU,
        lb::GLUE => GL,
        lb::NONSTARTER | lb::CONDITIONAL_JAPANESE_STARTER => NS,
        lb::EXCLAMATION => EX,
        lb::BREAK_SYMBOLS => SY,
        lb::INFIX_NUMERIC => IS,
        lb::PREFIX_NUMERIC => PR,
        lb::POSTFIX_NUMERIC => PO,
        lb::NUMERIC => NU,
        lb::HEBREW_LETTER => HL,
        lb::IDEOGRAPHIC => ID,
        lb::INSEPARABLE => IN,
        lb::HYPHEN => HY,
        lb::BREAK_AFTER => BA,
        lb::BREAK_BEFORE => BB,
        lb::BREAK_BOTH => B2,
        lb::ZWSPACE => ZW,
        lb::COMBINING_MARK | lb::VIRAMA_FINAL | lb::VIRAMA => CM,
        lb::WORD_JOINER => WJ,
        lb::H2 => H2,
        lb::H3 => H3,
        lb::JL => JL,
        lb::JV => JV,
        lb::JT => JT,
        lb::REGIONAL_INDICATOR => RI,
        lb::CONTINGENT_BREAK => CB,
        lb::E_BASE => EB,
        lb::E_MODIFIER => EM,
        lb::ZWJ => ZWJ,
        lb::COMPLEX_CONTEXT => SA,
        lb::SURROGATE => SG,
        lb::SPACE => SP,
        lb::CARRIAGE_RETURN => CR,
        lb::LINE_FEED => LF,
        lb::MANDATORY_BREAK | lb::NEXT_LINE => BK,
        _ => AL,
    }
}

fn look_up(c: u32) -> Properties {
    Properties {
        class: class_of(c),
        category: icu::char_type(c),
        east_asian_width: icu::int_property(c, icu::PROPERTY_EAST_ASIAN_WIDTH),
        pictographic: icu::has_binary_property(c, icu::PROPERTY_EXTENDED_PICTOGRAPHIC),
    }
}

fn properties(c: u32) -> Properties {
    // ASCII from a table: long lines would add up four lookups a character.
    static ASCII: OnceLock<Vec<Properties>> = OnceLock::new();
    if c < 128 {
        ASCII.get_or_init(|| (0..128).map(look_up).collect())[c as usize]
    } else {
        look_up(c)
    }
}

fn is_lead(unit: u16) -> bool {
    (0xD800..0xDC00).contains(&unit)
}

fn is_trail(unit: u16) -> bool {
    (0xDC00..0xE000).contains(&unit)
}

fn supplementary(lead: u16, trail: u16) -> u32 {
    0x10000 + ((u32::from(lead) - 0xD800) << 10) + (u32::from(trail) - 0xDC00)
}

/// The code point at `i`, a pair taken whole, and how many units it took.
fn code_point(text: &[u16], i: usize) -> (u32, usize) {
    let unit = text[i];
    if is_lead(unit) && i + 1 < text.len() && is_trail(text[i + 1]) {
        (supplementary(unit, text[i + 1]), 2)
    } else {
        (u32::from(unit), 1)
    }
}

/// The pair table's break opportunities, without the extra breaks after
/// white space.
fn pair_table_breaks(text: &[u16]) -> Vec<bool> {
    let length = text.len();
    let mut breaks = vec![false; length + 1];
    if length == 0 {
        return breaks;
    }

    let mut number_start = 0;
    let mut number_last = NumberKind::Other;
    // LB10 at the start: as after a line feed.
    let mut before = LF;
    let mut class = before;
    let mut last_properties = properties(u32::from('\n'));

    let mut i = 0;
    while i < length {
        let position = i;
        let (c, units) = code_point(text, i);
        i += units - 1;
        let props = properties(c);
        let mut next = props.class;
        let is_mark = props.category == category::NON_SPACING_MARK
            || props.category == category::COMBINING_SPACING_MARK;

        // Korean breaks at spaces (LB27 tailored), always.
        if (H2..=JT).contains(&next) || ((0x3130..=0x318F).contains(&c) && next == ID) {
            next = AL;
        } else {
            if next == SA && is_mark {
                next = CM;
            }
            if next == CM && (before == ZW || before >= SP) {
                next = AL;
            }
        }
        // LB1.
        if next == SA && is_mark {
            next = CM;
        }

        if next == QU {
            if props.category == category::INITIAL_PUNCTUATION {
                // LB15a.
                if [BK, CR, LF, OP, QU, QU_PI, QU_PF, GL, SP, ZW].contains(&before) {
                    next = QU_PI;
                }
            } else if props.category == category::FINAL_PUNCTUATION {
                // LB15b.
                let after = if i + 1 < length { class_of(code_point(text, i + 1).0) } else { LF };
                if [SP, GL, WJ, CL, QU, QU_PI, QU_PF, CP, EX, IS, SY, BK, CR, LF, ZW].contains(&after) {
                    next = QU_PF;
                }
            }
        }

        let mut update_class = true;
        if before >= CR {
            // LB4, LB5.
            if before > CR || next != LF {
                breaks[position] = true;
            }
            if next == CM || next == ZWJ {
                class = AL;
                update_class = false;
            }
        } else if next >= SP {
            // LB6, LB7: no break before hard breaks or spaces.
            update_class = next > SP;
        } else if (next == CM || next == ZWJ) && before != ZW && before < SP {
            // LB9.
            update_class = false;
        } else if before == ZWJ {
            // LB8a.
        } else {
            // LB25.
            let current = number_kind(next, props.category);
            match number_step(number_last, current) {
                NumberStep::Break => {
                    for slot in breaks.iter_mut().take(position).skip(number_start + 1) {
                        *slot = false;
                    }
                    number_last = NumberKind::Other;
                }
                NumberStep::None => number_last = NumberKind::Other,
                NumberStep::Start => {
                    number_start = i;
                    number_last = current;
                }
                NumberStep::Continue => number_last = current,
            }

            if next == RI && before == RI {
                // LB30a.
                next = SP;
            } else if next == EM && last_properties.category == category::UNASSIGNED && last_properties.pictographic {
                // LB30b.
            } else {
                if class >= SA {
                    class = AL;
                }
                // LB10.
                let row = if class == CM || class == ZWJ { AL } else { class };
                let column = if next < ZWJ { next } else { AL };
                match PAIRS[row as usize][column as usize] {
                    Pair::Db => breaks[position] = true,
                    Pair::Ib => {
                        if before == SP {
                            breaks[position] = true;
                        }
                    }
                    Pair::Ci => {
                        if before != SP {
                            update_class = false;
                        } else {
                            breaks[position] = true;
                        }
                    }
                    Pair::Cp => {
                        if before != SP {
                            update_class = false;
                        }
                    }
                    Pair::Hh => {
                        if before != HL {
                            breaks[position] = true;
                        }
                    }
                    Pair::Iw => {
                        let wide = matches!(
                            props.east_asian_width,
                            east_asian_width::FULLWIDTH | east_asian_width::WIDE | east_asian_width::HALFWIDTH
                        );
                        if wide || before == SP {
                            breaks[position] = true;
                        }
                    }
                    Pair::Pb => {}
                }
            }
        }
        if update_class {
            class = next;
            last_properties = props;
        }
        before = next;
        i += 1;
    }

    if number_step(number_last, NumberKind::Other) == NumberStep::Break {
        for slot in breaks.iter_mut().take(length).skip(number_start + 1) {
            *slot = false;
        }
    }
    // LB2, LB3.
    breaks[0] = false;
    breaks[length] = true;
    breaks
}

/// White space a line wraps at: any but the no-break kinds.
fn is_breakable_space(unit: u16) -> bool {
    let ascii_space = unit == 0x20 || (0x09..=0x0D).contains(&unit);
    if unit < 0x80 {
        return ascii_space;
    }
    let c = u32::from(unit);
    let kind = icu::char_type(c);
    let space = ascii_space
        || unit == 0x85
        || kind == category::SPACE_SEPARATOR
        || kind == category::LINE_SEPARATOR
        || kind == category::PARAGRAPH_SEPARATOR;
    space && icu::int_property(c, icu::PROPERTY_DECOMPOSITION_TYPE) != icu::DECOMPOSITION_NOBREAK
}

/// Break attributes, one per UTF-16 position, the end included.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BreakAttributes {
    /// The pair table allows a break before the position.
    pub line_break: Vec<bool>,
    /// The unit at the position is white space a line wraps at.
    pub breakable_space: Vec<bool>,
}

pub fn break_attributes(text: &[u16]) -> BreakAttributes {
    let mut breakable_space: Vec<bool> = text.iter().map(|&unit| is_breakable_space(unit)).collect();
    breakable_space.push(false);
    BreakAttributes { line_break: pair_table_breaks(text), breakable_space }
}

/// Where a line may wrap: the pair table's opportunities, and after any
/// breakable white space.
pub fn line_breaks(text: &[u16]) -> Vec<bool> {
    let BreakAttributes { mut line_break, breakable_space } = break_attributes(text);
    for i in 1..text.len() {
        if breakable_space[i - 1] && !breakable_space[i] {
            line_break[i] = true;
        }
    }
    line_break
}

/// UTF-8 into UTF-16, with the UTF-16 position of every UTF-8 offset (the
/// end included; continuation bytes take their character's).
pub(crate) fn utf16_with_offsets(text: &str) -> (Vec<u16>, Vec<usize>) {
    let mut utf16 = Vec::with_capacity(text.len());
    let mut at = vec![0; text.len() + 1];
    for (offset, c) in text.char_indices() {
        let position = utf16.len();
        for slot in &mut at[offset..offset + c.len_utf8()] {
            *slot = position;
        }
        let mut units = [0; 2];
        utf16.extend_from_slice(c.encode_utf16(&mut units));
    }
    at[text.len()] = utf16.len();
    (utf16, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positions(text: &str) -> Vec<usize> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        line_breaks(&utf16).iter().enumerate().skip(1).filter(|(_, b)| **b).map(|(i, _)| i).collect()
    }

    // The reference opportunities measured on the test laptop: UTF-16
    // positions a break may come before.
    #[test]
    fn break_opportunities_match_reference() {
        let cases: &[(&str, &[usize])] = &[
            (
                "Import the configuration file your VPN provider gives you, such as an Example .ovpn or a Tunnelled .conf file.",
                &[7, 11, 25, 30, 35, 39, 48, 54, 59, 64, 67, 70, 78, 84, 87, 89, 99, 105, 110],
            ),
            (
                "Visit https://danphe.org/c-osdev/chaulagain-os/issues?q=is%3Aopen+label%3Abug for open bugs.",
                &[6, 14, 25, 27, 33, 44, 47, 54, 78, 82, 87, 92],
            ),
            (
                "Files in /usr/share/icons/hicolor/48x48/apps/ and ~/.local/share/icons stay.",
                &[6, 9, 10, 14, 20, 26, 34, 40, 46, 50, 59, 65, 71, 76],
            ),
            ("Prices: $1,234.56, (USD) 12%, -5.5, +3; ranges 10-20 and 3/4.", &[8, 19, 25, 30, 36, 40, 47, 53, 57, 61]),
            (
                "He said \u{201C}hello, world!\u{201D} and \u{2018}goodbye\u{2019}; then (quietly) left\u{2026} really?",
                &[3, 8, 16, 24, 28, 39, 44, 54, 60, 67],
            ),
            (
                "A well-known, state-of-the-art e-mail client\u{2014}fast\u{2014}for everyone.",
                &[2, 7, 14, 20, 23, 27, 31, 33, 38, 44, 45, 49, 50, 54, 63],
            ),
            (
                "中文的换行规则：标点符号「不能」出现在行首，例如，句号。逗号、顿号！",
                &[1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 12, 14, 16, 17, 18, 19, 20, 22, 23, 25, 26, 28, 29, 31, 32, 34],
            ),
            (
                "日本語のテキストはどこでも改行できますが、「括弧」や句読点は例外です。",
                &[
                    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 21, 23, 25, 26, 27, 28, 29, 30,
                    31, 32, 33, 35,
                ],
            ),
            ("한국어 문장은 띄어쓰기 단위로 줄을 바꿉니다. 예를 들어 이 문장처럼.", &[4, 8, 13, 17, 20, 26, 29, 32, 34, 39]),
            (
                "Emoji \u{1F44D}\u{1F3FD} and flags \u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7} with ZWJ \u{1F469}\u{200D}\u{1F4BB} sequences.",
                &[6, 11, 15, 21, 25, 30, 35, 39, 45, 55],
            ),
            (
                "Version 6.8.2 (build 2024-11-27T10:00) on x86_64; 1.5\u{D7} scale, 150 %.",
                &[8, 14, 21, 39, 42, 50, 55, 62, 66, 68],
            ),
            ("Mixed 中文English混排 text, with 数字123和English words.", &[6, 7, 8, 15, 16, 18, 24, 29, 30, 31, 34, 35, 43, 49]),
            ("Tabs\tand  double  spaces, trailing.  ", &[5, 10, 18, 26, 37]),
            ("key=value;another_key=some/long/path.conf,third-item", &[27, 32, 48, 52]),
        ];
        for (text, expected) in cases {
            assert_eq!(positions(text), *expected, "{text}");
        }
    }

    #[test]
    fn empty_text_has_one_position() {
        assert_eq!(line_breaks(&[]), vec![false]);
    }

    #[test]
    fn breakable_space_excludes_no_break_space() {
        let utf16: Vec<u16> = "a b\u{A0}c\u{2009}d".encode_utf16().collect();
        let attributes = break_attributes(&utf16);
        assert_eq!(attributes.breakable_space, vec![false, true, false, false, false, true, false, false]);
    }

    #[test]
    fn utf16_offsets_follow_characters() {
        let (utf16, at) = utf16_with_offsets("a\u{E9}\u{1F44D}b");
        assert_eq!(utf16.len(), 5);
        assert_eq!(at, vec![0, 1, 1, 2, 2, 2, 2, 4, 5]);
    }
}
