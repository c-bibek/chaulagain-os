// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager's side of the preview: tells the service which items a
//! folder view shows and selects, and takes the keys it hands back.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::post;
use danphe_base::i18n::{format, tr};
use danphe_base::json::Value;
use danphe_base::timer::Timer;
use danphe_base::uuid::Uuid;
use danphe_base::{Signal, Subscription};
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::preview_keys;
use danphe_framework::bus::{self, Bus, Match, NameWatch, PendingCall, Proxy};
use danphe_framework::variant;
use danphe_ui::event::{FocusReason, KeyEvent, NO_MODIFIER};
use danphe_ui::{View, keys};

use super::folder_view::FolderView;

const SERVICE: &str = "org.danphe.FilePreview";
const PATH: &str = "/org/danphe/FilePreview";

pub struct PreviewClient {
    this: Weak<PreviewClient>,
    id: String,
    service: Proxy,
    model: RefCell<Option<Rc<FolderModel>>>,
    view: RefCell<Option<Rc<FolderView>>>,
    follows_empty_selection: Cell<bool>,
    preview_visible: Cell<bool>,
    navigating: Cell<bool>,
    service_running: Cell<bool>,
    update_timer: Timer,
    matches: RefCell<Vec<Match>>,
    name_watch: RefCell<Option<NameWatch>>,
    subscriptions: RefCell<Vec<Subscription>>,
    calls: RefCell<BTreeMap<i32, PendingCall>>,
    next_call: Cell<i32>,
    pub preview_visible_changed: Signal<()>,
}

impl PreviewClient {
    /// On the application's session bus unless another is given.
    pub fn new(bus: Option<Bus>) -> Rc<PreviewClient> {
        let bus = bus.or_else(Bus::session);
        let client = Rc::new_cyclic(|this| PreviewClient {
            this: this.clone(),
            id: Uuid::generate().to_string(),
            service: Proxy::new(bus.as_ref(), SERVICE, PATH, SERVICE),
            model: RefCell::new(None),
            view: RefCell::new(None),
            follows_empty_selection: Cell::new(true),
            preview_visible: Cell::new(false),
            navigating: Cell::new(false),
            service_running: Cell::new(false),
            update_timer: Timer::new(),
            matches: RefCell::new(Vec::new()),
            name_watch: RefCell::new(None),
            subscriptions: RefCell::new(Vec::new()),
            calls: RefCell::new(BTreeMap::new()),
            next_call: Cell::new(0),
            preview_visible_changed: Signal::new(),
        });
        if let Some(bus) = bus.as_ref().filter(|_| client.service.is_valid()) {
            let weak = client.this.clone();
            let mut matches = Vec::new();
            matches.push(client.service.on_signal("VisibilityChanged", {
                let weak = weak.clone();
                move |message| {
                    if let (Some(client), Some(visible)) = (weak.upgrade(), variant::argument::<bool>(message, 0)) {
                        client.service_visibility_changed(visible);
                    }
                }
            }));
            matches.push(client.service.on_signal("Navigate", {
                let weak = weak.clone();
                move |message| {
                    let Some(client) = weak.upgrade() else { return };
                    let (source, key, modifiers) = (
                        variant::argument::<String>(message, 0),
                        variant::argument::<i32>(message, 1),
                        variant::argument::<i32>(message, 2),
                    );
                    let (Some(source), Some(key), Some(modifiers)) = (source, key, modifiers) else { return };
                    let view = client.view.borrow().clone();
                    let Some(view) = view.filter(|_| source == client.id) else { return };
                    client.navigating.set(true);
                    view.send_key(&danphe_ui::test_input::TestInput::key(
                        preview_keys::from_wire_key(key),
                        preview_keys::from_wire_modifiers(modifiers),
                        "",
                    ));
                    client.navigating.set(false);
                }
            }));
            matches.push(client.service.on_signal("RestoreFocus", {
                let weak = weak.clone();
                move |message| {
                    let Some(client) = weak.upgrade() else { return };
                    let Some(source) = variant::argument::<String>(message, 0) else { return };
                    let view = client.view.borrow().clone();
                    let Some(view) = view.filter(|view| source == client.id && view.core().is_visible()) else { return };
                    view.content_view().core().set_focus(FocusReason::Other);
                    if let Some(window) = view.core().window() {
                        window.activate();
                    }
                }
            }));
            *client.matches.borrow_mut() = matches;
            *client.name_watch.borrow_mut() = Some(bus.watch_name(SERVICE, {
                let weak = weak.clone();
                move |owner| {
                    let Some(client) = weak.upgrade() else { return };
                    let started = !client.service_running.get() && !owner.is_empty();
                    client.service_running.set(!owner.is_empty());
                    if owner.is_empty() {
                        client.set_visible(false);
                    } else if started {
                        client.query_visibility();
                    }
                }
            }));
        }

        client.update_timer.set_single_shot(true);
        client.update_timer.set_interval(Duration::from_millis(0));
        let weak = client.this.clone();
        client.update_timer.set_on_timeout(move || {
            let Some(client) = weak.upgrade() else { return };
            // The service takes neither call while the preview is hidden.
            if !client.preview_visible.get() || !client.follows() {
                return;
            }
            // The active window takes the preview over, as it may not hold it yet.
            let method = if client.view_is_active() { "Activate" } else { "Update" };
            client.send(method, &(client.id.clone(), client.snapshot()));
        });
        client
    }

