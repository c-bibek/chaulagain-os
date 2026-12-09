// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The appearance: light or dark (on a schedule too), the accent, the
//! fonts, the cursor, the icons and the desktop background, at
//! /org/danphe/Services/Appearance. It is mirrored into the settings other
//! toolkits read, into fontconfig, and to the login screen.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{FromRawFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::settings_file::{SettingsFile, format_double};
use danphe_base::{Signal, Subscription, paths};
use danphe_core_common::gsettings_keyfile::gsettings;
use crate::bus::{self, Bus, CallOptions, Match, PendingCall, Target};
use crate::schedule::{Keys, ScheduledFeature, current_date_time};
use crate::served::Part;
use crate::settings::Settings;
use crate::timer::Timer;

pub const PATH: &str = "/org/danphe/Services/Appearance";
pub const INTERFACE: &str = "org.danphe.Services.Appearance";

const SYSTEM_FONT: &str = "Appearance/Font";
const SYSTEM_FIXED_FONT: &str = "Appearance/FixedFont";
const SYSTEM_POINT_FONT_SIZE: &str = "Appearance/FontSize";
/// Where the stylesheets imported into the toolkits' own are installed.
const STYLESHEET_DIR: &str = "/usr/share/danphe-services/gtk";
const FONTCONFIG_TEMPLATE: &str = include_str!("../appearance/fontconfig.conf");

/// The active power profile, from power-profiles-daemon.
pub struct PowerProfiles {
    this: Weak<PowerProfiles>,
    active_profile: RefCell<String>,
    _changes: RefCell<Match>,
    load_call: RefCell<PendingCall>,
    active_profile_changed: Signal,
}

fn power_profiles_target() -> Target {
    Target::new("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles")
}

impl PowerProfiles {
    pub fn new(system: Option<Bus>) -> Rc<PowerProfiles> {
        let profiles = Rc::new_cyclic(|this| PowerProfiles {
            this: this.clone(),
            active_profile: RefCell::new(String::new()),
            _changes: RefCell::new(Match::default()),
            load_call: RefCell::new(PendingCall::default()),
            active_profile_changed: Signal::new(),
        });
        if let Some(system) = &system {
            let weak = profiles.this.clone();
            *profiles._changes.borrow_mut() = system.on_properties_changed(&power_profiles_target(), move |changed, _| {
                if let Some(profiles) = weak.upgrade() {
                    profiles.update(changed);
                }
            });
            let weak = profiles.this.clone();
            *profiles.load_call.borrow_mut() = system.get_all_async(&power_profiles_target(), move |result| {
                if let (Some(profiles), Ok(properties)) = (weak.upgrade(), result) {
                    profiles.update(&properties);
                }
            });
        }
        profiles
    }

    pub fn active_profile(&self) -> String {
        self.active_profile.borrow().clone()
    }

    fn update(&self, properties: &bus::PropertyMap) {
        let Some(profile) = properties.get("ActiveProfile") else { return };
        let profile = profile.try_clone().ok().and_then(|value| String::try_from(value).ok()).unwrap_or_default();
        if *self.active_profile.borrow() != profile {
            *self.active_profile.borrow_mut() = profile;
            self.active_profile_changed.fire();
        }
    }
}

/// The person's own folders the appearance writes in: the programs'
/// settings and the data, ~/.config and ~/.local/share; tests give their own.
#[derive(Clone, Debug)]
pub struct Folders {
    pub config: String,
    pub data: String,
}

impl Default for Folders {
    fn default() -> Self {
        Folders { config: paths::config_home(), data: paths::data_home() }
    }
}

// An absolute path, "." and ".." resolved by name, no trailing separator.
fn absolute_path(path: &str) -> String {
    let mut result = paths::absolute_normal(path);
    while result.len() > 1 && result.ends_with('/') {
        result.pop();
    }
    result
}

fn is_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn is_directory(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn exists(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

fn system_wallpaper_directories() -> Vec<String> {
    paths::data_directories().iter().map(|data| format!("{}/backgrounds/danphe", absolute_path(data))).collect()
}

fn is_system_wallpaper(path: &str) -> bool {
    let wallpaper = absolute_path(path);
    system_wallpaper_directories().iter().any(|directory| wallpaper.starts_with(&format!("{directory}/")))
}

fn user_wallpaper_directory(folders: &Folders) -> String {
    format!("{}/backgrounds/danphe/user", folders.data)
}

fn is_managed_user_wallpaper(folders: &Folders, path: &str) -> bool {
    absolute_path(path).starts_with(&format!("{}/", user_wallpaper_directory(folders)))
}

// A folder the person added is mirrored here, one directory per folder: the
// originals may be moved or deleted, and the wallpapers have to survive that.
fn wallpaper_folder_root(folders: &Folders) -> String {
    format!("{}/backgrounds/danphe/folders", folders.data)
}

fn wallpaper_folder_store(folders: &Folders, folder: &str) -> String {
    let hash = crate::sha256::hex(absolute_path(folder).as_bytes());
    format!("{}/{}", wallpaper_folder_root(folders), &hash[..16])
}

fn is_managed_folder_wallpaper(folders: &Folders, path: &str) -> bool {
    absolute_path(path).starts_with(&format!("{}/", wallpaper_folder_root(folders)))
}

// The images in a folder and the folders in it, in the order the file
// system lists them; links to folders are not followed.
fn images_in(directory: &str) -> Vec<String> {
    const SUFFIXES: [&str; 8] = [".jpg", ".jpeg", ".png", ".webp", ".bmp", ".tif", ".tiff", ".avif"];
    let mut result = Vec::new();
    let mut pending = vec![std::path::PathBuf::from(directory)];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        let mut subfolders = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                subfolders.push(path);
                continue;
            }
            if !std::fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if SUFFIXES.iter().any(|suffix| name.len() > suffix.len() && name.ends_with(suffix)) {
                result.push(path.to_string_lossy().into_owned());
            }
        }
        // Depth first, in listing order, as the folder walk goes.
        pending.extend(subfolders.into_iter().rev());
    }
    result
}

// The copy's name carries a hash of the source path, so the same source
// always maps to the same copy and a renamed one to a new copy.
fn mirrored_file_name(source: &str) -> String {
    let source = absolute_path(source);
    let hash = crate::sha256::hex(source.as_bytes());
    let name = std::path::Path::new(&source).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let (base, suffix) = match name.rfind('.') {
        Some(dot) => (&name[..dot], &name[dot + 1..]),
        None => (name.as_str(), ""),
    };
    let mut file_name = format!("{base}-{}", &hash[..12]);
    if !suffix.is_empty() {
        file_name.push('.');
        file_name.push_str(&suffix.to_ascii_lowercase());
    }
    file_name
}

fn copy_wallpaper_into(path: &str, destination: &str) -> String {
    if !is_file(path) {
        return path.to_owned();
    }
    let source = absolute_path(path);
    if source.starts_with(&format!("{destination}/")) {
        return source;
    }
    let _ = std::fs::create_dir_all(destination);
    if !is_directory(destination) {
        return path.to_owned();
    }
    let target = format!("{destination}/{}", mirrored_file_name(&source));
    if exists(&target) {
        return target;
    }
    let Ok(contents) = std::fs::read(&source) else { return path.to_owned() };
    if danphe_base::file::write_atomically(&target, contents).is_ok() { target } else { path.to_owned() }
}

