// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The appearance in a home of the test's own: the wallpapers it keeps
//! copies of, the folders it mirrors, and what it writes for the other
//! toolkits and for fontconfig.

mod support;

use std::cell::Cell;
use std::rc::Rc;

use danphe_base::EventLoop;
use danphe_services::appearance::{Folders, ThemeManager, cjk_font_for_languages, to_local_file};
use danphe_services::settings::Settings;

use support::*;

struct Fixture {
    _guard: std::sync::MutexGuard<'static, ()>,
    home: Home,
    event_loop: EventLoop,
    settings: Settings,
}

impl Fixture {
    fn new() -> Fixture {
        let guard = serial();
        let home = Home::new();
        let event_loop = EventLoop::new().unwrap();
        let settings = danphe_services::settings::open(&home.path("services.conf"));
        Fixture { _guard: guard, home, event_loop, settings }
    }

    fn manager(&self) -> Rc<ThemeManager> {
        ThemeManager::new(self.settings.clone(), None, None, self.folders())
    }

    fn folders(&self) -> Folders {
        Folders { config: self.home.path("config"), data: self.home.path("data") }
    }

    fn picture(&self, name: &str, contents: &str) -> String {
        let path = self.home.path(&format!("Pictures/{name}"));
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.path(name)).unwrap_or_default()
    }
}

fn copy_name(source: &str, base: &str, suffix: &str) -> String {
    format!("{base}-{}.{suffix}", &danphe_services::sha256::hex(source.as_bytes())[..12])
}

#[test]
fn a_picked_wallpaper_is_copied_and_outlives_its_original() {
    let fixture = Fixture::new();
    let manager = fixture.manager();
    let changes = Rc::new(Cell::new(0));
    let counter = changes.clone();
    let _changed = manager.changed().connect(move |_| counter.set(counter.get() + 1));
    let original = fixture.picture("Beach.JPG", "beach");

    manager.wallpapers().set_wallpaper(&original);
    let copy = fixture.home.path(&format!("data/backgrounds/danphe/user/{}", copy_name(&original, "Beach", "jpg")));
    assert_eq!(manager.wallpapers().wallpaper(), copy);
    assert_eq!(manager.wallpapers().user_wallpapers(), [copy.clone()]);
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "beach");
    assert_eq!(fixture.settings.string_value("Appearance/Wallpaper", ""), copy);
    // userWallpapersChanged, then wallpaperChanged.
    assert_eq!(changes.get(), 2);

    // The same picture again is the same copy; nothing changes.
    manager.wallpapers().set_wallpaper(&original);
    assert_eq!(changes.get(), 2);

    std::fs::remove_file(&original).unwrap();
    let again = fixture.manager();
    assert_eq!(again.wallpapers().wallpaper(), copy);
    assert_eq!(again.wallpapers().user_wallpapers(), [copy]);
}

#[test]
fn removing_the_wallpaper_in_use_falls_back_to_another() {
    let fixture = Fixture::new();
    let manager = fixture.manager();
    manager.wallpapers().set_wallpaper(&fixture.picture("one.png", "1"));
    let first = manager.wallpapers().wallpaper();
    manager.wallpapers().set_wallpaper(&fixture.picture("two.png", "2"));
    let second = manager.wallpapers().wallpaper();
    assert_eq!(manager.wallpapers().user_wallpapers(), [second.clone(), first.clone()]);

    // Only the copies the service made can go.
    manager.wallpapers().remove_user_wallpaper(&fixture.home.path("Pictures/one.png"));
    assert_eq!(manager.wallpapers().user_wallpapers().len(), 2);

    manager.wallpapers().remove_user_wallpaper(&second);
    assert!(!std::path::Path::new(&second).exists());
    assert_eq!(manager.wallpapers().wallpaper(), first);
    assert_eq!(manager.wallpapers().background_type(), 0);

    // Without a wallpaper left, the background is the plain colour, unless
    // the system has its own.
    manager.wallpapers().remove_user_wallpaper(&first);
    assert!(manager.wallpapers().user_wallpapers().is_empty());
    if manager.wallpapers().wallpaper().is_empty() {
        assert_eq!(manager.wallpapers().background_type(), 1);
        assert_eq!(fixture.settings.int_value("Appearance/BackgroundType", 0), 1);
    }
}

