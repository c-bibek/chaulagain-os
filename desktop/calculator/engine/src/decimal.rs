// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Exact signed decimal numbers.

use std::cmp::Ordering;
use std::error::Error;
use std::fmt::{self, Write as _};
use std::ops::{Add, Div, Mul, Neg, Sub};
use std::str::FromStr;

use crate::Natural;

/// A signed decimal number: a [`Natural`] coefficient times ten to the power
/// of an exponent.
///
/// It is always kept in its shortest form: the coefficient has no trailing
/// zeros, and zero is neither negative nor has an exponent. So `1.000` and
/// `1` are the same value and compare equal.
///
/// Every operation is exact or rounds, half to even, to a number of
/// significant digits: [`Decimal::PRECISION`] for the operators, or as many
/// as the `*_rounded` methods are given. The exponent is an `i64`; parsing
/// keeps it within about ±10^16 and the arithmetic assumes it stays far from
/// the limits of the type.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Decimal {
    coefficient: Natural,
    exponent: i64,
    negative: bool,
}

/// The error from parsing text that is not a decimal number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseDecimalError;

impl fmt::Display for ParseDecimalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("not a decimal number")
    }
}

impl Error for ParseDecimalError {}

impl Decimal {
    /// The significant digits the operators keep.
    pub const PRECISION: u32 = 160;

    /// Zero.
    pub const ZERO: Decimal = Decimal {
        coefficient: Natural::ZERO,
        exponent: 0,
        negative: false,
    };

    /// `coefficient × 10^exponent`, negated when `negative` is set.
    pub fn new(coefficient: Natural, exponent: i64, negative: bool) -> Decimal {
        if coefficient.is_zero() {
            return Decimal::ZERO;
        }
        let zeros = coefficient.trailing_zeros();
        if zeros == 0 {
            return Decimal {
                coefficient,
                exponent,
                negative,
            };
        }
        let (coefficient, _) = coefficient.split_at_digit(zeros);
        Decimal {
            coefficient,
            exponent: exponent + i64::from(zeros),
            negative,
        }
    }

    /// Whether it is zero.
    pub fn is_zero(&self) -> bool {
        self.coefficient.is_zero()
    }

    /// Whether it is below zero.
    pub fn is_negative(&self) -> bool {
        self.negative
    }

    /// Whether it is a whole number.
    pub fn is_integer(&self) -> bool {
        self.exponent >= 0
    }

    /// The power of ten of its leading digit: 2 for 123, -3 for 0.00456,
    /// and 0 for zero.
    pub fn adjusted_exponent(&self) -> i64 {
        if self.is_zero() {
            return 0;
        }
        self.exponent + i64::from(self.coefficient.digit_count()) - 1
    }

    /// Its digits, without trailing zeros.
    pub fn coefficient(&self) -> &Natural {
        &self.coefficient
    }

    /// The power of ten the coefficient is multiplied by.
    pub fn exponent(&self) -> i64 {
        self.exponent
    }

    /// Written out with at most `decimals` digits after the point.
    ///
    /// Rounds half away from zero, then drops trailing zeros and a point
    /// with nothing after it. A value that rounds to zero is `"0"`, never
    /// `"-0"`.
    pub fn to_fixed(&self, decimals: u32) -> String {
        self.rounded_to_decimals(decimals).to_string()
    }

    /// The sum, rounded to `digits` significant digits.
    pub fn add_rounded(&self, other: &Decimal, digits: u32) -> Decimal {
        if self.is_zero() {
            return other.rounded(digits);
        }
        if other.is_zero() {
            return self.rounded(digits);
        }
        let (larger, smaller) = if self.adjusted_exponent() >= other.adjusted_exponent() {
            (self, other)
        } else {
            (other, self)
        };

        // A term that lies wholly below the digits being kept can only decide
        // which way the sum rounds. A single unit a little below those digits,
        // with the same sign, decides it the same way and keeps the sum from
        // growing to the full width between the two.
        let floor = larger.adjusted_exponent() - i64::from(digits) - 3;
        let stand_in;
        let smaller = if smaller.adjusted_exponent() < floor {
            stand_in = Decimal::new(Natural::from(1), floor, smaller.negative);
            &stand_in
        } else {
            smaller
        };

        let exponent = larger.exponent.min(smaller.exponent);
        let x = larger.coefficient.shifted(shift_between(larger.exponent, exponent));
        let y = smaller.coefficient.shifted(shift_between(smaller.exponent, exponent));
        let sum = if larger.negative == smaller.negative {
            Decimal::new(&x + &y, exponent, larger.negative)
        } else if x >= y {
            Decimal::new(&x - &y, exponent, larger.negative)
        } else {
            Decimal::new(&y - &x, exponent, smaller.negative)
        };
        sum.rounded(digits)
    }