// A wallpaper that ships with the system is already where it belongs.
fn import_user_wallpaper(folders: &Folders, path: &str) -> String {
    if is_system_wallpaper(path) {
        return path.to_owned();
    }
    copy_wallpaper_into(path, &user_wallpaper_directory(folders))
}

// Mirrors a folder; whether its copies changed.
fn sync_folder(folders: &Folders, folder: &str, wallpaper_in_use: &str) -> bool {
    let store = wallpaper_folder_store(folders, folder);
    let mut before = images_in(&store);
    before.sort();
    let mut expected = BTreeSet::new();
    for source in images_in(folder) {
        copy_wallpaper_into(&source, &store);
        expected.insert(mirrored_file_name(&source));
    }
    // A copy whose source was renamed, replaced or removed has no use, unless
    // it is the wallpaper in use; a source folder that is gone as a whole
    // keeps its copies.
    if is_directory(folder) {
        for copy in images_in(&store) {
            let name = std::path::Path::new(&copy).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            if copy != wallpaper_in_use && !expected.contains(&name) {
                let _ = std::fs::remove_file(&copy);
            }
        }
    }
    let mut after = images_in(&store);
    after.sort();
    after != before
}

/// The desktop background: the wallpaper in use, the ones the person
/// brought in, and the folders they added as libraries. Every wallpaper the
/// person picks is copied into the session's own data folder, so moving or
/// deleting the original leaves the desktop alone.
pub struct WallpaperManager {
    settings: Settings,
    folders: Folders,
    part: RefCell<Option<Part<WallpaperManager>>>,
    wallpaper_path: RefCell<String>,
    user_wallpapers: RefCell<Vec<String>>,
    wallpaper_folders: RefCell<Vec<String>>,
    // The folders whose copies are being made.
    syncing_folders: RefCell<BTreeSet<String>>,
    background_type: Cell<i32>,
    background_color: RefCell<String>,
    wallpaper_changed: Signal<String>,
    user_wallpapers_changed: Signal,
    wallpaper_folders_changed: Signal,
    wallpaper_folder_images_changed: Signal<String>,
    background_type_changed: Signal,
    background_color_changed: Signal,
}

impl WallpaperManager {
    pub fn new(settings: Settings, folders: Folders) -> Rc<WallpaperManager> {
        let manager = Rc::new(WallpaperManager {
            settings: settings.clone(),
            folders: folders.clone(),
            part: RefCell::new(None),
            wallpaper_path: RefCell::new(String::new()),
            user_wallpapers: RefCell::new(Vec::new()),
            wallpaper_folders: RefCell::new(Vec::new()),
            syncing_folders: RefCell::new(BTreeSet::new()),
            background_type: Cell::new(0),
            background_color: RefCell::new(String::new()),
            wallpaper_changed: Signal::new(),
            user_wallpapers_changed: Signal::new(),
            wallpaper_folders_changed: Signal::new(),
            wallpaper_folder_images_changed: Signal::new(),
            background_type_changed: Signal::new(),
            background_color_changed: Signal::new(),
        });
        if let Some(event_loop) = danphe_base::EventLoop::current() {
            let part = Part::new(event_loop.handle());
            part.attach(&manager);
            *manager.part.borrow_mut() = Some(part);
        }
        let mut wallpaper = settings.string_value("Appearance/Wallpaper", "/usr/share/backgrounds/c-bibek/default.jpg");
        // A folder stays in the list even when its source is gone: what the
        // list shows is the copy taken when the folder was added.
        let mut libraries: Vec<String> = Vec::new();
        for folder in settings.string_list_value("Appearance/WallpaperFolders", &[]) {
            if folder.is_empty() {
                continue;
            }
            let folder = absolute_path(&folder);
            if !folder.is_empty() && !libraries.contains(&folder) {
                libraries.push(folder);
            }
        }
        settings.set_string_list("Appearance/WallpaperFolders", &libraries);
        *manager.wallpaper_folders.borrow_mut() = libraries;

        let mut user_wallpapers = Vec::new();
        for path in settings.string_list_value("Appearance/UserWallpapers", &[]) {
            if !exists(&path) {
                continue;
            }
            let imported = import_user_wallpaper(&folders, &path);
            if is_managed_user_wallpaper(&folders, &imported) {
                user_wallpapers.push(imported);
            }
        }
        if exists(&wallpaper) && !is_system_wallpaper(&wallpaper) && !is_managed_folder_wallpaper(&folders, &wallpaper) {
            wallpaper = import_user_wallpaper(&folders, &wallpaper);
            settings.set_string("Appearance/Wallpaper", &wallpaper);
            if is_managed_user_wallpaper(&folders, &wallpaper) && !user_wallpapers.contains(&wallpaper) {
                user_wallpapers.insert(0, wallpaper.clone());
            }
        }
        let mut unique: Vec<String> = Vec::new();
        for path in user_wallpapers {
            if !unique.contains(&path) {
                unique.push(path);
            }
        }
        settings.set_string_list("Appearance/UserWallpapers", &unique);
        settings.sync();
        *manager.user_wallpapers.borrow_mut() = unique;
        *manager.wallpaper_path.borrow_mut() = wallpaper;
        manager.background_type.set(settings.int_value("Appearance/BackgroundType", 0) as i32);
        *manager.background_color.borrow_mut() = settings.string_value("Appearance/BackgroundColor", "#2B8ADA");
        manager
    }

    fn write_string(&self, key: &str, value: &str) {
        self.settings.set_string(&format!("Appearance/{key}"), value);
        self.settings.sync();
    }

    fn write_list(&self, key: &str, value: &[String]) {
        self.settings.set_string_list(&format!("Appearance/{key}"), value);
        self.settings.sync();
    }

    pub fn wallpaper(&self) -> String {
        self.wallpaper_path.borrow().clone()
    }

    pub fn set_wallpaper(&self, path: &str) {
        let folders = &self.folders;
        let wallpaper =
            if is_managed_folder_wallpaper(folders, path) { absolute_path(path) } else { import_user_wallpaper(folders, path) };
        if exists(&wallpaper) && is_managed_user_wallpaper(folders, &wallpaper) && !self.user_wallpapers.borrow().contains(&wallpaper) {
            self.user_wallpapers.borrow_mut().insert(0, wallpaper.clone());
            let list = self.user_wallpapers.borrow().clone();
            self.write_list("UserWallpapers", &list);
            self.user_wallpapers_changed.fire();
        }
        if *self.wallpaper_path.borrow() != wallpaper {
            *self.wallpaper_path.borrow_mut() = wallpaper.clone();
            self.write_string("Wallpaper", &wallpaper);
            self.wallpaper_changed.emit(&wallpaper);
        }
    }

    pub fn user_wallpapers(&self) -> Vec<String> {
        self.user_wallpapers.borrow().clone()
    }

