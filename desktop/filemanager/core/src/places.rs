// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! PlacesModel: the sidebar's rows. Favourites (kept in filemanager.conf
//! [Sidebar] favorites), the trash, removable disks under Locations,
//! internal ones under Internal Drives, and the phones and servers
//! danphe-mountd serves, under Locations and Network.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::rc::{Rc, Weak};

use danphe_base::i18n::{format, tr};
use danphe_base::settings_file::SettingsFile;
use danphe_base::signal::{Signal, Subscription};
use danphe_base::strings::trimmed;
use danphe_base::url as base_url;
use danphe_framework::bus::Bus;
use danphe_framework::files::internal::{UserDirectory, user_directory};
use danphe_framework::files::{self, Url, Volume, VolumeManager};
use danphe_framework::variant::{self, VariantMap};
use danphe_ui::drag::{COPY_ACTION, MOVE_ACTION, NO_ACTION, drop_actions};

use crate::config::settings_file;
use crate::mounts::MountsClient;
use crate::operations::OperationsClient;
use crate::preferences::Preferences;
use crate::standard_folders::{
    clean_path, file_name, home_path, is_on_same_volume, parent_path, standard_folder_name,
};

const FAVORITES: &str = "Favorites";
const LOCATIONS: &str = "Locations";
const INTERNAL_DRIVES: &str = "Internal Drives";
const NETWORK: &str = "Network";

