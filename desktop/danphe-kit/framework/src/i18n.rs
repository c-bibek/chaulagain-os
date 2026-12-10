// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The framework's own text, in its own catalog whatever the program's
//! domain. The texts are the catalog's keys as they always were, "%1"
//! placeholders included.

use std::sync::Once;

pub const DOMAIN: &str = "danphe-framework";

fn domain() -> Option<&'static str> {
    static BOUND: Once = Once::new();
    BOUND.call_once(|| danphe_base::i18n::bind_domain(DOMAIN));
    Some(DOMAIN)
}

/// `text` in the person's language.
#[allow(dead_code)]
pub fn tr(text: &str) -> String {
    danphe_base::i18n::dtr(domain(), text)
}

/// "%1" to "%9" in `pattern` replaced by the values in order; a number
/// without a value stays as it is.
#[allow(dead_code)]
pub fn arg(pattern: &str, values: &[&str]) -> String {
    let mut result = String::with_capacity(pattern.len());
    let mut chars = pattern.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c == '%' {
            if let Some(&(_, digit)) = chars.peek() {
                if let Some(index) = digit.to_digit(10).and_then(|d| (d as usize).checked_sub(1)) {
                    if index < values.len() {
                        result.push_str(values[index]);
                        chars.next();
                        continue;
                    }
                }
            }
        }
        result.push(c);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_fills_numbered_placeholders() {
        assert_eq!(arg("%1 of %2", &["a", "b"]), "a of b");
        assert_eq!(arg("%2%1", &["a", "b"]), "ba");
        assert_eq!(arg("%3 %0 %", &["a"]), "%3 %0 %");
        assert_eq!(arg("%10", &["x"]), "x0");
    }
}
