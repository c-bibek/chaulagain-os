// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The arithmetic of the Danphe Calculator, apart from its window.
//!
//! - [`Natural`] and [`Decimal`]: exact whole and decimal numbers of any size.
//! - [`Evaluator`]: works out an expression the way the keypad writes it,
//!   such as `200 + 10%` or `1.5 × -2`.
//! - [`Calculator`]: the expression the keys build, what `=` does with it,
//!   and the history of calculations.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// Implements binary operators on values by lending them to the
/// implementation on references, so `a + b` works as well as `&a + &b`.
macro_rules! forward_by_value {
    ($type:ty: $($trait:ident :: $method:ident),+) => {$(
        impl ::std::ops::$trait for $type {
            type Output = $type;

            fn $method(self, other: $type) -> $type {
                ::std::ops::$trait::$method(&self, &other)
            }
        }
    )+};
}

mod calculator;
mod decimal;
mod evaluator;
mod natural;

pub use calculator::Calculator;
pub use decimal::{Decimal, ParseDecimalError};
pub use evaluator::{EvalError, Evaluator};
pub use natural::Natural;
