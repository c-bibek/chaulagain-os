// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Runs a scenario script against the Rust file manager window, headless, and writes the window pictures:
//!   capture SCRIPT OUTDIR ROOT HOME
//! The C++ capture (notes/019a-filemanager-window/cpp/cpp_capture.cpp) reads the same script and does the same things.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use danphe_base::{EventLoop, url};
use danphe_filemanager::views::folder_page::Start;
use danphe_filemanager::views::folder_window::{FileManagerHost, FolderWindow, Kind};
use danphe_filemanager_core::file_item::FileItemList;
use danphe_filemanager_core::folder_model::Status;
use danphe_filemanager_core::preferences::{Preferences, view_method};
use danphe_ui::clipboard::MimeData;
use danphe_ui::drag::{ASK_ACTION, COPY_ACTION, DropOffer, MOVE_ACTION};
use danphe_ui::event::{ALT, CONTROL, MouseButton, SHIFT};
use danphe_ui::test_input::TestInput;
use danphe_ui::{Application, Color, PointF, SizeF, Theme, Window, keys};
use skia_safe as sk;

struct Host;

impl FileManagerHost for Host {
    fn open_folder_window(&self, _start: &Start, _from: Option<&Window>) -> Option<Rc<FolderWindow>> {
        None
    }
    fn open_folders(&self, _paths: &[String]) {}
    fn show_properties(&self, _items: &FileItemList, _parent: Option<&Window>) {}
    fn show_open_with(&self, _url: &str, _parent: Option<&Window>) {}
    fn confirm_delete(&self, _urls: &[String], _parent: Option<&Window>) {}
    fn confirm_empty_trash(&self, _parent: Option<&Window>) {}
    fn confirm_launch(&self, _path: &str, _parent: Option<&Window>) {}
    fn window_closed(&self, _window: &Rc<FolderWindow>) {}
}

struct State {
    event_loop: EventLoop,
    host: Rc<dyn FileManagerHost>,
    window: RefCell<Option<Rc<FolderWindow>>>,
    out: PathBuf,
    root: String,
    home: String,
    width: Cell<i32>,
    height: Cell<i32>,
    scale: Cell<f64>,
}

impl State {
    fn run_for(&self, milliseconds: u64) {
        let deadline = Instant::now() + Duration::from_millis(milliseconds);
        while Instant::now() < deadline {
            self.event_loop.turn(Some(Duration::from_millis(5)));
        }
    }

    fn run_until(&self, mut condition: impl FnMut() -> bool, milliseconds: u64) -> bool {
        let deadline = Instant::now() + Duration::from_millis(milliseconds);
        while !condition() {
            if Instant::now() >= deadline {
                return false;
            }
            self.event_loop.turn(Some(Duration::from_millis(5)));
        }
        true
    }

    fn expand(&self, text: &str) -> String {
        text.replace("$ROOT", &self.root).replace("$HOME", &self.home)
    }

    fn folder_window(&self) -> Rc<FolderWindow> {
        self.window.borrow().clone().expect("a window: open one first")
    }

    fn grab(&self) {
        TestInput::layout(self.folder_window().window());
    }

    fn settle(&self) {
        let Some(window) = self.window.borrow().clone() else { return };
        let Some(page) = window.current_page() else { return };
        let model = page.model().clone();
        self.run_until(|| model.status() == Status::Ready, 10000);
        self.run_for(300);
        self.grab();
        // Thumbnails come from the pool: until nothing changes for a while.
        self.run_for(700);
        self.grab();
        self.run_for(300);
        self.grab();
    }

    fn configure(&self) {
        let window = self.folder_window();
        window.window().set_scale(self.scale.get());
        TestInput::configure(window.window(), self.width.get(), self.height.get(), TestInput::active_states());
        TestInput::set_keyboard_focus(window.window(), true);
    }

    fn row_of(&self, name: &str) -> i32 {
        let page = self.folder_window().current_page().expect("a page");
        let model = page.model();
        (0..model.count()).find(|&row| model.item(row).is_some_and(|item| item.name == name)).unwrap_or(-1)
    }

    fn item_center(&self, name: &str) -> PointF {
        let page = self.folder_window().current_page().unwrap();
        let row = self.row_of(name);
        let view = page.page_view().unwrap();
        let at = match &view {
            danphe_filemanager::views::folder_page::PageView::Grid(grid) => {
                let cell = grid.cell_rect(row);
                PointF::new(cell.x + cell.width / 2.0, cell.y + 30.0)
            }
            danphe_filemanager::views::folder_page::PageView::List(list) => {
                let rect = list.row_rect(row);
                PointF::new(rect.x + 60.0, rect.y + rect.height / 2.0)
            }
        };
        view.folder_view().content_view().core().map_to_window(at)
    }