    /// The difference, rounded to `digits` significant digits.
    pub fn sub_rounded(&self, other: &Decimal, digits: u32) -> Decimal {
        self.add_rounded(&-other, digits)
    }

    /// The product, rounded to `digits` significant digits.
    pub fn mul_rounded(&self, other: &Decimal, digits: u32) -> Decimal {
        if self.is_zero() || other.is_zero() {
            return Decimal::ZERO;
        }
        Decimal::new(
            &self.coefficient * &other.coefficient,
            self.exponent + other.exponent,
            self.negative != other.negative,
        )
        .rounded(digits)
    }

    /// The quotient, rounded to `digits` significant digits; `None` when
    /// `divisor` is zero.
    pub fn div_rounded(&self, divisor: &Decimal, digits: u32) -> Option<Decimal> {
        if divisor.is_zero() {
            return None;
        }
        if self.is_zero() {
            return Some(Decimal::ZERO);
        }
        // Enough digits of quotient for the precision, and two more.
        let shift = digits
            .saturating_add(2)
            .saturating_add(divisor.coefficient.digit_count())
            .saturating_sub(self.coefficient.digit_count());
        let (mut quotient, remainder) = self.coefficient.shifted(shift).div_rem(&divisor.coefficient)?;
        let mut exponent = self.exponent - divisor.exponent - i64::from(shift);
        if !remainder.is_zero() {
            // The quotient goes on past these digits: a final 1 stands for
            // the rest, so it can never be taken for an exact half.
            quotient = quotient * 10 + Natural::from(1);
            exponent -= 1;
        }
        Some(
            Decimal::new(quotient, exponent, self.negative != divisor.negative).rounded(digits),
        )
    }

    /// Rounded half to even to `digits` significant digits.
    pub fn rounded(&self, digits: u32) -> Decimal {
        let count = self.coefficient.digit_count();
        if count <= digits {
            return self.clone();
        }
        let dropped = count - digits;
        let (kept, remainder) = self.coefficient.split_at_digit(dropped);
        let round_up = match (&remainder * 2).cmp(&Natural::power_of_ten(dropped)) {
            Ordering::Less => false,
            Ordering::Equal => kept.is_odd(),
            Ordering::Greater => true,
        };
        let kept = if round_up { kept + Natural::from(1) } else { kept };
        Decimal::new(kept, self.exponent + i64::from(dropped), self.negative)
    }

    /// Rounded half away from zero to `decimals` digits after the point.
    fn rounded_to_decimals(&self, decimals: u32) -> Decimal {
        let exponent = -i64::from(decimals);
        if self.is_zero() || self.exponent >= exponent {
            return self.clone();
        }
        let kept = match u32::try_from(exponent - self.exponent) {
            Ok(dropped) if dropped <= self.coefficient.digit_count() => {
                let (kept, remainder) = self.coefficient.split_at_digit(dropped);
                if &remainder * 2 >= Natural::power_of_ten(dropped) {
                    kept + Natural::from(1)
                } else {
                    kept
                }
            }
            // Every digit lies below the first one dropped, so it is less
            // than half a unit of the last decimal kept.
            _ => Natural::ZERO,
        };
        Decimal::new(kept, exponent, self.negative)
    }

    /// The sign as an ordering against zero.
    fn sign(&self) -> Ordering {
        if self.is_zero() {
            Ordering::Equal
        } else if self.negative {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    }
}

/// How far a coefficient at `exponent` moves to line up with `lowest`, which
/// is no larger. Within this module the gap is bounded by the digits a sum
/// keeps; a larger one could not be held in memory anyway.
fn shift_between(exponent: i64, lowest: i64) -> u32 {
    u32::try_from(exponent - lowest).unwrap_or(u32::MAX)
}

/// Compares the sizes of two nonzero numbers, ignoring their signs.
fn compare_magnitudes(a: &Decimal, b: &Decimal) -> Ordering {
    let a_digits = a.coefficient.digit_count();
    let b_digits = b.coefficient.digit_count();
    let a_end = a.exponent + i64::from(a_digits);
    let b_end = b.exponent + i64::from(b_digits);
    a_end.cmp(&b_end).then_with(|| {
        // Leading digits in the same place: line the coefficients up.
        if a_digits <= b_digits {
            a.coefficient.shifted(b_digits - a_digits).cmp(&b.coefficient)
        } else {
            a.coefficient.cmp(&b.coefficient.shifted(a_digits - b_digits))
        }
    })
}

impl FromStr for Decimal {
    type Err = ParseDecimalError;

