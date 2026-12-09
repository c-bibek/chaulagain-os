// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.freedesktop.impl.portal.Settings: the colour scheme, light or dark,
//! as danphe-services' appearance has it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::settings::Settings;
use zbus::message::Flags;
use zbus::zvariant::Value;

use crate::bus::{
    Bus, Interface, Method, MethodCall, NameWatch, ObjectHandle, PendingCall, Signal, SignalSubscription,
};

pub const INTERFACE: &str = "org.freedesktop.impl.portal.Settings";
pub const PATH: &str = "/org/freedesktop/portal/desktop";

const APPEARANCE_SERVICE: &str = "org.danphe.Services";
const APPEARANCE_PATH: &str = "/org/danphe/Services/Appearance";
const APPEARANCE_INTERFACE: &str = "org.danphe.Services.Appearance";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";
const NOT_FOUND: &str = "org.freedesktop.portal.Error.NotFound";

const METHODS: &[Method] = &[
    Method { name: "Read", inputs: &[("nameSpace", "s"), ("key", "s")], outputs: &[("value", "v")] },
    Method { name: "ReadAll", inputs: &[("namespaces", "as")], outputs: &[("value", "a{sa{sv}}")] },
];
const SIGNALS: &[Signal] =
    &[Signal { name: "SettingChanged", arguments: &[("nameSpace", "s"), ("key", "s"), ("value", "v")] }];

fn matches_namespace(pattern: &str) -> bool {
    pattern.is_empty()
        || pattern == "*"
        || pattern == APPEARANCE_NAMESPACE
        || (pattern.ends_with(".*") && APPEARANCE_NAMESPACE.starts_with(&pattern[..pattern.len() - 1]))
}

/// A boolean in a settings file, as Danphe's programs read one: any text
/// but empty, "0" and "false" is true; a list or a missing key is the
/// fallback.
pub fn bool_value(settings: &Settings, key: &str, fallback: bool) -> bool {
    // A list always has two items or more, so one item is a plain string.
    match settings.string_list_value(key, &[]).as_slice() {
        [text] => !(text.is_empty() || text == "0" || text.eq_ignore_ascii_case("false")),
        _ => fallback,
    }
}

struct Inner {
    bus: Bus,
    color_scheme: Cell<u32>,
    object: RefCell<Option<ObjectHandle>>,
    dark_mode_changed: RefCell<SignalSubscription>,
    appearance_owner: RefCell<NameWatch>,
    refresh: RefCell<PendingCall>,
}

pub struct SettingsPortal {
    inner: Rc<Inner>,
}

impl SettingsPortal {
    /// `services_config` is danphe-services' settings file, read once for
    /// the dark mode until the live value arrives.
    pub fn new(bus: &Bus, services_config: &str) -> SettingsPortal {
        let dark = bool_value(&Settings::read(services_config), "Appearance/DarkMode", false);
        let inner = Rc::new(Inner {
            bus: bus.clone(),
            color_scheme: Cell::new(if dark { 1 } else { 2 }),
            object: RefCell::new(None),
            dark_mode_changed: RefCell::new(SignalSubscription::default()),
            appearance_owner: RefCell::new(NameWatch::default()),
            refresh: RefCell::new(PendingCall::default()),
        });

        let weak = Rc::downgrade(&inner);
        *inner.dark_mode_changed.borrow_mut() = bus.on_signal(
            APPEARANCE_SERVICE,
            APPEARANCE_PATH,
            APPEARANCE_INTERFACE,
            "darkModeChanged",
            move |message| {
                let Some(inner) = weak.upgrade() else { return };
                let first = crate::bus::arguments(message).into_iter().next();
                if let Some(Value::Bool(dark)) = first.as_deref() {
                    set_dark_mode(&inner, *dark);
                }
            },
        );

        // Called back with the current owner, then on every change.
        let weak = Rc::downgrade(&inner);
        *inner.appearance_owner.borrow_mut() = bus.watch_name(APPEARANCE_SERVICE, move |owner| {
            if let Some(inner) = weak.upgrade() {
                if !owner.is_empty() {
                    refresh_appearance(&inner);
                }
            }
        });
        SettingsPortal { inner }
    }