    pub fn remove_user_wallpaper(&self, path: &str) {
        if !is_managed_user_wallpaper(&self.folders, path) || !self.user_wallpapers.borrow().iter().any(|known| known == path) {
            return;
        }
        if exists(path) && std::fs::remove_file(path).is_err() {
            return;
        }
        self.user_wallpapers.borrow_mut().retain(|known| known != path);
        let list = self.user_wallpapers.borrow().clone();
        self.write_list("UserWallpapers", &list);
        if path != *self.wallpaper_path.borrow() {
            self.user_wallpapers_changed.fire();
            return;
        }
        let mut replacement = list.iter().find(|candidate| exists(candidate)).cloned().unwrap_or_default();
        if replacement.is_empty() {
            for directory in system_wallpaper_directories() {
                if let Some(first) = images_in(&directory).into_iter().next() {
                    replacement = first;
                    break;
                }
            }
        }
        *self.wallpaper_path.borrow_mut() = replacement.clone();
        self.write_string("Wallpaper", &replacement);
        self.wallpaper_changed.emit(&replacement);
        if replacement.is_empty() {
            self.set_background_type(1);
        }
        self.user_wallpapers_changed.fire();
    }

    pub fn wallpaper_folders(&self) -> Vec<String> {
        self.wallpaper_folders.borrow().clone()
    }

    pub fn add_wallpaper_folder(&self, path: &str) {
        let folder = absolute_path(path);
        if !is_directory(&folder) || self.wallpaper_folders.borrow().contains(&folder) {
            return;
        }
        self.wallpaper_folders.borrow_mut().push(folder.clone());
        let list = self.wallpaper_folders();
        self.write_list("WallpaperFolders", &list);
        self.sync_wallpaper_folder(&folder);
        self.wallpaper_folders_changed.fire();
    }

    pub fn remove_wallpaper_folder(&self, path: &str) {
        let folder = absolute_path(path);
        if !self.wallpaper_folders.borrow().contains(&folder) {
            return;
        }
        // The folder's copies go with it, so a wallpaper still in use is kept
        // by moving it over to the person's own wallpapers first.
        let store = wallpaper_folder_store(&self.folders, &folder);
        let current = self.wallpaper();
        if current.starts_with(&format!("{store}/")) {
            let imported = import_user_wallpaper(&self.folders, &current);
            if is_managed_user_wallpaper(&self.folders, &imported) {
                *self.wallpaper_path.borrow_mut() = imported.clone();
                self.write_string("Wallpaper", &imported);
                if !self.user_wallpapers.borrow().contains(&imported) {
                    self.user_wallpapers.borrow_mut().insert(0, imported.clone());
                    let list = self.user_wallpapers();
                    self.write_list("UserWallpapers", &list);
                    self.user_wallpapers_changed.fire();
                }
                self.wallpaper_changed.emit(&imported);
            }
        }
        let _ = std::fs::remove_dir_all(&store);
        self.wallpaper_folders.borrow_mut().retain(|known| *known != folder);
        let list = self.wallpaper_folders();
        self.write_list("WallpaperFolders", &list);
        self.wallpaper_folders_changed.fire();
    }

    // The copies are what the folder shows; the source is read again on
    // every query so that images added to it later turn up here too.
    // Copying a folder takes long enough to be worth a thread: the caller is
    // told to ask again once the copies are on disk.
    fn sync_wallpaper_folder(&self, folder: &str) {
        if !self.syncing_folders.borrow_mut().insert(folder.to_owned()) {
            return;
        }
        let Some(part) = self.part.borrow().clone() else { return };
        let (folder, in_use, folders) = (folder.to_owned(), self.wallpaper(), self.folders.clone());
        std::thread::spawn(move || {
            let copied = sync_folder(&folders, &folder, &in_use);
            part.post(move |manager| manager.on_wallpaper_folder_synced(&folder, copied));
        });
    }

    fn on_wallpaper_folder_synced(&self, folder: &str, copied: bool) {
        self.syncing_folders.borrow_mut().remove(folder);
        // The folder was removed while its copies were still being made.
        if !self.wallpaper_folders.borrow().iter().any(|known| known == folder) {
            let _ = std::fs::remove_dir_all(wallpaper_folder_store(&self.folders, folder));
            return;
        }
        if copied {
            self.wallpaper_folder_images_changed.emit(&folder.to_owned());
        }
    }

    pub fn wallpaper_folder_images(&self, path: &str) -> Vec<String> {
        let folder = absolute_path(path);
        if !self.wallpaper_folders.borrow().contains(&folder) {
            return Vec::new();
        }
        self.sync_wallpaper_folder(&folder);
        images_in(&wallpaper_folder_store(&self.folders, &folder))
    }

    pub fn background_type(&self) -> i32 {
        self.background_type.get()
    }

    pub fn set_background_type(&self, kind: i32) {
        if self.background_type.replace(kind) != kind {
            self.settings.set_int("Appearance/BackgroundType", i64::from(kind));
            self.settings.sync();
            self.background_type_changed.fire();
        }
    }

    pub fn background_color(&self) -> String {
        self.background_color.borrow().clone()
    }

    pub fn set_background_color(&self, color: &str) {
        if *self.background_color.borrow() != color {
            *self.background_color.borrow_mut() = color.to_owned();
            self.write_string("BackgroundColor", color);
            self.background_color_changed.fire();
        }
    }
}

/// What the toolkits other than Danphe's read of the appearance.
#[derive(Clone, Debug)]
pub struct ToolkitSettings {
    pub font_family: String,
    pub font_point_size: f64,
    // fontconfig's values, as written by write_font_config().
    pub font_antialias: bool,
    pub font_hint_style: String,
    pub font_rgba: String,
    pub dark_mode: bool,
    pub icon_theme: String,
    pub cursor_theme: String,
    pub cursor_size: i32,
    pub animations: bool,
}

