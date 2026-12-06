// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Whole numbers of any size: the digits of a [`Decimal`](crate::Decimal).

use std::cmp::Ordering;
use std::fmt;
use std::num::NonZeroU32;
use std::ops::{Add, Mul, Sub};

/// [`Natural::BASE`] widened, for products and carries.
const BASE: u64 = Natural::BASE as u64;
/// Decimal digits per limb.
const LIMB_DIGITS: u32 = 9;
/// Ten to each power that fits inside one limb.
const POWERS_OF_TEN: [u32; LIMB_DIGITS as usize] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
];

/// A whole number of any size.
///
/// The digits are stored nine to a limb, lowest limb first, and the highest
/// limb is never zero. Zero therefore has no limbs, every number has exactly
/// one representation, and the derived equality is equality of value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Natural {
    limbs: Vec<u32>,
}

impl Natural {
    /// The value one limb counts up to: each limb is nine decimal digits.
    pub const BASE: u32 = 1_000_000_000;

    /// Zero.
    pub const ZERO: Natural = Natural { limbs: Vec::new() };

    /// Builds a number from limbs that may have zeros on top.
    fn from_limbs(mut limbs: Vec<u32>) -> Natural {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        Natural { limbs }
    }

    /// The number the ASCII digits spell out, leading zeros allowed.
    ///
    /// `None` for an empty string or for anything other than `0`–`9`,
    /// including a sign.
    pub fn from_digits(digits: &str) -> Option<Natural> {
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let limbs = digits
            .as_bytes()
            .rchunks(LIMB_DIGITS as usize)
            .map(|chunk| chunk.iter().fold(0, |limb, byte| limb * 10 + u32::from(byte - b'0')))
            .collect();
        Some(Natural::from_limbs(limbs))
    }

    /// Ten to the power of `exponent`.
    pub fn power_of_ten(exponent: u32) -> Natural {
        Natural::from(1).shifted(exponent)
    }

    /// Whether it is zero.
    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Whether it is odd. The base is even, so the lowest limb decides.
    pub fn is_odd(&self) -> bool {
        self.limbs.first().is_some_and(|limb| limb % 2 == 1)
    }

    /// How many decimal digits it is written with; zero has none.
    pub fn digit_count(&self) -> u32 {
        match self.limbs.split_last() {
            None => 0,
            Some((&top, below)) => below.len() as u32 * LIMB_DIGITS + limb_digits(top),
        }
    }

    /// How many zeros it ends with; zero has none.
    pub fn trailing_zeros(&self) -> u32 {
        let Some((index, &limb)) = self.limbs.iter().enumerate().find(|(_, limb)| **limb != 0)
        else {
            return 0;
        };
        let mut zeros = index as u32 * LIMB_DIGITS;
        let mut rest = limb;
        while rest % 10 == 0 {
            rest /= 10;
            zeros += 1;
        }
        zeros
    }

    /// It times ten to the power of `exponent`.
    pub fn shifted(&self, exponent: u32) -> Natural {
        if self.is_zero() {
            return Natural::ZERO;
        }
        let mut limbs = vec![0; (exponent / LIMB_DIGITS) as usize];
        match exponent % LIMB_DIGITS {
            0 => limbs.extend_from_slice(&self.limbs),
            part => limbs.extend(self.times_small(POWERS_OF_TEN[part as usize]).limbs),
        }
        Natural { limbs }
    }

    /// It minus `other`, or `None` when `other` is the larger.
    pub fn checked_sub(&self, other: &Natural) -> Option<Natural> {
        if self < other {
            return None;
        }
        let mut limbs = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0;
        for (index, &limb) in self.limbs.iter().enumerate() {
            let taken = other.limbs.get(index).copied().unwrap_or(0) + borrow;
            if limb >= taken {
                limbs.push(limb - taken);
                borrow = 0;
            } else {
                limbs.push(limb + Natural::BASE - taken);
                borrow = 1;
            }
        }
        Some(Natural::from_limbs(limbs))
    }

    /// The quotient and the remainder of dividing by `divisor`, or `None`
    /// when the divisor is zero.
    pub fn div_rem(&self, divisor: &Natural) -> Option<(Natural, Natural)> {
        match divisor.limbs.as_slice() {
            [] => None,
            _ if self < divisor => Some((Natural::ZERO, self.clone())),
            &[small] => {
                let (quotient, remainder) = self.div_rem_limb(small);
                Some((quotient, Natural::from(u64::from(remainder))))
            }
            _ => Some(self.long_division(divisor)),
        }
    }

