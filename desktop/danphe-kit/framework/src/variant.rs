// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! D-Bus values as the clients read them: any value with its signature
//! ([`Variant`]), the a{sv} map services describe themselves with
//! ([`VariantMap`]), and strict reads of a value as a Rust type: a value of
//! another D-Bus type reads as nothing, never converted.

use std::collections::BTreeMap;

use zbus::message::Message;
use zbus::zvariant::{
    Array, Dict, ObjectPath, OwnedObjectPath, OwnedValue, Signature, Structure, StructureBuilder, Value,
};

/// Any D-Bus value with its type.
pub type Variant = OwnedValue;
/// a{sv}, the common property and option map, sorted by name.
pub type VariantMap = BTreeMap<String, OwnedValue>;
/// The arguments of a call, each sent with its own type.
pub type Arguments = Vec<OwnedValue>;

/// A Rust type a D-Bus value can be read as, strictly by its signature.
pub trait FromVariant: Sized {
    /// The D-Bus signature the value must have.
    fn signature() -> String;
    fn from_value(value: &Value<'_>) -> Option<Self>;
}

macro_rules! basic {
    ($type:ty, $code:literal, $kind:ident) => {
        impl FromVariant for $type {
            fn signature() -> String {
                $code.to_owned()
            }
            fn from_value(value: &Value<'_>) -> Option<Self> {
                match value {
                    Value::$kind(v) => Some(*v),
                    _ => None,
                }
            }
        }
    };
}

basic!(bool, "b", Bool);
basic!(u8, "y", U8);
basic!(i16, "n", I16);
basic!(u16, "q", U16);
basic!(i32, "i", I32);
basic!(u32, "u", U32);
basic!(i64, "x", I64);
basic!(u64, "t", U64);
basic!(f64, "d", F64);

impl FromVariant for String {
    fn signature() -> String {
        "s".to_owned()
    }
    fn from_value(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::Str(s) => Some(s.as_str().to_owned()),
            _ => None,
        }
    }
}

impl FromVariant for OwnedObjectPath {
    fn signature() -> String {
        "o".to_owned()
    }
    fn from_value(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::ObjectPath(path) => Some(OwnedObjectPath::from(path.clone())),
            _ => None,
        }
    }
}

/// The value a "v" holds.
impl FromVariant for OwnedValue {
    fn signature() -> String {
        "v".to_owned()
    }
    fn from_value(value: &Value<'_>) -> Option<Self> {
        match value {
            Value::Value(inner) => inner.try_to_owned().ok(),
            _ => None,
        }
    }
}

impl<T: FromVariant> FromVariant for Vec<T> {
    fn signature() -> String {
        format!("a{}", T::signature())
    }
    fn from_value(value: &Value<'_>) -> Option<Self> {
        let Value::Array(array) = value else { return None };
        if array.signature().to_string() != Self::signature() {
            return None;
        }
        array.inner().iter().map(element::<T>).collect()
    }
}

impl<K: FromVariant + Ord, V: FromVariant> FromVariant for BTreeMap<K, V> {
    fn signature() -> String {
        format!("a{{{}{}}}", K::signature(), V::signature())
    }
    fn from_value(value: &Value<'_>) -> Option<Self> {
        let Value::Dict(dict) = value else { return None };
        if dict.signature().to_string() != Self::signature() {
            return None;
        }
        let mut map = BTreeMap::new();
        for (key, value) in dict.iter() {
            map.insert(element::<K>(key)?, element::<V>(value)?);
        }
        Some(map)
    }
}

// An element of a container: a container of "v" may hold its values
// wrapped or not, depending on how it was made.
fn element<T: FromVariant>(value: &Value<'_>) -> Option<T> {
    if T::signature() == "v" {
        if let Value::Value(_) = value {
            return T::from_value(value);
        }
        return T::from_value(&Value::Value(Box::new(value.try_clone().ok()?)));
    }
    T::from_value(value)
}

