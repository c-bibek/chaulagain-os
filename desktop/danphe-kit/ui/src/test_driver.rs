// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Works a shown window as its user would, by the names of its views
//! ([`crate::view::ViewCore::name`], "<area>:<thing>"): clicks where a view
//! shows, types, and reads what the views show, through [`TestInput`], the
//! compositor's side it stands on. Every action lays the window out before
//! and after, as frames do between a person's inputs.
//!
//! A call that needs a view or a menu item and cannot find or reach it
//! hands a message naming it to the failure handler and returns a neutral
//! value: none, false, an empty string or rect. Questions about state
//! ([`TestDriver::shows`], [`TestDriver::find_all`],
//! [`TestDriver::wait_for`]) only answer.

use std::rc::Rc;
use std::time::{Duration, Instant};

use danphe_base::EventLoop;

use crate::animation;
use crate::check_box::CheckBox;
use crate::drag::{COPY_ACTION, DropOffer, MOVE_ACTION, NO_ACTION};
use crate::event::{KeyEvent, Modifiers, MouseButton, ScrollEvent};
use crate::geometry::{PointF, RectF};
use crate::label::Label;
use crate::search_field::SearchField;
use crate::segmented_control::SegmentedControl;
use crate::slider::Slider;
use crate::switch::Switch;
use crate::test_input::TestInput;
use crate::text_area::TextArea;
use crate::text_field::TextField;
use crate::view::{View, downcast};
use crate::window::Window;

fn collect(view: &Rc<dyn View>, name: &str, found: &mut Vec<Rc<dyn View>>) {
    if view.core().name() == name {
        found.push(view.clone());
    }
    for child in view.core().children() {
        collect(&child, name, found);
    }
}

fn window_rect(view: &Rc<dyn View>) -> RectF {
    let top_left = view.core().map_to_window(PointF::default());
    let size = view.core().geometry().size();
    RectF::new(top_left.x, top_left.y, size.width, size.height)
}

fn intersected(a: RectF, b: RectF) -> RectF {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = a.right().min(b.right());
    let bottom = a.bottom().min(b.bottom());
    if right <= left || bottom <= top {
        return RectF::default();
    }
    RectF::new(left, top, right - left, bottom - top)
}

/// The text a view shows of its own: a label's, a text field's, a text
/// area's or a toggle's.
fn own_text(view: &Rc<dyn View>) -> Option<String> {
    if let Some(label) = downcast::<Label>(view) {
        return Some(label.text());
    }
    if let Some(field) = downcast::<TextField>(view) {
        return Some(field.text());
    }
    if let Some(field) = downcast::<SearchField>(view) {
        return Some(field.text());
    }
    if let Some(area) = downcast::<TextArea>(view) {
        return Some(area.text());
    }
    if let Some(toggle) = downcast::<Switch>(view) {
        return Some(toggle.text());
    }
    if let Some(toggle) = downcast::<CheckBox>(view) {
        return Some(toggle.text());
    }
    None
}

fn collect_texts(view: &Rc<dyn View>, texts: &mut Vec<String>) {
    for child in view.core().children() {
        match own_text(&child) {
            Some(text) => texts.push(text),
            None => collect_texts(&child, texts),
        }
    }
}

fn is_visible_in_window(view: &Rc<dyn View>) -> bool {
    let mut current = Some(view.clone());
    while let Some(view) = current {
        if !view.core().is_visible() {
            return false;
        }
        current = view.core().parent();
    }
    true
}

fn is_within(view: &Rc<dyn View>, ancestor: &Rc<dyn View>) -> bool {
    ancestor.core().contains(view)
}

fn collect_shown_texts(view: &Rc<dyn View>, texts: &mut Vec<String>) {
    for child in view.core().children() {
        if !child.core().is_visible() {
            continue;
        }
        match own_text(&child) {
            Some(text) => texts.push(text),
            None => collect_shown_texts(&child, texts),
        }
    }
}

fn holds_shown_text(view: &Rc<dyn View>, text: &str) -> bool {
    if !view.core().is_visible() {
        return false;
    }
    if let Some(own) = own_text(view) {
        return own == text;
    }
    view.core().children().iter().any(|child| holds_shown_text(child, text))
}

// The view itself when it is a T, else the one T inside it.
fn one_inside<T: View>(view: &Rc<dyn View>) -> Option<Rc<T>> {
    if let Some(typed) = downcast::<T>(view) {
        return Some(typed);
    }
    let mut found = None;
    for child in view.core().children() {
        if let Some(inner) = one_inside::<T>(&child) {
            if found.is_some() {
                return None;
            }
            found = Some(inner);
        }
    }
    found
}

// What shows of the view in its window, its clipping ancestors cut off.
fn shown_rect(view: &Rc<dyn View>) -> RectF {
    let mut visible = window_rect(view);
    if let Some(window) = view.core().window() {
        visible = intersected(visible, RectF::from_size(window.size()));
    }
    let mut current = view.core().parent();
    while let Some(ancestor) = current {
        if ancestor.core().clips_children() {
            visible = intersected(visible, window_rect(&ancestor));
        }
        current = ancestor.core().parent();
    }
    visible
}

fn labels_with_text(view: &Rc<dyn View>, text: &str, found: &mut Vec<Rc<Label>>) {
    if !view.core().is_visible() {
        return;
    }
    if let Some(label) = downcast::<Label>(view) {
        if label.text() == text {
            found.push(label);
        }
    }
    for child in view.core().children() {
        labels_with_text(&child, text, found);
    }
}

// Hands each read its data later on the loop, as a pipe from the source
// does.
struct DataOffer {
    data: Vec<(String, Vec<u8>)>,
    mime_types: Vec<String>,
}

impl DropOffer for DataOffer {
    fn mime_types(&self) -> &[String] {
        &self.mime_types
    }

    fn source_actions(&self) -> u32 {
        COPY_ACTION | MOVE_ACTION
    }