    pub fn preview_visible(&self) -> bool {
        self.preview_visible.get()
    }

    /// The desktop keeps the preview on its item when its empty space is clicked.
    pub fn set_follows_empty_selection(&self, follows: bool) {
        self.follows_empty_selection.set(follows);
    }

    fn send<B>(&self, method: &str, body: &B)
    where
        B: wire::Body,
    {
        // Only Toggle starts the service; anything else would bring up a file
        // manager just to be told about a preview nobody shows.
        if !self.service.is_valid() || (method != "Toggle" && !self.service_running.get()) {
            return;
        }
        let id = self.next_call.get();
        self.next_call.set(id + 1);
        let weak = self.this.clone();
        let is_toggle = method == "Toggle";
        let pending = body.call(&self.service, method, move |reply| {
            let Some(client) = weak.upgrade() else { return };
            if is_toggle && reply.is_err() {
                client.set_visible(false);
                let model = client.model.borrow().clone();
                if let Some(model) = model {
                    let message = bus::error_of_reply(&reply).message;
                    model.notification.emit(&format(&tr("Could not open preview: {error}"), &[("error", &message)]));
                }
            }
            // Not from inside the call's own callback.
            let weak = Rc::downgrade(&client);
            post(move || {
                if let Some(client) = weak.upgrade() {
                    client.calls.borrow_mut().remove(&id);
                }
            });
        });
        self.calls.borrow_mut().insert(id, pending);
    }

    pub fn attach(&self, model: Option<&Rc<FolderModel>>, view: Option<&Rc<FolderView>>) {
        self.subscriptions.borrow_mut().clear();
        *self.model.borrow_mut() = model.cloned();
        *self.view.borrow_mut() = view.cloned();
        let (Some(model), Some(view)) = (model, view) else { return };
        let mut subscriptions = Vec::new();
        let weak = self.this.clone();
        let start = move |weak: &Weak<PreviewClient>| {
            if let Some(client) = weak.upgrade() {
                client.update_timer.start();
            }
        };
        subscriptions.push(model.selection_changed.connect({
            let (weak, start) = (weak.clone(), start.clone());
            move |_| start(&weak)
        }));
        subscriptions.push(model.url_changed.connect({
            let (weak, start) = (weak.clone(), start.clone());
            move |_| start(&weak)
        }));
        subscriptions.push(model.row_data_changed.connect({
            let (weak, start) = (weak.clone(), start.clone());
            move |_| start(&weak)
        }));
        subscriptions.push(view.current_index_changed.connect({
            let (weak, start) = (weak.clone(), start.clone());
            move |_| start(&weak)
        }));
        *self.subscriptions.borrow_mut() = subscriptions;
        self.query_visibility();
        self.activate();
    }

