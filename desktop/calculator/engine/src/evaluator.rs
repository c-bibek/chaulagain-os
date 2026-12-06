// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Working out an expression as the keypad writes it.

use std::error::Error;
use std::fmt;

use crate::Decimal;

/// Significant digits kept for anything that is not a whole number.
const DIGITS: u32 = Decimal::PRECISION;
/// The largest power of ten a value may reach: every result is below 10^1000.
const LARGEST_EXPONENT: i64 = 999;
/// Whole numbers keep every digit they can have under the limit, plus one
/// to round on, through +, − and ×.
const EXACT_DIGITS: u32 = LARGEST_EXPONENT as u32 + 2;
/// Values whose leading digit is further down than this count as zero.
const SMALLEST_EXPONENT: i64 = -1000;

/// Why an expression has no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalError {
    /// There is nothing in it but spaces and tabs.
    Empty,
    /// It is not an expression; `position` is the byte offset of the first
    /// thing that does not fit.
    Syntax {
        /// Byte offset into the expression.
        position: usize,
    },
    /// It divides by zero; `position` is the byte offset of the ÷.
    DivisionByZero {
        /// Byte offset into the expression.
        position: usize,
    },
    /// A number in it, or a step of working it out, reaches 10^1000.
    Overflow,
}

impl fmt::Display for EvalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvalError::Empty => formatter.write_str("there is nothing to work out"),
            EvalError::Syntax { position } => {
                write!(formatter, "not an expression (at byte {position})")
            }
            EvalError::DivisionByZero { position } => {
                write!(formatter, "division by zero (at byte {position})")
            }
            EvalError::Overflow => formatter.write_str("the number is too large"),
        }
    }
}

impl Error for EvalError {}

/// Works out expressions of numbers, `+ − × ÷` and `%`, such as `200 + 10%`
/// or `1.5 × -2`.
///
/// - `×` and `÷` (or `*` and `/`) bind tighter than `+` and `−` (or `-`),
///   and operators of the same kind go left to right.
/// - Any number of signs may stand before a number.
/// - `x%` is a hundredth of `x`, except on the right of `+` or `−`, where
///   `a + b%` adds `b` percent of `a` and `a − b%` takes it away.
/// - `ans` is the value of the last expression worked out, at first zero.
/// - Spaces and tabs are ignored; anything else, brackets and exponents
///   included, is a syntax error.
///
/// Whole numbers stay exact; other values keep [`Decimal::PRECISION`]
/// significant digits. Values below 10^-1000 become zero.
#[derive(Clone, Debug, Default)]
pub struct Evaluator {
    ans: Decimal,
}

impl Evaluator {
    /// An evaluator whose `ans` is zero.
    pub fn new() -> Evaluator {
        Evaluator::default()
    }

    /// The value of `expression`, which also becomes `ans`. On an error,
    /// `ans` keeps its value.
    pub fn evaluate(&mut self, expression: &str) -> Result<Decimal, EvalError> {
        let tokens = tokenize(expression)?;
        // Nothing but the End token.
        if tokens.len() == 1 {
            return Err(EvalError::Empty);
        }
        let mut parser = Parser {
            tokens,
            index: 0,
            ans: &self.ans,
        };
        let value = parser.sum()?.value;
        let after = parser.peek();
        if !matches!(after.kind, Kind::End) {
            return Err(EvalError::Syntax {
                position: after.position,
            });
        }
        self.ans = value.clone();
        Ok(value)
    }

    /// The value of the last expression worked out, or zero.
    pub fn ans(&self) -> &Decimal {
        &self.ans
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operator {
    Plus,
    Minus,
    Times,
    Divide,
    Percent,
}

const OPERATORS: [(&str, Operator); 8] = [
    ("+", Operator::Plus),
    ("-", Operator::Minus),
    ("−", Operator::Minus),
    ("×", Operator::Times),
    ("*", Operator::Times),
    ("÷", Operator::Divide),
    ("/", Operator::Divide),
    ("%", Operator::Percent),
];

#[derive(Debug)]
enum Kind {
    Number(Decimal),
    Ans,
    Operator(Operator),
    End,
}

#[derive(Debug)]
struct Token {
    kind: Kind,
    /// Byte offset into the expression.
    position: usize,
}

/// Splits the expression into tokens and adds an `End` token. Every token
/// read is ASCII or a whole operator, so each position is a character
/// boundary.
fn tokenize(text: &str) -> Result<Vec<Token>, EvalError> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut position = 0;
    while let Some(&byte) = bytes.get(position) {
        if byte == b' ' || byte == b'\t' {
            position += 1;
            continue;
        }
        let start = position;
        if byte.is_ascii_digit() || byte == b'.' {
            // Digits and at most one point; a second point starts a new
            // number, which then fails.
            let mut point = false;
            while let Some(&byte) = bytes.get(position) {
                if byte == b'.' {
                    if point {
                        break;
                    }
                    point = true;
                } else if !byte.is_ascii_digit() {
                    break;
                }
                position += 1;
            }
            let value = text[start..position]
                .parse::<Decimal>()
                .map_err(|_| EvalError::Syntax { position: start })?;
            tokens.push(Token {
                kind: Kind::Number(value),
                position: start,
            });
            continue;
        }
        let rest = &text[start..];
        if rest.starts_with("ans") {
            tokens.push(Token {
                kind: Kind::Ans,
                position: start,
            });
            position += "ans".len();
            continue;
        }
        match OPERATORS.iter().find(|(symbol, _)| rest.starts_with(symbol)) {
            Some(&(symbol, operator)) => {
                tokens.push(Token {
                    kind: Kind::Operator(operator),
                    position: start,
                });
                position += symbol.len();
            }
            None => return Err(EvalError::Syntax { position: start }),
        }
    }
    tokens.push(Token {
        kind: Kind::End,
        position: text.len(),
    });
    Ok(tokens)
}

/// A value on its way through the parser.
struct Operand {
    value: Decimal,
    /// When it ended in %: the value before that last %.
    percent_of: Option<Decimal>,
}

impl Operand {
    fn plain(value: Decimal) -> Operand {
        Operand {
            value,
            percent_of: None,
        }
    }