    /// The quotient and the remainder of dividing by a divisor that fits in
    /// a machine word.
    pub fn div_rem_u32(&self, divisor: NonZeroU32) -> (Natural, u32) {
        self.div_rem_limb(divisor.get())
    }

    /// The digits above and below a decimal position: it divided by ten to
    /// the power of `position`, and the remainder.
    pub(crate) fn split_at_digit(&self, position: u32) -> (Natural, Natural) {
        let whole = (position / LIMB_DIGITS) as usize;
        if whole >= self.limbs.len() {
            return (Natural::ZERO, self.clone());
        }
        let (low, high) = self.limbs.split_at(whole);
        let high = Natural { limbs: high.to_vec() };
        let (quotient, rest) = high.div_rem_limb(POWERS_OF_TEN[(position % LIMB_DIGITS) as usize]);
        let mut remainder = low.to_vec();
        remainder.push(rest);
        (quotient, Natural::from_limbs(remainder))
    }

    fn plus(&self, other: &Natural) -> Natural {
        let (long, short) = if self.limbs.len() >= other.limbs.len() {
            (self, other)
        } else {
            (other, self)
        };
        let mut limbs = Vec::with_capacity(long.limbs.len() + 1);
        let mut carry = 0;
        for (index, &limb) in long.limbs.iter().enumerate() {
            let sum = limb + short.limbs.get(index).copied().unwrap_or(0) + carry;
            if sum >= Natural::BASE {
                limbs.push(sum - Natural::BASE);
                carry = 1;
            } else {
                limbs.push(sum);
                carry = 0;
            }
        }
        limbs.push(carry);
        Natural::from_limbs(limbs)
    }

    fn times(&self, other: &Natural) -> Natural {
        if self.is_zero() || other.is_zero() {
            return Natural::ZERO;
        }
        // Each column stays below BASE between rows, and a row's carry never
        // reaches BASE, so the column above a row is free for its last carry.
        let mut columns = vec![0u64; self.limbs.len() + other.limbs.len()];
        for (row, &factor) in self.limbs.iter().enumerate() {
            let mut carry = 0;
            for (offset, &limb) in other.limbs.iter().enumerate() {
                let column = &mut columns[row + offset];
                let value = *column + u64::from(factor) * u64::from(limb) + carry;
                *column = value % BASE;
                carry = value / BASE;
            }
            columns[row + other.limbs.len()] = carry;
        }
        Natural::from_limbs(columns.into_iter().map(|column| column as u32).collect())
    }

    fn times_small(&self, factor: u32) -> Natural {
        if factor == 0 || self.is_zero() {
            return Natural::ZERO;
        }
        let mut limbs = Vec::with_capacity(self.limbs.len() + 2);
        let mut carry = 0;
        for &limb in &self.limbs {
            let value = u64::from(limb) * u64::from(factor) + carry;
            limbs.push((value % BASE) as u32);
            carry = value / BASE;
        }
        // A factor above BASE can leave a carry of two limbs.
        while carry > 0 {
            limbs.push((carry % BASE) as u32);
            carry /= BASE;
        }
        Natural::from_limbs(limbs)
    }

    /// Division by a single nonzero limb, or anything up to `u32::MAX`.
    fn div_rem_limb(&self, divisor: u32) -> (Natural, u32) {
        let divisor = u64::from(divisor);
        let mut quotient = vec![0; self.limbs.len()];
        let mut rest = 0;
        for (index, &limb) in self.limbs.iter().enumerate().rev() {
            // rest < divisor, so this quotient digit is below BASE.
            let value = rest * BASE + u64::from(limb);
            quotient[index] = (value / divisor) as u32;
            rest = value % divisor;
        }
        (Natural::from_limbs(quotient), rest as u32)
    }

