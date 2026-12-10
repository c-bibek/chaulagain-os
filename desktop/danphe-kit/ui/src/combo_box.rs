// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A combo box: the current item in a field-like box with a chevron,
//! opening a drop-down menu of the items with the current one checked. An
//! editable box has a field to type into instead: the arrow opens the
//! list, typing completes the text from the items, Return takes an item
//! the text names (ignoring case) as the current one.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::event::{FocusReason, KeyEvent, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{RectF, SizeF};
use crate::icon::{Icon, ThemeIcon};
use crate::keys;
use crate::label::Label;
use crate::menu::Menu;
use crate::painter::{Painter, RoundedShape, theme_corners};
use crate::text::icu;
use crate::text_field::TextField;
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

// Three medium icons and a large spacing wide, as tall as a text field.
const MINIMUM_WIDTH: f64 = 3.0 * 32.0 + 12.0;
const HEIGHT: f64 = 35.0;
const CHEVRON: f64 = 16.0;
const ICON: f64 = 22.0;
// Half the small spacing between the box and its list.
const MENU_GAP: f64 = 3.0;

type Handler = RefCell<Option<Rc<dyn Fn()>>>;

fn call(handler: &Handler) {
    let handler = handler.borrow().clone();
    if let Some(handler) = handler {
        handler();
    }
}

// The part of an editable box over its arrow, above the field, that opens
// the list.
struct ArrowArea {
    core: ViewCore,
    combo: Weak<ComboBox>,
}

impl View for ArrowArea {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        let Some(combo) = self.combo.upgrade() else { return };
        if let Some(field) = combo.field() {
            field.core().set_focus(FocusReason::Mouse);
        }
        combo.pressed.set(true);
        combo.core.request_paint();
        combo.open_menu(false);
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        let Some(combo) = self.combo.upgrade() else { return };
        combo.pressed.set(false);
        combo.core.request_paint();
    }
}

pub struct ComboBox {
    core: ViewCore,
    this: RefCell<Weak<ComboBox>>,
    items: RefCell<Vec<String>>,
    current: Cell<i32>,
    label: Rc<Label>,
    chevron: Rc<Icon>,
    icon: Rc<ThemeIcon>,
    icons: RefCell<Vec<String>>,
    font_preview: Cell<bool>,
    menu: RefCell<Option<Menu>>,
    field: RefCell<Option<Rc<TextField>>>,
    arrow: RefCell<Option<Rc<ArrowArea>>>,
    allow_complete: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    on_activated: RefCell<Option<Rc<dyn Fn(i32)>>>,
    on_accepted: Handler,
    on_edit_text_changed: Handler,
    on_focus_lost: Handler,
}

impl ComboBox {
    pub fn new<S: AsRef<str>>(items: &[S]) -> Rc<ComboBox> {
        let label = Label::new("");
        label.set_vertically_centered(true);
        let chevron = Icon::new("chevron-down", CHEVRON);
        let icon = ThemeIcon::new("", ICON);
        icon.core().set_visible(false);
        let combo = new_view(|core| ComboBox {
            core,
            this: RefCell::new(Weak::new()),
            items: RefCell::new(Vec::new()),
            current: Cell::new(-1),
            label: label.clone(),
            chevron: chevron.clone(),
            icon: icon.clone(),
            icons: RefCell::new(Vec::new()),
            font_preview: Cell::new(false),
            menu: RefCell::new(None),
            field: RefCell::new(None),
            arrow: RefCell::new(None),
            allow_complete: Cell::new(true),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            on_activated: RefCell::new(None),
            on_accepted: RefCell::new(None),
            on_edit_text_changed: RefCell::new(None),
            on_focus_lost: RefCell::new(None),
        });
        *combo.this.borrow_mut() = Rc::downgrade(&combo);
        combo.core.add_child(label.as_view());
        combo.core.add_child(chevron.as_view());
        combo.core.add_child(icon.as_view());
        combo.set_items(items);
        combo
    }

    /// After the person picked an item.
    pub fn set_on_activated(&self, handler: impl Fn(i32) + 'static) {
        *self.on_activated.borrow_mut() = Some(Rc::new(handler));
    }

    /// Return or Enter in an editable box's field.
    pub fn set_on_accepted(&self, handler: impl Fn() + 'static) {
        *self.on_accepted.borrow_mut() = Some(Rc::new(handler));
    }

