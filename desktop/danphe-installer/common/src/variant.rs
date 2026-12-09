// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! a{sv} maps as the installer's window and service send them. A value is
//! read only as the exact type it was sent as: a size sent as "u" where "t"
//! belongs is no size. Maps go out in the order of their keys.

use std::collections::BTreeMap;

use zbus::zvariant::{Array, Dict, OwnedValue, Signature, Value};

/// a{sv}, by key.
pub type VariantMap = BTreeMap<String, OwnedValue>;

/// A value of one exact D-Bus type.
pub trait FromVariant: Sized {
    fn from_variant(value: &Value<'_>) -> Option<Self>;
}

impl FromVariant for String {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::Str(text) => Some(text.as_str().to_owned()),
            _ => None,
        }
    }
}

impl FromVariant for bool {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

impl FromVariant for i32 {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::I32(value) => Some(*value),
            _ => None,
        }
    }
}

impl FromVariant for u64 {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::U64(value) => Some(*value),
            _ => None,
        }
    }
}

impl FromVariant for Vec<i32> {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::Array(array) if array.element_signature() == &Signature::I32 => {
                array.inner().iter().map(i32::from_variant).collect()
            }
            _ => None,
        }
    }
}

impl FromVariant for VariantMap {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        let Value::Dict(dict) = value else { return None };
        if dict.signature() != &map_signature() {
            return None;
        }
        let mut map = VariantMap::new();
        for (key, value) in dict.iter() {
            let key = String::from_variant(key)?;
            // The value of a "v" entry is the variant around it.
            let inner = match value {
                Value::Value(inner) => &**inner,
                other => other,
            };
            map.insert(key, owned(inner));
        }
        Some(map)
    }
}

impl FromVariant for Vec<VariantMap> {
    fn from_variant(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::Array(array) if array.element_signature() == &map_signature() => {
                array.inner().iter().map(VariantMap::from_variant).collect()
            }
            _ => None,
        }
    }
}

/// The value under `key` when it is of type `T`.
pub fn get<T: FromVariant>(map: &VariantMap, key: &str) -> Option<T> {
    map.get(key).and_then(|value| T::from_variant(value))
}

/// The value under `key`, or `fallback` when there is none of type `T`.
pub fn value_or<T: FromVariant>(map: &VariantMap, key: &str, fallback: T) -> T {
    get(map, key).unwrap_or(fallback)
}

/// [`value_or`] with the type's empty value.
pub fn value<T: FromVariant + Default>(map: &VariantMap, key: &str) -> T {
    value_or(map, key, T::default())
}

/// a{sv}'s signature.
pub fn map_signature() -> Signature {
    Signature::dict(Signature::Str, Signature::Variant)
}

/// A value of our own, which holds no file descriptor to copy.
pub fn owned(value: &Value<'_>) -> OwnedValue {
    value.try_to_owned().expect("no file descriptors")
}

/// The map as one value, to go inside another.
pub fn map_value(map: &VariantMap) -> Value<'static> {
    let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
    for (key, value) in map {
        let inner = Value::from(value.try_clone().expect("no file descriptors"));
        dict.append(Value::from(key.clone()), Value::Value(Box::new(inner))).expect("an a{sv} entry");
    }
    Value::Dict(dict)
}

/// aa{sv}, empty or not.
pub fn maps_value(maps: &[VariantMap]) -> Value<'static> {
    let mut array = Array::new(&map_signature());
    for map in maps {
        array.append(map_value(map)).expect("an a{sv} element");
    }
    Value::Array(array)
}

/// ai, empty or not.
pub fn int32s_value(values: &[i32]) -> Value<'static> {
    let mut array = Array::new(&Signature::I32);
    for &value in values {
        array.append(Value::I32(value)).expect("an i element");
    }
    Value::Array(array)
}

/// A map from keys and values.
pub fn map<'a>(entries: impl IntoIterator<Item = (&'a str, Value<'a>)>) -> VariantMap {
    entries.into_iter().map(|(key, value)| (key.to_owned(), owned(&value))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_as_their_exact_type() {
        let map = map([
            ("text", Value::from("x")),
            ("size", Value::U64(7)),
            ("small", Value::U32(7)),
            ("path", Value::ObjectPath("/x".try_into().unwrap())),
            ("numbers", int32s_value(&[2, 3])),
            ("empty", int32s_value(&[])),
            ("maps", maps_value(&[map([("a", Value::Bool(true))])])),
        ]);
        assert_eq!(get::<String>(&map, "text").as_deref(), Some("x"));
        assert_eq!(get::<String>(&map, "path"), None);
        assert_eq!(get::<u64>(&map, "size"), Some(7));
        assert_eq!(get::<u64>(&map, "small"), None);
        assert_eq!(value_or::<u64>(&map, "small", 512), 512);
        assert_eq!(get::<Vec<i32>>(&map, "numbers"), Some(vec![2, 3]));
        assert_eq!(get::<Vec<i32>>(&map, "empty"), Some(vec![]));
        assert_eq!(get::<Vec<VariantMap>>(&map, "numbers"), None);
        let maps: Vec<VariantMap> = get(&map, "maps").unwrap();
        assert_eq!(get::<bool>(&maps[0], "a"), Some(true));
        assert_eq!(maps_value(&[]).value_signature().to_string(), "aa{sv}");
        assert_eq!(map_value(&VariantMap::new()).value_signature().to_string(), "a{sv}");
    }
}
