// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The appearance client against a stand-in of danphe-services'
//! appearance. The C++ client had no tests of its own; these check that
//! it reads, follows and writes the service with the service's own types.

#![cfg(feature = "appearance")]

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_framework::appearance::Appearance;
use danphe_framework::variant;
use support::{Answer, StandIn, TestBus, wait_for};
use zbus::zvariant::OwnedValue;

const SERVICE: &str = "org.danphe.Services";
const PATH: &str = "/org/danphe/Services/Appearance";
const INTERFACE: &str = "org.danphe.Services.Appearance";

fn service(bus: &TestBus) -> StandIn {
    let service = StandIn::new(bus);
    service.declare_real(&[INTERFACE]);
    service.with(|state| {
        let values = state.objects.entry(PATH.into()).or_default().entry(INTERFACE.into()).or_default();
        values.insert("isDarkMode".into(), OwnedValue::from(false));
        values.insert("darkModeSchedule".into(), OwnedValue::from(0i32));
        values.insert("accentColor".into(), OwnedValue::from(2i32));
        values.insert("systemFontPointSize".into(), OwnedValue::from(10.5f64));
        values.insert("systemFont".into(), variant::string("Danphe Sans"));
        values.insert("systemFixedFont".into(), variant::string("Danphe Mono"));
        values.insert("iconTheme".into(), variant::string("Danphe"));
        values.insert("cursorTheme".into(), variant::string("Danphe"));
        values.insert("cursorSize".into(), OwnedValue::from(32i32));
        values.insert("wallpaper".into(), variant::string("/usr/share/backgrounds/a.jpg"));
        values.insert("userWallpapers".into(), variant::string_list(&["/home/u/b.jpg".into()]));
        values.insert("wallpaperFolders".into(), variant::string_list(&[]));
        values.insert("continuousCorners".into(), OwnedValue::from(false));
        values.insert("reduceTransparency".into(), OwnedValue::from(true));
        values.insert("coloredWindowControls".into(), OwnedValue::from(true));
        values.insert("backgroundType".into(), OwnedValue::from(1i32));
        values.insert("backgroundColor".into(), variant::string("#112233"));
    });
    for (method, property) in [("setDarkMode", "isDarkMode"), ("setAccentColor", "accentColor"), ("setSystemFont", "systemFont")] {
        service.method(INTERFACE, method, move |context, call| {
            let value = call.arguments[0].clone();
            context.state.objects.get_mut(PATH).unwrap().get_mut(INTERFACE).unwrap().insert(property.into(), value.clone());
            match property {
                "isDarkMode" => context.emit(PATH, INTERFACE, "darkModeChanged", vec![value]),
                "accentColor" => context.emit(PATH, INTERFACE, "accentColorChanged", vec![value]),
                _ => context.emit(PATH, INTERFACE, "systemFontChanged", vec![]),
            }
            Answer::Reply(vec![])
        });
    }
    for method in ["setSystemFixedFont", "setFontRendering", "setCursorSize", "setSystemFontPointSize"] {
        service.method(INTERFACE, method, |_, _| Answer::Reply(vec![]));
    }
    service.method(INTERFACE, "wallpaperFolderImages", |_, call| {
        let folder = call.argument::<String>(0).unwrap();
        Answer::Reply(vec![variant::string_list(&[format!("{folder}/1.jpg"), format!("{folder}/2.jpg")])])
    });
    assert!(service.serve(SERVICE));
    service
}

#[test]
fn reads_at_once_and_follows_the_service() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = service(&bus);
    let appearance = Appearance::with_bus(Some(&bus.client()));
    assert!(appearance.is_available());
    assert!(!appearance.dark_mode());
    assert_eq!(appearance.accent_color(), 2);
    assert_eq!(appearance.font_point_size(), 10.5);
    assert_eq!(appearance.font_family(), "Danphe Sans");
    assert_eq!(appearance.fixed_font_family(), "Danphe Mono");
    assert_eq!(appearance.cursor_size(), 32);
    assert!(!appearance.continuous_corners());
    assert!(appearance.reduce_transparency());
    assert!(appearance.colored_window_controls());
    assert_eq!(appearance.user_wallpapers(), vec!["/home/u/b.jpg".to_owned()]);
    assert_eq!(appearance.background_type(), 1);
    assert_eq!(appearance.background_color(), "#112233");

    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let _subscription = appearance.changed.connect(move |_| c.set(c.get() + 1));
    appearance.set_dark_mode(true);
    assert!(wait_for(&event_loop, || appearance.dark_mode()));
    appearance.set_accent_color(4);
    assert!(wait_for(&event_loop, || appearance.accent_color() == 4));
    assert!(changes.get() >= 2);

    // The fixed font has no signal: the value set stands.
    appearance.set_fixed_font_family("Other Mono");
    assert_eq!(appearance.fixed_font_family(), "Other Mono");
    appearance.set_font_rendering(true, "hintslight");
    appearance.set_cursor_size(48);
    appearance.set_font_point_size(11.0);
    assert!(wait_for(&event_loop, || service.count("setSystemFontPointSize") == 1));
    assert_eq!(service.last("setFontRendering").unwrap().signature, "bs");
    assert_eq!(service.last("setCursorSize").unwrap().signature, "i");
    assert_eq!(service.last("setSystemFontPointSize").unwrap().signature, "d");

    assert_eq!(appearance.wallpaper_folder_images("/f"), vec!["/f/1.jpg".to_owned(), "/f/2.jpg".to_owned()]);
    // Empty values are not sent.
    appearance.set_font_family("");
    let folders = Rc::new(RefCell::new(String::new()));
    let f = folders.clone();
    let _images = appearance.wallpaper_folder_images_changed.connect(move |folder| *f.borrow_mut() = folder.clone());
    service.emit(PATH, INTERFACE, "wallpaperFolderImagesChanged", vec![variant::string("/f")]);
    assert!(wait_for(&event_loop, || *folders.borrow() == "/f"));
    assert_eq!(service.count("setSystemFont"), 0);
}

#[test]
fn the_service_going_clears_the_values() {
    let event_loop = EventLoop::new().unwrap();
    let Some(bus) = TestBus::start() else { return };
    let service = service(&bus);
    let appearance = Appearance::with_bus(Some(&bus.client()));
    assert!(appearance.is_available());
    service.release(SERVICE);
    assert!(wait_for(&event_loop, || !appearance.is_available()));
    assert!(appearance.continuous_corners());
    assert_eq!(appearance.cursor_size(), 24);
    assert!(service.serve(SERVICE));
    assert!(wait_for(&event_loop, || appearance.is_available()));
    assert_eq!(appearance.cursor_size(), 32);
}
