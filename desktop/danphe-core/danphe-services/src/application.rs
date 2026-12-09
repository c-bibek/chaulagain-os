// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The session's services, on the session bus as org.danphe.Services:
//! every part made in its order, its objects served before the name is
//! taken.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use danphe_base::application_registry::ApplicationRegistry;
use danphe_base::{LoopHandle, Subscription, paths};
use danphe_ui::Theme;
use danphe_ui::theme::accent;

use crate::appearance::{AppearanceInterface, Folders, ThemeManager};
use crate::battery::{BatteryWarning, PowerSupply};
use crate::brightness::{BrightnessInterface, BrightnessManager, Roots};
use crate::bundlerunner::{BundleRunner, BundleRunnerInterface};
use crate::bus::{self, Bus, CallOptions, Target};
use crate::clipboard::Clipboard;
use crate::crash::CrashManager;
use crate::idle::WaylandIdle;
use crate::language::{Language, LanguageInterface, Variables};
use crate::nightlight::{NightLight, NightLightInterface};
use crate::permissions::{PermissionManager, PermissionsInterface};
use crate::power::{PowerInterface, PowerManager};
use crate::proxy::ProxyService;
use crate::schedule::current_date_time;
use crate::served::Part;
use crate::settings::{self, Settings};
use crate::softwareupdate::{SoftwareUpdate, SoftwareUpdateInterface};

pub const SERVICE: &str = "org.danphe.Services";
// Generating takes a second or two per locale.
const GENERATE_TIMEOUT: Duration = Duration::from_secs(120);

/// The ways calls reach the parts, made before the session's connection so
/// that its objects are served from the start.
#[derive(Clone)]
pub struct Parts {
    pub appearance: Part<ThemeManager>,
    pub brightness: Part<BrightnessManager>,
    pub language: Part<Language>,
    pub power: Part<PowerManager>,
    pub night_light: Part<NightLight>,
    pub permissions: Part<PermissionManager>,
    pub software_update: Part<SoftwareUpdate>,
    pub bundle_runner: Part<BundleRunner>,
}

impl Parts {
    pub fn new(handle: &LoopHandle) -> Parts {
        Parts {
            appearance: Part::new(handle.clone()),
            brightness: Part::new(handle.clone()),
            language: Part::new(handle.clone()),
            power: Part::new(handle.clone()),
            night_light: Part::new(handle.clone()),
            permissions: Part::new(handle.clone()),
            software_update: Part::new(handle.clone()),
            bundle_runner: Part::new(handle.clone()),
        }
    }

    /// Serves every object on the connection `builder` makes. An object
    /// zbus would not take is left out and said so.
    pub fn serve(&self, builder: zbus::connection::Builder<'static>) -> zbus::connection::Builder<'static> {
        fn add<I: zbus::object_server::Interface>(
            builder: zbus::connection::Builder<'static>,
            path: &'static str,
            object: &str,
            interface: I,
        ) -> zbus::connection::Builder<'static> {
            match builder.serve_at(path, interface) {
                Ok(builder) => builder,
                Err(error) => panic!("Cannot publish {object}: {error}"),
            }
        }
        let builder = add(builder, crate::appearance::PATH, "Appearance", AppearanceInterface { part: self.appearance.clone() });
        let builder = add(builder, crate::brightness::PATH, "Brightness", BrightnessInterface { part: self.brightness.clone() });
        let builder = add(builder, crate::language::PATH, "Language", LanguageInterface { part: self.language.clone() });
        let builder = add(builder, crate::power::PATH, "Power", PowerInterface { part: self.power.clone() });
        let builder = add(builder, crate::nightlight::PATH, "NightLight", NightLightInterface { part: self.night_light.clone() });
        let builder = add(builder, crate::permissions::PATH, "Permissions", PermissionsInterface { part: self.permissions.clone() });
        let builder =
            add(builder, crate::softwareupdate::PATH, "SoftwareUpdate", SoftwareUpdateInterface { part: self.software_update.clone() });
        add(builder, crate::bundlerunner::PATH, "BundleRunner", BundleRunnerInterface { part: self.bundle_runner.clone() })
    }
}

/// What differs between the program and its tests.
pub struct Environment {
    /// Where the brightness controls are looked for.
    pub roots: Roots,
    /// The idle notifications and the clipboard, which need the compositor.
    pub wayland: bool,
    /// The applications the bundle runner looks through.
    pub registry: ApplicationRegistry,
    /// The person's settings and data folders, written to.
    pub folders: Folders,
}

