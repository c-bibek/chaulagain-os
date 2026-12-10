// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The real services' D-Bus types, as tests/data/interfaces.txt pins them.

use std::collections::BTreeMap;

use super::{InterfaceTypes, StandIn};

const PINNED: &str = include_str!("../data/interfaces.txt");

fn dash(text: &str) -> String {
    if text == "-" { String::new() } else { text.to_owned() }
}

/// Every pinned interface by name.
pub fn all() -> BTreeMap<String, InterfaceTypes> {
    let mut interfaces = BTreeMap::new();
    let mut current: Option<(String, InterfaceTypes)> = None;
    for line in PINNED.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["interface", name, ..] => {
                if let Some((name, types)) = current.take() {
                    interfaces.insert(name, types);
                }
                current = Some((name.to_string(), InterfaceTypes::default()));
            }
            ["method", name, input, output] => {
                let types = &mut current.as_mut().expect("a member inside an interface").1;
                types.methods.insert(name.to_string(), (dash(input), dash(output)));
            }
            ["property", name, signature, access] => {
                let types = &mut current.as_mut().expect("a member inside an interface").1;
                types.properties.insert(name.to_string(), (signature.to_string(), access.contains("write")));
            }
            ["signal", name, signature] => {
                let types = &mut current.as_mut().expect("a member inside an interface").1;
                types.signals.insert(name.to_string(), dash(signature));
            }
            _ => panic!("unreadable line in interfaces.txt: {line}"),
        }
    }
    if let Some((name, types)) = current.take() {
        interfaces.insert(name, types);
    }
    interfaces
}

/// One pinned interface; panics for one that isn't pinned.
pub fn pinned(interface: &str) -> InterfaceTypes {
    all().remove(interface).unwrap_or_else(|| panic!("{interface} is not pinned"))
}

/// The method's in and out signatures.
pub fn method(interface: &str, member: &str) -> (String, String) {
    pinned(interface).methods.get(member).cloned().unwrap_or_else(|| panic!("{interface}.{member} is not pinned"))
}

/// The property's type.
pub fn property(interface: &str, name: &str) -> String {
    pinned(interface).properties.get(name).map(|(t, _)| t.clone()).unwrap_or_else(|| panic!("{interface}.{name} is not pinned"))
}

/// The signal's signature.
pub fn signal(interface: &str, member: &str) -> String {
    pinned(interface).signals.get(member).cloned().unwrap_or_else(|| panic!("{interface}.{member} is not pinned"))
}

impl StandIn {
    /// Declares the interfaces with their real types.
    pub fn declare_real(&self, interfaces: &[&str]) {
        for interface in interfaces {
            self.declare(interface, pinned(interface));
        }
    }
}

impl StandIn {
    /// Declares org.freedesktop.DBus.Properties, for a stand-in that reads
    /// its properties out in a way of its own.
    pub fn declare_properties(&self) {
        let mut types = InterfaceTypes::default();
        types.methods.insert("Get".into(), ("ss".into(), "v".into()));
        types.methods.insert("GetAll".into(), ("s".into(), "a{sv}".into()));
        types.methods.insert("Set".into(), ("ssv".into(), String::new()));
        types.signals.insert("PropertiesChanged".into(), "sa{sv}as".into());
        self.declare("org.freedesktop.DBus.Properties", types);
    }
}

impl StandIn {
    /// Declares org.freedesktop.DBus.ObjectManager, for a stand-in that
    /// answers GetManagedObjects in a way of its own.
    pub fn declare_object_manager(&self) {
        let mut types = InterfaceTypes::default();
        types.methods.insert("GetManagedObjects".into(), (String::new(), "a{oa{sa{sv}}}".into()));
        types.signals.insert("InterfacesAdded".into(), "oa{sa{sv}}".into());
        types.signals.insert("InterfacesRemoved".into(), "oas".into());
        self.declare("org.freedesktop.DBus.ObjectManager", types);
    }
}
