// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Whole and decimal numbers.

use std::num::NonZeroU32;

use danphe_calculator_engine::{Decimal, Natural};

fn parsed(text: &str) -> Decimal {
    text.parse()
        .unwrap_or_else(|_| panic!("{text:?} should be a decimal"))
}

fn natural(digits: &str) -> Natural {
    Natural::from_digits(digits).unwrap_or_else(|| panic!("{digits:?} should be digits"))
}

#[test]
fn natural_digits_round_trip() {
    for digits in ["0", "1", "999999999", "1000000000", "123456789012345678901234567890"] {
        assert_eq!(natural(digits).to_string(), digits);
    }
    assert_eq!(natural("000123").to_string(), "123");
    assert_eq!(Natural::from_digits(""), None);
    assert_eq!(Natural::from_digits("12a"), None);
}

#[test]
fn natural_counts() {
    assert_eq!(Natural::default().digit_count(), 0);
    assert_eq!(Natural::from(7).digit_count(), 1);
    assert_eq!(Natural::from(1_000_000_000).digit_count(), 10);
    assert_eq!(Natural::power_of_ten(25).digit_count(), 26);
    assert_eq!(Natural::power_of_ten(25).trailing_zeros(), 25);
    assert_eq!(Natural::from(120).trailing_zeros(), 1);
}

#[test]
fn natural_arithmetic() {
    let a = natural("123456789123456789123456789");
    let b = natural("987654321987654321");
    assert_eq!((&a + &b).to_string(), "123456790111111111111111110");
    assert_eq!((&a - &b).to_string(), "123456788135802467135802468");
    assert_eq!((&a * &b).to_string(), "121932631356500531469135800347203169112635269");
    assert_eq!((&a * 1000).to_string(), "123456789123456789123456789000");
    assert_eq!(a.shifted(11).to_string(), "12345678912345678912345678900000000000");
    let (quotient, remainder) = a.div_rem(&b).expect("the divisor is not zero");
    assert_eq!(quotient.to_string(), "124999998");
    assert_eq!(remainder.to_string(), "850308642973765431");
    let (small, rest) = a.div_rem_u32(NonZeroU32::new(1000).expect("not zero"));
    assert_eq!(rest, 789);
    assert_eq!(small.to_string(), "123456789123456789123456");
}

/// Every quotient and remainder put back together give the dividend.
#[test]
fn natural_division_reconstructs() {
    fn random_natural(random: &mut Twister64, limbs: u64) -> Natural {
        let mut value = Natural::default();
        for _ in 0..limbs {
            value = value.shifted(9) + Natural::from(random.next_u64() % u64::from(Natural::BASE));
        }
        value
    }

    let mut random = Twister64::new(20261023);
    for round in 0..3000 {
        let limbs = 1 + random.next_u64() % 12;
        let dividend = random_natural(&mut random, limbs);
        let limbs = 1 + random.next_u64() % 6;
        let mut divisor = random_natural(&mut random, limbs);
        // Divisors with a small or a large top limb test the scaling.
        if round % 3 == 0 {
            divisor = divisor.shifted((random.next_u64() % 9) as u32) + Natural::from(1);
        }
        if divisor.is_zero() {
            continue;
        }
        let (quotient, remainder) = dividend.div_rem(&divisor).expect("the divisor is not zero");
        assert!(remainder < divisor, "{dividend} / {divisor}");
        assert_eq!(&quotient * &divisor + remainder, dividend, "{dividend} / {divisor}");
    }
}

/// The random sequence above is the standard 64-bit twisted feedback
/// generator's, so the seed draws the same cases as it always has.
#[test]
fn twister_matches_its_reference_value() {
    let mut random = Twister64::new(5489);
    let value = (0..10_000).map(|_| random.next_u64()).last();
    assert_eq!(value, Some(9_981_545_732_273_789_042));
}

#[test]
fn decimal_parse_and_print() {
    assert_eq!(parsed("123").to_string(), "123");
    assert_eq!(parsed("-1.50").to_string(), "-1.5");
    assert_eq!(parsed(".5").to_string(), "0.5");
    assert_eq!(parsed("2.").to_string(), "2");
    assert_eq!(parsed("1e-3").to_string(), "0.001");
    assert_eq!(parsed("6.02E23").to_string(), "602000000000000000000000");
    assert_eq!(parsed("0.000").to_string(), "0");
    assert_eq!(parsed("-0").to_string(), "0");
    assert!(!parsed("-0").is_negative());
    for bad in ["", ".", "e5", "1e", "1e+", "1.2.3", "1x", "--1"] {
        assert!(bad.parse::<Decimal>().is_err(), "{bad:?}");
    }
}

