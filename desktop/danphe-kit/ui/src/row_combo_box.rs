// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A list row's choice: a flat combo box with no fill until the pointer is
//! over it or its menu is open. The chevron is smaller than a framed box's
//! and its drawing ends where a switch does.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{FocusReason, KeyEvent, MouseButton, PointerEvent};
use crate::geometry::{Color, RectF, SizeF};
use crate::icon::{Icon, ThemeIcon};
use crate::keys;
use crate::label::Label;
use crate::menu::Menu;
use crate::painter::{Painter, RoundedShape, theme_corners};
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

// Above 12 px, so the glyph keeps its thin drawing rather than the heavier
// small one.
const CHEVRON: f64 = 14.0;
// Fits a plain row, so a choice makes its row no taller than a switch does.
const HEIGHT: f64 = 32.0;
const ITEM_ICON: f64 = 22.0;

/// An item: its text and a theme icon name, empty for none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowComboItem {
    pub text: String,
    pub icon: String,
}

pub struct RowComboBox {
    core: ViewCore,
    this: RefCell<Weak<RowComboBox>>,
    items: RefCell<Vec<RowComboItem>>,
    current: Cell<i32>,
    display_text: RefCell<Option<String>>,
    icon: Rc<ThemeIcon>,
    label: Rc<Label>,
    chevron: Rc<Icon>,
    menu: RefCell<Option<Menu>>,
    hovered: Cell<bool>,
    font_preview: Cell<bool>,
    on_activated: RefCell<Option<Rc<dyn Fn(i32)>>>,
}

impl RowComboBox {
    pub fn new<S: AsRef<str>>(items: &[S]) -> Rc<RowComboBox> {
        let icon = ThemeIcon::new("", ITEM_ICON);
        icon.core().set_visible(false);
        let label = Label::new("");
        label.set_vertically_centered(true);
        let chevron = Icon::new("chevron-down", CHEVRON);
        let combo = new_view(|core| RowComboBox {
            core,
            this: RefCell::new(Weak::new()),
            items: RefCell::new(Vec::new()),
            current: Cell::new(-1),
            display_text: RefCell::new(None),
            icon: icon.clone(),
            label: label.clone(),
            chevron: chevron.clone(),
            menu: RefCell::new(None),
            hovered: Cell::new(false),
            font_preview: Cell::new(false),
            on_activated: RefCell::new(None),
        });
        *combo.this.borrow_mut() = Rc::downgrade(&combo);
        combo.core.add_child(icon.as_view());
        combo.core.add_child(label.as_view());
        combo.core.add_child(chevron.as_view());
        combo.set_items(items);
        combo
    }

