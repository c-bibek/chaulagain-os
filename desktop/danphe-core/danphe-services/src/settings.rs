// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! ~/.config/danphe/services.conf, which every part shares.

use std::cell::RefCell;
use std::rc::Rc;

use danphe_base::settings_file::SettingsFile;

/// The shared settings file; each call borrows it only for itself.
pub struct SharedSettings(RefCell<SettingsFile>);

/// What the parts hold.
pub type Settings = Rc<SharedSettings>;

pub fn open(path: &str) -> Settings {
    Rc::new(SharedSettings(RefCell::new(SettingsFile::new(path))))
}

impl SharedSettings {
    pub fn path(&self) -> String {
        self.0.borrow().path().to_owned()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.borrow().contains(key)
    }

    pub fn string_value(&self, key: &str, fallback: &str) -> String {
        self.0.borrow().string_value(key, fallback)
    }

    pub fn bool_value(&self, key: &str, fallback: bool) -> bool {
        self.0.borrow().bool_value(key, fallback)
    }

    pub fn int_value(&self, key: &str, fallback: i64) -> i64 {
        self.0.borrow().int_value(key, fallback)
    }

    pub fn double_value(&self, key: &str, fallback: f64) -> f64 {
        self.0.borrow().double_value(key, fallback)
    }

    pub fn string_list_value(&self, key: &str, fallback: &[String]) -> Vec<String> {
        self.0.borrow().string_list_value(key, fallback)
    }

    pub fn raw_value(&self, key: &str) -> Option<String> {
        self.0.borrow().raw_value(key)
    }

    pub fn child_keys(&self, group: &str) -> Vec<String> {
        self.0.borrow().child_keys(group)
    }

    pub fn child_groups(&self, group: &str) -> Vec<String> {
        self.0.borrow().child_groups(group)
    }

    pub fn set_string(&self, key: &str, value: &str) {
        self.0.borrow_mut().set_string(key, value);
    }

    pub fn set_bool(&self, key: &str, value: bool) {
        self.0.borrow_mut().set_bool(key, value);
    }

    pub fn set_int(&self, key: &str, value: i64) {
        self.0.borrow_mut().set_int(key, value);
    }

    pub fn set_double(&self, key: &str, value: f64) {
        self.0.borrow_mut().set_double(key, value);
    }

    pub fn set_string_list(&self, key: &str, value: &[String]) {
        self.0.borrow_mut().set_string_list(key, value);
    }

    pub fn remove(&self, key: &str) {
        self.0.borrow_mut().remove(key);
    }

    pub fn sync(&self) -> bool {
        self.0.borrow_mut().sync()
    }

    pub fn reload(&self) {
        self.0.borrow_mut().reload();
    }
}