#[test]
fn decimal_fixed_format() {
    assert_eq!(parsed("0.33333333333333").to_fixed(10), "0.3333333333");
    assert_eq!(parsed("0.66666666666666").to_fixed(10), "0.6666666667");
    assert_eq!(parsed("2.5").to_fixed(0), "3");
    assert_eq!(parsed("-2.5").to_fixed(0), "-3");
    assert_eq!(parsed("1.10").to_fixed(10), "1.1");
    assert_eq!(parsed("-0.00000000001").to_fixed(10), "0");
    assert_eq!(parsed("0.99999999999").to_fixed(10), "1");
    assert_eq!(parsed("1e-1000").to_fixed(10), "0");
    assert_eq!(parsed("1e12").to_fixed(10), "1000000000000");
}

#[test]
fn decimal_arithmetic() {
    assert_eq!((parsed("0.1") + parsed("0.2")).to_string(), "0.3");
    assert_eq!((parsed("1") - parsed("0.9")).to_string(), "0.1");
    assert_eq!((parsed("1.5") * parsed("-4")).to_string(), "-6");
    assert_eq!((parsed("1") / parsed("8")).to_string(), "0.125");
    assert_eq!((parsed("1e20") + parsed("1")).to_string(), "100000000000000000001");
    assert_eq!((parsed("5") - parsed("5")).to_string(), "0");
    let two_thirds = Decimal::from(2).div_rounded(&Decimal::from(3), 5);
    assert_eq!(two_thirds.map(|value| value.to_string()).as_deref(), Some("0.66667"));
    let third = Decimal::from(1).div_rounded(&Decimal::from(3), 160);
    assert_eq!(third.map(|value| value.coefficient().digit_count()), Some(160));
    // A term far below the precision still rounds the sum the right way.
    assert_eq!(parsed("1").add_rounded(&parsed("1e-500"), 5).to_string(), "1");
    assert_eq!(parsed("1").sub_rounded(&parsed("1e-500"), 5).to_string(), "1");
    assert_eq!(parsed("1.000005").add_rounded(&parsed("1e-500"), 6).to_string(), "1.00001");
    assert_eq!(parsed("1.000005").add_rounded(&parsed("-1e-500"), 6).to_string(), "1");
}

#[test]
fn decimal_rounding() {
    assert_eq!(parsed("12345").rounded(3).to_string(), "12300");
    assert_eq!(parsed("12350").rounded(3).to_string(), "12400");
    assert_eq!(parsed("12450").rounded(3).to_string(), "12400");
    assert_eq!(parsed("99999").rounded(3).to_string(), "100000");
}

#[test]
fn decimal_comparison() {
    assert!(parsed("-2") < parsed("-1"));
    assert!(parsed("-1") < parsed("0"));
    assert!(parsed("0") < parsed("0.0001"));
    assert!(parsed("0.0999") < parsed("0.1"));
    assert!(parsed("1e10") > parsed("9999999999.99"));
    assert_eq!(parsed("1.000"), parsed("1"));
    assert_eq!(parsed("10").coefficient(), &Natural::from(1));
    assert_eq!(parsed("10").exponent(), 1);
}

#[test]
fn decimal_exponents() {
    assert_eq!(parsed("123.45").adjusted_exponent(), 2);
    assert_eq!(parsed("0.00456").adjusted_exponent(), -3);
    assert!(parsed("1e3").is_integer());
    assert!(!parsed("0.5").is_integer());
}

/// The standard 64-bit twisted generalised feedback shift register random
/// generator, with 312 words of state.
struct Twister64 {
    state: [u64; Twister64::WORDS],
    index: usize,
}

impl Twister64 {
    const WORDS: usize = 312;
    const MIDDLE: usize = 156;
    const MATRIX: u64 = 0xB502_6F5A_A966_19E9;
    const UPPER: u64 = 0xFFFF_FFFF_8000_0000;
    const LOWER: u64 = 0x7FFF_FFFF;

    fn new(seed: u64) -> Twister64 {
        let mut state = [0; Twister64::WORDS];
        let mut previous = seed;
        state[0] = seed;
        for (index, word) in state.iter_mut().enumerate().skip(1) {
            previous = 6_364_136_223_846_793_005_u64
                .wrapping_mul(previous ^ (previous >> 62))
                .wrapping_add(index as u64);
            *word = previous;
        }
        Twister64 {
            state,
            index: Twister64::WORDS,
        }
    }

    fn next_u64(&mut self) -> u64 {
        if self.index >= Twister64::WORDS {
            self.twist();
        }
        let mut value = self.state[self.index];
        self.index += 1;
        value ^= (value >> 29) & 0x5555_5555_5555_5555;
        value ^= (value << 17) & 0x71D6_7FFF_EDA6_0000;
        value ^= (value << 37) & 0xFFF7_EEE0_0000_0000;
        value ^ (value >> 43)
    }

    fn twist(&mut self) {
        for index in 0..Twister64::WORDS {
            let joined = (self.state[index] & Twister64::UPPER)
                | (self.state[(index + 1) % Twister64::WORDS] & Twister64::LOWER);
            let mut mixed = joined >> 1;
            if joined & 1 == 1 {
                mixed ^= Twister64::MATRIX;
            }
            self.state[index] = self.state[(index + Twister64::MIDDLE) % Twister64::WORDS] ^ mixed;
        }
        self.index = 0;
    }
}