/// Mirrors the appearance into the toolkit's own settings: settings.ini for
/// clients on Xwayland and the settings keyfile for Wayland clients.
pub fn write_toolkit_settings(toolkit: &ToolkitSettings, folders: &Folders) {
    let font_name = format!("{} {}", toolkit.font_family, format_double(toolkit.font_point_size));
    // No Danphe theme ships for that toolkit; its stock theme's dark variant
    // is what the theme setting can switch to.
    let theme_name = if toolkit.dark_mode { "Adwaita-dark" } else { "Adwaita" };
    let subpixel = toolkit.font_antialias && toolkit.font_rgba != "none";

    // Only clients on Xwayland still read this, for every key the
    // compositor's XSETTINGS leaves out. On Wayland the keyfile below
    // overrides every key the schema covers.
    {
        let mut settings = SettingsFile::new(format!("{}/gtk-3.0/settings.ini", folders.config));
        for key in settings.child_keys("") {
            settings.remove(&key);
        }
        for group in settings.child_groups("") {
            settings.remove(&group);
        }
        settings.set_string("Settings/gtk-font-name", &font_name);
        settings.set_int("Settings/gtk-xft-antialias", i64::from(toolkit.font_antialias));
        settings.set_int("Settings/gtk-xft-hinting", i64::from(toolkit.font_hint_style != "hintnone"));
        settings.set_string("Settings/gtk-xft-hintstyle", &toolkit.font_hint_style);
        settings.set_string("Settings/gtk-xft-rgba", if subpixel { &toolkit.font_rgba } else { "none" });
        settings.set_bool("Settings/gtk-application-prefer-dark-theme", toolkit.dark_mode);
        settings.set_string("Settings/gtk-icon-theme-name", &toolkit.icon_theme);
        settings.set_string("Settings/gtk-cursor-theme-name", &toolkit.cursor_theme);
        settings.set_int("Settings/gtk-cursor-theme-size", i64::from(toolkit.cursor_size));
        settings.set_bool("Settings/gtk-enable-animations", toolkit.animations);
        settings.set_string("Settings/gtk-theme-name", theme_name);
        settings.set_string("Settings/gtk-decoration-layout", "close,minimize,maximize:");
        settings.sync();
    }

    // On Wayland the toolkit ignores settings.ini for keys the schema covers
    // and picks up keyfile changes through its file monitor.
    use gsettings::Value;
    let string = |text: &str| Value::String(text.to_owned());
    let antialiasing = if !toolkit.font_antialias { "none" } else if subpixel { "rgba" } else { "grayscale" };
    let interface: BTreeMap<String, Value> = [
        ("font-name", string(&font_name)),
        ("font-antialiasing", string(antialiasing)),
        // The schema's nicks are fontconfig's hintstyle constants without "hint".
        ("font-hinting", string(toolkit.font_hint_style.get(4..).unwrap_or(""))),
        ("font-rgba-order", string(if subpixel { &toolkit.font_rgba } else { "rgb" })),
        // "automatic" makes the toolkit's newest version ignore the three keys above.
        ("font-rendering", string("manual")),
        ("gtk-theme", string(theme_name)),
        ("color-scheme", string(if toolkit.dark_mode { "prefer-dark" } else { "default" })),
        ("icon-theme", string(&toolkit.icon_theme)),
        ("cursor-theme", string(&toolkit.cursor_theme)),
        ("cursor-size", Value::Int(toolkit.cursor_size)),
        ("enable-animations", Value::Bool(toolkit.animations)),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect();
    let keyfile = format!("{}/glib-2.0/settings/keyfile", folders.config);
    gsettings::write_group_at(&keyfile, "org/gnome/desktop/interface", &interface);
    let preferences: BTreeMap<String, Value> = [("button-layout".to_owned(), string("close,minimize,maximize:"))].into();
    gsettings::write_group_at(&keyfile, "org/gnome/desktop/wm/preferences", &preferences);
}

fn ensure_stylesheet_import(folders: &Folders, version_dir: &str) {
    let import_line = format!("@import url(\"{}\");", from_local_file(&format!("{STYLESHEET_DIR}/{version_dir}.css")));
    let mut path = format!("{}/{version_dir}/gtk.css", folders.config);
    // Written through a linked gtk.css (dotfile managers) instead of
    // replacing the link.
    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink()) && exists(&path) {
        if let Ok(target) = std::fs::canonicalize(&path) {
            path = target.to_string_lossy().into_owned();
        }
    }
    let contents = std::fs::read(&path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default();
    let mut lines: Vec<String> = if contents.is_empty() { Vec::new() } else { contents.split('\n').map(str::to_owned).collect() };
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    // The toolkit drops an @import that follows any rule, so ours has to
    // lead the file. Rewriting an unchanged file would make every running
    // client reload its styles.
    if lines.first() == Some(&import_line) {
        return;
    }
    lines.retain(|line| *line != import_line);
    lines.insert(0, import_line);
    if danphe_base::file::write_atomically(&path, format!("{}\n", lines.join("\n"))).is_err() {
        warning!("Cannot write {path}");
    }
}

/// Puts Danphe's stylesheet import at the top of the person's gtk.css for
/// both toolkit versions, keeping the rest; again at every login, even after
/// the person removed it.
pub fn ensure_stylesheet_imports(folders: &Folders) {
    ensure_stylesheet_import(folders, "gtk-3.0");
    ensure_stylesheet_import(folders, "gtk-4.0");
}

fn percent_encoded(text: &str, keep: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for &c in text.as_bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') || keep.as_bytes().contains(&c) {
            result.push(c as char);
        } else {
            result.push_str(&format!("%{c:02X}"));
        }
    }
    result
}

fn from_local_file(path: &str) -> String {
    format!("file://{}", percent_encoded(path, "/!$&'()*+,;=:@"))
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let digit = |c: u8| (c as char).to_digit(16);
            if let (Some(high), Some(low)) = (digit(bytes[i + 1]), digit(bytes[i + 2])) {
                result.push((high << 4 | low) as u8);
                i += 3;
                continue;
            }
        }
        result.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&result).into_owned()
}

/// The path of a file: URL on this machine; None for anything else.
pub fn to_local_file(url: &str) -> Option<String> {
    if url.len() < 5 || !url[..5].eq_ignore_ascii_case("file:") {
        return None;
    }
    let mut rest = &url[5..];
    if let Some(after) = rest.strip_prefix("//") {
        let slash = after.find('/');
        let host = &after[..slash.unwrap_or(after.len())];
        if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        rest = slash.map_or("/", |slash| &after[slash..]);
    }
    // A query or fragment is not part of the path.
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    if !rest.starts_with('/') {
        return None;
    }
    Some(percent_decoded(rest))
}

/// What fontconfig is told.
#[derive(Clone, Debug)]
pub struct FontConfig {
    pub family: String,
    pub fixed_family: String,
    pub antialias: bool,
    pub hint_style: String,
    pub rgba: String,
    /// Last resort for Han, kana and hangul the families above lack.
    pub cjk_family: String,
}

mod fontconfig {
    #![allow(non_camel_case_types)]
    use std::ffi::{c_char, c_int};

    #[repr(C)]
    pub struct FcPattern {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct FcObjectSet {
        _private: [u8; 0],
    }

    /// fontconfig.h's FcFontSet; its layout is checked in the tests.
    #[repr(C)]
    pub struct FcFontSet {
        pub nfont: c_int,
        pub sfont: c_int,
        pub fonts: *mut *mut FcPattern,
    }

    pub const FC_RESULT_MATCH: c_int = 0;

    #[link(name = "fontconfig")]
    unsafe extern "C" {
        pub fn FcPatternCreate() -> *mut FcPattern;
        pub fn FcPatternDestroy(pattern: *mut FcPattern);
        pub fn FcObjectSetBuild(first: *const c_char, ...) -> *mut FcObjectSet;
        pub fn FcObjectSetDestroy(set: *mut FcObjectSet);
        pub fn FcFontList(config: *mut std::ffi::c_void, pattern: *mut FcPattern, set: *mut FcObjectSet) -> *mut FcFontSet;
        pub fn FcFontSetDestroy(set: *mut FcFontSet);
        pub fn FcPatternGetString(pattern: *const FcPattern, object: *const c_char, n: c_int, value: *mut *mut u8) -> c_int;
    }
}

/// The size of FcFontSet and the offset of its fonts, for the tests that
/// check them against fontconfig.h.
pub fn font_set_layout() -> (usize, usize) {
    (std::mem::size_of::<fontconfig::FcFontSet>(), std::mem::offset_of!(fontconfig::FcFontSet, fonts))
}

// Every family name fontconfig knows, localized names included.
fn font_families() -> BTreeSet<String> {
    use fontconfig::*;
    let mut families = BTreeSet::new();
    let family = c"family";
    // SAFETY: fontconfig's own objects, made and destroyed here; the strings
    // it returns are copied while the set lives.
    unsafe {
        let pattern = FcPatternCreate();
        let objects = FcObjectSetBuild(family.as_ptr(), std::ptr::null::<std::ffi::c_char>());
        let fonts = FcFontList(std::ptr::null_mut(), pattern, objects);
        if !fonts.is_null() {
            for i in 0..(*fonts).nfont.max(0) as usize {
                let font = *(*fonts).fonts.add(i);
                let mut n = 0;
                let mut value: *mut u8 = std::ptr::null_mut();
                while FcPatternGetString(font, family.as_ptr(), n, &mut value) == FC_RESULT_MATCH {
                    families.insert(std::ffi::CStr::from_ptr(value.cast()).to_string_lossy().into_owned());
                    n += 1;
                }
            }
            FcFontSetDestroy(fonts);
        }
        FcObjectSetDestroy(objects);
        FcPatternDestroy(pattern);
    }
    families
}

fn html_escaped(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            '&' => result.push_str("&amp;"),
            '"' => result.push_str("&quot;"),
            c => result.push(c),
        }
    }
    result
}

