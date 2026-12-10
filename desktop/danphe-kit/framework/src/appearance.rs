// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's look, as org.danphe.Services.Appearance keeps it: dark
//! mode, accent colour, fonts, icon and cursor themes and the wallpaper.
//! The values are read when the service appears and kept up to date from
//! its signals; changes go to the service, which owns them, and show here
//! once it reports them, so the session and its readers change together.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::Signal;
use zbus::zvariant::OwnedValue;

use crate::bus::{self, Bus, Match, NameWatch, PendingCall, Proxy};
use crate::variant::{self, FromVariant, VariantMap};

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Appearance";
const INTERFACE: &str = "org.danphe.Services.Appearance";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DarkModeSchedule {
    Never = 0,
    SunsetToSunrise = 1,
}

pub struct Appearance {
    service: Proxy,
    watch: RefCell<NameWatch>,
    matches: RefCell<Vec<Match>>,
    reload_call: RefCell<PendingCall>,
    properties: RefCell<VariantMap>,
    available: Cell<bool>,

    /// After any value changed, or the service came or went.
    pub changed: Signal<()>,
    /// A wallpaper folder's images changed.
    pub wallpaper_folder_images_changed: Signal<String>,
}

impl Appearance {
    /// On the session bus.
    pub fn new() -> Rc<Appearance> {
        Self::with_bus(Bus::session().as_ref())
    }

    pub fn with_bus(bus: Option<&Bus>) -> Rc<Appearance> {
        let appearance = Rc::new(Appearance {
            service: Proxy::new(bus, SERVICE, PATH, INTERFACE),
            watch: RefCell::new(NameWatch::default()),
            matches: RefCell::new(Vec::new()),
            reload_call: RefCell::new(PendingCall::default()),
            properties: RefCell::new(VariantMap::new()),
            available: Cell::new(false),
            changed: Signal::new(),
            wallpaper_folder_images_changed: Signal::new(),
        });
        let Some(bus) = bus else { return appearance };
        // Read at once, so whoever shows the values has them for its first frame.
        if let Ok(properties) = appearance.service.get_all() {
            *appearance.properties.borrow_mut() = properties;
            appearance.available.set(true);
        }
        for member in [
            "darkModeChanged",
            "darkModeScheduleChanged",
            "wallpaperChanged",
            "userWallpapersChanged",
            "wallpaperFoldersChanged",
            "continuousCornersChanged",
            "reduceTransparencyChanged",
            "coloredWindowControlsChanged",
            "accentColorChanged",
            "backgroundTypeChanged",
            "backgroundColorChanged",
            "cursorThemeChanged",
            "cursorSizeChanged",
            "iconThemeChanged",
            "systemFontPointSizeChanged",
            "systemFontChanged",
        ] {
            let weak = Rc::downgrade(&appearance);
            let subscription = appearance.service.on_signal(member, move |_| {
                if let Some(appearance) = weak.upgrade() {
                    appearance.reload();
                }
            });
            appearance.matches.borrow_mut().push(subscription);
        }
        let weak = Rc::downgrade(&appearance);
        let images = appearance.service.on_signal("wallpaperFolderImagesChanged", move |message| {
            if let Some(appearance) = weak.upgrade() {
                appearance.wallpaper_folder_images_changed.emit(&variant::argument::<String>(message, 0).unwrap_or_default());
            }
        });
        appearance.matches.borrow_mut().push(images);
        let weak = Rc::downgrade(&appearance);
        *appearance.watch.borrow_mut() = bus.watch_name(SERVICE, move |owner| {
            let Some(appearance) = weak.upgrade() else { return };
            if !owner.is_empty() {
                appearance.reload();
            } else if appearance.available.get() {
                appearance.available.set(false);
                appearance.properties.borrow_mut().clear();
                appearance.changed.fire();
            }
        });
        appearance
    }

    /// Whether the service is running.
    pub fn is_available(&self) -> bool {
        self.available.get()
    }

    fn reload(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        *self.reload_call.borrow_mut() = self.service.get_all_async(move |reply| {
            let Some(appearance) = weak.upgrade() else { return };
            let Ok(properties) = reply else { return };
            *appearance.properties.borrow_mut() = properties;
            appearance.available.set(true);
            appearance.changed.fire();
        });
    }

    fn value<T: FromVariant>(&self, name: &str, fallback: T) -> T {
        variant::entry_or(&self.properties.borrow(), name, fallback)
    }

    // Keeps a value the service announces no change of.
    fn store(&self, name: &str, value: OwnedValue) {
        self.properties.borrow_mut().insert(name.into(), value);
        self.changed.fire();
    }

    pub fn dark_mode(&self) -> bool {
        self.value("isDarkMode", false)
    }

    /// While a schedule runs, this holds until its next turn.
    pub fn set_dark_mode(&self, dark_mode: bool) {
        self.service.send("setDarkMode", &(dark_mode,));
    }

    pub fn dark_mode_schedule(&self) -> i32 {
        self.value("darkModeSchedule", DarkModeSchedule::Never as i32)
    }