    fn negated(self) -> Operand {
        Operand {
            value: -self.value,
            percent_of: self.percent_of.map(|base| -base),
        }
    }
}

/// Reads tokens by precedence: a sum of products of signed numbers, each
/// with any number of % after it.
struct Parser<'a> {
    /// Never empty: it ends with an `End` token, which reading never passes.
    tokens: Vec<Token>,
    index: usize,
    ans: &'a Decimal,
}

impl Parser<'_> {
    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn peek_operator(&self) -> Option<Operator> {
        match self.peek().kind {
            Kind::Operator(operator) => Some(operator),
            _ => None,
        }
    }

    /// Moves past the current token and returns its index.
    fn advance(&mut self) -> usize {
        let current = self.index;
        if current + 1 < self.tokens.len() {
            self.index += 1;
        }
        current
    }

    fn sum(&mut self) -> Result<Operand, EvalError> {
        let mut left = self.product()?;
        while let Some(operator @ (Operator::Plus | Operator::Minus)) = self.peek_operator() {
            self.advance();
            let right = self.product()?;
            let amount = match right.percent_of {
                Some(percent) => &(&left.value * &percent) / &Decimal::from(100),
                None => right.value,
            };
            let digits = digits_for(&left.value, &amount);
            let result = if operator == Operator::Plus {
                left.value.add_rounded(&amount, digits)
            } else {
                left.value.sub_rounded(&amount, digits)
            };
            left = Operand::plain(checked(result)?);
        }
        Ok(left)
    }

    fn product(&mut self) -> Result<Operand, EvalError> {
        let mut left = self.signed()?;
        while let Some(operator @ (Operator::Times | Operator::Divide)) = self.peek_operator() {
            let position = self.peek().position;
            self.advance();
            let right = self.signed()?;
            let result = if operator == Operator::Times {
                left.value.mul_rounded(&right.value, digits_for(&left.value, &right.value))
            } else {
                left.value
                    .div_rounded(&right.value, DIGITS)
                    .ok_or(EvalError::DivisionByZero { position })?
            };
            left = Operand::plain(checked(result)?);
        }
        Ok(left)
    }

    fn signed(&mut self) -> Result<Operand, EvalError> {
        let mut negative = false;
        while let Some(sign @ (Operator::Plus | Operator::Minus)) = self.peek_operator() {
            negative ^= sign == Operator::Minus;
            self.advance();
        }
        let operand = self.percents()?;
        Ok(if negative { operand.negated() } else { operand })
    }

    fn percents(&mut self) -> Result<Operand, EvalError> {
        let mut operand = self.number()?;
        while self.peek_operator() == Some(Operator::Percent) {
            self.advance();
            let hundredth = &operand.value / &Decimal::from(100);
            operand.percent_of = Some(std::mem::replace(&mut operand.value, hundredth));
        }
        Ok(operand)
    }

    fn number(&mut self) -> Result<Operand, EvalError> {
        let current = self.advance();
        let token = &self.tokens[current];
        match &token.kind {
            Kind::Number(value) => Ok(Operand::plain(checked(value.clone())?)),
            Kind::Ans => Ok(Operand::plain(self.ans.clone())),
            Kind::Operator(_) | Kind::End => Err(EvalError::Syntax {
                position: token.position,
            }),
        }
    }
}

/// How many significant digits a sum or product of `a` and `b` keeps.
fn digits_for(a: &Decimal, b: &Decimal) -> u32 {
    if a.is_integer() && b.is_integer() {
        EXACT_DIGITS
    } else {
        DIGITS
    }
}

/// The value, unless it is too large; too small a value is zero.
fn checked(value: Decimal) -> Result<Decimal, EvalError> {
    if value.is_zero() {
        return Ok(value);
    }
    let exponent = value.adjusted_exponent();
    if exponent > LARGEST_EXPONENT {
        Err(EvalError::Overflow)
    } else if exponent < SMALLEST_EXPONENT {
        Ok(Decimal::ZERO)
    } else {
        Ok(value)
    }
}