// Puts the values in place of %1 to %9, in one pass.
fn arguments(text: &str, values: &[String]) -> String {
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() && bytes[i + 1] >= b'1' && usize::from(bytes[i + 1] - b'1') < values.len() {
            result.push_str(&text[start..i]);
            result.push_str(&values[usize::from(bytes[i + 1] - b'1')]);
            i += 2;
            start = i;
            continue;
        }
        i += 1;
    }
    result.push_str(&text[start..]);
    result
}

/// Writes ~/.config/fontconfig/conf.d/99-danphe.conf, falling back to
/// installed families.
pub fn write_font_config(config: &FontConfig, folders: &Folders) {
    let families = font_families();
    let family = if families.contains(&config.family) {
        config.family.clone()
    } else if families.contains("Inter") {
        "Inter".into()
    } else if families.contains("Noto Sans") {
        "Noto Sans".into()
    } else {
        "DejaVu Sans".into()
    };
    let fixed = if families.contains(&config.fixed_family) {
        config.fixed_family.clone()
    } else if families.contains("Noto Sans Mono") {
        "Noto Sans Mono".into()
    } else {
        "DejaVu Sans Mono".into()
    };
    let content = arguments(
        FONTCONFIG_TEMPLATE,
        &[
            html_escaped(&family),
            html_escaped(&fixed),
            if config.antialias { "true".into() } else { "false".into() },
            html_escaped(&config.hint_style),
            html_escaped(&config.rgba),
            html_escaped(&config.cjk_family),
        ],
    );
    // Replaced whole: a fontconfig reader starting meanwhile must never
    // parse a partial file.
    let _ = danphe_base::file::write_atomically(format!("{}/fontconfig/conf.d/99-danphe.conf", folders.config), content);
}

/// The first Chinese, Japanese or Korean language decides the forms of Han
/// text that carries no language of its own.
pub fn cjk_font_for_languages(languages: &[String]) -> String {
    for code in languages {
        let Some(likely) = danphe_core_common::icu::Locale::new(code).and_then(|locale| locale.with_likely_subtags()) else {
            continue;
        };
        match likely.language.as_str() {
            "ja" => return "Noto Sans CJK JP".into(),
            "ko" => return "Noto Sans CJK KR".into(),
            "zh" => {
                if likely.country == "HK" || likely.country == "MO" {
                    return "Noto Sans CJK HK".into();
                }
                if likely.script == "Hant" {
                    return "Noto Sans CJK TC".into();
                }
                return "Noto Sans CJK SC".into();
            }
            _ => {}
        }
    }
    "Noto Sans CJK SC".into()
}

/// Hands the desktop background to danphe-dm, which keeps a copy the login
/// screen can read: once at login, then after every change. The picture
/// goes as an open file, so the display manager reads only what this
/// person can.
pub struct LoginBackground {
    pending: Rc<Timer>,
    _subscriptions: Vec<Subscription>,
}

impl LoginBackground {
    pub fn new(wallpapers: &Rc<WallpaperManager>, system: Option<Bus>) -> Option<LoginBackground> {
        let system = system?;
        let pending = Rc::new(Timer::new());
        pending.set_single_shot(true);
        pending.set_interval(Duration::ZERO);
        let weak = Rc::downgrade(wallpapers);
        pending.set_callback(move || {
            if let Some(wallpapers) = weak.upgrade() {
                send_background(&wallpapers, &system);
            }
        });
        // A wallpaper, its type and its colour often change together: one send.
        let mut subscriptions = Vec::new();
        let schedule = pending.clone();
        subscriptions.push(wallpapers.wallpaper_changed.connect(move |_| schedule.start()));
        let schedule = pending.clone();
        subscriptions.push(wallpapers.background_type_changed.connect(move |_| schedule.start()));
        let schedule = pending.clone();
        subscriptions.push(wallpapers.background_color_changed.connect(move |_| schedule.start()));
        pending.start();
        Some(LoginBackground { pending, _subscriptions: subscriptions })
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_active()
    }
}

fn send_background(wallpapers: &WallpaperManager, system: &Bus) {
    let manager = Target::new("org.danphe.DisplayManager", "/org/danphe/DisplayManager", "org.danphe.DisplayManager");
    // Under another display manager there is no one to answer.
    let done = |reply: bus::Reply| {
        if let Err(error) = reply {
            if error.name != "org.freedesktop.DBus.Error.ServiceUnknown" {
                warning!("Cannot hand the background to the login screen: {}", error.message);
            }
        }
    };
    let wallpaper = wallpapers.wallpaper();
    if wallpapers.background_type() == 0 && !wallpaper.is_empty() {
        let path = to_local_file(&wallpaper).unwrap_or(wallpaper);
        let Ok(path) = std::ffi::CString::new(path) else { return };
        // SAFETY: a plain open of a valid C string; the descriptor is owned below.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if fd >= 0 {
            let file = zbus::zvariant::OwnedFd::from(unsafe { OwnedFd::from_raw_fd(fd) });
            system.call_async(&manager, "SetBackgroundPicture", &(file,), CallOptions::default(), done).detach();
        }
        return;
    }
    system.call_async(&manager, "SetBackgroundColor", &(wallpapers.background_color(),), CallOptions::default(), done).detach();
}

/// The appearance settings.
pub struct ThemeManager {
    this: Weak<ThemeManager>,
    settings: Settings,
    session: Option<Bus>,
    folders: Folders,
    published: Cell<bool>,
    wallpapers: Rc<WallpaperManager>,
    _login_background: Option<LoginBackground>,
    dark_mode: RefCell<Option<Rc<ScheduledFeature>>>,
    power_profiles: Rc<PowerProfiles>,
    subscriptions: RefCell<Vec<Subscription>>,
    continuous_corners: Cell<bool>,
    reduce_transparency: Cell<bool>,
    colored_window_controls: Cell<bool>,
    accent_color: Cell<i32>,
    cursor_theme: RefCell<String>,
    cursor_size: Cell<i32>,
    icon_theme: RefCell<String>,
    changed: Signal,
}

