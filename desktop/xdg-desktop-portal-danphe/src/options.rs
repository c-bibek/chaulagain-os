// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Values of an a{sv} option map. A missing key gives the fallback; a value
//! of another type is converted where that makes sense (numbers of any
//! width, numbers as booleans, a string for a string list), and gives
//! false, 0 or empty otherwise, which is what clients have always been
//! able to rely on.

use std::collections::{BTreeMap, HashMap};

use zbus::zvariant::{Array, Dict, OwnedValue, Type, Value};

/// An a{sv} as a method takes it.
pub type Options = HashMap<String, OwnedValue>;

/// The value's D-Bus type, such as "u" or "a(sa(us))".
pub fn signature(value: &Value) -> String {
    value.value_signature().to_string()
}

// llround(3) as the C library does it on this machine: halfway away from
// zero, and the most negative number for anything out of range.
fn llround(value: f64) -> i64 {
    if value.is_nan() || value >= 9_223_372_036_854_775_808.0 || value < -9_223_372_036_854_775_808.0 {
        return i64::MIN;
    }
    value.round() as i64
}

fn ascii_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

/// Decimal text, white space around it and a sign allowed; nothing on
/// anything else or out of range.
pub fn decimal(text: &str) -> Option<i64> {
    let mut text = text.trim_matches(ascii_space);
    let mut negative = false;
    if let Some(rest) = text.strip_prefix('-') {
        negative = true;
        text = rest;
    } else if let Some(rest) = text.strip_prefix('+') {
        text = rest;
    }
    if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let magnitude: u64 = text.parse().ok()?;
    if negative {
        if magnitude > 1 << 63 {
            return None;
        }
        Some((magnitude as i64).wrapping_neg())
    } else {
        i64::try_from(magnitude).ok()
    }
}

// Whole numbers of any width, booleans as 0 or 1, and decimal text.
fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(value) => Some(*value as i64),
        Value::U8(value) => Some(*value as i64),
        Value::I16(value) => Some(*value as i64),
        Value::U16(value) => Some(*value as i64),
        Value::I32(value) => Some(*value as i64),
        Value::U32(value) => Some(*value as i64),
        Value::I64(value) => Some(*value),
        Value::U64(value) => Some(*value as i64),
        Value::F64(value) => Some(llround(*value)),
        Value::Str(text) => decimal(text.as_str()),
        _ => None,
    }
}

pub fn to_bool(value: &Value) -> bool {
    match value {
        Value::Str(text) => {
            let text = text.as_str();
            !(text.is_empty() || text == "0" || text.eq_ignore_ascii_case("false"))
        }
        Value::F64(value) => *value != 0.0,
        _ => integer(value).unwrap_or(0) != 0,
    }
}

pub fn to_uint(value: &Value) -> u32 {
    integer(value).unwrap_or(0) as u32
}

/// An "ay" as bytes, or None for any other type.
pub fn byte_array(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Array(array) if signature(value) == "ay" => Some(
            array
                .iter()
                .map(|element| match element {
                    Value::U8(byte) => *byte,
                    _ => 0,
                })
                .collect(),
        ),
        _ => None,
    }
}

/// A string, an object path, or the bytes of an "ay"; empty for anything
/// else.
pub fn to_string(value: &Value) -> Vec<u8> {
    match value {
        Value::Str(text) => text.as_bytes().to_vec(),
        Value::ObjectPath(path) => path.as_bytes().to_vec(),
        _ => byte_array(value).unwrap_or_default(),
    }
}