/// The session's services.
pub struct Services {
    // The power manager's actions go before the idle notifications they
    // were registered with, so it is first to go.
    power_manager: RefCell<Option<Rc<PowerManager>>>,
    idle: Option<WaylandIdle>,
    theme_manager: Rc<ThemeManager>,
    brightness_manager: Rc<BrightnessManager>,
    power_supply: Rc<PowerSupply>,
    _battery_warning: Rc<BatteryWarning>,
    language: Rc<Language>,
    _clipboard: Option<Clipboard>,
    night_light: Rc<NightLight>,
    permission_manager: Rc<PermissionManager>,
    _crash_manager: Rc<CrashManager>,
    _proxy_service: Rc<ProxyService>,
    software_update: Rc<SoftwareUpdate>,
    bundle_runner: Rc<BundleRunner>,
    session: Option<Bus>,
    _theme_changed: Subscription,
}

impl Services {
    /// Makes every part, on the services' settings, and attaches them to
    /// `parts`, whose objects `session` serves already.
    pub fn new(parts: &Parts, session: Option<Bus>, system: Option<Bus>, settings: Settings, environment: Environment) -> Rc<Services> {
        let idle = environment.wayland.then(WaylandIdle::new);
        let theme_manager = ThemeManager::new(settings.clone(), session.clone(), system.clone(), environment.folders.clone());
        let brightness_manager = BrightnessManager::new(session.clone(), system.clone(), environment.roots);
        let power_supply = PowerSupply::new(system.clone(), session.clone(), settings.clone());
        let battery_warning = BatteryWarning::new(system.clone(), session.clone());
        let appearance = Rc::downgrade(&theme_manager);
        let language = Language::new(
            settings.clone(),
            session.clone(),
            Some(Box::new(move || {
                if let Some(appearance) = appearance.upgrade() {
                    appearance.update_font_config();
                }
            })),
        );
        // The crash dialogs and permission prompts in this process follow too.
        language.set_apply_environment(apply_language_environment);
        if let Some(system) = &system {
            let system = system.clone();
            language.set_update_login_language(move |variables| update_login_language(&system, variables));
        }
        let locales = system.clone();
        language.set_generate_locale(move |locale, done| {
            let Some(system) = &locales else {
                done(false);
                return bus::PendingCall::default();
            };
            let target = Target::new("org.danphe.Locales", "/org/danphe/Locales", "org.danphe.Locales");
            let options = CallOptions { timeout: GENERATE_TIMEOUT, ..CallOptions::default() };
            system.call_async(&target, "generate", &(vec![locale.to_owned()],), options, move |reply| {
                if let Err(error) = &reply {
                    warning!("Cannot generate the locale: {}", error.message);
                }
                done(reply.is_ok());
            })
        });
        let clipboard = environment.wayland.then(Clipboard::new);
        let power_manager = PowerManager::new(
            Some(power_supply.clone()),
            Some(brightness_manager.clone()),
            idle.clone(),
            settings.clone(),
            session.clone(),
            system.clone(),
        );
        let night_light = NightLight::new(settings.clone(), Rc::new(current_date_time), crate::display::SERVICE, session.clone());
        let permission_manager = PermissionManager::new(session.clone());
        let fixed_font = Rc::downgrade(&theme_manager);
        let crash_manager =
            CrashManager::new(move || fixed_font.upgrade().map(|appearance| appearance.system_fixed_font()).unwrap_or_default());
        let proxy_service = ProxyService::new(session.clone());
        let software_update = SoftwareUpdate::new(system.clone(), session.clone(), settings.clone());
        let bundle_runner = BundleRunner::new(session.clone(), system.clone(), environment.registry);

        init_trash(&environment.folders);
        apply_theme(&theme_manager);
        let appearance = Rc::downgrade(&theme_manager);
        let theme_changed = theme_manager.changed().connect(move |_| {
            if let Some(appearance) = appearance.upgrade() {
                apply_theme(&appearance);
            }
        });

        let services = Rc::new(Services {
            power_manager: RefCell::new(Some(power_manager)),
            idle,
            theme_manager,
            brightness_manager,
            power_supply,
            _battery_warning: battery_warning,
            language,
            _clipboard: clipboard,
            night_light,
            permission_manager,
            _crash_manager: crash_manager,
            _proxy_service: proxy_service,
            software_update,
            bundle_runner,
            session,
            _theme_changed: theme_changed,
        });
        services.attach(parts);
        services
    }