impl ThemeManager {
    pub fn new(settings: Settings, session: Option<Bus>, system: Option<Bus>, folders: Folders) -> Rc<ThemeManager> {
        let wallpapers = WallpaperManager::new(settings.clone(), folders.clone());
        let login_background = LoginBackground::new(&wallpapers, system.clone());
        let manager = Rc::new_cyclic(|this| ThemeManager {
            this: this.clone(),
            settings: settings.clone(),
            session,
            folders,
            published: Cell::new(false),
            wallpapers: wallpapers.clone(),
            _login_background: login_background,
            dark_mode: RefCell::new(None),
            power_profiles: PowerProfiles::new(system),
            subscriptions: RefCell::new(Vec::new()),
            continuous_corners: Cell::new(true),
            reduce_transparency: Cell::new(false),
            colored_window_controls: Cell::new(false),
            accent_color: Cell::new(0),
            cursor_theme: RefCell::new(String::new()),
            cursor_size: Cell::new(24),
            icon_theme: RefCell::new(String::new()),
            changed: Signal::new(),
        });
        let mut subscriptions = Vec::new();
        let weak = manager.this.clone();
        subscriptions.push(wallpapers.wallpaper_changed.connect(move |path| {
            if let Some(manager) = weak.upgrade() {
                manager.emit("wallpaperChanged", &(path.as_str(),));
            }
        }));
        for (signal, member) in [
            (&wallpapers.user_wallpapers_changed, "userWallpapersChanged"),
            (&wallpapers.wallpaper_folders_changed, "wallpaperFoldersChanged"),
            (&wallpapers.background_type_changed, "backgroundTypeChanged"),
            (&wallpapers.background_color_changed, "backgroundColorChanged"),
        ] {
            let weak = manager.this.clone();
            subscriptions.push(signal.connect(move |_| {
                if let Some(manager) = weak.upgrade() {
                    manager.emit(member, &());
                }
            }));
        }
        let weak = manager.this.clone();
        subscriptions.push(wallpapers.wallpaper_folder_images_changed.connect(move |folder| {
            if let Some(manager) = weak.upgrade() {
                manager.emit("wallpaperFolderImagesChanged", &(folder.as_str(),));
            }
        }));

        manager.continuous_corners.set(settings.bool_value("Appearance/ContinuousCorners", true));
        manager.reduce_transparency.set(settings.bool_value("Appearance/ReduceTransparency", false));
        manager.colored_window_controls.set(settings.bool_value("Appearance/ColoredWindowControls", false));
        manager.accent_color.set(settings.int_value("Appearance/AccentColor", 0) as i32);
        *manager.cursor_theme.borrow_mut() = settings.string_value("Appearance/CursorTheme", "default");
        manager.cursor_size.set(settings.int_value("Appearance/CursorSize", 24) as i32);
        *manager.icon_theme.borrow_mut() = settings.string_value("Appearance/IconTheme", "Danphe");

        if !settings.contains(SYSTEM_FIXED_FONT) {
            settings.set_string(SYSTEM_FIXED_FONT, "Noto Mono");
        }
        if !settings.contains(SYSTEM_FONT) {
            settings.set_string(SYSTEM_FONT, "Inter");
        }
        settings.sync();

        let weak = manager.this.clone();
        subscriptions.push(manager.power_profiles.active_profile_changed.connect(move |_| {
            if let Some(manager) = weak.upgrade() {
                manager.update_toolkit_settings();
            }
        }));

        // The same schedule as the night light's, without custom times.
        let keys = Keys {
            group: "Appearance",
            enabled: "DarkMode",
            schedule: "DarkModeSchedule",
            hold_until: "DarkModeHoldUntil",
            custom_start: "",
            custom_end: "",
        };
        let dark_mode = ScheduledFeature::new(keys, settings, Rc::new(current_date_time));
        let weak = manager.this.clone();
        subscriptions.push(dark_mode.enabled_changed().connect(move |dark| {
            if let Some(manager) = weak.upgrade() {
                manager.update_toolkit_settings();
                manager.emit("darkModeChanged", &(*dark,));
            }
        }));
        let weak = manager.this.clone();
        subscriptions.push(dark_mode.schedule_changed().connect(move |schedule| {
            if let Some(manager) = weak.upgrade() {
                manager.emit("darkModeScheduleChanged", &(*schedule,));
            }
        }));
        *manager.subscriptions.borrow_mut() = subscriptions;
        *manager.dark_mode.borrow_mut() = Some(dark_mode.clone());
        dark_mode.start();

        // Fontconfig after login.
        manager.update_font_config();
        // The toolkit on Wayland takes these from its settings keyfile, not
        // settings.ini; synced at login.
        manager.update_toolkit_settings();
        ensure_stylesheet_imports(&manager.folders);
        manager
    }

    /// Says what changes on the session bus from now on; its object is
    /// served there.
    pub fn set_published(&self, published: bool) {
        self.published.set(published && self.session.is_some());
    }

    /// After any change the interface announces.
    pub fn changed(&self) -> &Signal {
        &self.changed
    }

    fn emit(&self, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        if let (true, Some(session)) = (self.published.get(), &self.session) {
            session.emit_signal(PATH, INTERFACE, member, body);
        }
        self.changed.fire();
    }

    fn write_bool(&self, key: &str, value: bool) {
        self.settings.set_bool(&format!("Appearance/{key}"), value);
        self.settings.sync();
    }

    fn write_int(&self, key: &str, value: i32) {
        self.settings.set_int(&format!("Appearance/{key}"), i64::from(value));
        self.settings.sync();
    }

    fn write_string(&self, key: &str, value: &str) {
        self.settings.set_string(&format!("Appearance/{key}"), value);
        self.settings.sync();
    }

    fn dark_mode(&self) -> Option<Rc<ScheduledFeature>> {
        self.dark_mode.borrow().clone()
    }

    pub fn is_dark_mode(&self) -> bool {
        self.dark_mode().is_some_and(|feature| feature.enabled())
    }

    /// A manual switch holds until the schedule's next turn.
    pub fn set_dark_mode(&self, dark: bool) {
        if let Some(feature) = self.dark_mode() {
            feature.set_enabled(dark);
        }
    }

    pub fn dark_mode_schedule(&self) -> i32 {
        self.dark_mode().map_or(0, |feature| feature.schedule())
    }

    pub fn set_dark_mode_schedule(&self, schedule: i32) {
        if let Some(feature) = self.dark_mode() {
            feature.set_schedule(schedule);
        }
    }

    pub fn continuous_corners(&self) -> bool {
        self.continuous_corners.get()
    }

    pub fn set_continuous_corners(&self, value: bool) {
        if self.continuous_corners.replace(value) == value {
            return;
        }
        self.write_bool("ContinuousCorners", value);
        self.emit("continuousCornersChanged", &(value,));
    }

    pub fn reduce_transparency(&self) -> bool {
        self.reduce_transparency.get()
    }

    pub fn set_reduce_transparency(&self, value: bool) {
        if self.reduce_transparency.replace(value) == value {
            return;
        }
        self.write_bool("ReduceTransparency", value);
        self.emit("reduceTransparencyChanged", &(value,));
    }

    pub fn colored_window_controls(&self) -> bool {
        self.colored_window_controls.get()
    }

    pub fn set_colored_window_controls(&self, value: bool) {
        if self.colored_window_controls.replace(value) == value {
            return;
        }
        self.write_bool("ColoredWindowControls", value);
        self.emit("coloredWindowControlsChanged", &(value,));
    }