fn is_directory(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn folder_place(path: &str) -> Place {
    let standard = standard_folder_name(path);
    let icon = files::standard_folder_icon_name(path);
    Place {
        name: if standard.is_empty() { file_name(path) } else { standard },
        url: base_url::from_local_file(path),
        icon_name: if icon.is_empty() { "folder".to_owned() } else { icon },
        ..Place::default()
    }
}

// Phones and servers have URLs for ids; disks have UDisks object paths.
fn is_mount_id(id: &str) -> bool {
    id.contains("://")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub icon_name: String,
    /// file:// or trash:///; empty for a disk that is not mounted.
    pub url: String,
    pub category: String,
    /// A disk's UDisks object path, or a mount's URL; empty for a folder.
    pub udi: String,
    pub optical_disc: bool,
    pub can_eject: bool,
    pub has_filesystem: bool,
    /// An encrypted disk that takes a passphrase before it can be mounted.
    pub locked: bool,
    pub accessible: bool,
}

impl Place {
    pub fn is_device(&self) -> bool {
        !self.udi.is_empty()
    }

    pub fn setup_needed(&self) -> bool {
        (self.has_filesystem || self.locked) && !self.accessible
    }

    /// A local path, or the URL for the trash.
    pub fn path(&self) -> String {
        if self.url.is_empty() {
            return String::new();
        }
        match base_url::to_local_file(&self.url) {
            Some(local) => local.to_string_lossy().into_owned(),
            None => self.url.clone(),
        }
    }

    /// The name shown: "Computer" for the root folder.
    pub fn display_name(&self) -> String {
        if self.path() == "/" { tr("Computer") } else { self.name.clone() }
    }
}

pub struct PlacesModel {
    this: Weak<PlacesModel>,
    settings_file: String,
    items: RefCell<Vec<Place>>,
    volumes: Option<Rc<VolumeManager>>,
    connecting: RefCell<BTreeMap<String, VariantMap>>,
    subscriptions: RefCell<Vec<Subscription>>,

    pub changed: Signal<()>,
    pub favorites_changed: Signal<()>,
    pub device_setup_done: Signal<String>,
    pub device_operation_failed: Signal<String>,
    pub recent_servers_changed: Signal<()>,
    /// address, user, domain, needsDomain, anonymousAllowed, retry
    pub password_requested: Signal<(String, String, String, bool, bool, bool)>,
    /// address, fingerprint, changed
    pub host_key_requested: Signal<(String, String, bool)>,
    /// udi, name
    pub passphrase_requested: Signal<(String, String)>,
    pub unlocked: Signal<String>,
    /// udi, and whether the passphrase was wrong.
    pub unlock_failed: Signal<(String, bool)>,
}

impl PlacesModel {
    /// Disks from UDisks2 on the system bus unless another bus is given, or
    /// none (tests). filemanager.conf unless another settings file is given
    /// (tests).
    pub fn new(volumes: bool, settings: &str, volume_bus: Option<Bus>) -> Rc<PlacesModel> {
        let settings_path = if settings.is_empty() { settings_file() } else { settings.to_owned() };
        let manager = if volumes {
            Some(match &volume_bus {
                Some(bus) => VolumeManager::new(Some(bus)),
                None => VolumeManager::new(Bus::system().as_ref()),
            })
        } else {
            None
        };
        let model = Rc::new_cyclic(|this| PlacesModel {
            this: this.clone(),
            settings_file: settings_path,
            items: RefCell::new(Vec::new()),
            volumes: manager,
            connecting: RefCell::new(BTreeMap::new()),
            subscriptions: RefCell::new(Vec::new()),
            changed: Signal::new(),
            favorites_changed: Signal::new(),
            device_setup_done: Signal::new(),
            device_operation_failed: Signal::new(),
            recent_servers_changed: Signal::new(),
            password_requested: Signal::new(),
            host_key_requested: Signal::new(),
            passphrase_requested: Signal::new(),
            unlocked: Signal::new(),
            unlock_failed: Signal::new(),
        });
        model.init();
        model
    }

    fn init(&self) {
        let defaults: Vec<(String, &str)> = vec![
            ("/Applications".to_owned(), "folder"),
            (home_path(), "folder-home"),
            (user_directory(UserDirectory::Desktop), "folder-desktop"),
            (user_directory(UserDirectory::Documents), "folder-documents"),
            (user_directory(UserDirectory::Downloads), "folder-download"),
            (user_directory(UserDirectory::Music), "folder-music"),
            (user_directory(UserDirectory::Pictures), "folder-picture"),
            (user_directory(UserDirectory::Videos), "folder-video"),
        ];
        let mut standard = Vec::new();
        for (path, icon) in &defaults {
            if path.is_empty() || !is_directory(path) {
                continue;
            }
            standard.push(Place {
                name: standard_folder_name(path),
                url: base_url::from_local_file(path),
                icon_name: (*icon).to_owned(),
                ..Place::default()
            });
        }

        let settings = SettingsFile::new(self.settings_file.clone());
        let mut items = Vec::new();
        if settings.contains("Sidebar/favorites") {
            for entry in settings.string_list_value("Sidebar/favorites", &[]) {
                let Some(local) = base_url::to_local_file(&entry) else { continue };
                match standard.iter().find(|place| place.url == entry) {
                    Some(known) => items.push(known.clone()),
                    None => items.push(folder_place(&local.to_string_lossy())),
                }
            }
        } else {
            items = standard;
        }
        for place in &mut items {
            place.category = FAVORITES.to_owned();
        }
        *self.items.borrow_mut() = items;

        let mut subscriptions = Vec::new();
        if let Some(volumes) = &self.volumes {
            let weak = self.this.clone();
            subscriptions.push(volumes.volume_added.connect(move |id: &String| {
                if let Some(model) = weak.upgrade() {
                    model.device_added(id);
                }
            }));
            let weak = self.this.clone();
            subscriptions.push(volumes.volume_removed.connect(move |id: &String| {
                if let Some(model) = weak.upgrade() {
                    model.device_removed(id);
                }
            }));
            let weak = self.this.clone();
            subscriptions.push(volumes.volume_changed.connect(move |id: &String| {
                if let Some(model) = weak.upgrade() {
                    model.device_added(id);
                }
            }));
            let weak = self.this.clone();
            subscriptions.push(volumes.operation_finished.connect(move |(id, operation, path): &(String, String, String)| {
                let Some(model) = weak.upgrade() else { return };
                if operation == "unlock" {
                    model.unlocked.emit(id);
                }
                if (operation != "mount" && operation != "unlock") || path.is_empty() {
                    return;
                }
                let Some(volumes) = &model.volumes else { return };
                let place = {
                    let mut items = model.items.borrow_mut();
                    let Some(place) = items.iter_mut().find(|place| place.udi == *id) else { return };
                    let mut volume = volumes.volume(id);
                    volume.mount_points = vec![path.clone()];
                    PlacesModel::set_volume(place, &volume);
                    place.clone()
                };
                let _ = place;
                model.changed.fire();
                model.device_setup_done.emit(path);
            }));
            let weak = self.this.clone();
            subscriptions.push(volumes.operation_failed.connect(move |(id, operation, message): &(String, String, String)| {
                let Some(model) = weak.upgrade() else { return };
                if operation == "unlock" {
                    model.unlock_failed.emit(&(id.clone(), false));
                } else {
                    model.device_operation_failed.emit(message);
                }
            }));
            let weak = self.this.clone();
            subscriptions.push(volumes.passphrase_rejected.connect(move |id: &String| {
                if let Some(model) = weak.upgrade() {
                    model.unlock_failed.emit(&(id.clone(), true));
                }
            }));
        }

        self.items.borrow_mut().push(Place {
            name: tr("Trash"),
            url: "trash:///".to_owned(),
            icon_name: "user-trash".to_owned(),
            ..Place::default()
        });

        let weak = self.this.clone();
        subscriptions.push(MountsClient::instance().mounts_changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.sync_mounts();
            }
        }));
        *self.subscriptions.borrow_mut() = subscriptions;
        self.sync_mounts();
        if let Some(volumes) = &self.volumes {
            for volume in volumes.volumes() {
                self.device_added(&volume.id);
            }
        }
    }

    pub fn count(&self) -> i32 {
        self.items.borrow().len() as i32
    }

    pub fn at(&self, row: i32) -> Place {
        self.items.borrow()[row as usize].clone()
    }

    pub fn places(&self) -> Vec<Place> {
        self.items.borrow().clone()
    }

    /// The standard folders' and the trash's names in the language of now.
    pub fn retranslate(&self) {
        {
            let mut items = self.items.borrow_mut();
            for place in items.iter_mut() {
                if place.is_device() {
                    continue;
                }
                if place.url == "trash:///" {
                    place.name = tr("Trash");
                    continue;
                }
                let standard = standard_folder_name(&place.path());
                if !standard.is_empty() {
                    place.name = standard;
                }
            }
        }
        self.changed.fire();
    }

    fn set_volume(place: &mut Place, volume: &Volume) {
        place.udi = volume.id.clone();
        place.name = volume.name.clone();
        place.icon_name = volume.icon.clone();
        place.optical_disc = volume.optical;
        place.can_eject = volume.ejectable || volume.can_power_off;
        place.has_filesystem = volume.filesystem;
        place.locked = volume.locked();
        place.accessible = !volume.mount_points.is_empty();
        place.url = match (place.accessible, volume.mount_points.first()) {
            (true, Some(first)) => base_url::from_local_file(first),
            _ => String::new(),
        };
    }

    pub fn favorite_count(&self) -> i32 {
        self.items.borrow().iter().take_while(|place| place.category == FAVORITES).count() as i32
    }

    fn sync_mounts(&self) {
        let mut present = BTreeSet::new();
        for mount in MountsClient::instance().mounts() {
            present.insert(mount.id.clone());
            let volume = Volume {
                id: mount.id.clone(),
                name: mount.name.clone(),
                icon: mount.icon.clone(),
                filesystem: true,
                ejectable: mount.ejectable,
                mount_points: if mount.path.is_empty() { Vec::new() } else { vec![mount.path.clone()] },
                ..Volume::default()
            };

            let mut items = self.items.borrow_mut();
            if let Some(existing) = items.iter_mut().find(|place| place.udi == mount.id) {
                PlacesModel::set_volume(existing, &volume);
                continue;
            }
            let mut place = Place::default();
            PlacesModel::set_volume(&mut place, &volume);
            PlacesModel::insert_location(&mut items, place, if mount.network { NETWORK } else { LOCATIONS });
        }

        self.items.borrow_mut().retain(|place| !(is_mount_id(&place.udi) && !present.contains(&place.udi)));
        self.changed.fire();
    }

    // Sections need their rows together: Locations, then Internal Drives, then Network.
    fn section_order(category: &str) -> i32 {
        if category == NETWORK {
            return 3;
        }
        if category == INTERNAL_DRIVES {
            return 2;
        }
        i32::from(category == LOCATIONS)
    }

    fn insert_location(items: &mut Vec<Place>, mut place: Place, category: &str) {
        place.category = category.to_owned();
        let at = items
            .iter()
            .position(|existing| PlacesModel::section_order(&existing.category) > PlacesModel::section_order(category))
            .unwrap_or(items.len());
        items.insert(at, place);
    }

    fn device_added(&self, id: &str) {
        let Some(volumes) = &self.volumes else { return };
        let volume = volumes.volume(id);
        if !volume.filesystem && !volume.optical && !volume.locked() {
            self.device_removed(id);
            return;
        }
        {
            let mut items = self.items.borrow_mut();
            if let Some(place) = items.iter_mut().find(|place| place.udi == id) {
                PlacesModel::set_volume(place, &volume);
                drop(items);
                self.changed.fire();
                return;
            }
            let mut place = Place::default();
            PlacesModel::set_volume(&mut place, &volume);
            PlacesModel::insert_location(&mut items, place, if volume.system { INTERNAL_DRIVES } else { LOCATIONS });
        }
        self.changed.fire();
    }

    fn device_removed(&self, id: &str) {
        let changed = {
            let mut items = self.items.borrow_mut();
            let before = items.len();
            items.retain(|place| place.udi != id);
            items.len() != before
        };
        if changed {
            self.changed.fire();
        }
    }

    pub fn recent_servers(&self) -> Vec<String> {
        Preferences::instance().recent_servers()
    }

    fn add_recent_server(&self, address: &str) {
        Preferences::instance().add_recent_server(address);
        self.recent_servers_changed.fire();
    }

    pub fn remove_recent_server(&self, address: &str) {
        let mut servers = self.recent_servers();
        let before = servers.len();
        servers.retain(|server| server != address);
        if servers.len() == before {
            return;
        }
        let mut settings = SettingsFile::new(self.settings_file.clone());
        settings.set_string_list("Network/recentServers", &servers);
        settings.sync();
        self.recent_servers_changed.fire();
    }

    /// Connects to a server, asking through password_requested and host_key_requested.
    pub fn connect_to_server(&self, address: &str) {
        let location = MountsClient::normalized_address(address);
        if location.is_empty() {
            let message = format(
                &tr("“{address}” is not a server address. Enter one such as smb://server/share or sftp://user@server."),
                &[("address", trimmed(address))],
            );
            self.device_operation_failed.emit(&message);
            return;
        }
        self.connecting.borrow_mut().insert(location.clone(), VariantMap::new());
        self.mount_location(&location);
    }

    fn mount_location(&self, address: &str) {
        let options = self.connecting.borrow().get(address).cloned().unwrap_or_default();
        let weak = self.this.clone();
        let address = address.to_owned();
        MountsClient::instance().request_mount(
            &address.clone(),
            &options,
            Box::new(move |status: &str, details: &VariantMap| {
                let Some(model) = weak.upgrade() else { return };
                if !model.connecting.borrow().contains_key(&address) {
                    return;
                }
                let text = |key: &str| variant::entry_or(details, key, String::new());
                let flag = |key: &str| variant::entry_or(details, key, false);
                if status == "password" {
                    model.password_requested.emit(&(
                        address.clone(),
                        text("user"),
                        text("domain"),
                        flag("needsDomain"),
                        flag("anonymousAllowed"),
                        flag("retry"),
                    ));
                    return;
                }
                if status == "hostkey" {
                    model.host_key_requested.emit(&(address.clone(), text("fingerprint"), flag("changed")));
                    return;
                }
                model.connecting.borrow_mut().remove(&address);
                if status == "mounted" {
                    model.add_recent_server(&address);
                    model.device_setup_done.emit(&text("path"));
                } else {
                    model.device_operation_failed.emit(&text("message"));
                }
            }),
        );
    }

    pub fn answer_password(&self, address: &str, user: &str, domain: &str, password: &str, anonymous: bool, remember: bool) {
        {
            let mut connecting = self.connecting.borrow_mut();
            let Some(options) = connecting.get_mut(address) else { return };
            options.insert("user".to_owned(), variant::string(user));
            options.insert("domain".to_owned(), variant::string(domain));
            options.insert("password".to_owned(), variant::string(password));
            options.insert("anonymous".to_owned(), zbus::zvariant::OwnedValue::from(anonymous));
            options.insert("remember".to_owned(), zbus::zvariant::OwnedValue::from(remember));
        }
        self.mount_location(address);
    }

    pub fn accept_host_key(&self, address: &str, fingerprint: &str) {
        {
            let mut connecting = self.connecting.borrow_mut();
            let Some(options) = connecting.get_mut(address) else { return };
            options.insert("hostKey".to_owned(), variant::string(fingerprint));
        }
        self.mount_location(address);
    }

    pub fn cancel_connection(&self, address: &str) {
        self.connecting.borrow_mut().remove(address);
    }

    /// Unlocks the encrypted disk and mounts it, finishing with unlocked or
    /// unlock_failed.
    pub fn answer_passphrase(&self, udi: &str, passphrase: &str) {
        if let Some(volumes) = &self.volumes {
            volumes.unlock(udi, passphrase);
        }
    }

    pub fn can_add_favorites(&self, urls: &[String]) -> bool {
        if urls.is_empty() {
            return false;
        }
        for url in urls {
            match base_url::to_local_file(url) {
                Some(local) if is_directory(&local.to_string_lossy()) => {}
                _ => return false,
            }
        }
        true
    }

    pub fn add_favorites(&self, urls: &[String], before: i32) -> bool {
        let mut before = before;
        if before < 0 || before > self.favorite_count() || !self.can_add_favorites(urls) {
            return false;
        }
        for input in urls {
            let local = base_url::to_local_file(input).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
            let path = clean_path(&local);
            let url = base_url::from_local_file(&path);
            let count = self.favorite_count();
            let duplicate = self.items.borrow().iter().take(count as usize).any(|place| place.url == url);
            if duplicate {
                continue;
            }
            let mut place = folder_place(&path);
            place.category = FAVORITES.to_owned();
            self.items.borrow_mut().insert(before as usize, place);
            before += 1;
        }
        self.save_favorites();
        self.changed.fire();
        true
    }

    pub fn move_favorite(&self, from: i32, before: i32) -> bool {
        let count = self.favorite_count();
        if from < 0 || from >= count || before < 0 || before > count {
            return false;
        }
        if before == from || before == from + 1 {
            return true;
        }
        {
            let mut items = self.items.borrow_mut();
            let place = items.remove(from as usize);
            items.insert(if before > from { before - 1 } else { before } as usize, place);
        }
        self.save_favorites();
        self.changed.fire();
        true
    }

    pub fn can_drop_into(&self, urls: &[String], row: i32, action: u32) -> bool {
        if urls.is_empty() || row < 0 || row >= self.count() {
            return false;
        }
        let place = self.at(row);
        let to_trash = place.url.starts_with("trash:");
        let target = clean_path(&place.path());
        if !to_trash {
            let Ok(target_c) = CString::new(target.as_str()) else { return false };
            // SAFETY: a valid C string.
            let usable = unsafe { libc::access(target_c.as_ptr(), libc::W_OK | libc::X_OK) } == 0;
            if place.path().is_empty() || !is_directory(&target) || !usable {
                return false;
            }
        }
        let moving = to_trash || action == MOVE_ACTION;
        for url in urls {
            let Some(local) = base_url::to_local_file(url) else { return false };
            if moving && !files::can_move_standard_folder_to(&Url::new(url), &Url::new(&place.url)) {
                return false;
            }
            if to_trash {
                continue;
            }
            let source = clean_path(&local.to_string_lossy());
            // Into the parent is a no-op; into itself or a descendant impossible.
            if parent_path(&source) == target || target == source || target.starts_with(&format!("{source}/")) {
                return false;
            }
        }
        true
    }

    /// The copy and move out of `source_actions` a drop into the row may take, as
    /// a drop-actions answer preferring a move within one volume and a copy to
    /// another, the trash a move only; NO_ACTION when it takes neither.
    pub fn drop_actions(&self, urls: &[String], row: i32, source_actions: u32) -> u32 {
        if row < 0 || row >= self.count() {
            return NO_ACTION;
        }
        let place = self.at(row);
        if place.url.starts_with("trash:") {
            if source_actions & MOVE_ACTION != 0 && self.can_drop_into(urls, row, MOVE_ACTION) {
                return MOVE_ACTION;
            }
            return NO_ACTION;
        }
        let mut accepted = NO_ACTION;
        for action in [COPY_ACTION, MOVE_ACTION] {
            if source_actions & action != 0 && self.can_drop_into(urls, row, action) {
                accepted |= action;
            }
        }
        if accepted == NO_ACTION {
            return NO_ACTION;
        }
        let paths: Vec<String> = urls
            .iter()
            .map(|url| base_url::to_local_file(url).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default())
            .collect();
        let move_it = accepted & MOVE_ACTION != 0
            && (is_on_same_volume(&paths, &clean_path(&place.path())) || accepted & COPY_ACTION == 0);
        drop_actions(accepted, if move_it { MOVE_ACTION } else { COPY_ACTION })
    }

    pub fn drop_into(&self, urls: &[String], row: i32, action: u32) -> bool {
        if !self.can_drop_into(urls, row, action) {
            return false;
        }
        let place = self.at(row);
        let operations = OperationsClient::instance();
        if place.url.starts_with("trash:") {
            operations.trash(urls);
        } else if action == COPY_ACTION {
            operations.copy(urls, &base_url::from_local_file(place.path()));
        } else {
            operations.move_to(urls, &base_url::from_local_file(place.path()));
        }
        true
    }

    pub fn remove_favorite(&self, row: i32) {
        if row < 0 || row >= self.favorite_count() {
            return;
        }
        self.items.borrow_mut().remove(row as usize);
        self.save_favorites();
        self.changed.fire();
    }

    fn save_favorites(&self) {
        let urls: Vec<String> = {
            let items = self.items.borrow();
            items.iter().take(self.favorite_count() as usize).map(|place| place.url.clone()).collect()
        };
        let mut settings = SettingsFile::new(self.settings_file.clone());
        settings.set_string_list("Sidebar/favorites", &urls);
        settings.sync();
        self.favorites_changed.fire();
    }

    /// A locked disk asks for its passphrase through passphrase_requested.
    pub fn request_setup(&self, row: i32) {
        if row < 0 || row >= self.count() || !self.at(row).is_device() {
            return;
        }
        let place = self.at(row);
        let id = place.udi.clone();
        if place.locked {
            self.passphrase_requested.emit(&(id, place.name));
            return;
        }
        if !is_mount_id(&id) {
            if let Some(volumes) = &self.volumes {
                volumes.mount(&id);
            }
            return;
        }
        let weak = self.this.clone();
        MountsClient::instance().request_mount(
            &id,
            &VariantMap::new(),
            Box::new(move |status: &str, details: &VariantMap| {
                let Some(model) = weak.upgrade() else { return };
                let key = if status == "mounted" { "path" } else { "message" };
                let text = variant::entry_or(details, key, String::new());
                if status == "mounted" {
                    model.device_setup_done.emit(&text);
                } else {
                    model.device_operation_failed.emit(&text);
                }
            }),
        );
    }

    fn unmount_location(&self, id: &str) {
        let weak = self.this.clone();
        MountsClient::instance().request_unmount(
            id,
            Some(Box::new(move |error: &str| {
                let Some(model) = weak.upgrade() else { return };
                if error.is_empty() {
                    return;
                }
                // fusermount refuses while anything has files open there.
                model.device_operation_failed.emit(&if error.contains("busy") {
                    tr("It is in use. Close the files open there and try again.")
                } else {
                    error.to_owned()
                });
            })),
        );
    }

    pub fn request_eject(&self, row: i32) {
        if row < 0 || row >= self.count() || !self.at(row).is_device() {
            return;
        }
        let id = self.at(row).udi;
        if is_mount_id(&id) {
            self.unmount_location(&id);
        } else if let Some(volumes) = &self.volumes {
            volumes.eject(&id);
        }
    }

    pub fn request_teardown(&self, row: i32) {
        if row < 0 || row >= self.count() || !self.at(row).is_device() {
            return;
        }
        let id = self.at(row).udi;
        if is_mount_id(&id) {
            self.unmount_location(&id);
        } else if let Some(volumes) = &self.volumes {
            volumes.unmount(&id);
        }
    }
}