#[test]
fn a_folder_is_mirrored_and_its_copies_go_with_it() {
    let fixture = Fixture::new();
    let manager = fixture.manager();
    let folder = fixture.home.path("Pictures/Trips");
    std::fs::create_dir_all(format!("{folder}/2025")).unwrap();
    std::fs::write(format!("{folder}/a.jpeg"), "a").unwrap();
    std::fs::write(format!("{folder}/2025/b.webp"), "b").unwrap();
    std::fs::write(format!("{folder}/notes.txt"), "not a picture").unwrap();
    std::fs::write(format!("{folder}/.png"), "no name").unwrap();

    manager.wallpapers().add_wallpaper_folder(&format!("{folder}/2025/.."));
    assert_eq!(manager.wallpapers().wallpaper_folders(), [folder.clone()]);
    // A folder that is not there is not added.
    manager.wallpapers().add_wallpaper_folder(&fixture.home.path("Pictures/None"));
    assert_eq!(manager.wallpapers().wallpaper_folders().len(), 1);

    let mut images = Vec::new();
    assert!(wait_for(&fixture.event_loop, || {
        images = manager.wallpapers().wallpaper_folder_images(&folder);
        images.len() == 2
    }));
    images.sort();
    let store = format!(
        "{}/{}",
        fixture.home.path("data/backgrounds/danphe/folders"),
        &danphe_services::sha256::hex(folder.as_bytes())[..16]
    );
    let mut expected = vec![
        format!("{store}/{}", copy_name(&format!("{folder}/a.jpeg"), "a", "jpeg")),
        format!("{store}/{}", copy_name(&format!("{folder}/2025/b.webp"), "b", "webp")),
    ];
    expected.sort();
    assert_eq!(images, expected);

    // A copy picked as the wallpaper stays where it is.
    manager.wallpapers().set_wallpaper(&expected[0]);
    assert_eq!(manager.wallpapers().wallpaper(), expected[0]);
    assert!(manager.wallpapers().user_wallpapers().is_empty());

    // Removing the folder keeps the wallpaper in use, among the person's own.
    manager.wallpapers().remove_wallpaper_folder(&folder);
    assert!(manager.wallpapers().wallpaper_folders().is_empty());
    assert!(!std::path::Path::new(&store).exists());
    let kept = manager.wallpapers().wallpaper();
    assert!(kept.starts_with(&fixture.home.path("data/backgrounds/danphe/user/")), "{kept}");
    assert_eq!(manager.wallpapers().user_wallpapers(), [kept.clone()]);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), if expected[0].contains("/a-") { "a" } else { "b" });
}

#[test]
fn the_other_toolkits_follow_the_appearance() {
    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.home.path("config/gtk-3.0")).unwrap();
    std::fs::write(fixture.home.path("config/gtk-3.0/gtk.css"), "window { color: red; }\n").unwrap();
    std::fs::create_dir_all(fixture.home.path("config/gtk-3.0")).unwrap();
    std::fs::write(fixture.home.path("config/gtk-3.0/settings.ini"), "[Settings]\ngtk-old=1\n[Other]\nkey=value\n").unwrap();
    let manager = fixture.manager();

    let ini = fixture.read("config/gtk-3.0/settings.ini");
    assert!(ini.contains("gtk-font-name=Inter 9\n"), "{ini}");
    assert!(ini.contains("gtk-theme-name=Adwaita\n"));
    assert!(ini.contains("gtk-application-prefer-dark-theme=false\n"));
    assert!(ini.contains("gtk-cursor-theme-name=default\n"));
    assert!(ini.contains("gtk-cursor-theme-size=24\n"));
    assert!(ini.contains("gtk-icon-theme-name=Danphe\n"));
    assert!(ini.contains("gtk-xft-hintstyle=hintfull\n"));
    assert!(ini.contains("gtk-decoration-layout=\"close,minimize,maximize:\"\n") || ini.contains("gtk-decoration-layout=close,minimize,maximize:\n"));
    // Only what the service writes stays.
    assert!(!ini.contains("gtk-old") && !ini.contains("[Other]"));

    let keyfile = fixture.read("config/glib-2.0/settings/keyfile");
    assert!(keyfile.contains("font-name='Inter 9'"), "{keyfile}");
    assert!(keyfile.contains("color-scheme='default'"));
    assert!(keyfile.contains("font-hinting='full'"));
    assert!(keyfile.contains("font-antialiasing='rgba'"));
    assert!(keyfile.contains("cursor-size=24"));
    assert!(keyfile.contains("button-layout='close,minimize,maximize:'"));

    // The stylesheet import leads, the person's rules follow.
    let css = fixture.read("config/gtk-3.0/gtk.css");
    assert_eq!(css, "@import url(\"file:///usr/share/danphe-services/gtk/gtk-3.0.css\");\nwindow { color: red; }\n");
    assert!(fixture.read("config/gtk-4.0/gtk.css").starts_with("@import url(\"file:///usr/share/danphe-services/gtk/gtk-4.0.css\");\n"));

    manager.set_dark_mode(true);
    manager.set_system_font_point_size(10.5);
    manager.set_font_rendering(true, "hintslight");
    manager.set_cursor_size(100);
    assert_eq!(manager.cursor_size(), 64);
    let ini = fixture.read("config/gtk-3.0/settings.ini");
    assert!(ini.contains("gtk-application-prefer-dark-theme=true\n"), "{ini}");
    assert!(ini.contains("gtk-theme-name=Adwaita-dark\n"));
    assert!(ini.contains("gtk-font-name=Inter 10.5\n"));
    assert!(ini.contains("gtk-cursor-theme-size=64\n"));
    assert!(ini.contains("gtk-xft-hintstyle=hintslight\n"));
    let keyfile = fixture.read("config/glib-2.0/settings/keyfile");
    assert!(keyfile.contains("color-scheme='prefer-dark'"));
    assert!(keyfile.contains("font-hinting='slight'"));
}