    fn newest_popup(&self) -> Option<Window> {
        Window::all_windows().into_iter().rev().find(|window| window.is_popup() && !window.is_hidden())
    }

    fn save(&self, window: &Window, name: &str) {
        self.event_loop.turn(Some(Duration::ZERO));
        let image = TestInput::frame(window).expect("a frame");
        self.save_image(&image, name);
    }

    fn save_image(&self, image: &sk::Image, name: &str) {
        let (width, height) = (image.width() as usize, image.height() as usize);
        let info = sk::ImageInfo::new((width as i32, height as i32), sk::ColorType::BGRA8888, sk::AlphaType::Premul, None);
        let mut bytes = vec![0u8; width * height * 4];
        assert!(image.read_pixels(&info, &mut bytes, width * 4, (0, 0), sk::image::CachingHint::Disallow));
        let mut raw = Vec::with_capacity(8 + bytes.len());
        raw.extend_from_slice(&(width as u32).to_le_bytes());
        raw.extend_from_slice(&(height as u32).to_le_bytes());
        raw.extend_from_slice(&bytes);
        std::fs::create_dir_all(&self.out).unwrap();
        std::fs::write(self.out.join(format!("{name}.raw")), raw).unwrap();
    }

    fn close_popups(&self) {
        while let Some(popup) = self.newest_popup() {
            TestInput::type_key(&popup, keys::ESCAPE, 0, "");
            self.run_for(50);
            if self.newest_popup().is_some_and(|again| again.same(&popup)) {
                break;
            }
        }
    }
}

// Another program's drag of files, as the compositor offers it.
struct FileOffer {
    urls: Vec<String>,
    actions: u32,
    types: Vec<String>,
}

impl DropOffer for FileOffer {
    fn mime_types(&self) -> &[String] {
        &self.types
    }

    fn source_actions(&self) -> u32 {
        self.actions
    }

    fn read(&self, _mime_type: &str, done: Box<dyn FnOnce(Vec<u8>)>) {
        let mut mime = MimeData::new();
        mime.set_urls(&self.urls);
        done(mime.data("text/uri-list").map(<[u8]>::to_vec).unwrap_or_default());
    }
}

fn drop_files(state: &State, at: PointF, words: &[String], first: usize) {
    let urls: Vec<String> = words[first..].iter().map(|word| url::from_local_file(state.expand(word))).collect();
    let offer = Rc::new(FileOffer { urls, actions: COPY_ACTION | MOVE_ACTION | ASK_ACTION, types: vec!["text/uri-list".to_owned()] });
    let window = state.folder_window();
    let answer = TestInput::drag_enter(window.window(), at, offer);
    TestInput::drag_move(window.window(), at);
    let taken = TestInput::drop(window.window());
    println!("drop answer={answer} taken={taken}");
}

fn print_state(state: &State) {
    let window = state.folder_window();
    let page = window.current_page().unwrap();
    let model = page.model();
    let selected: Vec<String> =
        model.selected_rows().iter().filter_map(|&row| model.item(row)).map(|item| item.name.clone()).collect();
    println!(
        "state url={} tabs={} tab={} count={} sel=[{}] current={} renaming={} back={} forward={} search={}",
        model.url(),
        window.tab_count(),
        window.current_tab(),
        model.count(),
        selected.join(","),
        page.view().current_row(),
        i32::from(page.view().is_renaming()),
        i32::from(model.can_go_back()),
        i32::from(model.can_go_forward()),
        model.search_text()
    );
}

fn split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in line.chars() {
        if c == '"' {
            quoted = !quoted;
            any = true;
        } else if c == ' ' && !quoted {
            if any {
                words.push(std::mem::take(&mut current));
            }
            any = false;
        } else {
            current.push(c);
            any = true;
        }
    }
    if any {
        words.push(current);
    }
    words
}

fn key_named(name: &str) -> u32 {
    match name {
        "Return" => keys::RETURN,
        "Escape" => keys::ESCAPE,
        "Tab" => keys::TAB,
        "Down" => keys::DOWN,
        "Up" => keys::UP,
        "Left" => keys::LEFT,
        "Right" => keys::RIGHT,
        "Home" => keys::HOME,
        "End" => keys::END,
        "F2" => 0xffbf,
        "Delete" => keys::DELETE,
        "BackSpace" => keys::BACKSPACE,
        other => u32::from(other.as_bytes()[0]),
    }
}