    // Every object takes its calls from now on, and says what changes.
    fn attach(&self, parts: &Parts) {
        parts.appearance.attach(&self.theme_manager);
        parts.brightness.attach(&self.brightness_manager);
        parts.language.attach(&self.language);
        if let Some(power_manager) = self.power_manager.borrow().as_ref() {
            parts.power.attach(power_manager);
        }
        parts.night_light.attach(&self.night_light);
        parts.permissions.attach(&self.permission_manager);
        parts.software_update.attach(&self.software_update);
        parts.bundle_runner.attach(&self.bundle_runner);
        let Some(session) = &self.session else {
            for object in ["Appearance", "Brightness", "Language", "Power", "NightLight", "Permissions", "SoftwareUpdate", "BundleRunner"] {
                warning!("Cannot publish {object}");
            }
            return;
        };
        self.theme_manager.set_published(true);
        self.brightness_manager.set_published(true);
        self.language.publish();
        self.night_light.publish(session);
        self.software_update.set_published(true);
        self.bundle_runner.set_published(true);
    }

    /// Takes org.danphe.Services once every object is there.
    pub fn request_name(&self) -> bool {
        let owned = self.session.as_ref().is_some_and(|session| session.request_name(SERVICE));
        if !owned {
            warning!("Cannot own {SERVICE}");
        }
        owned
    }

    pub fn appearance(&self) -> &Rc<ThemeManager> {
        &self.theme_manager
    }

    pub fn language(&self) -> &Rc<Language> {
        &self.language
    }

    pub fn power_supply(&self) -> &Rc<PowerSupply> {
        &self.power_supply
    }

    pub fn idle(&self) -> Option<&WaylandIdle> {
        self.idle.as_ref()
    }
}

impl Drop for Services {
    fn drop(&mut self) {
        // The actions go before the idle manager they registered with.
        self.power_manager.borrow_mut().take();
    }
}

/// The services' settings, ~/.config/danphe/services.conf, which every
/// part shares.
pub fn open_settings() -> Settings {
    settings::open(&paths::danphe_config("services"))
}

// The language for this process too, before its own text follows; its
// windows are translated again.
fn apply_language_environment(variables: &Variables) {
    if !crate::language::apply_environment(variables) {
        return;
    }
    // SAFETY: a query; the string returned is copied at once.
    let ctype = unsafe {
        let name = libc::setlocale(libc::LC_CTYPE, std::ptr::null());
        if name.is_null() { String::new() } else { std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned() }
    };
    danphe_ui::text::TextContext::current().set_locale(&ctype);
    if let Some(application) = danphe_ui::Application::instance() {
        application.language_changed().fire();
    }
    danphe_ui::text::lines::clear_subpixel_coverage();
    Theme::changed().fire();
}

// Hands the person's language environment to the display manager, for the
// login screen.
fn update_login_language(system: &Bus, variables: &Variables) {
    let target = Target::new("org.danphe.DisplayManager", "/org/danphe/DisplayManager", "org.danphe.DisplayManager");
    let environment: std::collections::HashMap<&str, &str> =
        variables.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
    system
        .call_async(&target, "SetLanguage", &(environment,), CallOptions::default(), |reply| {
            // Under another display manager there is no one to answer.
            if let Err(error) = reply {
                if error.name != "org.freedesktop.DBus.Error.ServiceUnknown" {
                    warning!("Cannot hand the language to the login screen: {}", error.message);
                }
            }
        })
        .detach();
}

/// This process's dialogs follow the appearance it keeps itself.
pub fn apply_theme(appearance: &ThemeManager) {
    let mut theme = if appearance.is_dark_mode() { Theme::dark() } else { Theme::light() };
    if let Some(color) = usize::try_from(appearance.accent_color()).ok().and_then(|index| accent::ALL.get(index)) {
        theme.highlight = *color;
    }
    let size = appearance.system_font_point_size();
    if size > 0.0 {
        theme.font_point_size = size;
    }
    theme.font_family = appearance.system_font();
    theme.fixed_font_family = appearance.system_fixed_font();
    let icon_theme = appearance.icon_theme();
    if !icon_theme.is_empty() {
        theme.icon_theme = icon_theme;
    }
    theme.continuous_corners = appearance.continuous_corners();
    theme.colored_window_controls = appearance.colored_window_controls();
    Theme::set_current(theme);
}

/// Makes the person's trash, ~/.local/share/Trash with its info and files
/// folders, when there is none yet.
pub fn init_trash(folders: &Folders) {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let trash = format!("{}/Trash", folders.data);
    if std::fs::DirBuilder::new().mode(0o700).create(&trash).is_err() {
        return;
    }
    let Ok(metadata) = std::fs::symlink_metadata(&trash) else { return };
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    if metadata.uid() == uid && metadata.mode() & 0o777 == 0o700 {
        let _ = std::fs::DirBuilder::new().mode(0o777).create(format!("{trash}/info"));
        let _ = std::fs::DirBuilder::new().mode(0o777).create(format!("{trash}/files"));
    } else {
        let _ = std::fs::remove_dir(&trash);
    }
}