    fn read(&self, mime_type: &str, done: Box<dyn FnOnce(Vec<u8>)>) {
        let bytes = self.data.iter().filter(|(kind, _)| kind == mime_type).map(|(_, bytes)| bytes.clone()).last();
        let bytes = bytes.unwrap_or_default();
        danphe_base::event_loop::post(move || done(bytes));
    }
}

fn centre(rect: RectF) -> PointF {
    PointF::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
}

/// Works one window; see the module's documentation.
pub struct TestDriver {
    window: Window,
    on_failure: Rc<dyn Fn(&str)>,
}

impl TestDriver {
    pub fn new(window: &Window, on_failure: impl Fn(&str) + 'static) -> TestDriver {
        TestDriver { window: window.clone(), on_failure: Rc::new(on_failure) }
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    /// As a frame does: the animations ticked and the window laid out,
    /// nothing painted.
    pub fn layout(&self) {
        Self::prepare_frame(&self.window);
    }

    fn prepare_frame(window: &Window) {
        animation::run_frame(window, animation::monotonic_ns());
        TestInput::layout(window);
    }

    fn fail(&self, message: &str) {
        (self.on_failure)(message);
    }

    fn named(&self, name: &str) -> Vec<Rc<dyn View>> {
        let mut found = Vec::new();
        if let Some(content) = self.window.content_view() {
            collect(&content, name, &mut found);
        }
        if let Some(overlay) = self.window.inner().overlay_view() {
            collect(&overlay, name, &mut found);
        }
        found
    }

    fn find_one(&self, name: &str) -> Option<Rc<dyn View>> {
        let found = self.named(name);
        match found.len() {
            0 => {
                self.fail(&format!("no view named \"{name}\""));
                None
            }
            1 => found.into_iter().next(),
            count => {
                self.fail(&format!("{count} views named \"{name}\""));
                None
            }
        }
    }

    /// The one view of the name in the window's content and overlay.
    pub fn find(&self, name: &str) -> Option<Rc<dyn View>> {
        self.find_one(name)
    }

    /// The one view of the name, as its type.
    pub fn find_as<T: View>(&self, name: &str) -> Option<Rc<T>> {
        let view = self.find_one(name)?;
        let typed = downcast::<T>(&view);
        if typed.is_none() {
            self.fail(&format!("\"{name}\" is not a view of the type asked for"));
        }
        typed
    }

    /// Every view of the name, hidden ones included, in tree order.
    pub fn find_all(&self, name: &str) -> Vec<Rc<dyn View>> {
        self.named(name)
    }

    /// Every view of the name and type, hidden ones included, in tree
    /// order.
    pub fn find_all_as<T: View>(&self, name: &str) -> Vec<Rc<T>> {
        self.named(name).iter().filter_map(downcast::<T>).collect()
    }

    /// The view is there, visible, and so is every view above it.
    pub fn shows(&self, name: &str) -> bool {
        let found = self.named(name);
        found.len() == 1 && is_visible_in_window(&found[0])
    }

    /// In window coordinates.
    pub fn frame(&self, name: &str) -> RectF {
        self.layout();
        self.find_one(name).map_or_else(RectF::default, |view| window_rect(&view))
    }

    /// A label's, text field's, text area's or toggle's text; for another
    /// view, the text of the one such view inside it, as a button's label.
    pub fn text(&self, name: &str) -> String {
        let Some(view) = self.find_one(name) else { return String::new() };
        if let Some(text) = own_text(&view) {
            return text;
        }
        let mut texts = Vec::new();
        collect_texts(&view, &mut texts);
        if texts.len() != 1 {
            self.fail(&format!("\"{name}\" holds {} views with text, not one", texts.len()));
            return String::new();
        }
        texts.remove(0)
    }

    pub fn has_focus(&self, name: &str) -> bool {
        let Some(view) = self.find_one(name) else { return false };
        // A search field's focus is its field's.
        if let Some(search) = downcast::<SearchField>(&view) {
            return search.has_focus();
        }
        view.core().has_focus()
    }

    /// How many views of the name show, as [`TestDriver::shows`] asks of
    /// one.
    pub fn count_shown(&self, name: &str) -> usize {
        self.named(name).iter().filter(|view| is_visible_in_window(view)).count()
    }

    /// The texts of the shown labels, text fields, text areas and toggles
    /// inside the view, or its own, in tree order; none while it is hidden.
    pub fn texts(&self, name: &str) -> Vec<String> {
        let Some(view) = self.find_one(name) else { return Vec::new() };
        if !is_visible_in_window(&view) {
            return Vec::new();
        }
        if let Some(text) = own_text(&view) {
            return vec![text];
        }
        let mut texts = Vec::new();
        collect_shown_texts(&view, &mut texts);
        texts
    }

    /// A shown label, text field, text area or toggle of the window reads
    /// the text.
    pub fn shows_text(&self, text: &str) -> bool {
        if self.window.content_view().is_some_and(|content| holds_shown_text(&content, text)) {
            return true;
        }
        self.window.inner().overlay_view().is_some_and(|overlay| holds_shown_text(&overlay, text))
    }

    // The one shown view of the name and where a click on it lands.
    fn reach(&self, name: &str) -> Option<(Rc<dyn View>, PointF)> {
        self.layout();
        let found = self.named(name);
        if found.is_empty() {
            self.fail(&format!("no view named \"{name}\""));
            return None;
        }
        let shown: Vec<Rc<dyn View>> = found.into_iter().filter(is_visible_in_window).collect();
        if shown.is_empty() {
            self.fail(&format!("\"{name}\" is hidden"));
            return None;
        }
        if shown.len() > 1 {
            self.fail(&format!("{} shown views named \"{name}\"", shown.len()));
            return None;
        }
        let view = shown[0].clone();
        let visible = shown_rect(&view);
        if visible.width <= 0.0 || visible.height <= 0.0 {
            self.fail(&format!("\"{name}\" shows nowhere in the window"));
            return None;
        }
        let point = centre(visible);
        if let Some(hit) = self.window.view_at(point, true) {
            if !is_within(&hit, &view) && !is_within(&view, &hit) {
                self.fail(&format!("\"{name}\" is covered by \"{}\" at its middle", hit.core().name()));
                return None;
            }
        }
        Some((view, point))
    }

    /// A click at the middle of what shows of the one view of the name that
    /// shows, which must take the pointer there itself or through a view
    /// inside or around it.
    pub fn click(&self, name: &str, button: MouseButton) -> bool {
        let Some((_, point)) = self.reach(name) else { return false };
        TestInput::click(&self.window, point, button);
        self.layout();
        true
    }

    pub fn focus(&self, name: &str) -> bool {
        self.layout();
        let Some(view) = self.find_one(name) else { return false };
        // A search field takes the focus in its field.
        let target = match downcast::<SearchField>(&view) {
            Some(search) => search.field().clone() as Rc<dyn View>,
            None => view,
        };
        if !target.accepts_focus() || !is_visible_in_window(&target) {
            self.fail(&format!("\"{name}\" does not take the focus"));
            return false;
        }
        target.core().set_focus(crate::event::FocusReason::Other);
        self.layout();
        true
    }

    /// A wheel or touchpad scroll over the middle of what shows of the
    /// view, reached as for a click.
    pub fn scroll(&self, name: &str, event: ScrollEvent) -> bool {
        let Some((_, point)) = self.reach(name) else { return false };
        TestInput::scroll(&self.window, point, event);
        self.layout();
        true
    }

    /// Another client's drag of the data, by MIME type, over the middle of
    /// what shows of the view, reached as for a click: it rests there until
    /// the loop has answered what the window read of the data on its entry,
    /// then is let go. The dropped data is read on the next pass of the
    /// loop; something under the pointer must take the drop.
    pub fn drop<D: AsRef<[u8]>>(&self, name: &str, data: &[(&str, D)]) -> bool {
        let Some((_, point)) = self.reach(name) else { return false };
        let data: Vec<(String, Vec<u8>)> =
            data.iter().map(|(kind, bytes)| ((*kind).to_owned(), bytes.as_ref().to_vec())).collect();
        let mime_types = data.iter().map(|(kind, _)| kind.clone()).collect();
        let offer: Rc<dyn DropOffer> = Rc::new(DataOffer { data, mime_types });
        TestInput::drag_enter(&self.window, point, offer);
        // What the entry read arrives before the pointer moves on.
        if let Some(event_loop) = EventLoop::current() {
            event_loop.turn(Some(Duration::ZERO));
        }
        TestInput::drag_move(&self.window, point);
        let action = TestInput::drop(&self.window);
        self.layout();
        if action == NO_ACTION {
            self.fail(&format!("nothing at the middle of \"{name}\" takes the drop"));
            return false;
        }
        true
    }

    /// A click on the middle of a segment of the segmented control, the
    /// view named or the one inside it, reached as for a click.
    pub fn choose_segment(&self, name: &str, index: usize) -> bool {
        let Some((view, _)) = self.reach(name) else { return false };
        let Some(control) = one_inside::<SegmentedControl>(&view) else {
            self.fail(&format!("\"{name}\" holds no one segmented control"));
            return false;
        };
        if index >= control.count() {
            self.fail(&format!("\"{name}\" has no segment {index}"));
            return false;
        }
        // The segments share what the padding leaves.
        let rect = window_rect(&(control.clone() as Rc<dyn View>));
        let padding = control.padding();
        let width = (rect.width - 2.0 * padding) / control.count() as f64;
        let point = PointF::new(rect.x + padding + width * (index as f64 + 0.5), rect.y + rect.height / 2.0);
        TestInput::click(&self.window, point, MouseButton::Left);
        self.layout();
        true
    }

    /// A press on the slider's track at one fraction of the handle's
    /// travel, a move to another and the release there; the slider is the
    /// view named or the one inside it, reached as for a click.
    pub fn drag_slider(&self, name: &str, from: f64, to: f64) -> bool {
        let Some((view, _)) = self.reach(name) else { return false };
        let Some(slider) = one_inside::<Slider>(&view) else {
            self.fail(&format!("\"{name}\" holds no one slider"));
            return false;
        };
        // The handle's centre travels the track.
        let handle = slider.handle_rect();
        let rect = window_rect(&(slider.clone() as Rc<dyn View>));
        let travel = (rect.width - handle.width).max(0.0);
        let at = |fraction: f64| {
            PointF::new(rect.x + handle.width / 2.0 + travel * fraction, rect.y + handle.y + handle.height / 2.0)
        };
        TestInput::press(&self.window, at(from), MouseButton::Left);
        self.layout();
        TestInput::move_pointer(&self.window, at(to));
        self.layout();
        TestInput::release(&self.window, at(to), MouseButton::Left);
        self.layout();
        true
    }

    /// A click on the row with the text of the menu or drop-down open over
    /// the window, which must show it; a disabled row does nothing.
    pub fn choose_popup_item(&self, item: &str) -> bool {
        self.layout();
        let popup = Window::all_windows().into_iter().rev().find(|window| {
            window.is_popup() && window.parent_window().is_some_and(|parent| parent.same(&self.window)) && window.is_open()
        });
        let content = popup.as_ref().and_then(Window::content_view);
        let (Some(popup), Some(content)) = (popup, content) else {
            self.fail(&format!("no menu open over the window for \"{item}\""));
            return false;
        };
        Self::prepare_frame(&popup);
        let mut found = Vec::new();
        labels_with_text(&content, item, &mut found);
        let Some(label) = found.into_iter().next() else {
            self.fail(&format!("no row \"{item}\" in the open menu"));
            return false;
        };
        let visible = shown_rect(&(label as Rc<dyn View>));
        if visible.width <= 0.0 || visible.height <= 0.0 {
            self.fail(&format!("the row \"{item}\" shows nowhere in the open menu"));
            return false;
        }
        // The menu may go with the click.
        TestInput::click(&popup, centre(visible), MouseButton::Left);
        self.layout();
        true
    }

    /// The newest shown window kept over this one, such as a dialog; none
    /// while there is none. A driver of its own works it.
    pub fn dialog(&self) -> Option<Window> {
        Window::all_windows().into_iter().rev().find(|window| {
            !window.same(&self.window)
                && window.transient_parent().is_some_and(|parent| parent.same(&self.window))
                && window.is_open()
        })
    }

    /// A left click at the middle of the one shown label of the window that
    /// reads the text, for a button whose view has no name, reached as for
    /// a click.
    pub fn click_text(&self, text: &str) -> bool {
        self.layout();
        let mut found = Vec::new();
        if let Some(content) = self.window.content_view() {
            labels_with_text(&content, text, &mut found);
        }
        if let Some(overlay) = self.window.inner().overlay_view() {
            labels_with_text(&overlay, text, &mut found);
        }
        if found.len() != 1 {
            self.fail(&format!("{} labels show \"{text}\", not one", found.len()));
            return false;
        }
        let label: Rc<dyn View> = found.remove(0);
        let visible = shown_rect(&label);
        if visible.width <= 0.0 || visible.height <= 0.0 {
            self.fail(&format!("\"{text}\" shows nowhere in the window"));
            return false;
        }
        let point = centre(visible);
        if let Some(hit) = self.window.view_at(point, true) {
            if !is_within(&hit, &label) && !is_within(&label, &hit) {
                self.fail(&format!("\"{text}\" is covered by \"{}\" at its middle", hit.core().name()));
                return false;
            }
        }
        TestInput::click(&self.window, point, MouseButton::Left);
        self.layout();
        true
    }

    /// The window's keyboard focus.
    pub fn set_keyboard_focus(&self, focused: bool) {
        self.layout();
        TestInput::set_keyboard_focus(&self.window, focused);
        self.layout();
    }

    /// The compositor activating the window, or no longer.
    pub fn set_active(&self, active: bool) {
        self.layout();
        let mut states = self.window.states();
        states.activated = active;
        let size = self.window.size();
        TestInput::configure(&self.window, size.width as i32, size.height as i32, states);
        self.layout();
    }

    pub fn press_key(&self, event: KeyEvent) {
        self.layout();
        TestInput::press_key(&self.window, event);
        self.layout();
    }

    pub fn release_key(&self, event: KeyEvent) {
        self.layout();
        TestInput::release_key(&self.window, event);
        self.layout();
    }

    /// A press and a release.
    pub fn type_key(&self, key: u32, modifiers: Modifiers, text: &str) {
        self.layout();
        TestInput::type_key(&self.window, key, modifiers, text);
        self.layout();
    }

    /// Each character as a key that produces it.
    pub fn type_text(&self, text: &str) {
        self.layout();
        TestInput::type_text(&self.window, text);
        self.layout();
    }

    /// As the menu bar chooses an item of a menu of the window's main menu,
    /// both by their text: the menu's about-to-show handler runs first, and
    /// the item must be shown and enabled.
    pub fn choose_menu_item(&self, menu: &str, item: &str) -> bool {
        self.layout();
        let Some(main_menu) = self.window.main_menu() else {
            self.fail(&format!("no main menu for \"{menu}\""));
            return false;
        };
        let submenu = main_menu
            .0
            .items
            .borrow()
            .iter()
            .filter(|entry| entry.visible && entry.text == menu)
            .filter_map(|entry| entry.submenu.clone())
            .last();
        let Some(submenu) = submenu else {
            self.fail(&format!("no menu \"{menu}\" in the main menu"));
            return false;
        };
        submenu.run_about_to_show();
        let chosen = submenu.0.items.borrow().iter().filter(|entry| !entry.separator && entry.text == item).last().cloned();
        let Some(chosen) = chosen.filter(|chosen| chosen.visible) else {
            self.fail(&format!("no item \"{item}\" in the menu \"{menu}\""));
            return false;
        };
        let Some(action) = chosen.action.clone().filter(|_| chosen.enabled) else {
            self.fail(&format!("\"{menu}\" > \"{item}\" is disabled"));
            return false;
        };
        // The action may change or drop the menu.
        action();
        self.layout();
        true
    }

    /// Runs the thread's loop until the condition holds or the time is up.
    pub fn wait_for(condition: impl Fn() -> bool, timeout: Duration) -> bool {
        if condition() {
            return true;
        }
        let Some(event_loop) = EventLoop::current() else { return false };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
            if condition() {
                return true;
            }
        }
        condition()
    }

