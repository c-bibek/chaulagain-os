// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Layout, scenario and widget tests matching C++ `tests/layout/foundation_test.cpp`
//! and `tests/scenarios/foundation_test.cpp`, plus window behaviour tests.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use danphe_base::event_loop::EventLoop;
use danphe_base::settings_file::SettingsFile;
use danphe_settings::widgets::card::{Card, CardStyle};
use danphe_settings::widgets::colors;
use danphe_settings::widgets::empty_list_overlay::{EmptyListOverlay, StackView};
use danphe_settings::widgets::form_dialog::FormDialog;
use danphe_settings::widgets::icon_button::IconButton;
use danphe_settings::widgets::image_selection_item::ImageSelectionItem;
use danphe_settings::widgets::list_row::ListRow;
use danphe_settings::widgets::picture;
use danphe_settings::widgets::slider_row::SliderRow;
use danphe_settings::widgets::standard_button::StandardButton;
use danphe_settings::widgets::tile_grid::TileGrid;
use danphe_settings::window::{Page, SettingsWindow, register_page, unregister_page};
use danphe_ui::event::{ALT, CONTROL, MouseButton, NO_MODIFIER};
use danphe_ui::test_driver::TestDriver;
use danphe_ui::{Application, BoxLayout, Label, PointF, RectF, ScrollView, SizeF, View, Window, keys};

fn make_driver(window: &Window) -> TestDriver {
    TestDriver::new(window, |message| panic!("TestDriver failure: {message}"))
}