#[test]
fn fontconfig_is_told_the_families() {
    let fixture = Fixture::new();
    let manager = fixture.manager();
    let written = fixture.read("config/fontconfig/conf.d/99-danphe.conf");
    assert!(written.starts_with("<?xml version=\"1.0\"?>"));
    assert!(!written.contains("%1") && !written.contains("%6"));
    assert!(written.contains("<bool>true</bool>"));
    assert!(written.contains("<const>hintfull</const>"));
    assert!(written.contains("<const>rgb</const>"));

    // A family named with markup in it stays text.
    manager.set_font_rendering(false, "hint<none>");
    let written = fixture.read("config/fontconfig/conf.d/99-danphe.conf");
    assert!(written.contains("<bool>false</bool>"));
    assert!(written.contains("<const>hint&lt;none&gt;</const>"));
}

#[test]
fn the_first_east_asian_language_picks_the_han_forms() {
    let codes = |list: &[&str]| list.iter().map(|code| code.to_string()).collect::<Vec<_>>();
    assert_eq!(cjk_font_for_languages(&codes(&["en_US", "ja_JP", "zh_CN"])), "Noto Sans CJK JP");
    assert_eq!(cjk_font_for_languages(&codes(&["ko"])), "Noto Sans CJK KR");
    assert_eq!(cjk_font_for_languages(&codes(&["zh_TW"])), "Noto Sans CJK TC");
    assert_eq!(cjk_font_for_languages(&codes(&["zh_HK"])), "Noto Sans CJK HK");
    assert_eq!(cjk_font_for_languages(&codes(&["zh_Hant"])), "Noto Sans CJK TC");
    assert_eq!(cjk_font_for_languages(&codes(&["zh"])), "Noto Sans CJK SC");
    assert_eq!(cjk_font_for_languages(&codes(&["de_DE", "fr"])), "Noto Sans CJK SC");
}

#[test]
fn settings_that_cannot_be_a_name_are_refused() {
    let fixture = Fixture::new();
    let manager = fixture.manager();
    for name in ["", ".", "..", "a/b", "a\\b", "a\0b", &"x".repeat(256)] {
        manager.set_cursor_theme(name);
        assert_eq!(manager.cursor_theme(), "default", "{name:?}");
    }
    manager.set_cursor_theme("Pointer_Large");
    assert_eq!(manager.cursor_theme(), "Pointer_Large");
    assert_eq!(fixture.settings.string_value("Appearance/CursorTheme", ""), "Pointer_Large");
    manager.set_cursor_size(4);
    assert_eq!(manager.cursor_size(), 16);
}

#[test]
fn file_urls_name_local_paths() {
    assert_eq!(to_local_file("file:///home/a%20b/c.png").as_deref(), Some("/home/a b/c.png"));
    assert_eq!(to_local_file("FILE://localhost/x?y#z").as_deref(), Some("/x"));
    assert_eq!(to_local_file("file://server/x"), None);
    assert_eq!(to_local_file("/plain/path"), None);
    assert_eq!(to_local_file("file:relative"), None);
}
