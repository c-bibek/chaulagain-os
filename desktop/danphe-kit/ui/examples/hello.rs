// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A window with a square that changes colour when clicked: the smallest
//! check that windows show, draw and take input.

use std::cell::Cell;
use std::rc::Rc;

use danphe_ui::colors::{ColorId, with_alpha};
use danphe_ui::event::{KeyEvent, PointerEvent};
use danphe_ui::clipboard::Clipboard;
use danphe_ui::menu::{Menu, MenuRole};
use danphe_ui::view::Container;
use danphe_ui::{Application, Color, Painter, RectF, SizeF, View, ViewCore, Window, new_view};

struct Square {
    core: ViewCore,
    clicks: Cell<u32>,
}

impl View for Square {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn paint(&self, painter: &mut Painter) {
        let colors = [Color::rgb(0x3385FF), Color::rgb(0x35BF56), Color::rgb(0xFF5C6D)];
        let mut color = colors[self.clicks.get() as usize % colors.len()];
        if self.core.is_hovered() {
            color = color.darker(1.2);
        }
        painter.fill_rect(self.core.local_rect(), color);
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.clicks.set(self.clicks.get() + 1);
        println!("press at {:?}, click {}", event.position, event.click_count);
        self.core.request_paint();
    }

    fn hover_changed(&self) {
        self.core.request_paint();
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        println!("key {:#x} text {:?} modifiers {}", event.key, event.text, event.modifiers);
        true
    }
}

fn main() {
    let app = match Application::new() {
        Ok(app) => app,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    app.set_application_id("danphe-rust-hello");
    let window = Window::new();
    window.set_title("Rust");
    window.resize(SizeF::new(280.0, 200.0));
    window.set_background_color(Some(with_alpha(ColorId::BACKGROUND, 0.9)));
    window.set_background_blur(RectF::new(0.0, 0.0, 280.0, 200.0), 14.0);
    let root = Container::new();
    let square = new_view(|core| Square { core, clicks: Cell::new(0) });
    square.core().set_tracks_hover(true);
    root.core().add_child(square.clone());
    let placed = Rc::downgrade(&square);
    root.set_layout(move |container| {
        if let Some(square) = placed.upgrade() {
            let size = container.core().geometry().size();
            square.core().set_geometry(RectF::new(size.width / 2.0 - 40.0, size.height / 2.0 - 40.0, 80.0, 80.0));
        }
    });
    window.set_content_view(root);
    let menu = Menu::new();
    let app_menu = menu.add_submenu("Hello");
    app_menu.set_role(MenuRole::Application);
    let quit = app_menu.add_item("Quit Hello", || {
        if let Some(app) = Application::instance() {
            app.quit(0);
        }
    });
    app_menu.set_item_key_equivalent(quit, "q", danphe_ui::event::CONTROL);
    let edit = menu.add_submenu("Edit");
    edit.add_item("Copy", || {
        println!("copy");
        Clipboard::set_text("Danphe 123");
    });
    let paste = edit.add_item("Paste", || {
        println!("paste, has text: {}", Clipboard::has_text());
        Clipboard::text(|text| println!("pasted {text:?}"));
    });
    let edit_menu = edit.clone();
    edit.set_on_about_to_show(move || {
        println!("edit menu opens");
        edit_menu.set_item_enabled(paste, Clipboard::has_text());
    });
    window.set_main_menu(Some(&menu));
    square.core().set_focus(Default::default());
    window.show();
    std::process::exit(app.run());
}