fn setup_env() -> (EventLoop, std::path::PathBuf) {
    colors::register();
    let event_loop = EventLoop::new().expect("event loop");
    let config = std::env::temp_dir().join(format!(
        "danphe-settings-test-{:?}-{}.conf",
        std::thread::current().id(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&config);
    SettingsWindow::set_config_path(config.to_str().unwrap());
    picture::set_data_directory(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
    (event_loop, config)
}

fn can_go_back(driver: &TestDriver) -> bool {
    driver.find("window:back").is_some_and(|view| view.core().is_enabled())
}

fn can_go_forward(driver: &TestDriver) -> bool {
    driver.find("window:forward").is_some_and(|view| view.core().is_enabled())
}

fn scroll_to(driver: &TestDriver, scroll_name: &str, entry_name: &str) {
    driver.layout();
    let scroll = driver.find_as::<ScrollView>(scroll_name).expect("scroll view");
    let entry = driver.find(entry_name).expect("entry");
    let content = scroll.content_view().expect("scroll content");
    let top_left = content.core().map_from_window(entry.core().map_to_window(PointF::default()));
    let geom = entry.core().geometry();
    scroll.ensure_visible(RectF::new(top_left.x, top_left.y, geom.width, geom.height));
    driver.layout();
}

fn open(driver: &TestDriver, entry: &str) {
    scroll_to(driver, "sidebar:list", entry);
    assert!(driver.click(entry, MouseButton::Left));
}

// C++ tests/layout/foundation_test.cpp: Foundation.SidebarLinesUpWithTheMetrics
#[test]
fn sidebar_lines_up_with_the_metrics() {
    let (_loop, config) = setup_env();
    let settings = SettingsWindow::new();
    let window = settings.window();
    window.set_scale(1.5);
    window.resize(SizeF::new(900.0, 610.0));
    settings.reveal();
    let driver = make_driver(window);
    driver.layout();

    let search = driver.frame("sidebar:search");
    assert_eq!(search.x, 12.0);
    assert_eq!(search.y, 48.0);
    assert_eq!(search.width, 192.0);
    assert_eq!(search.height, 28.0);

    // Wi-Fi opens first; its entry is 34 high and inset by the sidebar margin.
    let wifi = driver.frame("sidebar:wlan");
    assert_eq!(wifi.x, 12.0);
    assert_eq!(wifi.width, 192.0);
    assert_eq!(wifi.height, 34.0);

    let page = driver.frame("page:wlan");
    assert_eq!(page.x, 216.0);
    assert_eq!(page.width, 684.0);
    let _ = std::fs::remove_file(config);
}

// C++ tests/layout/foundation_test.cpp: ListRow.KeepsTheRowHeights
#[test]
fn list_row_keeps_the_row_heights() {
    let (_loop, config) = setup_env();
    let window = Window::new();
    window.set_scale(1.5);
    window.resize(SizeF::new(400.0, 300.0));
    let page = BoxLayout::column();
    let card = Card::new(CardStyle::List);
    page.core().add_child(card.clone());
    let plain = ListRow::new("Plain");
    plain.core().set_name("plain");
    card.core().add_child(plain);
    let empty = ListRow::info_row("Empty", "");
    empty.core().set_name("empty");
    card.core().add_child(empty);
    let info = ListRow::info_row("Info", "Value");
    info.core().set_name("info");
    card.core().add_child(info);
    window.set_content_view(page);
    window.show();

    let driver = make_driver(&window);
    driver.layout();
    assert_eq!(driver.frame("plain").height, 44.0);
    assert!(!driver.shows("empty"));
    assert_eq!(driver.frame("info").y, 44.0);
    let _ = std::fs::remove_file(config);
}

// C++ tests/scenarios/foundation_test.cpp: Foundation.HistoryGoesBackAndForward
#[test]
fn history_goes_back_and_forward() {
    let (_loop, config) = setup_env();
    // Register a minimal dock page with a navigation button to hotcorners,
    // matching what the C++ test clicks ("dock:hotcorners").
    register_page(
        "dock",
        Some(Rc::new(|win: &SettingsWindow| {
            let page = Page::new(win.clone(), "Dock & Desktop");
            let card = Card::new(CardStyle::List);
            let item = ListRow::navigation_item("Hot Corners");
            item.core().set_name("dock:hotcorners");
            let win_clone = win.clone();
            item.set_on_clicked(move || win_clone.push_page("hotcorners"));
            card.core().add_child(item);
            page.content().core().add_child(card);
            page
        })),
        None,
    );
    let settings = SettingsWindow::new();
    settings.reveal();
    let driver = make_driver(settings.window());

    assert!(!can_go_back(&driver));
    open(&driver, "sidebar:display");
    open(&driver, "sidebar:dock");
    assert!(driver.click("dock:hotcorners", MouseButton::Left));
    assert!(driver.shows("page:hotcorners"));
    assert!(driver.click("window:back", MouseButton::Left));
    assert!(driver.shows("page:dock"));
    assert!(driver.click("window:back", MouseButton::Left));
    assert!(driver.click("window:back", MouseButton::Left));
    assert!(driver.shows("page:wlan"));
    assert!(!can_go_back(&driver));
    assert!(can_go_forward(&driver));
    // Going somewhere new drops the steps ahead.
    open(&driver, "sidebar:sound");
    assert!(!can_go_forward(&driver));

    unregister_page("dock");
    let _ = std::fs::remove_file(config);
}

// C++ tests/scenarios/foundation_test.cpp: Foundation.LanguageChangeMakesThePageAgain
#[test]
fn language_change_makes_the_page_again() {
    colors::register();
    let app = Application::new_embedded().expect("embedded app");
    let config = std::env::temp_dir().join(format!(
        "danphe-settings-lang-{:?}-{}.conf",
        std::thread::current().id(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&config);
    SettingsWindow::set_config_path(config.to_str().unwrap());
    picture::set_data_directory(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));

    register_page(
        "dock",
        Some(Rc::new(|win: &SettingsWindow| {
            let page = Page::new(win.clone(), "Dock & Desktop");
            let card = Card::new(CardStyle::List);
            let item = ListRow::navigation_item("Hot Corners");
            item.core().set_name("dock:hotcorners");
            let win_clone = win.clone();
            item.set_on_clicked(move || win_clone.push_page("hotcorners"));
            card.core().add_child(item);
            page.content().core().add_child(card);
            page
        })),
        None,
    );
    let settings = SettingsWindow::new();
    settings.switch_to_page("dock", "");
    settings.reveal();
    let driver = make_driver(settings.window());

    assert!(driver.click("dock:hotcorners", MouseButton::Left));
    let before = driver.find("page:hotcorners").expect("page before");
    app.language_changed().emit(&());
    driver.layout();
    assert!(driver.shows("page:hotcorners"));
    let after = driver.find("page:hotcorners").expect("page after");
    assert!(!Rc::ptr_eq(&before, &after));
    assert!(can_go_back(&driver));
    assert!(!can_go_forward(&driver));

    unregister_page("dock");
    let _ = std::fs::remove_file(config);
}

// C++ tests/scenarios/foundation_test.cpp: Foundation.BackAndForwardKeys
#[test]
fn back_and_forward_keys() {
    let (_loop, config) = setup_env();
    let settings = SettingsWindow::new();
    settings.reveal();
    let driver = make_driver(settings.window());

    open(&driver, "sidebar:display");
    driver.set_keyboard_focus(true);
    driver.type_key(keys::LEFT, ALT, "");
    assert!(driver.shows("page:wlan"));
    driver.type_key(keys::RIGHT, ALT, "");
    assert!(driver.shows("page:display"));
    let _ = std::fs::remove_file(config);
}

// C++ tests/scenarios/foundation_test.cpp: Foundation.SubPagesOpenUnderTheirSidebarPage
#[test]
fn sub_pages_open_under_their_sidebar_page() {
    let (_loop, config) = setup_env();
    let settings = SettingsWindow::new();
    settings.switch_to_page("hotcorners", "");
    settings.reveal();
    let driver = make_driver(settings.window());

    assert!(driver.shows("page:hotcorners"));
    // The sidebar keeps Dock current.
    assert!(driver.shows("sidebar:dock"));
    let _ = std::fs::remove_file(config);
}

// C++ tests/scenarios/foundation_test.cpp: Foundation.SearchMatchesWordStarts
#[test]
fn search_matches_word_starts() {
    let (_loop, config) = setup_env();
    let settings = SettingsWindow::new();
    settings.reveal();
    let driver = make_driver(settings.window());

    driver.set_keyboard_focus(true);
    driver.type_key(keys::letter('f'), CONTROL, "");
    driver.type_text("fo");
    // "fo" finds Fonts, a sub page of Appearance, but not Power's "performance".
    assert!(driver.shows("result:fonts"));
    assert!(driver.find_all("result:power").is_empty());
    // Return opens the first result, Language & Region, for its "formats".
    assert!(driver.shows("result:language"));
    driver.type_key(keys::RETURN, NO_MODIFIER, "\r");
    assert!(driver.shows("page:language"));
    // Escape clears the search and shows the sidebar again.
    driver.type_key(keys::ESCAPE, NO_MODIFIER, "");
    assert!(driver.shows("sidebar:appearance"));
    let _ = std::fs::remove_file(config);
}

// C++ tests/scenarios/foundation_test.cpp: Foundation.SearchFoldsCaseBeyondAscii
#[test]
fn search_folds_case_beyond_ascii() {
    let (_loop, config) = setup_env();
    let settings = SettingsWindow::new();
    settings.reveal();
    let driver = make_driver(settings.window());

    driver.set_keyboard_focus(true);
    driver.type_key(keys::letter('f'), CONTROL, "");
    // The Kelvin sign folds to "k", as "Ü" folds to "ü" in a translated title.
    driver.type_text("\u{212a}eyb");
    assert!(driver.shows("result:keyboard"));
    let _ = std::fs::remove_file(config);
}

#[test]
fn availability_watches_pending_page_and_early_reveal() {
    let (_loop, config) = setup_env();
    let callback_slot: Rc<RefCell<Option<Box<dyn Fn(bool)>>>> = Rc::new(RefCell::new(None));
    let slot_clone = callback_slot.clone();
    register_page(
        "bluetooth",
        None,
        Some(Rc::new(move |_win: &SettingsWindow, callback: Box<dyn Fn(bool)>| {
            *slot_clone.borrow_mut() = Some(callback);
            Box::new(())
        })),
    );

    let settings = SettingsWindow::new();
    assert!(!settings.is_ready());
    assert!(!settings.is_revealed());
    // Request Bluetooth before hardware answers: queued as pending.
    settings.switch_to_page("bluetooth", "");
    assert_eq!(settings.current_page().unwrap().core().name(), "page:wlan");

    // Watch answers true -> Bluetooth joins sidebar, pending page opens, and window reveals.
    (callback_slot.borrow().as_ref().unwrap())(true);
    assert!(settings.is_ready());
    assert!(settings.is_revealed());
    assert_eq!(settings.current_page().unwrap().core().name(), "page:bluetooth");

    // Watch answers false -> current page removed, falls back to index 0 (wlan).
    (callback_slot.borrow().as_ref().unwrap())(false);
    assert_eq!(settings.current_page().unwrap().core().name(), "page:wlan");

    unregister_page("bluetooth");
    let _ = std::fs::remove_file(config);
}

#[test]
fn reveal_timer_shows_window_after_500ms() {
    let (event_loop, config) = setup_env();
    register_page("bluetooth", None, Some(Rc::new(|_win, _cb| Box::new(()))));
    let settings = SettingsWindow::new();
    assert!(!settings.is_revealed());
    let deadline = Instant::now() + Duration::from_secs(2);
    while !settings.is_revealed() && Instant::now() < deadline {
        event_loop.turn(Some(Duration::from_millis(50)));
    }
    assert!(settings.is_revealed());
    unregister_page("bluetooth");
    let _ = std::fs::remove_file(config);
}

#[test]
fn sidebar_width_restores_from_config() {
    let (_loop, config) = setup_env();
    {
        let mut file = SettingsFile::new(config.to_str().unwrap());
        file.set_double("Sidebar/width", 190.0);
        assert!(file.sync());
    }
    let settings = SettingsWindow::new();
    settings.reveal();
    let driver = make_driver(settings.window());
    driver.layout();
    assert_eq!(driver.frame("page:wlan").x, 190.0);
    let _ = std::fs::remove_file(config);
}

#[test]
fn join_wifi_stores_access_point_and_emits_signal() {
    let (_loop, config) = setup_env();
    let settings = SettingsWindow::new();
    let fired = Rc::new(Cell::new(false));
    let fired_clone = fired.clone();
    let _sub = settings.wifi_join_requested().connect(move |_| fired_clone.set(true));
    settings.join_wifi("/org/freedesktop/NetworkManager/AccessPoint/7", "");
    assert!(fired.get());
    assert_eq!(settings.take_pending_wifi_join(), "/org/freedesktop/NetworkManager/AccessPoint/7");
    assert_eq!(settings.take_pending_wifi_join(), "");
    assert_eq!(settings.current_page().unwrap().core().name(), "page:wlan");
    let _ = std::fs::remove_file(config);
}

#[test]
fn widgets_interact_and_lay_out() {
    let (_loop, config) = setup_env();
    let window = Window::new();
    window.resize(SizeF::new(500.0, 500.0));
    let root = BoxLayout::column();

    let card = Card::new(CardStyle::List);
    let switch_row = ListRow::switch_row("Airplane Mode");
    switch_row.set_checked(true);
    assert!(switch_row.is_checked());
    card.core().add_child(switch_row);

    let field_row = ListRow::text_field_row("Name", 160.0);
    field_row.field().unwrap().set_text("Danphe");
    assert_eq!(field_row.field().unwrap().text(), "Danphe");
    card.core().add_child(field_row);

    let slider_row = SliderRow::new("Volume");
    slider_row.set_range(0.0, 100.0);
    slider_row.set_value(42.0);
    assert_eq!(slider_row.value(), 42.0);
    slider_row.set_captions("Left", "Right");
    card.core().add_child(slider_row.row().clone());

    root.core().add_child(card);

    let clicked = Rc::new(Cell::new(0));
    let c1 = clicked.clone();
    let button = StandardButton::new("Reset");
    button.core().set_name("reset");
    button.set_on_clicked(move || c1.set(c1.get() + 1));
    root.core().add_child(button);

    let icon_clicks = Rc::new(Cell::new(0));
    let c2 = icon_clicks.clone();
    let icon_btn = IconButton::new("info", 22.0);
    icon_btn.core().set_name("info-btn");
    icon_btn.set_on_clicked(move || c2.set(c2.get() + 1));
    root.core().add_child(icon_btn);

    let grid = TileGrid::new(SizeF::new(100.0, 80.0), 8.0);
    let item = ImageSelectionItem::with_icon(Label::new("A"), "Option A", SizeF::new(80.0, 50.0), 4.0);
    item.set_checked(true);
    assert!(item.is_checked());
    grid.core().add_child(item);
    root.core().add_child(grid);

    let stack = StackView::new();
    let overlay = EmptyListOverlay::new();
    overlay.label().set_text("Nothing found");
    stack.core().add_child(overlay);
    root.core().add_child(stack);

    window.set_content_view(root);
    window.show();
    let driver = make_driver(&window);
    driver.layout();

    assert!(driver.click("reset", MouseButton::Left));
    assert_eq!(clicked.get(), 1);
    assert!(driver.click("info-btn", MouseButton::Left));
    assert_eq!(icon_clicks.get(), 1);

    let dialog = FormDialog::new(&window, "Edit", 320.0);
    assert!(dialog.is_open());
    dialog.show();
    dialog.close();
    let _ = std::fs::remove_file(config);
}