    pub fn accent_color(&self) -> i32 {
        self.accent_color.get()
    }

    pub fn set_accent_color(&self, accent: i32) {
        if self.accent_color.replace(accent) == accent {
            return;
        }
        self.write_int("AccentColor", accent);
        self.emit("accentColorChanged", &(accent,));
    }

    pub fn cursor_theme(&self) -> String {
        self.cursor_theme.borrow().clone()
    }

    pub fn set_cursor_theme(&self, theme: &str) {
        if theme.is_empty() || theme.len() > 255 || theme == "." || theme == ".." || theme.contains(['/', '\\', '\0']) {
            return;
        }
        if *self.cursor_theme.borrow() != theme {
            *self.cursor_theme.borrow_mut() = theme.to_owned();
            self.write_string("CursorTheme", theme);
            self.apply_cursor_settings();
            self.emit("cursorThemeChanged", &());
        }
    }

    pub fn cursor_size(&self) -> i32 {
        self.cursor_size.get()
    }

    pub fn set_cursor_size(&self, size: i32) {
        let size = size.clamp(16, 64);
        if self.cursor_size.replace(size) != size {
            self.write_int("CursorSize", size);
            self.apply_cursor_settings();
            self.emit("cursorSizeChanged", &());
        }
    }

    pub fn system_font(&self) -> String {
        self.settings.string_value(SYSTEM_FONT, "Inter")
    }

    pub fn set_system_font(&self, family: &str) {
        self.settings.set_string(SYSTEM_FONT, family);
        self.settings.sync();
        self.update_toolkit_settings();
        self.update_font_config();
        self.emit("systemFontChanged", &());
    }

    pub fn system_fixed_font(&self) -> String {
        self.settings.string_value(SYSTEM_FIXED_FONT, "Noto Mono")
    }

    pub fn set_system_fixed_font(&self, family: &str) {
        self.settings.set_string(SYSTEM_FIXED_FONT, family);
        self.settings.sync();
        self.update_font_config();
    }

    pub fn system_font_point_size(&self) -> f64 {
        self.settings.double_value(SYSTEM_POINT_FONT_SIZE, 9.0)
    }

    pub fn set_system_font_point_size(&self, size: f64) {
        self.settings.set_double(SYSTEM_POINT_FONT_SIZE, size);
        self.settings.sync();
        self.update_toolkit_settings();
        self.emit("systemFontPointSizeChanged", &());
    }

    pub fn wallpapers(&self) -> &Rc<WallpaperManager> {
        &self.wallpapers
    }

    pub fn icon_theme(&self) -> String {
        self.icon_theme.borrow().clone()
    }

    pub fn set_icon_theme(&self, theme: &str) {
        if *self.icon_theme.borrow() == theme {
            return;
        }
        *self.icon_theme.borrow_mut() = theme.to_owned();
        // Listeners read the file again when the signal arrives.
        self.write_string("IconTheme", theme);
        self.update_toolkit_settings();
        self.emit("iconThemeChanged", &());
    }

    pub fn update_toolkit_settings(&self) {
        let font = self.font_config();
        let icon_theme = self.icon_theme();
        let toolkit = ToolkitSettings {
            font_family: self.system_font(),
            font_point_size: self.system_font_point_size(),
            font_antialias: font.antialias,
            font_hint_style: font.hint_style,
            font_rgba: font.rgba,
            dark_mode: self.is_dark_mode(),
            icon_theme: if icon_theme.is_empty() { "Danphe".into() } else { icon_theme },
            cursor_theme: self.cursor_theme(),
            cursor_size: self.cursor_size(),
            animations: self.power_profiles.active_profile() != "power-saver",
        };
        write_toolkit_settings(&toolkit, &self.folders);
    }

    pub fn set_font_rendering(&self, antialias: bool, hint_style: &str) {
        self.settings.set_bool("Appearance/FontAntialias", antialias);
        self.settings.set_string("Appearance/FontHintStyle", hint_style);
        self.settings.sync();
        self.update_font_config();
        self.update_toolkit_settings();
    }

    fn apply_cursor_settings(&self) {
        self.settings.sync();
        self.update_toolkit_settings();
    }

    pub fn update_font_config(&self) {
        write_font_config(&self.font_config(), &self.folders);
    }

    fn font_config(&self) -> FontConfig {
        FontConfig {
            family: self.system_font(),
            fixed_family: self.system_fixed_font(),
            antialias: self.settings.bool_value("Appearance/FontAntialias", true),
            hint_style: self.settings.string_value("Appearance/FontHintStyle", "hintfull"),
            rgba: "rgb".into(),
            cjk_family: cjk_font_for_languages(&danphe_core_common::language::preferred_languages()),
        }
    }
}

pub use interface::AppearanceInterface;

// The object on the bus, in a module of its own: its arguments keep the
// names the interface has always given them, which its introspection shows.
mod interface {
    #![allow(non_snake_case)]

    use zbus::object_server::SignalEmitter;
    use zbus::{fdo, interface};

    use super::ThemeManager;
    use crate::served::Part;

    /// org.danphe.Services.Appearance.
    pub struct AppearanceInterface {
        pub part: Part<ThemeManager>,
    }