    /// After the person picked an item.
    pub fn set_on_activated(&self, handler: impl Fn(i32) + 'static) {
        *self.on_activated.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_items<S: AsRef<str>>(&self, items: &[S]) {
        self.set_item_list(items.iter().map(|text| RowComboItem { text: text.as_ref().to_owned(), icon: String::new() }).collect());
    }

    /// Items with icons.
    pub fn set_item_list(&self, items: Vec<RowComboItem>) {
        *self.items.borrow_mut() = items;
        let count = self.count();
        if self.current.get() >= count {
            self.current.set(count - 1);
        }
        if self.current.get() < 0 && count > 0 {
            self.current.set(0);
        }
        self.update();
    }

    pub fn count(&self) -> i32 {
        self.items.borrow().len() as i32
    }

    pub fn current_index(&self) -> i32 {
        self.current.get()
    }

    /// Tells no one.
    pub fn set_current_index(&self, index: i32) {
        if index < -1 || index >= self.count() || index == self.current.get() {
            return;
        }
        self.current.set(index);
        self.update();
    }

    pub fn current_text(&self) -> String {
        let current = self.current.get();
        if current >= 0 { self.items.borrow()[current as usize].text.clone() } else { String::new() }
    }

    /// Shown in place of the current item's text while set.
    pub fn set_display_text(&self, text: Option<&str>) {
        *self.display_text.borrow_mut() = text.map(str::to_owned);
        self.update();
    }

    /// Each row of the list in the font family its text names.
    pub fn set_font_preview(&self, preview: bool) {
        self.font_preview.set(preview);
    }

    pub fn is_menu_open(&self) -> bool {
        self.menu.borrow().as_ref().is_some_and(Menu::is_open)
    }

    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    /// How far the box reaches past its row's content edge so its
    /// chevron's drawing, not its box, ends where a switch does: the glyph
    /// stops 3/16 of its box short of the box's end.
    pub fn trailing_overhang(&self) -> f64 {
        (3.0 / 16.0 * CHEVRON + Theme::with(|theme| theme.small_spacing)).round()
    }

    fn update(&self) {
        let text = self.display_text.borrow().clone().unwrap_or_else(|| self.current_text());
        self.label.set_text(&text);
        let current = self.current.get();
        let icon = if current >= 0 { self.items.borrow()[current as usize].icon.clone() } else { String::new() };
        self.icon.set_icon_name(&icon);
        self.icon.core().set_visible(!icon.is_empty());
        self.core.request_layout();
        self.core.request_paint();
    }

    // A drop-down 3 px under the box, opened on the checked row.
    fn toggle_menu(&self, from_keyboard: bool) {
        if self.is_menu_open() {
            if let Some(menu) = self.menu.borrow().clone() {
                menu.close();
            }
            return;
        }
        if self.items.borrow().is_empty() {
            return;
        }
        let menu = Menu::new();
        menu.set_drop_down(true);
        let items = self.items.borrow().clone();
        for (i, item) in items.iter().enumerate() {
            let weak = self.this.borrow().clone();
            let index = menu.add_item(&item.text, move || {
                let Some(combo) = weak.upgrade() else { return };
                combo.current.set(i as i32);
                combo.update();
                let handler = combo.on_activated.borrow().clone();
                if let Some(handler) = handler {
                    handler(i as i32);
                }
            });
            menu.set_item_checked(index, i as i32 == self.current.get());
            if !item.icon.is_empty() {
                menu.set_item_icon(index, &item.icon);
            }
            if self.font_preview.get() {
                menu.set_item_font_family(index, &item.text);
            }
        }
        menu.set_minimum_width(self.core.geometry().width);
        let weak = self.this.borrow().clone();
        menu.set_on_closed(move || {
            if let Some(combo) = weak.upgrade() {
                combo.core.request_paint();
            }
        });
        *self.menu.borrow_mut() = Some(menu.clone());
        menu.popup_for(self, 3.0, None, from_keyboard);
        self.core.request_paint();
    }
}

impl Drop for RowComboBox {
    fn drop(&mut self) {
        if let Some(menu) = self.menu.borrow_mut().take() {
            menu.close();
        }
    }
}

impl View for RowComboBox {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let theme = Theme::current();
        let icon_width = if self.icon.core().is_visible() { ITEM_ICON + theme.medium_spacing } else { 0.0 };
        let label = self.label.size_hint();
        let width =
            theme.large_spacing + icon_width + label.width.ceil() + theme.small_spacing + CHEVRON + theme.medium_spacing;
        // A text field pads its text by the small spacing above and below.
        let height = HEIGHT.max(label.height + 2.0 * theme.small_spacing);
        SizeF::new(width, height)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn layout(&self) {
        let theme = Theme::current();
        let geometry = self.core.geometry();
        let (width, height) = (geometry.width, geometry.height);
        let mut x = theme.large_spacing;
        if self.icon.core().is_visible() {
            self.icon.core().set_geometry(RectF::new(x, (height - ITEM_ICON) / 2.0, ITEM_ICON, ITEM_ICON));
            x += ITEM_ICON + theme.medium_spacing;
        }
        let right = width - theme.small_spacing - CHEVRON - theme.medium_spacing;
        self.label.core().set_geometry(RectF::new(x, 0.0, (right - x).max(0.0), height));
        self.chevron.core().set_geometry(RectF::new(
            width - CHEVRON - theme.small_spacing,
            ((height - CHEVRON) / 2.0).round(),
            CHEVRON,
            CHEVRON,
        ));
        let enabled = self.core.is_enabled();
        let ink = ColorRecipe::from(if enabled { theme.text } else { theme.disabled_text });
        self.chevron.set_color(Some(ink));
        self.label.set_color(Some(ink));
        // Faded as far as a label, so a disabled box matches its row's label.
        self.chevron.core().set_opacity(if enabled { 1.0 } else { 0.6 });
        self.icon.core().set_opacity(if enabled { 1.0 } else { 0.6 });
    }