    /// Reads `123`, `-1.5`, `.5`, `2.`, `1e-3` or `6.02E23`: an optional
    /// sign, digits with at most one point among them, and an optional
    /// exponent of at most about 10^16.
    fn from_str(text: &str) -> Result<Decimal, ParseDecimalError> {
        let (negative, text) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };

        let bytes = text.as_bytes();
        let mut digits = String::with_capacity(bytes.len());
        let mut exponent: i64 = 0;
        let mut point = false;
        let mut end = 0;
        while let Some(&byte) = bytes.get(end) {
            match byte {
                b'0'..=b'9' => {
                    digits.push(char::from(byte));
                    if point {
                        exponent -= 1;
                    }
                }
                b'.' if !point => point = true,
                _ => break,
            }
            end += 1;
        }
        if digits.is_empty() {
            return Err(ParseDecimalError);
        }

        if let Some((&marker, rest)) = bytes[end..].split_first() {
            if marker != b'e' && marker != b'E' {
                return Err(ParseDecimalError);
            }
            let (negative_power, power) = match rest.split_first() {
                Some((b'-', power)) => (true, power),
                Some((b'+', power)) => (false, power),
                _ => (false, rest),
            };
            if power.is_empty() {
                return Err(ParseDecimalError);
            }
            let mut value: i64 = 0;
            for &byte in power {
                if !byte.is_ascii_digit() || value > 1_000_000_000_000_000 {
                    return Err(ParseDecimalError);
                }
                value = value * 10 + i64::from(byte - b'0');
            }
            exponent += if negative_power { -value } else { value };
        }

        let coefficient = Natural::from_digits(&digits).ok_or(ParseDecimalError)?;
        Ok(Decimal::new(coefficient, exponent, negative))
    }
}

impl fmt::Display for Decimal {
    /// Every digit, with a point where needed and never an exponent: a
    /// number like 1e1000000 is written with a million zeros.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            return formatter.write_char('0');
        }
        if self.negative {
            formatter.write_char('-')?;
        }
        let digits = self.coefficient.to_string();
        if self.exponent >= 0 {
            formatter.write_str(&digits)?;
            return write_zeros(formatter, self.exponent);
        }
        // Where the point goes, counted in digits from the left.
        let point = digits.len() as i64 + self.exponent;
        if point <= 0 {
            formatter.write_str("0.")?;
            write_zeros(formatter, -point)?;
            formatter.write_str(&digits)
        } else {
            let (whole, fraction) = digits.split_at(point as usize);
            write!(formatter, "{whole}.{fraction}")
        }
    }
}

fn write_zeros(formatter: &mut fmt::Formatter<'_>, count: i64) -> fmt::Result {
    (0..count).try_for_each(|_| formatter.write_char('0'))
}

impl From<i64> for Decimal {
    fn from(value: i64) -> Decimal {
        Decimal::new(Natural::from(value.unsigned_abs()), 0, value < 0)
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Decimal) -> Ordering {
        self.sign().cmp(&other.sign()).then_with(|| match self.sign() {
            Ordering::Equal => Ordering::Equal,
            Ordering::Greater => compare_magnitudes(self, other),
            Ordering::Less => compare_magnitudes(self, other).reverse(),
        })
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Decimal) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Neg for &Decimal {
    type Output = Decimal;

    fn neg(self) -> Decimal {
        Decimal {
            negative: !self.negative && !self.is_zero(),
            ..self.clone()
        }
    }
}

impl Neg for Decimal {
    type Output = Decimal;

    fn neg(self) -> Decimal {
        -&self
    }
}

impl Add for &Decimal {
    type Output = Decimal;

    fn add(self, other: &Decimal) -> Decimal {
        self.add_rounded(other, Decimal::PRECISION)
    }
}

impl Sub for &Decimal {
    type Output = Decimal;

    fn sub(self, other: &Decimal) -> Decimal {
        self.sub_rounded(other, Decimal::PRECISION)
    }
}

impl Mul for &Decimal {
    type Output = Decimal;

    fn mul(self, other: &Decimal) -> Decimal {
        self.mul_rounded(other, Decimal::PRECISION)
    }
}

impl Div for &Decimal {
    type Output = Decimal;

    /// # Panics
    ///
    /// When `divisor` is zero, as with integers; see
    /// [`Decimal::div_rounded`].
    fn div(self, divisor: &Decimal) -> Decimal {
        match self.div_rounded(divisor, Decimal::PRECISION) {
            Some(quotient) => quotient,
            None => panic!("divided a decimal by zero"),
        }
    }
}

forward_by_value!(Decimal: Add::add, Sub::sub, Mul::mul, Div::div);