    /// As [`TestDriver::wait_for`], for three seconds.
    pub fn wait(condition: impl Fn() -> bool) -> bool {
        Self::wait_for(condition, Duration::from_millis(3000))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;
    use crate::button::Button;
    use crate::dialog_window::DialogWindow;
    use crate::drag::DragEvent;
    use crate::event::NO_MODIFIER;
    use crate::geometry::SizeF;
    use crate::keys;
    use crate::layout::BoxLayout;
    use crate::menu::Menu;
    use crate::view::{ViewCore, ViewRc, new_view};

    /// A view of a fixed size.
    struct Box_ {
        core: ViewCore,
        size: SizeF,
        takes_pointer: bool,
    }

    impl View for Box_ {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            self.size
        }
        fn accepts_pointer(&self) -> bool {
            self.takes_pointer
        }
    }

    fn boxed(width: f64, height: f64) -> Rc<Box_> {
        new_view(|core| Box_ { core, size: SizeF::new(width, height), takes_pointer: false })
    }

    /// Takes every press over it, and counts wheel turns.
    struct Well {
        core: ViewCore,
        turns: Cell<i32>,
        presses: Cell<i32>,
        button: Cell<MouseButton>,
        dropped: Rc<RefCell<Vec<String>>>,
    }

    impl View for Well {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            SizeF::new(100.0, 40.0)
        }
        fn accepts_pointer(&self) -> bool {
            true
        }
        fn scroll(&self, event: &ScrollEvent) -> bool {
            self.turns.set(self.turns.get() + event.value120_y);
            true
        }
        fn pointer_press(&self, event: &crate::event::PointerEvent) {
            self.presses.set(self.presses.get() + 1);
            self.button.set(event.button);
        }
        // Takes plain text dropped on it.
        fn can_drop(&self, offer: &dyn DropOffer) -> bool {
            offer.has_mime_type("text/plain")
        }
        fn drag_update(&self, _event: &DragEvent) -> u32 {
            COPY_ACTION
        }
        fn drop(&self, event: &DragEvent) -> u32 {
            let dropped = self.dropped.clone();
            if let Some(offer) = &event.offer {
                offer.read(
                    "text/plain",
                    Box::new(move |data| dropped.borrow_mut().push(String::from_utf8_lossy(&data).into_owned())),
                );
            }
            COPY_ACTION
        }
    }

    fn well() -> Rc<Well> {
        new_view(|core| Well {
            core,
            turns: Cell::new(0),
            presses: Cell::new(0),
            button: Cell::new(MouseButton::Left),
            dropped: Rc::new(RefCell::new(Vec::new())),
        })
    }

    /// Reads plain text when a drag enters, as a window does to tell
    /// whether it takes it, and takes the drop only once the text came.
    struct Tray {
        core: ViewCore,
        entered: Rc<RefCell<String>>,
        dropped: RefCell<String>,
    }

    impl View for Tray {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn size_hint(&self) -> SizeF {
            SizeF::new(100.0, 40.0)
        }
        fn accepts_pointer(&self) -> bool {
            true
        }
        fn can_drop(&self, offer: &dyn DropOffer) -> bool {
            offer.has_mime_type("text/plain")
        }
        fn drag_enter(&self, event: &DragEvent) {
            let entered = self.entered.clone();
            if let Some(offer) = &event.offer {
                offer.read("text/plain", Box::new(move |data| *entered.borrow_mut() = String::from_utf8_lossy(&data).into_owned()));
            }
        }
        fn drag_update(&self, _event: &DragEvent) -> u32 {
            if self.entered.borrow().is_empty() { NO_ACTION } else { COPY_ACTION }
        }
        fn drop(&self, _event: &DragEvent) -> u32 {
            if self.entered.borrow().is_empty() {
                return NO_ACTION;
            }
            *self.dropped.borrow_mut() = self.entered.borrow().clone();
            COPY_ACTION
        }
    }

    struct Fixture {
        failures: Rc<RefCell<Vec<String>>>,
        window: Window,
        driver: TestDriver,
        content: Rc<BoxLayout>,
        ok: Rc<Button>,
        status: Rc<Label>,
        clip: Rc<Box_>,
        ok_clicks: Rc<Cell<i32>>,
        hidden_clicks: Rc<Cell<i32>>,
        partly_clicks: Rc<Cell<i32>>,
    }

    impl Fixture {
        fn new() -> Fixture {
            let content = BoxLayout::column();
            content.set_spacing(10.0);
            let ok = Button::new("OK");
            ok.core().set_name("form:ok");
            let ok_clicks = Rc::new(Cell::new(0));
            let count = ok_clicks.clone();
            ok.set_on_clicked(move || count.set(count.get() + 1));
            content.core().add_child(ok.as_view());
            let status = Label::new("Ready");
            status.core().set_name("form:status");
            content.core().add_child(status.as_view());
            let field = TextField::new("");
            field.core().set_name("form:name");
            content.core().add_child(field.as_view());
            let hidden = Button::new("Hidden");
            hidden.core().set_name("form:hidden");
            let hidden_clicks = Rc::new(Cell::new(0));
            let count = hidden_clicks.clone();
            hidden.set_on_clicked(move || count.set(count.get() + 1));
            content.core().add_child(hidden.as_view());
            hidden.core().set_visible(false);
            let folded = boxed(50.0, 20.0);
            folded.core().set_name("form:folded");
            content.core().add_child(folded.as_view());
            folded.core().set_visible(false);
            let inner = Button::new("Inner");
            inner.core().set_name("form:inner");
            folded.core().add_child(inner.as_view());
            for text in ["One", "Two"] {
                let twin = Label::new(text);
                twin.core().set_name("form:twin");
                content.core().add_child(twin.as_view());
            }

            // A strip that shows only its first 50 points of what it holds.
            let clip = boxed(50.0, 20.0);
            clip.core().set_clips_children(true);
            content.core().add_child(clip.as_view());
            let partly = Button::new("Partly");
            partly.core().set_name("strip:partly");
            let partly_clicks = Rc::new(Cell::new(0));
            let count = partly_clicks.clone();
            partly.set_on_clicked(move || count.set(count.get() + 1));
            clip.core().add_child(partly.as_view());
            let outside = Button::new("Outside");
            outside.core().set_name("strip:outside");
            clip.core().add_child(outside.as_view());

            let window = Window::new();
            window.resize(SizeF::new(200.0, 400.0));
            window.set_content_view(content.as_view());
            TestInput::configure(&window, 0, 0, TestInput::active_states());
            TestInput::layout(&window);
            partly.core().set_geometry(RectF::new(30.0, 0.0, 100.0, 20.0));
            outside.core().set_geometry(RectF::new(60.0, 0.0, 40.0, 20.0));

            let failures = Rc::new(RefCell::new(Vec::new()));
            let into = failures.clone();
            let driver = TestDriver::new(&window, move |message| into.borrow_mut().push(message.to_owned()));
            Fixture { failures, window, driver, content, ok, status, clip, ok_clicks, hidden_clicks, partly_clicks }
        }

        fn failed(&self, part: &str) -> bool {
            self.failures.borrow().iter().any(|failure| failure.contains(part))
        }

        fn no_failures(&self) -> bool {
            self.failures.borrow().is_empty()
        }
    }

    // TestDriverTest.FindsViewsByName
    #[test]
    fn finds_views_by_name() {
        let f = Fixture::new();
        assert!(Rc::ptr_eq(&f.driver.find("form:ok").unwrap(), &f.ok.as_view()));
        assert!(Rc::ptr_eq(&f.driver.find_as::<Label>("form:status").unwrap(), &f.status));
        assert_eq!(f.driver.find_all_as::<Label>("form:twin").len(), 2);
        assert_eq!(f.driver.find_all("form:missing").len(), 0);
        assert!(f.no_failures());

        // Each miss names the view.
        assert!(f.driver.find("form:missing").is_none());
        assert!(f.failed("no view named \"form:missing\""));
        assert!(f.driver.find("form:twin").is_none());
        assert!(f.failed("2 views named \"form:twin\""));
        assert!(f.driver.find_as::<Label>("form:ok").is_none());
        assert!(f.failed("\"form:ok\" is not a view of the type asked for"));
    }

    // TestDriverTest.FindsViewsOverTheContent
    #[test]
    fn finds_views_over_the_content() {
        let f = Fixture::new();
        let sheet = new_view(|core| Box_ { core, size: SizeF::new(10.0, 10.0), takes_pointer: true });
        sheet.core().set_name("overlay:sheet");
        f.window.overlay().core().add_child(sheet.as_view());
        assert!(Rc::ptr_eq(&f.driver.find("overlay:sheet").unwrap(), &sheet.as_view()));

        // The sheet takes the press: the click does not happen.
        assert!(!f.driver.click("form:ok", MouseButton::Left));
        assert!(f.failed("\"form:ok\" is covered by \"overlay:sheet\""));
        assert_eq!(f.ok_clicks.get(), 0);
    }

    // TestDriverTest.Clicks
    #[test]
    fn clicks() {
        let f = Fixture::new();
        assert!(f.driver.click("form:ok", MouseButton::Left));
        assert_eq!(f.ok_clicks.get(), 1);
        // Right after the first, as a person clicking again.
        assert!(f.driver.click("form:ok", MouseButton::Left));
        assert_eq!(f.ok_clicks.get(), 2);
        assert!(f.no_failures());

        assert!(!f.driver.click("form:hidden", MouseButton::Left));
        assert!(f.failed("\"form:hidden\" is hidden"));
        assert_eq!(f.hidden_clicks.get(), 0);
        assert!(!f.driver.click("form:inner", MouseButton::Left));
        assert!(f.failed("\"form:inner\" is hidden"));
        assert!(!f.driver.click("form:missing", MouseButton::Left));
        assert!(f.failed("no view named \"form:missing\""));
    }

    // TestDriverTest.ClicksWhatShowsOfAView
    #[test]
    fn clicks_what_shows_of_a_view() {
        let f = Fixture::new();
        assert!(f.driver.click("strip:partly", MouseButton::Left));
        assert_eq!(f.partly_clicks.get(), 1);
        assert!(f.no_failures());

        assert!(!f.driver.click("strip:outside", MouseButton::Left));
        assert!(f.failed("\"strip:outside\" shows nowhere in the window"));
    }

    // TestDriverTest.ShowsAndFrames
    #[test]
    fn shows_and_frames() {
        let f = Fixture::new();
        assert!(f.driver.shows("form:ok"));
        assert!(!f.driver.shows("form:hidden"));
        assert!(!f.driver.shows("form:inner"));
        assert!(!f.driver.shows("form:missing"));
        assert!(f.no_failures());

        let ok = f.driver.frame("form:ok");
        let top_left = f.ok.core().map_to_window(PointF::default());
        let geometry = f.ok.core().geometry();
        assert_eq!(ok, RectF::new(top_left.x, top_left.y, geometry.width, geometry.height));
        assert!(ok.width > 0.0);
        assert!(f.driver.frame("form:status").y >= ok.bottom());
        let partly = f.driver.frame("strip:partly");
        assert_eq!(partly.x - f.clip.core().map_to_window(PointF::default()).x, 30.0);
        assert_eq!(partly.width, 100.0);

        assert_eq!(f.driver.frame("form:missing"), RectF::default());
        assert!(f.failed("no view named \"form:missing\""));
    }

    // TestDriverTest.ReadsAndTypesText
    #[test]
    fn reads_and_types_text() {
        let f = Fixture::new();
        assert_eq!(f.driver.text("form:status"), "Ready");
        assert_eq!(f.driver.text("form:ok"), "OK");
        assert_eq!(f.driver.text("form:name"), "");
        assert!(f.no_failures());

        f.driver.set_keyboard_focus(true);
        assert!(!f.driver.has_focus("form:name"));
        assert!(f.driver.focus("form:name"));
        assert!(f.driver.has_focus("form:name"));
        f.driver.type_text("abc");
        assert_eq!(f.driver.text("form:name"), "abc");
        f.driver.type_key(keys::BACKSPACE, NO_MODIFIER, "");
        assert_eq!(f.driver.text("form:name"), "ab");
        f.driver.press_key(TestInput::key(u32::from(b'd'), NO_MODIFIER, "d"));
        f.driver.release_key(TestInput::key(u32::from(b'd'), NO_MODIFIER, "d"));
        assert_eq!(f.driver.text("form:name"), "abd");
        assert!(f.no_failures());

        assert!(!f.driver.focus("form:status"));
        assert!(f.failed("\"form:status\" does not take the focus"));
        assert_eq!(f.driver.text("strip:missing"), "");
        assert!(f.failed("no view named \"strip:missing\""));
        f.clip.core().set_name("strip");
        assert_eq!(f.driver.text("strip"), "");
        assert!(f.failed("\"strip\" holds 2 views with text, not one"));
    }

    // TestDriverTest.ChoosesMenuItems
    #[test]
    fn chooses_menu_items() {
        let f = Fixture::new();
        let (copies, opened, can_paste) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)), Rc::new(Cell::new(false)));
        let menu = Menu::new();
        let edit = menu.add_submenu("Edit");
        let count = copies.clone();
        edit.add_item("Copy", move || count.set(count.get() + 1));
        let paste = edit.add_item("Paste", || {});
        let cut = edit.add_item("Cut", || {});
        edit.set_item_visible(cut, false);
        let (weak, opens, allowed) = (edit.clone(), opened.clone(), can_paste.clone());
        edit.set_on_about_to_show(move || {
            opens.set(opens.get() + 1);
            weak.set_item_enabled(paste, allowed.get());
        });
        f.window.set_main_menu(Some(&menu));

        assert!(f.driver.choose_menu_item("Edit", "Copy"));
        assert_eq!(copies.get(), 1);
        assert_eq!(opened.get(), 1);
        assert!(f.no_failures());

        assert!(!f.driver.choose_menu_item("Edit", "Paste"));
        assert!(f.failed("\"Edit\" > \"Paste\" is disabled"));
        can_paste.set(true);
        assert!(f.driver.choose_menu_item("Edit", "Paste"));
        assert!(!f.driver.choose_menu_item("Edit", "Cut"));
        assert!(f.failed("no item \"Cut\" in the menu \"Edit\""));
        assert!(!f.driver.choose_menu_item("View", "Zoom"));
        assert!(f.failed("no menu \"View\" in the main menu"));
        f.window.set_main_menu(None);
    }

    // TestDriverTest.Activates
    #[test]
    fn activates() {
        let _event_loop = EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap());
        let f = Fixture::new();
        f.driver.set_active(true);
        assert!(f.window.states().activated);
        assert!(TestDriver::wait(|| f.window.is_active()));
        f.driver.set_active(false);
        assert!(!f.window.states().activated);
        assert!(TestDriver::wait(|| !f.window.is_active()));
    }

    // TestDriverTest.WaitsForTheLoop
    #[test]
    fn waits_for_the_loop() {
        let event_loop = EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap());
        let fired = Rc::new(Cell::new(false));
        let set = fired.clone();
        event_loop.start_timer(Duration::from_millis(20), false, move || set.set(true));
        assert!(TestDriver::wait(|| fired.get()));
        assert!(!TestDriver::wait_for(|| false, Duration::from_millis(30)));
    }

    // TestDriverTest.ScrollsAndDrops
    #[test]
    fn scrolls_and_drops() {
        let _event_loop = EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap());
        let f = Fixture::new();
        let well = well();
        well.core().set_name("form:well");
        f.content.core().add_child(well.as_view());
        let turn = ScrollEvent { value120_y: -120, ..ScrollEvent::default() };
        assert!(f.driver.scroll("form:well", turn.clone()));
        assert_eq!(well.turns.get(), -120);

        // The data comes on the loop, not inside the drop.
        assert!(f.driver.drop("form:well", &[("text/html", "<b>no</b>"), ("text/plain", "yes")]));
        assert!(well.dropped.borrow().is_empty());
        assert!(TestDriver::wait(|| !well.dropped.borrow().is_empty()));
        assert_eq!(*well.dropped.borrow(), ["yes"]);
        assert!(f.no_failures());

        assert!(!f.driver.drop("form:ok", &[("text/plain", "no")]));
        assert!(f.failed("nothing at the middle of \"form:ok\" takes the drop"));
        assert!(!f.driver.scroll("form:hidden", turn));
        assert!(f.failed("\"form:hidden\" is hidden"));
        assert_eq!(well.dropped.borrow().len(), 1);
    }

    // TestDriverTest.ReadsWhatShows
    #[test]
    fn reads_what_shows() {
        let f = Fixture::new();
        assert_eq!(f.driver.count_shown("form:twin"), 2);
        assert_eq!(f.driver.count_shown("form:hidden"), 0);
        assert_eq!(f.driver.count_shown("form:inner"), 0);
        assert_eq!(f.driver.texts("form:status"), ["Ready"]);
        assert_eq!(f.driver.texts("form:ok"), ["OK"]);
        assert!(f.driver.texts("form:folded").is_empty());
        f.clip.core().set_name("strip");
        assert_eq!(f.driver.texts("strip"), ["Partly", "Outside"]);
        assert!(f.driver.shows_text("Ready"));
        assert!(f.driver.shows_text("Two"));
        assert!(!f.driver.shows_text("Hidden"));
        assert!(!f.driver.shows_text("Inner"));
        assert!(f.no_failures());
    }

    // TestDriverTest.WorksSegmentsAndSliders
    #[test]
    fn works_segments_and_sliders() {
        let f = Fixture::new();
        let segments = SegmentedControl::new(&["One", "Two", "Three"]);
        segments.core().set_name("form:segments");
        f.content.core().add_child(segments.as_view());
        let picked = Rc::new(Cell::new(-1));
        let into = picked.clone();
        segments.set_on_current_changed(move |index| into.set(index));
        let row = boxed(122.0, 27.0);
        row.core().set_name("form:row");
        f.content.core().add_child(row.as_view());
        let slider = Slider::new();
        row.core().add_child(slider.as_view());
        let moved = Rc::new(Cell::new(-1.0));
        let into = moved.clone();
        slider.set_on_moved(move |value| into.set(value));
        f.driver.layout();
        slider.core().set_geometry(RectF::new(0.0, 0.0, 122.0, 27.0));

        assert!(f.driver.choose_segment("form:segments", 2));
        assert_eq!(picked.get(), 2);
        assert_eq!(segments.current_index(), 2);
        assert!(f.driver.choose_segment("form:segments", 0));
        assert_eq!(picked.get(), 0);

        // Through the row holding it, pressed off the handle so that it
        // jumps there.
        assert!(f.driver.drag_slider("form:row", 0.5, 0.75));
        assert_eq!(moved.get(), 0.75);
        assert_eq!(slider.value(), 0.75);
        assert!(!slider.is_pressed());
        assert!(f.no_failures());

        assert!(!f.driver.choose_segment("form:segments", 3));
        assert!(f.failed("\"form:segments\" has no segment 3"));
        assert!(!f.driver.drag_slider("form:ok", 0.0, 1.0));
        assert!(f.failed("\"form:ok\" holds no one slider"));
    }

    // TestDriverTest.ChoosesPopupRowsAndFindsDialogs
    #[test]
    fn chooses_popup_rows_and_finds_dialogs() {
        let _event_loop = EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap());
        let f = Fixture::new();
        let menu = Menu::new();
        let chosen = Rc::new(RefCell::new(String::new()));
        let (small, large) = (chosen.clone(), chosen.clone());
        menu.add_item("Small", move || *small.borrow_mut() = "Small".into());
        menu.add_item("Large", move || *large.borrow_mut() = "Large".into());
        let (popup_menu, ok) = (menu.clone(), Rc::downgrade(&f.ok));
        f.ok.set_on_clicked(move || {
            if let Some(ok) = ok.upgrade() {
                popup_menu.popup_for(&*ok, 0.0, None, false);
            }
        });

        assert!(!f.driver.choose_popup_item("Large"));
        assert!(f.failed("no menu open over the window for \"Large\""));
        assert!(f.driver.click("form:ok", MouseButton::Left));
        assert!(menu.is_open());
        assert!(!f.driver.choose_popup_item("Huge"));
        assert!(f.failed("no row \"Huge\" in the open menu"), "{:?}", f.failures.borrow());
        assert!(f.driver.choose_popup_item("Large"));
        assert_eq!(*chosen.borrow(), "Large");
        assert!(!menu.is_open());

        assert!(f.driver.dialog().is_none());
        {
            let dialog = DialogWindow::new(Some(&f.window), "Dialog", 400.0);
            dialog.set_content_view(Label::new("Inside").as_view());
            dialog.show();
            let shown = f.driver.dialog().expect("the dialog");
            assert!(shown.same(&dialog.window().unwrap()));
            let failures = f.failures.clone();
            let inside = TestDriver::new(&shown, move |message| failures.borrow_mut().push(message.to_owned()));
            assert!(inside.shows_text("Inside"));
            assert!(!f.driver.shows_text("Inside"));
            dialog.close();
        }
        assert!(TestDriver::wait(|| f.driver.dialog().is_none()));
    }

    // TestDriverTest.ClicksTheShownOneAndDropsAfterHovering
    #[test]
    fn clicks_the_shown_one_and_drops_after_hovering() {
        let _event_loop = EventLoop::current().unwrap_or_else(|| EventLoop::new().unwrap());
        let f = Fixture::new();
        let page = boxed(100.0, 20.0);
        f.content.core().add_child(page.as_view());
        page.core().set_visible(false);
        let hidden = well();
        hidden.core().set_name("page:pad");
        page.core().add_child(hidden.as_view());
        let shown = well();
        shown.core().set_name("page:pad");
        f.content.core().add_child(shown.as_view());

        // The hidden view of the name is left out.
        assert!(f.driver.click("page:pad", MouseButton::Right));
        assert_eq!(shown.presses.get(), 1);
        assert_eq!(shown.button.get(), MouseButton::Right);
        assert_eq!(hidden.presses.get(), 0);
        assert!(f.no_failures());
        assert!(!f.driver.click("form:twin", MouseButton::Left));
        assert!(f.failed("2 shown views named \"form:twin\""));
        hidden.core().set_name("page:hidden");
        assert!(!f.driver.click("page:hidden", MouseButton::Left));
        assert!(f.failed("\"page:hidden\" is hidden"));

        // The text read on entering came before the release.
        let tray = new_view(|core| Tray { core, entered: Rc::new(RefCell::new(String::new())), dropped: RefCell::new(String::new()) });
        tray.core().set_name("page:tray");
        f.content.core().add_child(tray.as_view());
        assert!(f.driver.drop("page:tray", &[("text/plain", "yes")]));
        assert_eq!(*tray.dropped.borrow(), "yes");
        assert!(!f.driver.drop("form:ok", &[("text/plain", "no")]));
        assert!(f.failed("nothing at the middle of \"form:ok\" takes the drop"));
    }

    // TestDriverTest.ClicksByText
    #[test]
    fn clicks_by_text() {
        let f = Fixture::new();
        assert!(f.driver.click_text("OK"));
        assert_eq!(f.ok_clicks.get(), 1);
        assert!(f.no_failures());

        assert!(!f.driver.click_text("Hidden"));
        assert!(f.failed("0 labels show \"Hidden\", not one"));
        assert_eq!(f.hidden_clicks.get(), 0);
        f.content.core().add_child(Label::new("OK").as_view());
        assert!(!f.driver.click_text("OK"));
        assert!(f.failed("2 labels show \"OK\", not one"));
        assert_eq!(f.ok_clicks.get(), 1);
    }

    // A search field reads, takes the focus and types as the field it is.
    #[test]
    fn works_a_search_field() {
        let f = Fixture::new();
        let search = SearchField::new("Search");
        search.core().set_name("form:search");
        f.content.core().add_child(search.as_view());
        f.driver.set_keyboard_focus(true);
        assert!(f.driver.focus("form:search"));
        assert!(f.driver.has_focus("form:search"));
        f.driver.type_text("tea");
        assert_eq!(f.driver.text("form:search"), "tea");
        assert!(f.no_failures());
    }
}