    pub fn version(&self) -> u32 {
        1
    }

    pub fn publish(&self) -> bool {
        let interface = Interface {
            name: INTERFACE,
            methods: METHODS,
            properties: vec![("version", self.version())],
            signals: SIGNALS,
        };
        let weak = Rc::downgrade(&self.inner);
        let object = self.inner.bus.export(PATH, interface, move |member, call| {
            let Some(inner) = weak.upgrade() else { return };
            match member {
                "ReadAll" => read_all(&inner, &call),
                _ => read(&inner, &call),
            }
        });
        let published = object.is_some();
        *self.inner.object.borrow_mut() = object;
        published
    }
}

fn color_scheme_value(inner: &Inner) -> Value<'static> {
    Value::U32(inner.color_scheme.get())
}

fn read_all(inner: &Inner, call: &MethodCall) {
    let namespaces: Vec<String> = call.message().body().deserialize().unwrap_or_default();
    let mut result: BTreeMap<String, BTreeMap<String, Value<'static>>> = BTreeMap::new();
    if namespaces.is_empty() || namespaces.iter().any(|pattern| matches_namespace(pattern)) {
        let values = [(COLOR_SCHEME_KEY.to_owned(), Value::U32(inner.color_scheme.get()))].into_iter().collect();
        result.insert(APPEARANCE_NAMESPACE.to_owned(), values);
    }
    call.reply(&(result,));
}

fn read(inner: &Inner, call: &MethodCall) {
    let (name_space, key): (String, String) = call.message().body().deserialize().unwrap_or_default();
    if name_space != APPEARANCE_NAMESPACE || key != COLOR_SCHEME_KEY {
        call.reply_error(NOT_FOUND, &format!("Unknown setting: {name_space}/{key}"));
        return;
    }
    call.reply(&(color_scheme_value(inner),));
}

fn set_dark_mode(inner: &Inner, dark: bool) {
    let color_scheme = if dark { 1 } else { 2 };
    if inner.color_scheme.get() == color_scheme {
        return;
    }
    inner.color_scheme.set(color_scheme);
    inner.bus.emit_signal(
        PATH,
        INTERFACE,
        "SettingChanged",
        &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY, color_scheme_value(inner)),
    );
}

fn refresh_appearance(inner: &Rc<Inner>) {
    let Some(message) = inner.bus.method_call(
        APPEARANCE_SERVICE,
        APPEARANCE_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        &[Flags::NoAutoStart],
        &(APPEARANCE_INTERFACE, "isDarkMode"),
    ) else {
        return;
    };
    // The live property can be newer than the settings file when a change
    // is pending on disk.
    let weak = Rc::downgrade(inner);
    let pending = inner.bus.call(message, Some(Duration::from_millis(1000)), move |reply| {
        let Some(inner) = weak.upgrade() else { return };
        if let Some(Value::Bool(dark)) = crate::bus::first_variant(&reply).as_ref() {
            set_dark_mode(&inner, *dark);
        }
    });
    *inner.refresh.borrow_mut() = pending;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_match_as_the_frontend_asks() {
        for pattern in ["", "*", APPEARANCE_NAMESPACE, "org.*", "org.freedesktop.*"] {
            assert!(matches_namespace(pattern), "{pattern}");
        }
        for pattern in
            ["other", "org.freedesktop.appearance.*", "org.*.appearance", "org.freedesktop.appear*", "*appearance"]
        {
            assert!(!matches_namespace(pattern), "{pattern}");
        }
    }

    #[test]
    fn the_dark_mode_reads_as_the_services_write_it() {
        let read = |text: &str| bool_value(&Settings::parse(text.as_bytes()), "Appearance/DarkMode", false);
        assert!(read("[Appearance]\nDarkMode=true\n"));
        assert!(read("[Appearance]\nDarkMode=yes\n"));
        assert!(!read("[Appearance]\nDarkMode=false\n"));
        assert!(!read("[Appearance]\nDarkMode=FALSE\n"));
        assert!(!read("[Appearance]\nDarkMode=0\n"));
        assert!(!read("[Appearance]\nDarkMode=true,true\n"));
        assert!(!read("[Appearance]\n"));
        assert!(!read(""));
    }
}