fn command(state: &State, w: &[String]) {
    let c = w[0].as_str();
    match c {
        "theme" => {
            let mut theme = if w[1] == "dark" { Theme::dark() } else { Theme::light() };
            if let Some(accent) = w.get(2) {
                theme.highlight = Color::rgb(u32::from_str_radix(accent, 16).unwrap());
            }
            Theme::set_current(theme);
        }
        "scale" => {
            state.scale.set(w[1].parse().unwrap());
            if state.window.borrow().is_some() {
                state.configure();
            }
        }
        "window" => {
            state.width.set(w[1].parse().unwrap());
            state.height.set(w[2].parse().unwrap());
            if state.window.borrow().is_some() {
                state.configure();
            }
        }
        "prefs" => {
            let preferences = Preferences::instance();
            match w[1].as_str() {
                "view" => preferences.set_view_method(if w[2] == "list" { view_method::LIST } else { view_method::GRID }),
                "sort" => preferences.set_sort(w[2].parse().unwrap(), w[3] == "desc"),
                "iconsize" => preferences.set_grid_icon_size(w[2].parse().unwrap()),
                "hidden" => preferences.set_show_hidden_files(w[2] == "on"),
                "columns" => preferences.set_list_column_widths(
                    w[2].parse().unwrap(),
                    w[3].parse().unwrap(),
                    w[4].parse().unwrap(),
                    w[5].parse().unwrap(),
                ),
                _ => eprintln!("unknown prefs {}", w[1]),
            }
        }
        "open" => {
            *state.window.borrow_mut() = None;
            let start = Start::at(&url::from_local_file(state.expand(&w[1])));
            let window = FolderWindow::new(
                &state.host,
                &start,
                SizeF::new(f64::from(state.width.get()), f64::from(state.height.get())),
                Kind::Browser,
            );
            window.show();
            *state.window.borrow_mut() = Some(window);
            state.configure();
            state.settle();
        }
        "tab" => {
            state.folder_window().open_tab(&url::from_local_file(state.expand(&w[1])));
            state.settle();
        }
        "wait" => state.settle(),
        "select" => {
            let page = state.folder_window().current_page().unwrap();
            let model = page.model();
            model.clear_selection();
            for name in &w[1..] {
                let row = state.row_of(name);
                if row >= 0 {
                    model.set_selected(row);
                    model.toggle_selected(row);
                    model.toggle_selected(row);
                }
            }
            state.grab();
        }
        "selectrows" => {
            let page = state.folder_window().current_page().unwrap();
            let model = page.model();
            model.clear_selection();
            let rows: Vec<i32> = w[1..].iter().map(|row| row.parse().unwrap()).collect();
            model.update_selection(&rows, false, false);
            state.grab();
        }
        "current" => {
            let page = state.folder_window().current_page().unwrap();
            page.view().set_current_index(state.row_of(&w[1]));
            state.grab();
        }
        "rename" => {
            let page = state.folder_window().current_page().unwrap();
            let model = page.model();
            let row = state.row_of(&w[1]);
            model.clear_selection();
            model.set_selected(row);
            page.view().set_current_index(row);
            state.grab();
            page.view().rename();
            state.grab();
            if let Some(text) = w.get(2) {
                TestInput::type_text(state.folder_window().window(), text);
            }
            state.grab();
        }
        "search" => {
            let page = state.folder_window().current_page().unwrap();
            page.model().set_search_text(&w[1]);
            let model = page.model().clone();
            state.run_until(|| !model.search_busy(), 10000);
            state.settle();
        }
        "scroll" => {
            let page = state.folder_window().current_page().unwrap();
            page.view().force_layout();
            page.view().set_content_y(w[1].parse().unwrap());
            state.grab();
        }
        "hover" => {
            TestInput::move_pointer(state.folder_window().window(), PointF::new(w[1].parse().unwrap(), w[2].parse().unwrap()));
            state.grab();
        }
        "click" | "rightclick" => {
            let button = if c == "click" { MouseButton::Left } else { MouseButton::Right };
            TestInput::click(
                state.folder_window().window(),
                PointF::new(w[1].parse().unwrap(), w[2].parse().unwrap()),
                button,
            );
            state.run_for(100);
            state.grab();
        }
        "clickname" | "rightclickname" => {
            let at = state.item_center(&w[1]);
            let button = if c == "clickname" { MouseButton::Left } else { MouseButton::Right };
            TestInput::click(state.folder_window().window(), at, button);
            state.run_for(100);
            state.grab();
        }
        "key" => {
            let mut modifiers = 0;
            if let Some(mods) = w.get(2) {
                if mods.contains('c') {
                    modifiers |= CONTROL;
                }
                if mods.contains('s') {
                    modifiers |= SHIFT;
                }
                if mods.contains('a') {
                    modifiers |= ALT;
                }
            }
            let text = if w[1].len() == 1 { w[1].as_str() } else { "" };
            TestInput::type_key(state.folder_window().window(), key_named(&w[1]), modifiers, text);
            state.run_for(100);
            state.grab();
        }
        "type" => {
            TestInput::type_text(state.folder_window().window(), &w[1]);
            state.run_for(100);
            state.grab();
        }
        "pathbar" => {
            let window = state.folder_window();
            TestInput::type_key(window.window(), u32::from(b'l'), CONTROL, "");
            state.run_for(50);
            if let Some(text) = w.get(1) {
                TestInput::type_text(window.window(), &state.expand(text));
            }
            state.run_for(200);
            state.grab();
        }
        "menu" => {
            let window = state.folder_window();
            if let Some(bar) = window.window().main_menu() {
                if let Some(submenu) = bar.submenu(w[1].parse().unwrap()) {
                    submenu.popup(window.window(), PointF::new(40.0, 40.0));
                }
            }
            state.run_for(100);
            state.grab();
        }
        "closepopups" => {
            state.close_popups();
            state.grab();
        }
        "shot" => {
            state.grab();
            state.save(state.folder_window().window(), &w[1]);
        }
        "shotpopup" => match state.newest_popup() {
            Some(popup) => {
                // A popup of a compositor session lays its text out as the main windows do.
                popup.set_hinted_text_layout(true);
                TestInput::layout(&popup);
                // A popup is drawn as the C++ toolkit grabs it: laid out and painted over its background.
                state.save_image(&TestInput::grab(&popup, popup.scale()), &w[1]);
            }
            None => eprintln!("no popup for {}", w[1]),
        },
        "press" | "movepointer" | "release" => {
            let window = state.folder_window();
            let at = PointF::new(w[1].parse().unwrap(), w[2].parse().unwrap());
            match c {
                "press" => TestInput::press(window.window(), at, MouseButton::Left),
                "movepointer" => TestInput::move_pointer(window.window(), at),
                _ => TestInput::release(window.window(), at, MouseButton::Left),
            }
            state.run_for(if c == "release" { 300 } else { 30 });
            state.grab();
        }
        "state" => print_state(state),
        "names" => {
            let page = state.folder_window().current_page().unwrap();
            let model = page.model();
            let limit: i32 = w[1].parse().unwrap();
            let names: String = (0..model.count().min(limit)).map(|row| format!(" {}", model.item(row).unwrap().name)).collect();
            println!("names{names}");
        }
        "sleep" => {
            state.run_for(w[1].parse().unwrap());
            state.grab();
        }
        "dropname" => {
            let at = state.item_center(&w[1]);
            drop_files(state, at, w, 2);
            state.run_for(300);
            state.grab();
        }
        "dropat" => {
            drop_files(state, PointF::new(w[1].parse().unwrap(), w[2].parse().unwrap()), w, 3);
            state.run_for(300);
            state.grab();
        }
        "popupkey" => {
            if let Some(popup) = state.newest_popup() {
                TestInput::type_key(&popup, key_named(&w[1]), 0, "");
            }
            state.run_for(100);
        }
        "canthumb" => {
            for word in &w[1..] {
                println!("canthumb {word} {}", i32::from(danphe_filemanager_core::thumbnails::can_thumbnail(word)));
            }
            println!(
                "onmount {} {}",
                i32::from(danphe_filemanager_core::thumbnails::is_on_mount("/run/user/1/mounts/x")),
                i32::from(danphe_filemanager_core::thumbnails::is_on_mount("/tmp/x"))
            );
        }
        "dump" => {
            std::fs::write(state.out.join(format!("{}.txt", w[1])), state.folder_window().window().layout_dump()).unwrap();
        }
        "echo" => eprintln!("{}", w[1]),
        other => eprintln!("unknown command {other}"),
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.len() < 5 {
        eprintln!("usage: capture SCRIPT OUTDIR ROOT HOME");
        std::process::exit(2);
    }
    let event_loop = EventLoop::new().expect("an event loop");
    let _application = Application::new_embedded().expect("an embedded application");
    danphe_filemanager::colors::register();
    let state = State {
        event_loop,
        host: Rc::new(Host),
        window: RefCell::new(None),
        out: Path::new(&arguments[2]).to_owned(),
        root: arguments[3].clone(),
        home: arguments[4].clone(),
        width: Cell::new(900),
        height: Cell::new(600),
        scale: Cell::new(1.0),
    };
    let script = std::fs::read_to_string(&arguments[1]).expect("the script");
    for line in script.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words = split(line);
        if !words.is_empty() {
            command(&state, &words);
        }
    }
    *state.window.borrow_mut() = None;
}