macro_rules! tuple {
    ($($name:ident $index:tt),+) => {
        impl<$($name: FromVariant),+> FromVariant for ($($name,)+) {
            fn signature() -> String {
                let mut signature = String::from("(");
                $(signature.push_str(&$name::signature());)+
                signature.push(')');
                signature
            }
            fn from_value(value: &Value<'_>) -> Option<Self> {
                let Value::Structure(structure) = value else { return None };
                if structure.signature().to_string() != Self::signature() {
                    return None;
                }
                let fields = structure.fields();
                Some(($(element::<$name>(fields.get($index)?)?,)+))
            }
        }
    };
}

tuple!(A 0);
tuple!(A 0, B 1);
tuple!(A 0, B 1, C 2);
tuple!(A 0, B 1, C 2, D 3);
tuple!(A 0, B 1, C 2, D 3, E 4);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
tuple!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);

/// The value as `T`; nothing when it has another type.
pub fn get<T: FromVariant>(value: &Value<'_>) -> Option<T> {
    T::from_value(value)
}

/// The value as `T`, or `fallback` when it has another type.
pub fn value_or<T: FromVariant>(value: &Value<'_>, fallback: T) -> T {
    T::from_value(value).unwrap_or(fallback)
}

/// The entry of a map as `T`, or `fallback` when missing or of another type.
pub fn entry_or<T: FromVariant>(map: &VariantMap, name: &str, fallback: T) -> T {
    map.get(name).and_then(|value| T::from_value(value)).unwrap_or(fallback)
}

/// A message's arguments, each with its own type.
pub fn arguments(message: &Message) -> Arguments {
    let body = message.body();
    let signature = body.signature().to_string();
    if signature.is_empty() {
        return Vec::new();
    }
    match body.deserialize::<Structure<'_>>() {
        Ok(structure) => structure.fields().iter().filter_map(|field| field.try_to_owned().ok()).collect(),
        Err(_) => Vec::new(),
    }
}

/// The message's argument at `index` as `T`.
pub fn argument<T: FromVariant>(message: &Message, index: usize) -> Option<T> {
    arguments(message).get(index).and_then(|value| T::from_value(value))
}

/// The arguments as one message body: each keeps its own type.
pub fn body(arguments: &[OwnedValue]) -> Option<Structure<'static>> {
    if arguments.is_empty() {
        return None;
    }
    let mut builder = StructureBuilder::new();
    for argument in arguments {
        builder = builder.append_field(Value::from(argument.try_clone().ok()?));
    }
    builder.build().ok()
}

// Making values.

pub fn string(text: &str) -> OwnedValue {
    OwnedValue::from(zbus::zvariant::Str::from(text.to_owned()))
}

pub fn object_path(path: &str) -> OwnedValue {
    ObjectPath::try_from(path.to_owned())
        .map(|path| owned(Value::ObjectPath(path)))
        .unwrap_or_else(|_| owned(Value::ObjectPath(ObjectPath::from_static_str_unchecked("/"))))
}

/// "as".
pub fn string_list(strings: &[String]) -> OwnedValue {
    owned(Value::from(strings.to_vec()))
}

/// "ao".
pub fn object_path_list(paths: &[String]) -> OwnedValue {
    let mut array = Array::new(&Signature::ObjectPath);
    for path in paths {
        if let Ok(path) = ObjectPath::try_from(path.clone()) {
            let _ = array.append(Value::ObjectPath(path));
        }
    }
    owned(Value::Array(array))
}

/// "ay".
pub fn bytes(bytes: &[u8]) -> OwnedValue {
    owned(Value::from(bytes.to_vec()))
}

/// "aay".
pub fn bytes_list(list: &[Vec<u8>]) -> OwnedValue {
    owned(Value::from(list.to_vec()))
}

/// "au".
pub fn uint_list(values: &[u32]) -> OwnedValue {
    owned(Value::from(values.to_vec()))
}

/// "v": the value wrapped in a variant of its own.
pub fn wrapped(value: &OwnedValue) -> OwnedValue {
    owned(Value::Value(Box::new(Value::from(value.clone()))))
}

/// a{sv}.
pub fn map(map: &VariantMap) -> OwnedValue {
    let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
    for (key, value) in map {
        let _ = dict.append(Value::from(key.clone()), Value::Value(Box::new(Value::from(value.clone()))));
    }
    owned(Value::Dict(dict))
}

