// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The calculator without its window: keys, results and history.

use crate::{Decimal, EvalError, Evaluator};

/// The operator keys, as they appear in the expression.
const OPERATORS: [&str; 4] = ["+", "−", "×", "÷"];

/// The expression the keys build, what `=` makes of it, and the history of
/// calculations.
///
/// Keys arrive as text: the digits `"0"`–`"9"`, `"00"`, `"."`, the
/// operators `"+"`, `"−"`, `"×"` and `"÷"`, `"%"`, `"="`, and
/// [`Calculator::CLEAR`] and [`Calculator::BACKSPACE`]. What a key does
/// depends on how the expression ends:
///
/// - An operator after nothing comes after a 0; it replaces an operator
///   before it, drops a point before it, and carries on from a result.
/// - A digit takes the place of a lone 0, and after a result starts a new
///   expression.
/// - `00` is a single 0 where a number starts, and does nothing after a
///   lone 0.
/// - A point is `0.` where a number starts, and does nothing in a number
///   that has one.
/// - `%` may follow a number only, and only once.
/// - `=` needs an expression that does not end with an operator.
/// - Clear empties the expression, or the history when the expression is
///   already empty.
///
/// A key that can do nothing where it is pressed is ignored.
#[derive(Clone, Debug, Default)]
pub struct Calculator {
    expression: String,
    /// Whether the expression is the result of the last `=`.
    showing_result: bool,
    evaluator: Evaluator,
    last_result: Option<Result<Decimal, EvalError>>,
    history: Vec<String>,
    /// The last result as it was shown, which is how it begins an
    /// expression that carries on from it.
    shown_result: String,
}

impl Calculator {
    /// The most decimals a result shows.
    pub const DISPLAY_DECIMALS: u32 = 10;

    /// The key that clears the expression, or the history.
    pub const CLEAR: &'static str = "CLEAR";

    /// The key that takes back the last character.
    pub const BACKSPACE: &'static str = "BACKSPACE";

    /// A calculator with an empty expression and no history.
    pub fn new() -> Calculator {
        Calculator::default()
    }

    /// Applies a key to the expression.
    pub fn press(&mut self, key: &str) {
        if key == Self::CLEAR {
            if self.expression.is_empty() {
                self.clear_history();
            }
            self.expression.clear();
            self.showing_result = false;
            return;
        }
        if key == Self::BACKSPACE {
            self.drop_last_character();
            self.showing_result = false;
            return;
        }
        if key == "=" {
            if self.expression.is_empty() || ends_with_operator(&self.expression) {
                return;
            }
            let expression = self.expression.clone();
            if let Ok(result) = self.calculate(&expression) {
                self.expression = result;
                self.showing_result = true;
            }
            return;
        }

        let number_key = matches!(key, "." | "00") || matches!(key.as_bytes(), [b'0'..=b'9']);
        if number_key && self.showing_result {
            self.expression.clear();
        }
        self.showing_result = false;

        if OPERATORS.contains(&key) {
            if self.expression.is_empty() {
                self.expression.push('0');
            } else if ends_with_operator(&self.expression) {
                self.drop_last_character();
            } else if self.expression.ends_with('.') {
                self.expression.pop();
            }
            self.expression.push_str(key);
            return;
        }
        if key == "%" {
            if self.expression.is_empty()
                || ends_with_operator(&self.expression)
                || self.expression.ends_with('%')
            {
                return;
            }
            if self.expression.ends_with('.') {
                self.expression.pop();
            }
            self.expression.push('%');
            return;
        }
        if !number_key || self.expression.ends_with('%') {
            return;
        }

        let number = last_number(&self.expression);
        let (starting, lone_zero, has_point) = (number.is_empty(), number == "0", number.contains('.'));
        match key {
            "." if !has_point => self.expression.push_str(if starting { "0." } else { "." }),
            "." => {}
            "00" if !lone_zero => self.expression.push_str(if starting { "0" } else { "00" }),
            "00" => {}
            digit => {
                if lone_zero {
                    self.expression.pop();
                }
                self.expression.push_str(digit);
            }
        }
    }

    /// The expression as the keys have built it.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Works out `expression` and returns the result as shown.
    ///
    /// Adds `"expression = result"` to the history, unless the expression
    /// is already just its result. An expression that begins with the last
    /// result shown carries on from that result's full value, so `1÷3` and
    /// then `0.3333333333×3` gives 1; more digits or a point straight after
    /// it make a different number, which is taken as typed.
    pub fn calculate(&mut self, expression: &str) -> Result<String, EvalError> {
        let source = match expression.strip_prefix(self.shown_result.as_str()) {
            Some(rest)
                if !self.shown_result.is_empty()
                    && rest.starts_with(|next: char| !next.is_ascii_digit() && next != '.') =>
            {
                format!("ans{rest}")
            }
            _ => expression.to_owned(),
        };

        let outcome = self.evaluator.evaluate(&source);
        self.last_result = Some(outcome.clone());
        let result = Self::format(&outcome?);
        if expression != result {
            self.history.push(format!("{expression} = {result}"));
        }
        self.shown_result.clone_from(&result);
        Ok(result)
    }

    /// The full outcome of the last calculation, or `None` before the first.
    pub fn last_result(&self) -> Option<&Result<Decimal, EvalError>> {
        self.last_result.as_ref()
    }

    /// The calculations so far, oldest first, as `"expression = result"`.
    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Forgets the calculations so far.
    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    /// A value as the calculator shows it: at most
    /// [`DISPLAY_DECIMALS`](Self::DISPLAY_DECIMALS) decimals, rounded half
    /// away from zero, without trailing zeros.
    pub fn format(value: &Decimal) -> String {
        value.to_fixed(Self::DISPLAY_DECIMALS)
    }

    /// The text without its last character, however many bytes that is.
    pub fn backspace(text: &str) -> &str {
        text.char_indices()
            .next_back()
            .map_or(text, |(last, _)| &text[..last])
    }

    fn drop_last_character(&mut self) {
        self.expression.pop();
    }
}

fn ends_with_operator(text: &str) -> bool {
    OPERATORS.iter().any(|operator| text.ends_with(operator))
}

/// The number being typed at the end of the text: its digits and point.
fn last_number(text: &str) -> &str {
    let start = text
        .trim_end_matches(|character: char| character.is_ascii_digit() || character == '.')
        .len();
    &text[start..]
}