    #[interface(name = "org.danphe.Services.Appearance")]
    impl AppearanceInterface {
        #[zbus(name = "setDarkMode")]
        async fn set_dark_mode(&self, darkMode: bool) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_dark_mode(darkMode)).await
        }

        #[zbus(name = "setDarkModeSchedule")]
        async fn set_dark_mode_schedule(&self, schedule: i32) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_dark_mode_schedule(schedule)).await
        }

        #[zbus(name = "setContinuousCorners")]
        async fn set_continuous_corners(&self, continuousCorners: bool) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_continuous_corners(continuousCorners)).await
        }

        #[zbus(name = "setReduceTransparency")]
        async fn set_reduce_transparency(&self, reduceTransparency: bool) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_reduce_transparency(reduceTransparency)).await
        }

        #[zbus(name = "setColoredWindowControls")]
        async fn set_colored_window_controls(&self, coloredWindowControls: bool) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_colored_window_controls(coloredWindowControls)).await
        }

        #[zbus(name = "setSystemFont")]
        async fn set_system_font(&self, fontFamily: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_system_font(&fontFamily)).await
        }

        #[zbus(name = "setSystemFixedFont")]
        async fn set_system_fixed_font(&self, fontFamily: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_system_fixed_font(&fontFamily)).await
        }

        #[zbus(name = "setSystemFontPointSize")]
        async fn set_system_font_point_size(&self, fontSize: f64) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_system_font_point_size(fontSize)).await
        }

        #[zbus(name = "setWallpaper")]
        async fn set_wallpaper(&self, path: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.wallpapers().set_wallpaper(&path)).await
        }

        #[zbus(name = "removeUserWallpaper")]
        async fn remove_user_wallpaper(&self, path: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.wallpapers().remove_user_wallpaper(&path)).await
        }

        #[zbus(name = "addWallpaperFolder")]
        async fn add_wallpaper_folder(&self, path: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.wallpapers().add_wallpaper_folder(&path)).await
        }

        #[zbus(name = "removeWallpaperFolder")]
        async fn remove_wallpaper_folder(&self, path: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.wallpapers().remove_wallpaper_folder(&path)).await
        }

        #[zbus(name = "wallpaperFolderImages", out_args("images"))]
        async fn wallpaper_folder_images(&self, path: String) -> fdo::Result<Vec<String>> {
            self.part.run(move |manager| manager.wallpapers().wallpaper_folder_images(&path)).await
        }

        #[zbus(name = "setAccentColor")]
        async fn set_accent_color(&self, accentColor: i32) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_accent_color(accentColor)).await
        }

        #[zbus(name = "setBackgroundColor")]
        async fn set_background_color(&self, color: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.wallpapers().set_background_color(&color)).await
        }

        #[zbus(name = "setBackgroundType")]
        async fn set_background_type(&self, r#type: i32) -> fdo::Result<()> {
            self.part.run(move |manager| manager.wallpapers().set_background_type(r#type)).await
        }

        #[zbus(name = "setCursorTheme")]
        async fn set_cursor_theme(&self, r#type: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_cursor_theme(&r#type)).await
        }

        #[zbus(name = "setCursorSize")]
        async fn set_cursor_size(&self, r#type: i32) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_cursor_size(r#type)).await
        }

        #[zbus(name = "setIconTheme")]
        async fn set_icon_theme(&self, r#type: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_icon_theme(&r#type)).await
        }

        #[zbus(name = "setFontRendering")]
        async fn set_font_rendering(&self, antialias: bool, hintStyle: String) -> fdo::Result<()> {
            self.part.run(move |manager| manager.set_font_rendering(antialias, &hintStyle)).await
        }

        #[zbus(name = "updateFontConfig")]
        async fn update_font_config(&self) -> fdo::Result<()> {
            self.part.run(|manager| manager.update_font_config()).await
        }

        #[zbus(property, name = "isDarkMode")]
        async fn is_dark_mode(&self) -> fdo::Result<bool> {
            self.part.run(|manager| manager.is_dark_mode()).await
        }

        #[zbus(property, name = "darkModeSchedule")]
        async fn dark_mode_schedule(&self) -> fdo::Result<i32> {
            self.part.run(|manager| manager.dark_mode_schedule()).await
        }

        #[zbus(property, name = "continuousCorners")]
        async fn continuous_corners(&self) -> fdo::Result<bool> {
            self.part.run(|manager| manager.continuous_corners()).await
        }

        #[zbus(property, name = "reduceTransparency")]
        async fn reduce_transparency(&self) -> fdo::Result<bool> {
            self.part.run(|manager| manager.reduce_transparency()).await
        }

        #[zbus(property, name = "coloredWindowControls")]
        async fn colored_window_controls(&self) -> fdo::Result<bool> {
            self.part.run(|manager| manager.colored_window_controls()).await
        }

        #[zbus(property, name = "systemFont")]
        async fn system_font(&self) -> fdo::Result<String> {
            self.part.run(|manager| manager.system_font()).await
        }

        #[zbus(property, name = "systemFixedFont")]
        async fn system_fixed_font(&self) -> fdo::Result<String> {
            self.part.run(|manager| manager.system_fixed_font()).await
        }

        #[zbus(property, name = "systemFontPointSize")]
        async fn system_font_point_size(&self) -> fdo::Result<f64> {
            self.part.run(|manager| manager.system_font_point_size()).await
        }

        #[zbus(property, name = "wallpaper")]
        async fn wallpaper(&self) -> fdo::Result<String> {
            self.part.run(|manager| manager.wallpapers().wallpaper()).await
        }

        #[zbus(property, name = "userWallpapers")]
        async fn user_wallpapers(&self) -> fdo::Result<Vec<String>> {
            self.part.run(|manager| manager.wallpapers().user_wallpapers()).await
        }

        #[zbus(property, name = "wallpaperFolders")]
        async fn wallpaper_folders(&self) -> fdo::Result<Vec<String>> {
            self.part.run(|manager| manager.wallpapers().wallpaper_folders()).await
        }

        #[zbus(property, name = "accentColor")]
        async fn accent_color(&self) -> fdo::Result<i32> {
            self.part.run(|manager| manager.accent_color()).await
        }

        #[zbus(property, name = "backgroundType")]
        async fn background_type(&self) -> fdo::Result<i32> {
            self.part.run(|manager| manager.wallpapers().background_type()).await
        }

        #[zbus(property, name = "backgroundColor")]
        async fn background_color(&self) -> fdo::Result<String> {
            self.part.run(|manager| manager.wallpapers().background_color()).await
        }

        #[zbus(property, name = "cursorTheme")]
        async fn cursor_theme(&self) -> fdo::Result<String> {
            self.part.run(|manager| manager.cursor_theme()).await
        }

        #[zbus(property, name = "cursorSize")]
        async fn cursor_size(&self) -> fdo::Result<i32> {
            self.part.run(|manager| manager.cursor_size()).await
        }

        #[zbus(property, name = "iconTheme")]
        async fn icon_theme(&self) -> fdo::Result<String> {
            self.part.run(|manager| manager.icon_theme()).await
        }

        #[zbus(signal, name = "darkModeChanged")]
        async fn signal_dark_mode_changed(emitter: &SignalEmitter<'_>, darkMode: bool) -> zbus::Result<()>;

        #[zbus(signal, name = "darkModeScheduleChanged")]
        async fn signal_dark_mode_schedule_changed(emitter: &SignalEmitter<'_>, schedule: i32) -> zbus::Result<()>;

        #[zbus(signal, name = "wallpaperChanged")]
        async fn signal_wallpaper_changed(emitter: &SignalEmitter<'_>, path: &str) -> zbus::Result<()>;

        #[zbus(signal, name = "userWallpapersChanged")]
        async fn signal_user_wallpapers_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "wallpaperFoldersChanged")]
        async fn signal_wallpaper_folders_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "wallpaperFolderImagesChanged")]
        async fn signal_wallpaper_folder_images_changed(emitter: &SignalEmitter<'_>, path: &str) -> zbus::Result<()>;

        #[zbus(signal, name = "continuousCornersChanged")]
        async fn signal_continuous_corners_changed(emitter: &SignalEmitter<'_>, continuousCorners: bool) -> zbus::Result<()>;

        #[zbus(signal, name = "reduceTransparencyChanged")]
        async fn signal_reduce_transparency_changed(emitter: &SignalEmitter<'_>, reduceTransparency: bool) -> zbus::Result<()>;

        #[zbus(signal, name = "coloredWindowControlsChanged")]
        async fn signal_colored_window_controls_changed(emitter: &SignalEmitter<'_>, coloredWindowControls: bool) -> zbus::Result<()>;

        #[zbus(signal, name = "accentColorChanged")]
        async fn signal_accent_color_changed(emitter: &SignalEmitter<'_>, accentColor: i32) -> zbus::Result<()>;

        #[zbus(signal, name = "backgroundTypeChanged")]
        async fn signal_background_type_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "backgroundColorChanged")]
        async fn signal_background_color_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "cursorThemeChanged")]
        async fn signal_cursor_theme_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "cursorSizeChanged")]
        async fn signal_cursor_size_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "iconThemeChanged")]
        async fn signal_icon_theme_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "systemFontPointSizeChanged")]
        async fn signal_system_font_point_size_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal, name = "systemFontChanged")]
        async fn signal_system_font_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }
}