    /// The text of an editable box's field changed, from the person or code.
    pub fn set_on_edit_text_changed(&self, handler: impl Fn() + 'static) {
        *self.on_edit_text_changed.borrow_mut() = Some(Rc::new(handler));
    }

    /// An editable box's field lost the focus.
    pub fn set_on_focus_lost(&self, handler: impl Fn() + 'static) {
        *self.on_focus_lost.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_items<S: AsRef<str>>(&self, items: &[S]) {
        let items: Vec<String> = items.iter().map(|item| item.as_ref().to_owned()).collect();
        // An open list shows the old items, and its rows choose by their
        // index.
        if self.is_menu_open() && items != *self.items.borrow() {
            if let Some(menu) = self.menu.borrow().clone() {
                menu.close();
            }
        }
        let count = items.len() as i32;
        *self.items.borrow_mut() = items;
        self.current.set(if count == 0 { -1 } else { self.current.get().clamp(0, count - 1) });
        self.label.set_text(&self.current_text());
        self.update_icon();
        self.core.request_layout();
    }

    pub fn items(&self) -> Vec<String> {
        self.items.borrow().clone()
    }

    pub fn current_index(&self) -> i32 {
        self.current.get()
    }

    /// Tells no one. An editable box also takes -1, no item, and shows the
    /// current item's text in its field.
    pub fn set_current_index(&self, index: i32) {
        let editable = self.field.borrow().is_some();
        let lowest = if editable { -1 } else { 0 };
        if index < lowest || index >= self.items.borrow().len() as i32 || index == self.current.get() {
            return;
        }
        if editable {
            let text = if index >= 0 { self.items.borrow()[index as usize].clone() } else { String::new() };
            self.set_edit_text(&text);
        }
        self.current.set(index);
        self.label.set_text(&self.current_text());
        self.update_icon();
    }

    pub fn current_text(&self) -> String {
        let current = self.current.get();
        if current >= 0 { self.items.borrow().get(current as usize).cloned().unwrap_or_default() } else { String::new() }
    }

    /// Theme icon names (or paths) beside the items, in the box and the
    /// list; one for each item.
    pub fn set_item_icons<S: AsRef<str>>(&self, icons: &[S]) {
        *self.icons.borrow_mut() = icons.iter().map(|icon| icon.as_ref().to_owned()).collect();
        self.update_icon();
    }

    /// Each row of the list in the font family its text names.
    pub fn set_font_preview(&self, preview: bool) {
        self.font_preview.set(preview);
    }

    pub fn is_menu_open(&self) -> bool {
        self.menu.borrow().as_ref().is_some_and(Menu::is_open)
    }

    /// A field to type into in place of the current item.
    pub fn set_editable(&self, editable: bool) {
        if editable == self.is_editable() {
            return;
        }
        if editable {
            let field = TextField::new(&self.current_text());
            field.set_frame_visible(false);
            field.set_fades_when_disabled(false);
            let weak = self.this.borrow().clone();
            field.set_key_filter(move |event| {
                let Some(combo) = weak.upgrade() else { return false };
                // As a single-line field, it leaves these to the box, which
                // opens its list on them.
                if event.modifiers == NO_MODIFIER && matches!(event.key, keys::UP | keys::DOWN | keys::F4) {
                    combo.open_menu(true);
                    return true;
                }
                combo.allow_complete.set(event.key != keys::BACKSPACE && event.key != keys::DELETE);
                false
            });
            let weak = self.this.borrow().clone();
            field.set_on_focus_changed(move |focused| {
                let Some(combo) = weak.upgrade() else { return };
                combo.core.request_paint();
                if !focused {
                    call(&combo.on_focus_lost);
                }
            });
            let weak = self.this.borrow().clone();
            field.set_on_text_edited(move || {
                if let Some(combo) = weak.upgrade() {
                    combo.edited();
                }
            });
            let weak = self.this.borrow().clone();
            field.set_on_text_changed(move || {
                if let Some(combo) = weak.upgrade() {
                    call(&combo.on_edit_text_changed);
                }
            });
            let weak = self.this.borrow().clone();
            field.set_on_accepted(move || {
                if let Some(combo) = weak.upgrade() {
                    combo.accept();
                }
            });
            self.core.add_child(field.as_view());
            // Above the field.
            let arrow = new_view(|core| ArrowArea { core, combo: self.this.borrow().clone() });
            self.core.add_child(arrow.as_view());
            *self.field.borrow_mut() = Some(field);
            *self.arrow.borrow_mut() = Some(arrow);
        } else {
            if let Some(arrow) = self.arrow.borrow_mut().take() {
                self.core.take_child(&arrow.as_view());
            }
            if let Some(field) = self.field.borrow_mut().take() {
                self.core.take_child(&field.as_view());
            }
        }
        self.label.core().set_visible(!editable);
        self.core.request_layout();
        self.core.request_paint();
    }

    pub fn is_editable(&self) -> bool {
        self.field.borrow().is_some()
    }

    /// The field's text; empty unless editable.
    pub fn edit_text(&self) -> String {
        self.field().map(|field| field.text()).unwrap_or_default()
    }

    pub fn set_edit_text(&self, text: &str) {
        if let Some(field) = self.field() {
            field.set_text(text);
        }
    }

    /// The field while editable.
    pub fn field(&self) -> Option<Rc<TextField>> {
        self.field.borrow().clone()
    }

    /// The label showing the current item.
    pub fn label(&self) -> &Rc<Label> {
        &self.label
    }

    // The completion of a typed text: the shortest item it starts,
    // ignoring case, the first among equals, with the typed part kept as
    // typed.
    fn completed(&self, text: &str) -> String {
        let typed: Vec<u16> = text.encode_utf16().collect();
        let folded = icu::fold_case(&typed);
        let mut found: Option<Vec<u16>> = None;
        for item in self.items.borrow().iter() {
            let candidate: Vec<u16> = item.encode_utf16().collect();
            if candidate.len() < typed.len() || icu::fold_case(&candidate[..typed.len()]) != folded {
                continue;
            }
            if found.as_ref().is_none_or(|best| candidate.len() < best.len()) {
                found = Some(candidate);
            }
        }
        let Some(found) = found else { return text.to_owned() };
        let mut result = typed;
        result.extend_from_slice(&found[result.len()..]);
        String::from_utf16_lossy(&result)
    }

    fn find(&self, text: &str) -> i32 {
        let wanted = icu::fold_case(&text.encode_utf16().collect::<Vec<u16>>());
        self.items
            .borrow()
            .iter()
            .position(|item| icu::fold_case(&item.encode_utf16().collect::<Vec<u16>>()) == wanted)
            .map_or(-1, |index| index as i32)
    }

    fn edited(&self) {
        let Some(field) = self.field() else { return };
        let text = field.text();
        if !self.allow_complete.get() || text.is_empty() {
            return;
        }
        let completion = self.completed(&text);
        if completion.len() <= text.len() {
            return;
        }
        // The completed part selected, the cursor after what was typed.
        field.set_text(&completion);
        field.select(completion.len(), text.len());
    }

    fn accept(&self) {
        let Some(field) = self.field() else { return };
        let index = self.find(&field.text());
        if index >= 0 {
            self.set_current_index(index);
            // The text now that of the item, nothing selected.
            field.set_cursor_position(field.text().len());
        }
        call(&self.on_accepted);
    }

    fn update_icon(&self) {
        let current = self.current.get();
        let icon = if current >= 0 { self.icons.borrow().get(current as usize).cloned().unwrap_or_default() } else { String::new() };
        if icon.is_empty() == self.icon.core().is_visible() {
            self.core.request_layout();
        }
        self.icon.set_icon_name(&icon);
        self.icon.core().set_visible(!icon.is_empty());
    }

    fn open_menu(&self, from_keyboard: bool) {
        if self.is_menu_open() {
            if let Some(menu) = self.menu.borrow().clone() {
                menu.close();
            }
            return;
        }
        if self.items.borrow().is_empty() || self.core.window().is_none() {
            return;
        }
        let menu = Menu::new();
        menu.set_drop_down(true);
        let items = self.items.borrow().clone();
        let icons = self.icons.borrow().clone();
        for (i, item) in items.iter().enumerate() {
            let weak = self.this.borrow().clone();
            let index = menu.add_item(item, move || {
                let Some(combo) = weak.upgrade() else { return };
                combo.set_current_index(i as i32);
                let handler = combo.on_activated.borrow().clone();
                if let Some(handler) = handler {
                    handler(i as i32);
                }
            });
            menu.set_item_checked(index, i as i32 == self.current.get());
            if let Some(icon) = icons.get(i) {
                menu.set_item_icon(index, icon);
            }
            if self.font_preview.get() {
                menu.set_item_font_family(index, item);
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
        menu.popup_for(self, MENU_GAP, None, from_keyboard);
        self.core.request_paint();
    }
}

impl Drop for ComboBox {
    fn drop(&mut self) {
        if let Some(menu) = self.menu.borrow_mut().take() {
            menu.close();
        }
    }
}

impl View for ComboBox {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let (large, medium) = Theme::with(|theme| (theme.large_spacing, theme.medium_spacing));
        let mode = self.core.text_layout_mode();
        let mut widest: f64 = 0.0;
        for item in self.items.borrow().iter() {
            let measure = Label::new(item);
            measure.core().set_text_layout_mode(mode);
            widest = widest.max(measure.size_hint().width);
        }
        SizeF::new(MINIMUM_WIDTH.max(large + widest + medium + CHEVRON + large), HEIGHT)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    /// An editable box's field takes the focus.
    fn accepts_focus(&self) -> bool {
        self.field.borrow().is_none()
    }

    fn layout(&self) {
        let theme = Theme::current();
        let padding = theme.large_spacing;
        let bounds = self.core.local_rect();
        let enabled = self.core.is_enabled();
        // The indicator: CHEVRON high at a whole logical y.
        self.chevron.core().set_geometry(RectF::new(
            bounds.width - padding - CHEVRON,
            ((bounds.height - CHEVRON) / 2.0).round(),
            CHEVRON,
            CHEVRON,
        ));
        // The current item's icon, beside the text.
        let icon_space = if self.icon.core().is_visible() { ICON + theme.medium_spacing } else { 0.0 };
        self.icon.core().set_geometry(RectF::new(padding, (bounds.height - ICON) / 2.0, ICON, ICON));
        self.label.core().set_geometry(RectF::new(
            padding + icon_space,
            0.0,
            (bounds.width - 2.0 * padding - CHEVRON - theme.medium_spacing - icon_space).max(0.0),
            bounds.height,
        ));
        if let (Some(field), Some(arrow)) = (self.field(), self.arrow.borrow().clone()) {
            // The field fills the box inside its paddings, running under the
            // arrow; its own padding is 0 on the left and the small spacing
            // on the right.
            field.core().set_geometry(RectF::new(
                padding + icon_space,
                0.0,
                (bounds.width - 2.0 * padding - icon_space).max(0.0),
                bounds.height,
            ));
            field.set_text_margins(0.0, theme.small_spacing);
            field.set_text_color(Some(ColorRecipe::from(if enabled { theme.text } else { theme.disabled_text })));
            field.core().set_opacity(if enabled { 1.0 } else { 0.6 });
            let arrow_width = CHEVRON + 2.0 * padding;
            arrow.core().set_geometry(RectF::new(bounds.width - arrow_width, 0.0, arrow_width, bounds.height));
        }
        // Disabled, the text and the arrow grey; the label fades on its
        // own, the arrow as far.
        let ink = ColorRecipe::from(if enabled { theme.text } else { theme.disabled_text });
        self.label.set_color(Some(ink));
        self.chevron.set_color(Some(ink));
        self.chevron.core().set_opacity(if enabled { 1.0 } else { 0.6 });
        self.icon.core().set_opacity(if enabled { 1.0 } else { 0.6 });
    }

    fn paint(&self, painter: &mut Painter) {
        let radius = Theme::with(|theme| theme.small_radius);
        let colors = ColorProvider::current();
        let enabled = self.core.is_enabled();
        let field = self.field();
        // Pressed only, no hover colour; an editable box keeps its colour,
        // the field taking the presses.
        let background = colors.get(if enabled && field.is_none() && self.pressed.get() {
            ColorId::COMBO_BOX_BACKGROUND_PRESSED
        } else {
            ColorId::COMBO_BOX_BACKGROUND
        });
        let open = self.is_menu_open();
        let focused = match &field {
            Some(field) => field.core().has_focus(),
            None => self.core.has_focus(),
        };
        let border = if enabled && (focused || open) { colors.get(ColorId::COMBO_BOX_FOCUS_BORDER) } else { background };
        painter.draw_rounded_rect(
            self.core.local_rect(),
            RoundedShape::new(radius, 0.0, theme_corners()),
            background,
            1.0,
            border,
        );
    }

    fn enabled_changed(&self) {
        self.core.request_layout();
        self.core.request_paint();
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left || self.is_editable() {
            return;
        }
        self.pressed.set(true);
        self.core.request_paint();
        self.open_menu(false);
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        self.pressed.set(false);
        self.core.request_paint();
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        // An editable box's field types these; Return accepts its text.
        if event.modifiers != NO_MODIFIER || self.is_editable() {
            return false;
        }
        match event.key {
            // These open the menu rather than stepping the current item.
            keys::UP | keys::DOWN | keys::F4 | keys::SPACE | keys::RETURN | keys::KEYPAD_ENTER => {
                self.open_menu(true);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::CONTROL;
    use crate::geometry::{Color, PointF};
    use crate::layout::BoxLayout;
    use crate::switch::Switch;
    use crate::test_input::TestInput;
    use crate::view::LayoutHints;
    use crate::window::Window;

    fn hosted(combo: &Rc<ComboBox>, size: SizeF) -> Window {
        let column = BoxLayout::column();
        column.core().add_child(combo.as_view());
        let window = Window::new();
        window.resize(size);
        window.set_content_view(column.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        window
    }

    fn turn() {
        if let Some(event_loop) = danphe_base::EventLoop::current() {
            event_loop.turn(Some(std::time::Duration::from_millis(1)));
        }
    }

    fn event_loop() -> danphe_base::EventLoop {
        danphe_base::EventLoop::current().unwrap_or_else(|| danphe_base::EventLoop::new().unwrap())
    }

    // ControlsTest.ComboBoxMenuChecksTheCurrentItem
    #[test]
    fn menu_checks_the_current_item() {
        let _event_loop = event_loop();
        let combo = ComboBox::new(&["Small", "Medium", "Large"]);
        let window = hosted(&combo, SizeF::new(300.0, 120.0));
        combo.set_current_index(1);
        let activated = Rc::new(Cell::new(-1));
        let into = activated.clone();
        combo.set_on_activated(move |index| into.set(index));
        TestInput::click(&window, PointF::new(20.0, 15.0), MouseButton::Left);
        assert!(combo.is_menu_open());
        // The menu takes the keys and opens on the current item; one down is
        // the last.
        TestInput::type_key(&window, keys::DOWN, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        assert_eq!(combo.current_text(), "Large");
        assert_eq!(activated.get(), 2);
    }

    // ControlsTest.ComboBoxClosesItsListForNewItems
    #[test]
    fn closes_its_list_for_new_items() {
        let _event_loop = event_loop();
        let combo = ComboBox::new(&["One", "Two", "Three"]);
        let window = hosted(&combo, SizeF::new(300.0, 120.0));
        let activated = Rc::new(RefCell::new(Vec::new()));
        let into = activated.clone();
        combo.set_on_activated(move |index| into.borrow_mut().push(index));
        TestInput::click(&window, PointF::new(20.0, 15.0), MouseButton::Left);
        assert!(combo.is_menu_open());
        combo.set_items(&["One", "Two", "Three"]);
        assert!(combo.is_menu_open());
        combo.set_items(&["Only"]);
        assert!(!combo.is_menu_open());
        TestInput::type_key(&window, keys::END, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        for index in activated.borrow().iter() {
            assert!(*index < combo.items().len() as i32);
        }
    }

    // ControlsTest.ComboBoxFitsItsLongestItem
    #[test]
    fn fits_its_longest_item() {
        let items = ["Capture Selected Window", "Record Selected Portion", "Wi-Fi"];
        for hinted in [true, false] {
            for scale in [1.0, 1.5] {
                let combo = ComboBox::new(&items);
                let window = Window::new();
                window.set_hinted_text_layout(hinted);
                let column = BoxLayout::column();
                column.core().add_child(combo.as_view());
                window.resize(SizeF::new(500.0, 120.0));
                window.set_content_view(column.as_view());
                TestInput::set_scale(&window, scale);
                TestInput::configure(&window, 0, 0, TestInput::active_states());
                TestInput::layout(&window);
                let hint = combo.size_hint();
                combo.core().set_geometry(RectF::new(0.0, 0.0, hint.width, hint.height));
                combo.core().set_layout_hints(LayoutHints { preferred_width: hint.width, ..LayoutHints::default() });
                TestInput::layout(&window);
                let mut widest: f64 = 0.0;
                for i in 0..items.len() {
                    combo.set_current_index(i as i32);
                    widest = widest.max(combo.label().size_hint().width);
                }
                assert_eq!(widest, combo.label().core().geometry().width, "{scale} {hinted}");
            }
        }
    }

    // ControlsTest.EditableComboBoxCompletesAndAccepts
    #[test]
    fn editable_completes_and_accepts() {
        let _event_loop = event_loop();
        let combo = ComboBox::new(&["9:00 AM", "9:15 AM", "10:00 AM", "12:00 PM", "10:00 AM extra"]);
        let window = hosted(&combo, SizeF::new(300.0, 120.0));
        combo.set_editable(true);
        TestInput::layout(&window);
        assert!(combo.is_editable());
        assert!(!combo.accepts_focus());
        assert_eq!(combo.edit_text(), "9:00 AM");
        combo.set_current_index(-1);
        assert_eq!(combo.current_index(), -1);
        assert_eq!(combo.edit_text(), "");
        combo.set_current_index(0);
        let accepted = Rc::new(Cell::new(0));
        let text_changes = Rc::new(Cell::new(0));
        let (a, t) = (accepted.clone(), text_changes.clone());
        combo.set_on_accepted(move || a.set(a.get() + 1));
        combo.set_on_edit_text_changed(move || t.set(t.get() + 1));

        TestInput::click(&window, PointF::new(20.0, 15.0), MouseButton::Left);
        let field = combo.field().unwrap();
        assert!(field.core().has_focus());
        assert!(!combo.is_menu_open());
        TestInput::type_key(&window, keys::letter('a'), CONTROL, "");
        TestInput::type_text(&window, "1");
        assert_eq!(combo.edit_text(), "10:00 AM");
        assert_eq!(field.selected_text(), "0:00 AM");
        assert_eq!(field.cursor_position(), 1);
        TestInput::type_text(&window, "2");
        assert_eq!(combo.edit_text(), "12:00 PM");
        TestInput::type_key(&window, keys::BACKSPACE, NO_MODIFIER, "");
        assert_eq!(combo.edit_text(), "12");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        assert_eq!(accepted.get(), 1);
        assert_eq!(combo.current_index(), 0);
        assert!(!combo.is_menu_open());

        combo.set_edit_text("10:00 am");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        assert_eq!(accepted.get(), 2);
        assert_eq!(combo.current_index(), 2);
        assert_eq!(combo.edit_text(), "10:00 AM");
        assert!(text_changes.get() > 0);
    }

    // ControlsTest.EditableComboBoxOpensFromTheArrow
    #[test]
    fn editable_opens_from_the_arrow() {
        let _event_loop = event_loop();
        let column = BoxLayout::column();
        let combo = ComboBox::new(&["One", "Two", "Three"]);
        let other = Switch::new("");
        column.core().add_child(combo.as_view());
        column.core().add_child(other.as_view());
        combo.set_editable(true);
        let window = Window::new();
        window.resize(SizeF::new(300.0, 120.0));
        window.set_content_view(column.as_view());
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::layout(&window);
        TestInput::set_keyboard_focus(&window, true);
        let bounds = combo.core().geometry();
        let activated = Rc::new(Cell::new(-1));
        let into = activated.clone();
        combo.set_on_activated(move |index| into.set(index));
        let focus_lost = Rc::new(Cell::new(0));
        let lost = focus_lost.clone();
        combo.set_on_focus_lost(move || lost.set(lost.get() + 1));

        TestInput::click(&window, PointF::new(bounds.width - 20.0, 15.0), MouseButton::Left);
        assert!(combo.is_menu_open());
        let field = combo.field().unwrap();
        assert!(field.core().has_focus());
        TestInput::type_key(&window, keys::DOWN, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "\r");
        assert!(!combo.is_menu_open());
        // The closed list's window goes on the next loop turn.
        turn();
        assert_eq!(activated.get(), 1);
        assert_eq!(combo.edit_text(), "Two");

        TestInput::type_key(&window, keys::END, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::SPACE, NO_MODIFIER, " ");
        assert_eq!(combo.edit_text(), "Two ");
        assert!(!combo.is_menu_open());
        TestInput::type_key(&window, keys::F4, NO_MODIFIER, "");
        assert!(combo.is_menu_open());
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        assert!(!combo.is_menu_open());
        turn();
        TestInput::type_key(&window, keys::UP, NO_MODIFIER, "");
        assert!(combo.is_menu_open());
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        turn();

        // A click left of the arrow is the field's.
        TestInput::click(&window, PointF::new(bounds.width - 50.0, 15.0), MouseButton::Left);
        assert!(!combo.is_menu_open());
        assert!(field.core().has_focus());
        other.core().set_focus(FocusReason::Other);
        assert_eq!(focus_lost.get(), 1);
    }

    // ControlsTest.EditableComboBoxPlacesItsField
    #[test]
    fn editable_places_its_field() {
        let combo = ComboBox::new(&["12:00 AM"]);
        let window = hosted(&combo, SizeF::new(300.0, 120.0));
        combo.core().set_geometry(RectF::new(0.0, 0.0, 110.0, 35.0));
        combo.core().set_layout_hints(LayoutHints { preferred_width: 110.0, ..LayoutHints::default() });
        combo.set_editable(true);
        TestInput::layout(&window);
        assert_eq!(combo.field().unwrap().core().geometry(), RectF::new(12.0, 0.0, 86.0, 35.0));
    }

    // ControlsTest.ComboBoxChevronAndHover
    #[test]
    fn chevron_and_hover() {
        let _event_loop = event_loop();
        let combo = ComboBox::new(&["Never", "Every Day"]);
        let window = hosted(&combo, SizeF::new(300.0, 120.0));
        window.set_background_color(Some(Color::rgb(0xFFFFFF).into()));
        TestInput::layout(&window);
        let bounds = combo.core().geometry();
        assert_eq!(bounds.height, 35.0);
        let chevron = combo.core().children()[1].clone();
        assert_eq!(chevron.core().geometry(), RectF::new(bounds.width - 12.0 - 16.0, 10.0, 16.0, 16.0));
        let fill = || {
            let image = TestInput::grab(&window, 1.0);
            image.peek_pixels().unwrap().get_color(((bounds.x + 6.0) as i32, (bounds.y + 17.0) as i32))
        };
        let rest = fill();
        TestInput::move_pointer(&window, PointF::new(bounds.x + 20.0, bounds.y + 17.0));
        assert_eq!(fill(), rest);
        TestInput::press(&window, PointF::new(bounds.x + 20.0, bounds.y + 17.0), MouseButton::Left);
        assert_ne!(fill(), rest);
    }

    // ControlsTest.ComboBoxGreysItsTextWhenDisabled
    #[test]
    fn greys_its_text_when_disabled() {
        let combo = ComboBox::new(&["None"]);
        let window = hosted(&combo, SizeF::new(300.0, 120.0));
        let darkest = || {
            let image = TestInput::grab(&window, 1.0);
            let pixmap = image.peek_pixels().unwrap();
            let mut value = 255;
            let geometry = combo.core().geometry();
            for y in 0..geometry.height as i32 {
                for x in 0..(geometry.width as i32) / 2 {
                    value = value.min(i32::from(pixmap.get_color((x, y)).g()));
                }
            }
            value
        };
        let theme = Theme::current();
        // How much of a pixel the darkest stem covers depends on the font
        // installed; the disabled text is then that much of its colour at
        // 0.6 over the box.
        let enabled = f64::from(darkest());
        let background = f64::from(theme.alternate_background.g);
        let coverage = (background - enabled) / (background - f64::from(theme.text.g));
        assert!(coverage > 0.8, "{enabled}");
        combo.core().set_enabled(false);
        let expected = background - (background - f64::from(theme.disabled_text.g)) * 0.6 * coverage;
        assert!((f64::from(darkest()) - expected).abs() <= 6.0, "{} {expected}", darkest());
    }

    #[test]
    fn completion_folds_case_fully() {
        let combo = ComboBox::new(&["Straße", "Strand"]);
        assert_eq!(combo.completed("STRA"), "STRAße");
        assert_eq!(combo.completed("stran"), "strand");
        assert_eq!(combo.completed("x"), "x");
        assert_eq!(combo.find("STRASSE"), 0);
    }
}
