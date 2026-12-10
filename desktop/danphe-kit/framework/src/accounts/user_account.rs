// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One account as org.freedesktop.Accounts keeps it. Reads never wait on
//! the bus: a getter returns the cached value, filled when the account is
//! made and again on the service's Changed signal. A setter shows its
//! value at once and keeps it until the service has answered.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use danphe_base::Signal;
use zbus::zvariant::OwnedValue;

use crate::bus::{Bus, CallOptions, Match, MatchRule, PendingCall, Proxy, Target};
use crate::variant::{self, FromVariant, VariantMap};

const SERVICE: &str = "org.freedesktop.Accounts";
const USER_INTERFACE: &str = "org.freedesktop.Accounts.User";
const USER_PATH_PREFIX: &str = "/org/freedesktop/Accounts/User";
// A change may wait for a polkit password.
const TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AccountType {
    Standard = 0,
    Administrator = 1,
}

impl AccountType {
    pub fn from_i32(value: i32) -> AccountType {
        if value == 1 { AccountType::Administrator } else { AccountType::Standard }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PasswordMode {
    RegularPassword = 0,
    SetAtLogin = 1,
    NoPassword = 2,
}

impl PasswordMode {
    pub fn from_i32(value: i32) -> PasswordMode {
        match value {
            1 => PasswordMode::SetAtLogin,
            2 => PasswordMode::NoPassword,
            _ => PasswordMode::RegularPassword,
        }
    }
}

fn user_path(uid: i64) -> String {
    format!("{USER_PATH_PREFIX}{uid}")
}

// The leading number of `text`, as std::stoull reads it.
pub(crate) fn leading_number(text: &str) -> Option<u64> {
    let text = text.trim_start();
    let digits: String = text.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub struct UserAccount {
    bus: Option<Bus>,
    path: String,
    changed_match: RefCell<Match>,
    refresh_call: RefCell<PendingCall>,
    refresh_serial: Cell<u64>,
    calls: RefCell<BTreeMap<u64, PendingCall>>,
    next_call: Cell<u64>,
    values: RefCell<VariantMap>,
    // Values set here that the service has not answered for yet, and how
    // many calls for each are still in flight.
    pending_values: RefCell<VariantMap>,
    pending_calls: RefCell<HashMap<String, i32>>,

    /// After any value changed.
    pub changed: Signal<()>,
}

impl UserAccount {
    /// The account of the user running the process, on the system bus.
    pub fn new() -> Rc<UserAccount> {
        Self::with_uid(i64::from(danphe_base::users::current_uid()), Bus::system().as_ref())
    }

    pub fn with_uid(uid: i64, bus: Option<&Bus>) -> Rc<UserAccount> {
        Self::with_path(&user_path(uid), bus)
    }

    pub fn with_path(object_path: &str, bus: Option<&Bus>) -> Rc<UserAccount> {
        let account = Rc::new(UserAccount {
            bus: bus.cloned(),
            path: object_path.to_owned(),
            changed_match: RefCell::new(Match::default()),
            refresh_call: RefCell::new(PendingCall::default()),
            refresh_serial: Cell::new(0),
            calls: RefCell::new(BTreeMap::new()),
            next_call: Cell::new(0),
            values: RefCell::new(VariantMap::new()),
            pending_values: RefCell::new(VariantMap::new()),
            pending_calls: RefCell::new(HashMap::new()),
            changed: Signal::new(),
        });
        // Known from the path before the first read answers.
        if let Some(uid) = object_path.strip_prefix(USER_PATH_PREFIX).and_then(leading_number) {
            account.values.borrow_mut().insert("Uid".into(), OwnedValue::from(uid));
        }
        let Some(bus) = bus else { return account };
        let rule = MatchRule {
            sender: SERVICE.into(),
            path: object_path.into(),
            interface: USER_INTERFACE.into(),
            member: "Changed".into(),
            ..MatchRule::default()
        };
        let weak = Rc::downgrade(&account);
        *account.changed_match.borrow_mut() = bus.subscribe(&rule, move |_| {
            if let Some(account) = weak.upgrade() {
                account.refresh();
            }
        });
        account.refresh();
        account
    }

    pub fn object_path(&self) -> &str {
        &self.path
    }

    fn value<T: FromVariant>(&self, property: &str, fallback: T) -> T {
        variant::entry_or(&self.values.borrow(), property, fallback)
    }

    fn refresh(self: &Rc<Self>) {
        let Some(bus) = &self.bus else { return };
        let serial = self.refresh_serial.get() + 1;
        self.refresh_serial.set(serial);
        let properties = Proxy::new(Some(bus), SERVICE, &self.path, USER_INTERFACE);
        let weak = Rc::downgrade(self);
        *self.refresh_call.borrow_mut() = properties.get_all_async(move |reply| {
            let Some(account) = weak.upgrade() else { return };
            if serial != account.refresh_serial.get() {
                return;
            }
            match reply {
                Err(error) => eprintln!("AccountsService read failed: {}", error.message),
                Ok(values) => account.apply_values(values),
            }
        });
    }

    fn apply_values(&self, mut values: VariantMap) {
        for (name, value) in self.pending_values.borrow().iter() {
            values.insert(name.clone(), value.clone());
        }
        if variant::maps_equal(&values, &self.values.borrow()) {
            return;
        }
        *self.values.borrow_mut() = values;
        self.changed.fire();
    }

    // Calls a setter of the service; the value shows until the reply.
    fn update(self: &Rc<Self>, property: &str, value: OwnedValue, method: &str) {
        if self.bus.is_none() {
            return;
        }
        self.pending_values.borrow_mut().insert(property.into(), value.clone());
        self.values.borrow_mut().insert(property.into(), value.clone());
        self.call(Some(property), method, vec![value]);
        self.changed.fire();
    }

    fn call(self: &Rc<Self>, property: Option<&str>, method: &str, arguments: Vec<OwnedValue>) {
        let Some(bus) = &self.bus else { return };
        let key = property.unwrap_or_default().to_owned();
        if !key.is_empty() {
            *self.pending_calls.borrow_mut().entry(key.clone()).or_insert(0) += 1;
        }
        let id = self.next_call.get() + 1;
        self.next_call.set(id);
        let weak = Rc::downgrade(self);
        let target = Target::new(SERVICE, &self.path, USER_INTERFACE);
        let call = bus.call_arguments_async(&target, method, &arguments, CallOptions::interactive(TIMEOUT), move |reply| {
            let Some(account) = weak.upgrade() else { return };
            // Only this property's value goes: another call for it still in
            // flight keeps its own.
            let finished = {
                let mut calls = account.pending_calls.borrow_mut();
                match calls.get_mut(&key) {
                    Some(count) => {
                        *count -= 1;
                        *count == 0
                    }
                    None => false,
                }
            };
            if finished {
                account.pending_calls.borrow_mut().remove(&key);
                account.pending_values.borrow_mut().remove(&key);
            }
            if let Err(error) = &reply {
                eprintln!("AccountsService update failed: {}", error.message);
            }
            // The value already shows, so this stays quiet unless the
            // service settled on another.
            account.refresh();
            account.calls.borrow_mut().remove(&id);
        });
        self.calls.borrow_mut().insert(id, call);
    }

    pub fn user_id(&self) -> i64 {
        self.value::<u64>("Uid", 0) as i64
    }

    pub fn group_id(&self) -> i64 {
        danphe_base::users::user_by_id(self.user_id() as u32).map_or(0, |user| i64::from(user.gid))
    }

    pub fn account_type(&self) -> AccountType {
        AccountType::from_i32(self.value::<i32>("AccountType", AccountType::Standard as i32))
    }

    pub fn set_account_type(self: &Rc<Self>, kind: AccountType) {
        if self.account_type() != kind {
            self.update("AccountType", OwnedValue::from(kind as i32), "SetAccountType");
        }
    }

    pub fn is_locked(&self) -> bool {
        self.value("Locked", false)
    }

    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        if self.is_locked() != locked {
            self.update("Locked", OwnedValue::from(locked), "SetLocked");
        }
    }

    pub fn automatic_login(&self) -> bool {
        self.value("AutomaticLogin", false)
    }

    pub fn set_automatic_login(self: &Rc<Self>, enabled: bool) {
        if self.automatic_login() != enabled {
            self.update("AutomaticLogin", OwnedValue::from(enabled), "SetAutomaticLogin");
        }
    }

    pub fn login_frequency(&self) -> i64 {
        self.value::<u64>("LoginFrequency", 0) as i64
    }

    pub fn login_time(&self) -> i64 {
        self.value::<i64>("LoginTime", 0)
    }

    pub fn password_mode(&self) -> PasswordMode {
        PasswordMode::from_i32(self.value::<i32>("PasswordMode", PasswordMode::RegularPassword as i32))
    }

    pub fn set_password_mode(self: &Rc<Self>, mode: PasswordMode) {
        if self.password_mode() != mode {
            self.update("PasswordMode", OwnedValue::from(mode as i32), "SetPasswordMode");
        }
    }

    pub fn password_hint(&self) -> String {
        self.value("PasswordHint", String::new())
    }

    pub fn is_local_account(&self) -> bool {
        self.value("LocalAccount", false)
    }

    pub fn is_system_account(&self) -> bool {
        self.value("SystemAccount", false)
    }

    pub fn user_name(&self) -> String {
        self.value("UserName", String::new())
    }

    pub fn set_user_name(self: &Rc<Self>, name: &str) {
        if self.user_name() != name {
            self.update("UserName", variant::string(name), "SetUserName");
        }
    }

    pub fn real_name(&self) -> String {
        self.value("RealName", String::new())
    }

    pub fn set_real_name(self: &Rc<Self>, name: &str) {
        if self.real_name() != name {
            self.update("RealName", variant::string(name), "SetRealName");
        }
    }

    /// The real name, or the user name when there is none.
    pub fn display_name(&self) -> String {
        let real = self.real_name();
        if real.is_empty() { self.user_name() } else { real }
    }

    pub fn home_directory(&self) -> String {
        self.value("HomeDirectory", String::new())
    }

    pub fn set_home_directory(self: &Rc<Self>, path: &str) {
        if self.home_directory() != path {
            self.update("HomeDirectory", variant::string(path), "SetHomeDirectory");
        }
    }

    pub fn shell(&self) -> String {
        self.value("Shell", String::new())
    }

    pub fn set_shell(self: &Rc<Self>, path: &str) {
        if self.shell() != path {
            self.update("Shell", variant::string(path), "SetShell");
        }
    }

    /// Empty when the file is gone.
    pub fn icon_file_name(&self) -> String {
        let path: String = self.value("IconFile", String::new());
        if !path.is_empty() && std::fs::metadata(&path).is_ok() { path } else { String::new() }
    }

    pub fn set_icon_file_name(self: &Rc<Self>, path: &str) {
        if self.icon_file_name() != path {
            self.update("IconFile", variant::string(path), "SetIconFile");
        }
    }

    pub fn email(&self) -> String {
        self.value("Email", String::new())
    }

    pub fn set_email(self: &Rc<Self>, address: &str) {
        if self.email() != address {
            self.update("Email", variant::string(address), "SetEmail");
        }
    }

    pub fn language(&self) -> String {
        self.value("Language", String::new())
    }

    pub fn set_language(self: &Rc<Self>, locale: &str) {
        if self.language() != locale {
            self.update("Language", variant::string(locale), "SetLanguage");
        }
    }

    pub fn location(&self) -> String {
        self.value("Location", String::new())
    }

    pub fn set_location(self: &Rc<Self>, place: &str) {
        if self.location() != place {
            self.update("Location", variant::string(place), "SetLocation");
        }
    }

    pub fn xsession(&self) -> String {
        self.value("XSession", String::new())
    }

    pub fn set_xsession(self: &Rc<Self>, session: &str) {
        if self.xsession() != session {
            self.update("XSession", variant::string(session), "SetXSession");
        }
    }

    /// Takes the password already hashed, as crypt(3) gives it.
    pub fn set_password(self: &Rc<Self>, hashed: &str, hint: &str) {
        if self.bus.is_none() {
            return;
        }
        self.call(None, "SetPassword", vec![variant::string(hashed), variant::string(hint)]);
    }

    pub fn set_password_hint(self: &Rc<Self>, hint: &str) {
        if self.bus.is_none() || self.password_hint() == hint {
            return;
        }
        self.call(None, "SetPasswordHint", vec![variant::string(hint)]);
    }
}