    fn paint(&self, painter: &mut Painter) {
        let open = self.is_menu_open();
        if !self.core.is_enabled() || !(self.hovered.get() || open) {
            return;
        }
        let radius = Theme::with(|theme| theme.small_radius);
        let fill = ColorProvider::current().get(if open { ColorId::ROW_COMBO_BOX_OPEN } else { ColorId::ROW_COMBO_BOX_HOVERED });
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(radius, 0.0, theme_corners()),
            fill,
            0.0,
            Color::TRANSPARENT,
        );
    }

    // The chevron's colour and fade follow the state, set in layout().
    fn enabled_changed(&self) {
        self.core.request_layout();
        self.core.request_paint();
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.core.request_paint();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.core.request_paint();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.core.set_focus(FocusReason::Mouse);
        self.toggle_menu(false);
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        match event.key {
            keys::DOWN | keys::UP | keys::SPACE | keys::RETURN | keys::KEYPAD_ENTER => {
                self.toggle_menu(true);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::NO_MODIFIER;
    use crate::geometry::PointF;
    use crate::test_input::TestInput;
    use crate::window::Window;

    #[test]
    fn picks_from_its_menu() {
        let _event_loop = danphe_base::EventLoop::current().unwrap_or_else(|| danphe_base::EventLoop::new().unwrap());
        let combo = RowComboBox::new(&["Automatic", "Light", "Dark"]);
        assert_eq!(combo.current_index(), 0);
        let window = Window::new();
        window.resize(SizeF::new(240.0, 40.0));
        window.set_content_view(combo.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        let activated = Rc::new(Cell::new(-1));
        let into = activated.clone();
        combo.set_on_activated(move |index| into.set(index));
        TestInput::click(&window, PointF::new(30.0, 20.0), MouseButton::Left);
        assert!(combo.is_menu_open());
        assert!(combo.core().has_focus());
        TestInput::type_key(&window, keys::DOWN, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        assert_eq!(activated.get(), 1);
        assert_eq!(combo.current_text(), "Light");
        assert_eq!(combo.label().text(), "Light");
        combo.set_display_text(Some("Custom"));
        assert_eq!(combo.label().text(), "Custom");
        combo.set_items(&["Only"]);
        assert_eq!(combo.current_index(), 0);
    }

    #[test]
    fn sizes_and_overhangs_as_a_row() {
        let combo = RowComboBox::new(&["A"]);
        let theme = Theme::current();
        let label = combo.label.size_hint();
        assert_eq!(
            combo.size_hint().width,
            theme.large_spacing + label.width.ceil() + theme.small_spacing + CHEVRON + theme.medium_spacing
        );
        assert_eq!(combo.size_hint().height, 32.0);
        assert_eq!(combo.trailing_overhang(), (3.0 / 16.0 * 14.0 + 6.0f64).round());
        combo.set_item_list(vec![RowComboItem { text: "B".into(), icon: "folder".into() }]);
        assert!(combo.icon.core().is_visible());
    }
}