/// An "as", or a string as a list of one.
pub fn to_string_list(value: &Value) -> Vec<String> {
    match value {
        Value::Str(text) => vec![text.to_string()],
        Value::Array(array) if signature(value) == "as" => array
            .iter()
            .map(|element| match element {
                Value::Str(text) => text.to_string(),
                _ => String::new(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The bytes of an "ay", or a string's.
pub fn to_bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::Str(text) => text.as_bytes().to_vec(),
        _ => byte_array(value).unwrap_or_default(),
    }
}

/// An a{sv}, its entries in key order.
pub fn vardict(entries: BTreeMap<String, Value<'static>>) -> Value<'static> {
    Value::Dict(Dict::from(entries))
}

/// An aa{sv}, empty or not.
pub fn vardict_array(dictionaries: Vec<BTreeMap<String, Value<'static>>>) -> Value<'static> {
    let mut array = Array::new(<HashMap<String, Value> as Type>::SIGNATURE);
    for entries in dictionaries {
        let _ = array.append(vardict(entries));
    }
    Value::Array(array)
}

pub fn option_bool(options: &Options, key: &str, fallback: bool) -> bool {
    options.get(key).map_or(fallback, |value| to_bool(value))
}

pub fn option_uint(options: &Options, key: &str, fallback: u32) -> u32 {
    options.get(key).map_or(fallback, |value| to_uint(value))
}

/// The option's text; empty when it is missing.
pub fn option_string(options: &Options, key: &str) -> String {
    options.get(key).map_or_else(String::new, |value| String::from_utf8_lossy(&to_string(value)).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::ObjectPath;

    fn value(value: Value<'static>) -> Value<'static> {
        value
    }

    #[test]
    fn numbers_of_any_width_and_text_convert() {
        assert_eq!(to_uint(&value(Value::U8(7))), 7);
        assert_eq!(to_uint(&value(Value::I16(-1))), u32::MAX);
        assert_eq!(to_uint(&value(Value::U64(1 << 32 | 5))), 5);
        assert_eq!(to_uint(&value(Value::F64(2.5))), 3);
        assert_eq!(to_uint(&value(Value::F64(-2.5))), (-3i64) as u32);
        assert_eq!(to_uint(&value(Value::F64(f64::NAN))), 0);
        assert_eq!(to_uint(&value(Value::F64(1e19))), 0);
        assert_eq!(to_uint(&value(Value::Bool(true))), 1);
        assert_eq!(to_uint(&value(Value::from(" 42\n"))), 42);
        assert_eq!(to_uint(&value(Value::from("+3"))), 3);
        assert_eq!(to_uint(&value(Value::from("4x"))), 0);
        assert_eq!(to_uint(&value(Value::from("--4"))), 0);
        assert_eq!(to_uint(&value(Value::from(vec![1u32]))), 0);
        assert_eq!(decimal("-9223372036854775808"), Some(i64::MIN));
        assert_eq!(decimal("9223372036854775808"), None);
        assert_eq!(decimal(""), None);
    }

    #[test]
    fn booleans_from_numbers_and_text() {
        assert!(to_bool(&value(Value::from("yes"))));
        assert!(!to_bool(&value(Value::from("FALSE"))));
        assert!(!to_bool(&value(Value::from("0"))));
        assert!(!to_bool(&value(Value::from(""))));
        assert!(to_bool(&value(Value::F64(0.1))));
        assert!(to_bool(&value(Value::F64(f64::NAN))));
        assert!(!to_bool(&value(Value::I32(0))));
        assert!(!to_bool(&value(Value::from(vec!["x"]))));
    }

    #[test]
    fn strings_lists_and_bytes() {
        assert_eq!(to_string(&value(Value::ObjectPath(ObjectPath::from_static_str_unchecked("/a")))), b"/a");
        assert_eq!(to_string(&value(Value::from(vec![104u8, 105]))), b"hi");
        assert_eq!(to_string(&value(Value::U32(1))), b"");
        assert_eq!(to_string_list(&value(Value::from("one"))), vec!["one"]);
        assert_eq!(to_string_list(&value(Value::from(vec!["a", "b"]))), vec!["a", "b"]);
        assert_eq!(to_string_list(&value(Value::from(vec![1u8]))), Vec::<String>::new());
        assert_eq!(to_bytes(&value(Value::from("/tmp"))), b"/tmp");
        assert_eq!(to_bytes(&value(Value::ObjectPath(ObjectPath::from_static_str_unchecked("/a")))), b"");
    }
}