    fn query_visibility(&self) {
        if !self.service.is_valid() || !self.service_running.get() {
            return;
        }
        let id = self.next_call.get();
        self.next_call.set(id + 1);
        let weak = self.this.clone();
        let pending = self.service.call_async("IsVisible", &(), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            if let Some(visible) = bus::value::<bool>(&reply, 0) {
                client.service_visibility_changed(visible);
            }
            let weak = Rc::downgrade(&client);
            post(move || {
                if let Some(client) = weak.upgrade() {
                    client.calls.borrow_mut().remove(&id);
                }
            });
        });
        self.calls.borrow_mut().insert(id, pending);
    }

    fn follows(&self) -> bool {
        let model = self.model.borrow();
        model.as_ref().is_some_and(|model| {
            self.view.borrow().is_some() && (self.follows_empty_selection.get() || model.selection_count() > 0)
        })
    }

    fn view_is_active(&self) -> bool {
        self.view.borrow().as_ref().is_some_and(|view| {
            view.core().is_visible() && view.core().window().is_some_and(|window| window.is_active())
        })
    }

    fn snapshot(&self) -> String {
        let (Some(model), view) = (self.model.borrow().clone(), self.view.borrow().clone()) else { return String::new() };
        let mut items: Vec<Value> = Vec::new();
        let mut current_index = 0;
        let current_row = view.as_ref().map_or(-1, |view| view.current_row());
        for row in 0..model.count() {
            if !model.is_selected(row) {
                continue;
            }
            if row == current_row {
                current_index = items.len() as i32;
            }
            let Some(item) = model.item(row) else { continue };
            let mut entry = Value::object(Vec::new());
            entry.insert("url", item.url.clone());
            entry.insert("name", model.display_name(row));
            entry.insert("icon", if item.is_dir { "folder".to_owned() } else { item.icon_name.clone() });
            entry.insert("thumbnail", String::new());
            items.push(entry);
        }
        if items.is_empty() {
            let url = model.resolved_url();
            let mut entry = Value::object(Vec::new());
            entry.insert("url", url.clone());
            let search_end = if url.len() > 1 { url.len() - 2 } else { url.len() };
            let slash = url[..=search_end.min(url.len().saturating_sub(1))].rfind('/');
            entry.insert("name", match slash {
                None => url.clone(),
                Some(slash) => url[slash + 1..].to_owned(),
            });
            entry.insert("icon", "folder");
            items.push(entry);
        }
        let mut data = Value::object(Vec::new());
        data.insert("items", Value::from(items));
        data.insert("currentIndex", current_index);
        let ratio = view.as_ref().and_then(|view| view.core().window()).map_or(0.0, |window| window.scale());
        data.insert("ratio", ratio);
        data.serialize(true)
    }

    /// The view's window became active, or the view the current one in it.
    pub fn activate(&self) {
        if self.preview_visible.get() && self.follows() && self.view_is_active() {
            self.send("Activate", &(self.id.clone(), self.snapshot()));
        }
    }

    pub fn toggle(&self) {
        let view = self.view.borrow().clone();
        if self.model.borrow().is_none() || view.is_none_or(|view| view.is_renaming()) {
            return;
        }
        // Keep the desktop selection when the preview window takes keyboard focus.
        self.set_visible(true);
        self.send("Toggle", &(self.id.clone(), self.snapshot()));
    }

    fn set_visible(&self, visible: bool) {
        if self.preview_visible.get() == visible {
            return;
        }
        self.preview_visible.set(visible);
        self.preview_visible_changed.fire();
    }

    // The preview's visibility as the service tells it.
    fn service_visibility_changed(&self, visible: bool) {
        let shown = visible && !self.preview_visible.get();
        self.set_visible(visible);
        // What the view came to show while the preview was hidden was not sent.
        if shown {
            self.update_timer.start();
        }
    }

    /// Keys the preview takes while it is shown: Escape, and Left/Right through several items.
    pub fn filter_key(&self, event: &KeyEvent) -> bool {
        if !self.preview_visible.get() || self.navigating.get() {
            return false;
        }
        let several = self.model.borrow().as_ref().is_some_and(|model| model.selection_count() > 1);
        if event.key == keys::ESCAPE
            || (several && event.modifiers == NO_MODIFIER && (event.key == keys::LEFT || event.key == keys::RIGHT))
        {
            self.send(
                "Key",
                &(self.id.clone(), preview_keys::to_wire_key(event.key), preview_keys::to_wire_modifiers(event.modifiers)),
            );
            return true;
        }
        false
    }
}

impl Drop for PreviewClient {
    fn drop(&mut self) {
        if self.service.is_valid() && self.service_running.get() {
            self.service.send("Release", &self.id);
        }
    }
}

/// What a call's arguments can be: a pair or triple that D-Bus carries.
mod wire {
    use danphe_framework::bus::{PendingCall, Proxy, Reply};

    pub trait Body {
        fn call(&self, proxy: &Proxy, method: &str, done: impl FnOnce(Reply) + 'static) -> PendingCall;
    }

    impl Body for (String, String) {
        fn call(&self, proxy: &Proxy, method: &str, done: impl FnOnce(Reply) + 'static) -> PendingCall {
            proxy.call_async(method, self, done)
        }
    }

    impl Body for (String, i32, i32) {
        fn call(&self, proxy: &Proxy, method: &str, done: impl FnOnce(Reply) + 'static) -> PendingCall {
            proxy.call_async(method, self, done)
        }
    }
}