    /// Schoolbook long division for a divisor of two limbs or more that is
    /// not larger than the dividend.
    ///
    /// Both are first scaled so the divisor's top limb is at least half the
    /// base; then the quotient limb guessed from the top two limbs of each
    /// window is at most one too large once the second divisor limb has
    /// been checked, and that case is caught by the subtraction going below
    /// zero.
    fn long_division(&self, divisor: &Natural) -> (Natural, Natural) {
        let length = divisor.limbs.len();
        let steps = self.limbs.len() - length;
        let scale = Natural::BASE / (divisor.limbs[length - 1] + 1);
        let scaled_divisor = divisor.times_small(scale).limbs;
        let mut window = self.times_small(scale).limbs;
        window.resize(self.limbs.len() + 1, 0);

        let top = u64::from(scaled_divisor[length - 1]);
        let next = u64::from(scaled_divisor[length - 2]);
        let mut quotient = vec![0; steps + 1];
        for step in (0..=steps).rev() {
            let leading = u64::from(window[step + length]) * BASE + u64::from(window[step + length - 1]);
            let mut guess = leading / top;
            let mut rest = leading % top;
            let third = u64::from(window[step + length - 2]);
            while guess >= BASE || guess * next > rest * BASE + third {
                guess -= 1;
                rest += top;
                if rest >= BASE {
                    break;
                }
            }

            // Take guess × divisor away from the window's length + 1 limbs.
            let mut carry = 0;
            let mut borrow = 0;
            for (offset, &limb) in scaled_divisor.iter().enumerate() {
                let product = guess * u64::from(limb) + carry;
                carry = product / BASE;
                let taken = product % BASE + borrow;
                let held = u64::from(window[step + offset]);
                if held >= taken {
                    window[step + offset] = (held - taken) as u32;
                    borrow = 0;
                } else {
                    window[step + offset] = (held + BASE - taken) as u32;
                    borrow = 1;
                }
            }
            let taken = carry + borrow;
            let held = u64::from(window[step + length]);
            if held >= taken {
                window[step + length] = (held - taken) as u32;
            } else {
                // The guess was one too many: add the divisor back once. The
                // top limb wraps back to what it should be, which is zero.
                guess -= 1;
                let mut carry = 0;
                for (offset, &limb) in scaled_divisor.iter().enumerate() {
                    let sum = window[step + offset] + limb + carry;
                    if sum >= Natural::BASE {
                        window[step + offset] = sum - Natural::BASE;
                        carry = 1;
                    } else {
                        window[step + offset] = sum;
                        carry = 0;
                    }
                }
                window[step + length] = ((held + BASE + u64::from(carry) - taken) % BASE) as u32;
            }
            quotient[step] = guess as u32;
        }

        window.truncate(length);
        let (remainder, _) = Natural::from_limbs(window).div_rem_limb(scale);
        (Natural::from_limbs(quotient), remainder)
    }
}

/// The decimal digits of one limb; zero is written with one.
fn limb_digits(limb: u32) -> u32 {
    POWERS_OF_TEN[1..]
        .iter()
        .take_while(|&&power| limb >= power)
        .count() as u32
        + 1
}

impl From<u64> for Natural {
    fn from(mut value: u64) -> Natural {
        let mut limbs = Vec::new();
        while value > 0 {
            limbs.push((value % BASE) as u32);
            value /= BASE;
        }
        Natural { limbs }
    }
}

impl Ord for Natural {
    fn cmp(&self, other: &Natural) -> Ordering {
        self.limbs
            .len()
            .cmp(&other.limbs.len())
            .then_with(|| self.limbs.iter().rev().cmp(other.limbs.iter().rev()))
    }
}

impl PartialOrd for Natural {
    fn partial_cmp(&self, other: &Natural) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Natural {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((top, below)) = self.limbs.split_last() else {
            return formatter.write_str("0");
        };
        write!(formatter, "{top}")?;
        for limb in below.iter().rev() {
            write!(formatter, "{limb:09}")?;
        }
        Ok(())
    }
}

impl Add for &Natural {
    type Output = Natural;

    fn add(self, other: &Natural) -> Natural {
        self.plus(other)
    }
}

impl Sub for &Natural {
    type Output = Natural;

    /// # Panics
    ///
    /// When `other` is the larger, as with unsigned integers; see
    /// [`Natural::checked_sub`].
    fn sub(self, other: &Natural) -> Natural {
        match self.checked_sub(other) {
            Some(difference) => difference,
            None => panic!("subtracted a larger natural number from a smaller one"),
        }
    }
}

impl Mul for &Natural {
    type Output = Natural;

    fn mul(self, other: &Natural) -> Natural {
        self.times(other)
    }
}

impl Mul<u32> for &Natural {
    type Output = Natural;

    fn mul(self, factor: u32) -> Natural {
        self.times_small(factor)
    }
}

impl Mul<u32> for Natural {
    type Output = Natural;

    fn mul(self, factor: u32) -> Natural {
        self.times_small(factor)
    }
}

forward_by_value!(Natural: Add::add, Sub::sub, Mul::mul);