    pub fn set_dark_mode_schedule(&self, schedule: i32) {
        self.service.send("setDarkModeSchedule", &(schedule,));
    }

    /// Without the service there is nothing to read, so the default applies.
    pub fn continuous_corners(&self) -> bool {
        self.value("continuousCorners", true)
    }

    pub fn set_continuous_corners(&self, continuous: bool) {
        self.service.send("setContinuousCorners", &(continuous,));
    }

    /// Blurs and glass over an opaque colour instead of what is behind them.
    pub fn reduce_transparency(&self) -> bool {
        self.value("reduceTransparency", false)
    }

    pub fn set_reduce_transparency(&self, reduce: bool) {
        self.service.send("setReduceTransparency", &(reduce,));
    }

    /// The title bar controls as red, yellow and green dots instead of plates.
    pub fn colored_window_controls(&self) -> bool {
        self.value("coloredWindowControls", false)
    }

    pub fn set_colored_window_controls(&self, colored: bool) {
        self.service.send("setColoredWindowControls", &(colored,));
    }

    /// An index into the accent colours: blue, red, green, purple, pink,
    /// orange, grey.
    pub fn accent_color(&self) -> i32 {
        self.value("accentColor", 0)
    }

    pub fn set_accent_color(&self, index: i32) {
        self.service.send("setAccentColor", &(index,));
    }

    pub fn font_point_size(&self) -> f64 {
        self.value("systemFontPointSize", 0.0)
    }

    pub fn set_font_point_size(&self, size: f64) {
        self.service.send("setSystemFontPointSize", &(size,));
    }

    pub fn font_family(&self) -> String {
        self.value("systemFont", String::new())
    }

    pub fn set_font_family(&self, family: &str) {
        if family.is_empty() {
            return;
        }
        self.service.send("setSystemFont", &(family,));
    }

    pub fn fixed_font_family(&self) -> String {
        self.value("systemFixedFont", String::new())
    }

    /// The service has no signal for the fixed font, so the stored value
    /// stands.
    pub fn set_fixed_font_family(&self, family: &str) {
        if family.is_empty() {
            return;
        }
        self.service.send("setSystemFixedFont", &(family,));
        self.store("systemFixedFont", variant::string(family));
    }

    /// `hint_style`: hintnone, hintslight, hintmedium or hintfull.
    pub fn set_font_rendering(&self, antialias: bool, hint_style: &str) {
        self.service.send("setFontRendering", &(antialias, hint_style));
    }

    pub fn icon_theme(&self) -> String {
        self.value("iconTheme", String::new())
    }

    pub fn set_icon_theme(&self, name: &str) {
        if name.is_empty() {
            return;
        }
        self.service.send("setIconTheme", &(name,));
    }

    pub fn cursor_theme(&self) -> String {
        self.value("cursorTheme", String::new())
    }

    pub fn set_cursor_theme(&self, name: &str) {
        if name.is_empty() {
            return;
        }
        self.service.send("setCursorTheme", &(name,));
    }

    pub fn cursor_size(&self) -> i32 {
        self.value("cursorSize", 24)
    }

    pub fn set_cursor_size(&self, size: i32) {
        self.service.send("setCursorSize", &(size,));
    }

    pub fn wallpaper(&self) -> String {
        self.value("wallpaper", String::new())
    }

    pub fn set_wallpaper(&self, path: &str) {
        if path.is_empty() {
            return;
        }
        self.service.send("setWallpaper", &(path,));
    }

    pub fn user_wallpapers(&self) -> Vec<String> {
        self.value("userWallpapers", Vec::new())
    }

    pub fn remove_user_wallpaper(&self, path: &str) {
        if !path.is_empty() {
            self.service.send("removeUserWallpaper", &(path,));
        }
    }

    pub fn wallpaper_folders(&self) -> Vec<String> {
        self.value("wallpaperFolders", Vec::new())
    }

    pub fn add_wallpaper_folder(&self, path: &str) {
        if !path.is_empty() {
            self.service.send("addWallpaperFolder", &(path,));
        }
    }

    pub fn remove_wallpaper_folder(&self, path: &str) {
        if !path.is_empty() {
            self.service.send("removeWallpaperFolder", &(path,));
        }
    }

    /// The service owns the copies a wallpaper folder is made of, so the
    /// list is asked for rather than scanned. Waits for the service.
    pub fn wallpaper_folder_images(&self, folder: &str) -> Vec<String> {
        if folder.is_empty() || !self.available.get() {
            return Vec::new();
        }
        bus::value::<Vec<String>>(&self.service.call("wallpaperFolderImages", &(folder,)), 0).unwrap_or_default()
    }

    /// 0 a picture, 1 a colour.
    pub fn background_type(&self) -> i32 {
        self.value("backgroundType", 0)
    }

    pub fn set_background_type(&self, kind: i32) {
        self.service.send("setBackgroundType", &(kind,));
    }

    /// "#RRGGBB".
    pub fn background_color(&self) -> String {
        self.value("backgroundColor", String::new())
    }

    pub fn set_background_color(&self, color: &str) {
        self.service.send("setBackgroundColor", &(color,));
    }
}
