// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reads NetworkManager's values the way its properties are documented,
//! not strictly by their D-Bus type: a missing or mistyped value reads as
//! empty or zero, as a property NetworkManager leaves out stands for its
//! default. A missing value is None.

use std::collections::BTreeMap;

use zbus::zvariant::{OwnedValue, Value};

use crate::variant::{self, VariantMap};

fn signature(value: &Value<'_>) -> String {
    variant::signature(value)
}

// strtoll/strtoull of the whole text: digits with an optional sign, after
// optional white space.
fn parse_whole<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() {
        return None;
    }
    let trimmed = text.trim_start_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r'));
    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    unsigned.parse().ok()
}

pub fn to_int64(value: Option<&Value<'_>>, fallback: i64) -> i64 {
    let Some(value) = value else { return fallback };
    match value {
        Value::Bool(v) => i64::from(*v),
        Value::U8(v) => i64::from(*v),
        Value::I16(v) => i64::from(*v),
        Value::U16(v) => i64::from(*v),
        Value::I32(v) => i64::from(*v),
        Value::U32(v) => i64::from(*v),
        Value::I64(v) => *v,
        Value::U64(v) => *v as i64,
        Value::F64(v) => *v as i64,
        Value::Str(text) => parse_whole::<i64>(text.as_str()).unwrap_or(fallback),
        _ => fallback,
    }
}

pub fn to_uint64(value: Option<&Value<'_>>, fallback: u64) -> u64 {
    let Some(inner) = value else { return fallback };
    match inner {
        Value::U64(v) => *v,
        Value::Str(text) => {
            let text = text.as_str();
            if text.starts_with('-') { fallback } else { parse_whole::<u64>(text).unwrap_or(fallback) }
        }
        Value::Bool(_) | Value::U8(_) | Value::I16(_) | Value::U16(_) | Value::I32(_) | Value::U32(_) | Value::I64(_) | Value::F64(_) => {
            to_int64(value, fallback as i64) as u64
        }
        _ => fallback,
    }
}

pub fn to_int(value: Option<&Value<'_>>, fallback: i32) -> i32 {
    to_int64(value, i64::from(fallback)) as i32
}

pub fn to_uint(value: Option<&Value<'_>>, fallback: u32) -> u32 {
    to_uint64(value, u64::from(fallback)) as u32
}

pub fn to_bool(value: Option<&Value<'_>>, fallback: bool) -> bool {
    let Some(inner) = value else { return fallback };
    match inner {
        Value::Bool(v) => *v,
        Value::Str(text) => {
            let text = text.as_str();
            !text.is_empty() && text != "0" && text != "false"
        }
        Value::U8(_) | Value::I16(_) | Value::U16(_) | Value::I32(_) | Value::U32(_) | Value::I64(_) | Value::U64(_) | Value::F64(_) => {
            to_int64(value, 0) != 0
        }
        _ => fallback,
    }
}

/// A string, object path or signature.
pub fn to_string(value: Option<&Value<'_>>) -> String {
    match value {
        Some(Value::Str(text)) => text.as_str().to_owned(),
        Some(Value::ObjectPath(path)) => path.as_str().to_owned(),
        Some(Value::Signature(signature)) => signature.to_string(),
        _ => String::new(),
    }
}

/// "as" and "ao".
pub fn to_string_list(value: Option<&Value<'_>>) -> Vec<String> {
    match value {
        Some(Value::Array(array)) if matches!(signature(value.unwrap()).as_str(), "as" | "ao") => {
            array.inner().iter().map(|item| to_string(Some(item))).collect()
        }
        _ => Vec::new(),
    }
}

/// The bytes of an "ay".
pub fn to_bytes(value: Option<&Value<'_>>) -> Vec<u8> {
    value.and_then(|value| variant::get::<Vec<u8>>(value)).unwrap_or_default()
}

/// "aay".
pub fn to_bytes_list(value: Option<&Value<'_>>) -> Vec<Vec<u8>> {
    value.and_then(|value| variant::get::<Vec<Vec<u8>>>(value)).unwrap_or_default()
}

/// Any array of numbers, read as unsigned 32-bit values.
pub fn to_uint_list(value: Option<&Value<'_>>) -> Vec<u32> {
    let Some(value) = value else { return Vec::new() };
    let text = signature(value);
    let Value::Array(array) = value else { return Vec::new() };
    if text.len() != 2 || !text.starts_with('a') {
        return Vec::new();
    }
    array.inner().iter().map(|item| to_uint(Some(item), 0)).collect()
}

pub fn to_map(value: Option<&Value<'_>>) -> VariantMap {
    value.and_then(variant::to_map).unwrap_or_default()
}

/// "aa{sv}".
pub fn to_map_list(value: Option<&Value<'_>>) -> Vec<VariantMap> {
    value.and_then(|value| variant::get::<Vec<VariantMap>>(value)).unwrap_or_default()
}

/// a{ss}, and an a{sv} of strings.
pub fn to_string_map(value: Option<&Value<'_>>) -> BTreeMap<String, String> {
    if let Some(strings) = value.and_then(|value| variant::get::<BTreeMap<String, String>>(value)) {
        return strings;
    }
    to_map(value).iter().map(|(key, item)| (key.clone(), to_string(Some(item)))).collect()
}

/// An object path property, empty for NetworkManager's "/".
pub fn object_path(value: Option<&Value<'_>>) -> String {
    let path = to_string(value);
    if path == "/" { String::new() } else { path }
}

/// "/" for an empty path.
pub fn object_path_value(path: &str) -> OwnedValue {
    variant::object_path(if path.is_empty() { "/" } else { path })
}

pub fn bytes_value(bytes: &[u8]) -> OwnedValue {
    variant::bytes(bytes)
}

pub fn string_list_value(strings: &[String]) -> OwnedValue {
    variant::string_list(strings)
}

/// The entry of a map; None when it has none.
pub fn value<'a>(map: &'a VariantMap, key: &str) -> Option<&'a Value<'static>> {
    map.get(key).map(|value| &**value)
}

pub fn contains(map: &VariantMap, key: &str) -> bool {
    map.contains_key(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_across_types() {
        assert_eq!(to_int64(Some(&Value::from(7u8)), -1), 7);
        assert_eq!(to_int64(Some(&Value::from(true)), -1), 1);
        assert_eq!(to_int64(Some(&Value::from("42")), -1), 42);
        assert_eq!(to_int64(Some(&Value::from("4x")), -1), -1);
        assert_eq!(to_int64(Some(&Value::from(2.9f64)), -1), 2);
        assert_eq!(to_uint64(Some(&Value::from("-3")), 9), 9);
        assert_eq!(to_uint(Some(&Value::from(-1i32)), 0), u32::MAX);
        assert_eq!(to_int(None, 5), 5);
        assert!(to_bool(Some(&Value::from("yes")), false));
        assert!(!to_bool(Some(&Value::from("false")), true));
        assert!(to_bool(Some(&Value::from(2u32)), false));
    }

    #[test]
    fn texts_and_lists() {
        assert_eq!(to_string(Some(&variant::object_path("/a"))), "/a");
        assert_eq!(object_path(Some(&variant::object_path("/"))), "");
        assert_eq!(to_string_list(Some(&variant::object_path_list(&["/x".into()]))), vec!["/x"]);
        assert_eq!(to_bytes(Some(&variant::bytes(b"ab"))), b"ab".to_vec());
        assert_eq!(to_uint_list(Some(&variant::uint_list(&[1, 2]))), vec![1, 2]);
        assert_eq!(object_path_value(""), variant::object_path("/"));
    }
}