/// a{ss}.
pub fn string_map(map: &BTreeMap<String, String>) -> OwnedValue {
    let mut dict = Dict::new(&Signature::Str, &Signature::Str);
    for (key, value) in map {
        let _ = dict.append(Value::from(key.clone()), Value::from(value.clone()));
    }
    owned(Value::Dict(dict))
}

/// aa{sv}.
pub fn map_list(maps: &[VariantMap]) -> OwnedValue {
    let element = Signature::Dict { key: Signature::Str.into(), value: Signature::Variant.into() };
    let mut array = Array::new(&element);
    for entry in maps {
        {
            let value = Value::from(map(entry));
            let _ = array.append(value);
        }
    }
    owned(Value::Array(array))
}

/// a{sa{sv}}.
pub fn map_map(maps: &BTreeMap<String, VariantMap>) -> OwnedValue {
    let inner = Signature::Dict { key: Signature::Str.into(), value: Signature::Variant.into() };
    let mut dict = Dict::new(&Signature::Str, &inner);
    for (key, entry) in maps {
        {
            let value = Value::from(map(entry));
            let _ = dict.append(Value::from(key.clone()), value);
        }
    }
    owned(Value::Dict(dict))
}

fn owned(value: Value<'_>) -> OwnedValue {
    value.try_to_owned().unwrap_or_else(|_| string(""))
}

/// The value's D-Bus signature, as text.
pub fn signature(value: &Value<'_>) -> String {
    value.value_signature().to_string()
}

/// Two values are equal: the same type and the same contents.
pub fn equal(a: &Value<'_>, b: &Value<'_>) -> bool {
    signature(a) == signature(b) && a == b
}

/// Maps are equal entry by entry.
pub fn maps_equal(a: &VariantMap, b: &VariantMap) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|((ka, va), (kb, vb))| ka == kb && equal(va, vb))
}

/// A map read from a dictionary value of a{sv}.
pub fn to_map(value: &Value<'_>) -> Option<VariantMap> {
    BTreeMap::<String, OwnedValue>::from_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_are_strict_by_signature() {
        let value = OwnedValue::from(7u32);
        assert_eq!(get::<u32>(&value), Some(7));
        assert_eq!(get::<i32>(&value), None);
        assert_eq!(get::<String>(&value), None);
        assert_eq!(value_or::<bool>(&value, true), true);
        let path = object_path("/a/b");
        assert_eq!(get::<String>(&path), None);
        assert_eq!(get::<OwnedObjectPath>(&path).unwrap().as_str(), "/a/b");
    }

    #[test]
    fn containers_check_their_element_types() {
        let strings = string_list(&["a".into(), "b".into()]);
        assert_eq!(get::<Vec<String>>(&strings), Some(vec!["a".to_owned(), "b".to_owned()]));
        assert_eq!(get::<Vec<OwnedObjectPath>>(&strings), None);
        let paths = object_path_list(&["/x".into()]);
        assert_eq!(get::<Vec<String>>(&paths), None);
        assert_eq!(get::<Vec<OwnedObjectPath>>(&paths).unwrap().len(), 1);
        assert_eq!(get::<Vec<u8>>(&bytes(b"hi")), Some(b"hi".to_vec()));
    }

    #[test]
    fn maps_of_variants_round_trip() {
        let mut properties = VariantMap::new();
        properties.insert("Name".into(), string("x"));
        properties.insert("Count".into(), OwnedValue::from(3i32));
        let value = map(&properties);
        assert_eq!(signature(&value), "a{sv}");
        let back = to_map(&value).unwrap();
        assert!(maps_equal(&back, &properties));
        assert_eq!(entry_or::<i32>(&back, "Count", 0), 3);
        assert_eq!(entry_or::<i32>(&back, "Name", -1), -1);
        let list = map_list(&[properties.clone()]);
        assert_eq!(signature(&list), "aa{sv}");
        assert_eq!(get::<Vec<VariantMap>>(&list).unwrap().len(), 1);
    }

    #[test]
    fn tuples_read_their_fields() {
        let value = owned(Value::from((1u32, 2.5f64, 3u32)));
        assert_eq!(get::<(u32, f64, u32)>(&value), Some((1, 2.5, 3)));
        assert_eq!(get::<(u32, f64, i32)>(&value), None);
    }
}
