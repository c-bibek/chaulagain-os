// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager's way to the operations daemon, org.danphe.FileOperations:
//! every call returns at once; the bus starts the daemon when needed.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop;
use danphe_base::i18n::tr;
use danphe_base::signal::{Signal, Subscription};
use danphe_base::url as base_url;
use danphe_framework::bus::{self, Bus, Match, NameWatch, PendingCall, Proxy, Reply};
use danphe_framework::files::application_name;
use danphe_framework::variant::{self, Arguments, VariantMap};
use zbus::message::Message;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::lister::DirectoryLister;

const SERVICE: &str = "org.danphe.FileOperations";
const MANAGER_PATH: &str = "/org/danphe/FileOperations";
const MANAGER_INTERFACE: &str = "org.danphe.FileOperations.Manager1";
const TASK_INTERFACE: &str = "org.danphe.FileOperations.Task1";

/// org.danphe.FileOperations.Manager1's operation numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Copy = 0,
    Move,
    Link,
    Delete,
    Mkdir,
    Rename,
    Trash,
    Restore,
    EmptyTrash,
    Size,
}

/// And its conflict numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictPolicy {
    Fail = 0,
    Skip,
    KeepBoth,
    Replace,
    Ask,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskProgress {
    pub preparing: bool,
    pub totals_known: bool,
    pub processed_bytes: u64,
    pub total_bytes: u64,
    pub processed_items: u64,
    pub total_items: u64,
    pub elapsed_ms: i64,
    pub current_path: String,
}

impl Default for TaskProgress {
    fn default() -> Self {
        TaskProgress {
            preparing: true,
            totals_known: false,
            processed_bytes: 0,
            total_bytes: 0,
            processed_items: 0,
            total_items: 0,
            elapsed_ms: 0,
            current_path: String::new(),
        }
    }
}

// A number as whatever width the daemon chose.
fn integer(map: &VariantMap, key: &str) -> Option<i128> {
    let value = map.get(key)?;
    if let Some(i) = variant::get::<i32>(value) {
        return Some(i128::from(i));
    }
    if let Some(u) = variant::get::<u32>(value) {
        return Some(i128::from(u));
    }
    if let Some(x) = variant::get::<i64>(value) {
        return Some(i128::from(x));
    }
    variant::get::<u64>(value).map(i128::from)
}

fn text(map: &VariantMap, key: &str) -> String {
    variant::entry_or(map, key, String::new())
}

fn flag(map: &VariantMap, key: &str, fallback: bool) -> bool {
    variant::entry_or(map, key, fallback)
}

fn operation_name(operation: Operation) -> &'static str {
    match operation {
        Operation::Copy => "copy",
        Operation::Move => "move",
        Operation::Link => "link",
        Operation::Delete => "delete",
        Operation::Mkdir => "mkdir",
        Operation::Rename => "rename",
        Operation::Trash => "trash",
        Operation::Restore => "restore",
        Operation::EmptyTrash => "emptyTrash",
        Operation::Size => "size",
    }
}

// The last segment of a URL or path, or the path itself for "/".
fn url_file_name(url: &str) -> String {
    let mut path = url.to_owned();
    if let Some(local) = base_url::to_local_file(url) {
        path = local.to_string_lossy().into_owned();
    } else if let Some(scheme) = url.find(":/") {
        path = String::from_utf8_lossy(&base_url::percent_decoded(&url[scheme + 1..])).into_owned();
    }
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    let name = match path.rfind('/') {
        Some(slash) => path[slash + 1..].to_owned(),
        None => path.clone(),
    };
    if name.is_empty() { path } else { name }
}

// The first item's name as the task names it: an application goes by its
// own, as the daemon tells too.
fn shown_name(url: &str) -> String {
    let name = url_file_name(url);
    if name.ends_with(".desktop") {
        let path = DirectoryLister::local_path_for_url(url);
        if !path.is_empty() {
            let shown = application_name(&path);
            if !shown.is_empty() {
                return shown;
            }
        }
    }
    name
}

fn i32_value(value: i32) -> OwnedValue {
    OwnedValue::from(value)
}

fn initial_snapshot(operation: &str, sources: &[String], destination: &str) -> VariantMap {
    let mut progress = VariantMap::new();
    progress.insert("preparing".to_owned(), OwnedValue::from(true));
    progress.insert("totalsKnown".to_owned(), OwnedValue::from(false));
    progress.insert("processedBytes".to_owned(), OwnedValue::from(0u64));
    progress.insert("totalBytes".to_owned(), OwnedValue::from(0u64));
    progress.insert("processedItems".to_owned(), OwnedValue::from(0u64));
    progress.insert("totalItems".to_owned(), OwnedValue::from(0u64));
    progress.insert("elapsedMs".to_owned(), OwnedValue::from(0i64));
    progress.insert("currentPath".to_owned(), variant::string(""));
    let mut snapshot = VariantMap::new();
    snapshot.insert("operationName".to_owned(), variant::string(operation));
    snapshot.insert("sourceCount".to_owned(), i32_value(sources.len() as i32));
    snapshot.insert("sourceName".to_owned(), variant::string(&sources.first().map(|first| shown_name(first)).unwrap_or_default()));
    snapshot.insert(
        "destinationName".to_owned(),
        variant::string(&if destination.is_empty() { String::new() } else { url_file_name(destination) }),
    );
    snapshot.insert("progress".to_owned(), variant::map(&progress));
    snapshot
}

fn finish_snapshot(error_code: i32, message: &str) -> VariantMap {
    let mut snapshot = VariantMap::new();
    snapshot.insert("finished".to_owned(), OwnedValue::from(true));
    snapshot.insert("errorCode".to_owned(), i32_value(error_code));
    snapshot.insert("errorString".to_owned(), variant::string(message));
    snapshot
}

struct TaskState {
    snapshot: VariantMap,
    path: String,
    proxy: Proxy,
    matches: Vec<Match>,
    pending: PendingCall,
    finished: bool,
    cancel_requested: bool,
}

/// A file operation the operations daemon runs: its state as the daemon last
/// reported it. Copies of the pointer keep it alive past its end.
pub struct OperationTask {
    this: Weak<OperationTask>,
    state: RefCell<TaskState>,

    pub changed: Signal<()>,
    /// The conflict's id, source and destination.
    pub conflict_requested: Signal<(u32, String, String)>,
    /// The question's id and the folder.
    pub authorization_requested: Signal<(u32, String)>,
    pub finished: Signal<()>,
}

pub type OperationTaskPtr = Rc<OperationTask>;

impl OperationTask {
    pub fn new(snapshot: VariantMap) -> OperationTaskPtr {
        Rc::new_cyclic(|this| OperationTask {
            this: this.clone(),
            state: RefCell::new(TaskState {
                snapshot,
                path: String::new(),
                proxy: Proxy::default(),
                matches: Vec::new(),
                pending: PendingCall::default(),
                finished: false,
                cancel_requested: false,
            }),
            changed: Signal::new(),
            conflict_requested: Signal::new(),
            authorization_requested: Signal::new(),
            finished: Signal::new(),
        })
    }

    fn get<T>(&self, read: impl FnOnce(&VariantMap) -> T) -> T {
        read(&self.state.borrow().snapshot)
    }

    pub fn progress(&self) -> TaskProgress {
        self.get(|snapshot| {
            let progress: VariantMap = variant::entry_or(snapshot, "progress", VariantMap::new());
            TaskProgress {
                preparing: flag(&progress, "preparing", true),
                totals_known: flag(&progress, "totalsKnown", false),
                processed_bytes: integer(&progress, "processedBytes").unwrap_or(0) as u64,
                total_bytes: integer(&progress, "totalBytes").unwrap_or(0) as u64,
                processed_items: integer(&progress, "processedItems").unwrap_or(0) as u64,
                total_items: integer(&progress, "totalItems").unwrap_or(0) as u64,
                elapsed_ms: integer(&progress, "elapsedMs").unwrap_or(0) as i64,
                current_path: text(&progress, "currentPath"),
            }
        })
    }

    /// "copy", "move", "trash", "compress", …
    pub fn operation_name(&self) -> String {
        self.get(|snapshot| text(snapshot, "operationName"))
    }

    pub fn source_count(&self) -> i32 {
        self.get(|snapshot| integer(snapshot, "sourceCount").unwrap_or(0) as i32)
    }

    pub fn source_name(&self) -> String {
        self.get(|snapshot| text(snapshot, "sourceName"))
    }

    pub fn destination_name(&self) -> String {
        self.get(|snapshot| text(snapshot, "destinationName"))
    }

    pub fn waiting_for_conflict(&self) -> bool {
        self.get(|snapshot| flag(snapshot, "waitingForConflict", false))
    }

    /// The conflict waiting for an answer; 0 when none is.
    pub fn conflict_id(&self) -> u32 {
        self.get(|snapshot| integer(snapshot, "conflictId").unwrap_or(0) as u32)
    }

    pub fn conflict_source(&self) -> String {
        self.get(|snapshot| text(snapshot, "conflictSource"))
    }

    pub fn conflict_path(&self) -> String {
        self.get(|snapshot| text(snapshot, "conflictPath"))
    }

    /// Waiting for a yes before an administrator is asked to let it change
    /// a folder; 0 when no such question is waiting.
    pub fn authorization_id(&self) -> u32 {
        self.get(|snapshot| {
            if flag(snapshot, "waitingForAuthorization", false) {
                integer(snapshot, "authorizationId").unwrap_or(0) as u32
            } else {
                0
            }
        })
    }

    pub fn authorization_folder(&self) -> String {
        self.get(|snapshot| text(snapshot, "authorizationFolder"))
    }

    /// An extraction waiting for a password, until the job accepts one.
    pub fn waiting_for_password(&self) -> bool {
        self.get(|snapshot| flag(snapshot, "waitingForPassword", false))
    }

    /// The password request waiting for an answer; 0 when none is.
    pub fn password_id(&self) -> u32 {
        self.get(|snapshot| integer(snapshot, "passwordId").unwrap_or(0) as u32)
    }

    /// Whether the passwords given so far did not fit.
    pub fn password_retry(&self) -> bool {
        self.get(|snapshot| flag(snapshot, "passwordRetry", false))
    }

    pub fn is_finished(&self) -> bool {
        self.state.borrow().finished
    }

    /// The bus name of the process that submitted it.
    pub fn owner(&self) -> String {
        self.get(|snapshot| text(snapshot, "owner"))
    }

    pub fn was_canceled(&self) -> bool {
        self.get(|snapshot| flag(snapshot, "canceled", false))
    }

    pub fn error(&self) -> i32 {
        self.get(|snapshot| integer(snapshot, "errorCode").unwrap_or(0) as i32)
    }

    pub fn error_string(&self) -> String {
        self.get(|snapshot| text(snapshot, "errorString"))
    }

    pub fn outputs(&self) -> Vec<String> {
        self.get(|snapshot| variant::entry_or(snapshot, "outputs", Vec::<String>::new()))
    }

    pub fn path(&self) -> String {
        self.state.borrow().path.clone()
    }

    pub fn cancel(&self) {
        let proxy = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            if state.path.is_empty() {
                // Not on the bus yet: cancelled as soon as it is.
                state.cancel_requested = true;
                return;
            }
            state.proxy.clone()
        };
        proxy.send("Cancel", &());
    }

    /// Answers the conflict with this id; `apply_to_all` answers every later
    /// conflict. The daemon refuses an answer to a conflict no longer waiting.
    pub fn resolve_conflict(&self, conflict: u32, policy: ConflictPolicy, apply_to_all: bool) {
        let proxy = {
            let state = self.state.borrow();
            if state.path.is_empty() || state.finished || conflict == 0 {
                return;
            }
            state.proxy.clone()
        };
        if conflict == self.conflict_id() {
            let mut update = VariantMap::new();
            update.insert("waitingForConflict".to_owned(), OwnedValue::from(false));
            update.insert("conflictId".to_owned(), OwnedValue::from(0u32));
            self.apply(&update);
        }
        proxy.send("ResolveConflict", &(conflict, policy as i32, apply_to_all));
    }

    /// Answers the password request with this id. A wrong password opens a
    /// request of a new id; the right one ends the waiting.
    pub fn answer_password(&self, request: u32, password: &str) {
        let proxy = {
            let state = self.state.borrow();
            if state.path.is_empty() || state.finished || request == 0 {
                return;
            }
            state.proxy.clone()
        };
        proxy.send("AnswerPassword", &(request, password));
    }

    /// Answers the authorization question with this id: true goes on to the
    /// administrator's password, false cancels the task.
    pub fn answer_authorization(&self, request: u32, allowed: bool) {
        let proxy = {
            let state = self.state.borrow();
            if state.path.is_empty() || state.finished || request == 0 {
                return;
            }
            state.proxy.clone()
        };
        if request == self.authorization_id() {
            let mut update = VariantMap::new();
            update.insert("waitingForAuthorization".to_owned(), OwnedValue::from(false));
            update.insert("authorizationId".to_owned(), OwnedValue::from(0u32));
            self.apply(&update);
        }
        proxy.send("Authorize", &(request, allowed));
    }

    fn attach(&self, bus: Option<&Bus>, path: &str) {
        let proxy = Proxy::new(bus, SERVICE, path, TASK_INTERFACE);
        let mut matches = Vec::new();

        let weak = self.this.clone();
        matches.push(proxy.on_signal("Changed", move |message: &Message| {
            if let (Some(task), Some(snapshot)) = (weak.upgrade(), variant::argument::<VariantMap>(message, 0)) {
                task.apply(&snapshot);
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_signal("ConflictRequested", move |message: &Message| {
            let Some(task) = weak.upgrade() else { return };
            if let Ok((conflict, source, destination)) = message.body().deserialize::<(u32, String, String)>() {
                let mut update = VariantMap::new();
                update.insert("waitingForConflict".to_owned(), OwnedValue::from(true));
                update.insert("conflictId".to_owned(), OwnedValue::from(conflict));
                update.insert("conflictSource".to_owned(), variant::string(&source));
                update.insert("conflictPath".to_owned(), variant::string(&destination));
                task.apply(&update);
                task.conflict_requested.emit(&(conflict, source, destination));
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_signal("AuthorizationRequested", move |message: &Message| {
            let Some(task) = weak.upgrade() else { return };
            if let Ok((request, folder)) = message.body().deserialize::<(u32, String)>() {
                let mut update = VariantMap::new();
                update.insert("waitingForAuthorization".to_owned(), OwnedValue::from(true));
                update.insert("authorizationId".to_owned(), OwnedValue::from(request));
                update.insert("authorizationFolder".to_owned(), variant::string(&folder));
                task.apply(&update);
                task.authorization_requested.emit(&(request, folder));
            }
        }));
        let weak = self.this.clone();
        matches.push(proxy.on_signal("Finished", move |message: &Message| {
            if let (Some(task), Some(snapshot)) = (weak.upgrade(), variant::argument::<VariantMap>(message, 0)) {
                task.finish(&snapshot);
            }
        }));
        let weak = self.this.clone();
        let pending = proxy.call_arguments_async("GetSnapshot", &Vec::new(), move |reply| {
            let Some(task) = weak.upgrade() else { return };
            let Some(snapshot) = bus::value::<VariantMap>(&reply, 0) else { return };
            task.apply(&snapshot);
            if flag(&snapshot, "finished", false) {
                task.finish(&snapshot);
            }
        });

        let cancel = {
            let mut state = self.state.borrow_mut();
            state.path = path.to_owned();
            state.proxy = proxy.clone();
            state.matches = matches;
            state.pending = pending;
            state.cancel_requested
        };
        if cancel {
            proxy.send("Cancel", &());
        }
    }

    fn apply(&self, snapshot: &VariantMap) {
        {
            let mut state = self.state.borrow_mut();
            for (key, entry) in snapshot {
                state.snapshot.insert(key.clone(), entry.clone());
            }
        }
        self.changed.fire();
    }

    fn finish(&self, snapshot: &VariantMap) {
        let dropped = {
            let mut state = self.state.borrow_mut();
            if state.finished {
                return;
            }
            state.finished = true;
            for (key, entry) in snapshot {
                state.snapshot.insert(key.clone(), entry.clone());
            }
            std::mem::take(&mut state.matches)
        };
        drop(dropped);
        self.changed.fire();
        self.finished.fire();
    }
}

/// The file manager's way to the operations daemon.
pub struct OperationsClient {
    this: Weak<OperationsClient>,
    bus: Option<Bus>,
    manager: Proxy,
    task_added_match: RefCell<Match>,
    history_changed_match: RefCell<Match>,
    watch: RefCell<Option<NameWatch>>,
    history_call: RefCell<PendingCall>,
    calls: RefCell<BTreeMap<i32, PendingCall>>,
    next_call: Cell<i32>,
    tasks: RefCell<BTreeMap<String, Weak<OperationTask>>>,
    active: RefCell<Vec<OperationTaskPtr>>,
    can_undo: Cell<bool>,
    can_redo: Cell<bool>,
    daemon_up: Cell<bool>,

    /// A task to present: one this process submitted, or one whose submitter left.
    pub task_added: Signal<OperationTaskPtr>,
    pub history_changed: Signal<()>,
    pub active_task_count_changed: Signal<i32>,
}

thread_local! {
    static INSTANCE: RefCell<Option<Rc<OperationsClient>>> = const { RefCell::new(None) };
}

impl OperationsClient {
    /// The client of the thread's session bus, shared.
    pub fn instance() -> Rc<OperationsClient> {
        if let Some(client) = INSTANCE.with(|instance| instance.borrow().clone()) {
            return client;
        }
        let client = OperationsClient::new(Bus::session());
        INSTANCE.with(|instance| *instance.borrow_mut() = Some(client.clone()));
        client
    }

    /// On another connection, for tests.
    pub fn new(bus: Option<Bus>) -> Rc<OperationsClient> {
        let mut manager = Proxy::new(bus.as_ref(), SERVICE, MANAGER_PATH, MANAGER_INTERFACE);
        // Long operations wait for the user at conflicts; the submit itself is quick.
        manager.set_timeout(Some(Duration::from_secs(25)));
        let client = Rc::new_cyclic(|this| OperationsClient {
            this: this.clone(),
            bus: bus.clone(),
            manager,
            task_added_match: RefCell::new(Match::default()),
            history_changed_match: RefCell::new(Match::default()),
            watch: RefCell::new(None),
            history_call: RefCell::new(PendingCall::default()),
            calls: RefCell::new(BTreeMap::new()),
            next_call: Cell::new(1),
            tasks: RefCell::new(BTreeMap::new()),
            active: RefCell::new(Vec::new()),
            can_undo: Cell::new(false),
            can_redo: Cell::new(false),
            daemon_up: Cell::new(false),
            task_added: Signal::new(),
            history_changed: Signal::new(),
            active_task_count_changed: Signal::new(),
        });
        let Some(bus) = bus else { return client };

        let weak = client.this.clone();
        *client.task_added_match.borrow_mut() = client.manager.on_signal("TaskAdded", move |message: &Message| {
            let Some(client) = weak.upgrade() else { return };
            // TaskAdded is "s".
            if let Some(path) = variant::argument::<String>(message, 0) {
                if !client.tasks.borrow().contains_key(&path) {
                    client.attach(&path, None, false);
                }
            }
        });
        let weak = client.this.clone();
        *client.history_changed_match.borrow_mut() = client.manager.on_signal("HistoryChanged", move |message: &Message| {
            let Some(client) = weak.upgrade() else { return };
            if let Ok((can_undo, can_redo)) = message.body().deserialize::<(bool, bool)>() {
                client.set_history(can_undo, can_redo);
            }
        });

        // The daemon's history is what counts while it runs; its stacks go with it.
        let weak = client.this.clone();
        *client.watch.borrow_mut() = Some(bus.watch_name(SERVICE, move |owner: &str| {
            let Some(client) = weak.upgrade() else { return };
            let up = !owner.is_empty();
            if up == client.daemon_up.get() {
                return;
            }
            client.daemon_up.set(up);
            if !up {
                client.set_history(false, false);
                // A daemon that died mid-task never sends Finished.
                let active = client.active.borrow().clone();
                for task in active {
                    task.finish(&finish_snapshot(libc::ECONNRESET, &tr("The file operations service stopped.")));
                }
                return;
            }
            client.query_history();
            let weak = client.this.clone();
            let manager = client.manager.clone();
            client.call(&manager, "TaskPaths", Vec::new(), move |reply| {
                let Some(client) = weak.upgrade() else { return };
                for path in bus::value::<Vec<String>>(&reply, 0).unwrap_or_default() {
                    if !client.tasks.borrow().contains_key(&path) {
                        client.attach(&path, None, false);
                    }
                }
            });
        }));
        client
    }

    // Calls the method and keeps the call alive until its reply came.
    fn call(&self, proxy: &Proxy, method: &str, arguments: Arguments, done: impl FnOnce(Reply) + 'static) {
        let id = self.next_call.get();
        self.next_call.set(id + 1);
        let weak = self.this.clone();
        let pending = proxy.call_arguments_async(method, &arguments, move |reply| {
            done(reply);
            // Not from inside the slot's own callback.
            event_loop::post(move || {
                if let Some(client) = weak.upgrade() {
                    client.calls.borrow_mut().remove(&id);
                }
            });
        });
        self.calls.borrow_mut().insert(id, pending);
    }

    pub fn undo_available(&self) -> bool {
        self.can_undo.get()
    }

    pub fn redo_available(&self) -> bool {
        self.can_redo.get()
    }

    /// Tasks this process presents that have not finished yet.
    pub fn active_task_count(&self) -> i32 {
        self.active.borrow().len() as i32
    }

    fn query_history(&self) {
        let weak = self.this.clone();
        let manager = self.manager.clone();
        let again = manager.clone();
        let call = manager.call_arguments_async("CanUndo", &Vec::new(), move |undo_reply| {
            let Some(client) = weak.upgrade() else { return };
            let can_undo = bus::value::<bool>(&undo_reply, 0).unwrap_or(false);
            let weak = client.this.clone();
            let call = again.call_arguments_async("CanRedo", &Vec::new(), move |redo_reply| {
                if let Some(client) = weak.upgrade() {
                    client.set_history(can_undo, bus::value::<bool>(&redo_reply, 0).unwrap_or(false));
                }
            });
            *client.history_call.borrow_mut() = call;
        });
        *self.history_call.borrow_mut() = call;
    }

    fn set_history(&self, can_undo: bool, can_redo: bool) {
        if self.can_undo.get() == can_undo && self.can_redo.get() == can_redo {
            return;
        }
        self.can_undo.set(can_undo);
        self.can_redo.set(can_redo);
        self.history_changed.fire();
    }

    fn is_probe(&self, path: &str, probe: &OperationTaskPtr) -> bool {
        self.tasks.borrow().get(path).and_then(Weak::upgrade).is_some_and(|current| Rc::ptr_eq(&current, probe))
    }

    fn attach(&self, path: &str, task: Option<OperationTaskPtr>, submitted: bool) -> OperationTaskPtr {
        // The daemon's TaskAdded can come before the Submit reply: the submitted
        // task then takes the place of the probe made for the announcement.
        let known = self.tasks.borrow().get(path).and_then(Weak::upgrade);
        if let Some(existing) = known {
            if task.as_ref().is_none_or(|task| Rc::ptr_eq(&existing, task)) {
                return existing;
            }
        }

        // Every task has a path of its own: the ones nobody holds any more would
        // otherwise stay for the session.
        self.tasks.borrow_mut().retain(|_, task| task.strong_count() > 0);

        let Some(task) = task else {
            // Announced by the daemon: presented here only when its submitter is
            // gone, so a task never runs unseen; the submitter presents its own.
            let probe = OperationTask::new(VariantMap::new());
            self.tasks.borrow_mut().insert(path.to_owned(), Rc::downgrade(&probe));
            let proxy = Proxy::new(self.bus.as_ref(), SERVICE, path, TASK_INTERFACE);
            let weak = self.this.clone();
            let (probe_again, path_owned) = (probe.clone(), path.to_owned());
            self.call(&proxy, "GetSnapshot", Vec::new(), move |reply| {
                let Some(client) = weak.upgrade() else { return };
                let snapshot = bus::value::<VariantMap>(&reply, 0);
                let owner = snapshot.as_ref().map(|snapshot| text(snapshot, "owner")).unwrap_or_default();
                if !client.is_probe(&path_owned, &probe_again) {
                    return;
                }
                let unique = client.bus.as_ref().map(Bus::unique_name).unwrap_or_default();
                let Some(snapshot) = snapshot.filter(|_| owner != unique) else {
                    client.tasks.borrow_mut().remove(&path_owned);
                    return;
                };
                let bus_proxy = Proxy::new(
                    client.bus.as_ref(),
                    "org.freedesktop.DBus",
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                );
                let weak = client.this.clone();
                let (probe, path) = (probe_again.clone(), path_owned.clone());
                client.call(&bus_proxy, "NameHasOwner", vec![variant::string(&owner)], move |owned| {
                    let Some(client) = weak.upgrade() else { return };
                    if !client.is_probe(&path, &probe) {
                        return;
                    }
                    if bus::value::<bool>(&owned, 0).unwrap_or(false) {
                        client.tasks.borrow_mut().remove(&path);
                        return;
                    }
                    probe.apply(&snapshot);
                    probe.attach(client.bus.as_ref(), &path);
                    client.announce(&probe);
                });
            });
            return probe;
        };

        self.tasks.borrow_mut().insert(path.to_owned(), Rc::downgrade(&task));
        task.attach(self.bus.as_ref(), path);
        if submitted {
            self.announce(&task);
        }
        task
    }

    fn announce(&self, task: &OperationTaskPtr) {
        // Counted before task_added, so whoever reacts to it never sees it missing.
        let listed = self.active.borrow().iter().any(|active| Rc::ptr_eq(active, task));
        if !task.is_finished() && !listed {
            self.active.borrow_mut().push(task.clone());
            let weak_task = Rc::downgrade(task);
            let weak = self.this.clone();
            let subscription: Rc<RefCell<Option<Subscription>>> = Rc::new(RefCell::new(None));
            let keep = subscription.clone();
            let connection = task.finished.connect(move |_| {
                if let Some(client) = weak.upgrade() {
                    if let Some(finished) = weak_task.upgrade() {
                        client.active.borrow_mut().retain(|active| !Rc::ptr_eq(active, &finished));
                    }
                    let count = client.active.borrow().len() as i32;
                    client.active_task_count_changed.emit(&count);
                }
                // The subscription goes with the next loop turn, not inside its own call.
                let keep = keep.clone();
                event_loop::post(move || {
                    *keep.borrow_mut() = None;
                });
            });
            *subscription.borrow_mut() = Some(connection);
            let count = self.active.borrow().len() as i32;
            self.active_task_count_changed.emit(&count);
        }
        self.task_added.emit(task);
    }

    pub fn submit(
        &self,
        operation: Operation,
        sources: &[String],
        destination: &str,
        conflict: ConflictPolicy,
    ) -> OperationTaskPtr {
        let task = OperationTask::new(initial_snapshot(operation_name(operation), sources, destination));
        if self.bus.is_none() {
            task.finish(&finish_snapshot(libc::ENOTCONN, &tr("The session bus cannot be reached.")));
            return task;
        }

        let weak = self.this.clone();
        let pending = task.clone();
        let arguments: Arguments = vec![
            i32_value(operation as i32),
            variant::string_list(sources),
            variant::string(destination),
            i32_value(conflict as i32),
        ];
        self.call(&self.manager, "Submit", arguments, move |reply| {
            let Some(client) = weak.upgrade() else { return };
            match bus::value::<OwnedObjectPath>(&reply, 0) {
                Some(path) => {
                    client.attach(path.as_str(), Some(pending), true);
                }
                None => {
                    pending.finish(&finish_snapshot(libc::EIO, &bus::error_of_reply(&reply).message));
                    client.announce(&pending);
                }
            }
        });
        task
    }

    pub fn copy(&self, sources: &[String], destination: &str) -> OperationTaskPtr {
        self.submit(Operation::Copy, sources, destination, ConflictPolicy::Ask)
    }

    pub fn move_to(&self, sources: &[String], destination: &str) -> OperationTaskPtr {
        self.submit(Operation::Move, sources, destination, ConflictPolicy::Ask)
    }

    pub fn link(&self, sources: &[String], destination: &str) -> OperationTaskPtr {
        self.submit(Operation::Link, sources, destination, ConflictPolicy::Ask)
    }

    pub fn remove(&self, sources: &[String]) -> OperationTaskPtr {
        self.submit(Operation::Delete, sources, "", ConflictPolicy::Fail)
    }

    pub fn mkdir(&self, destination: &str) -> OperationTaskPtr {
        self.submit(Operation::Mkdir, &[], destination, ConflictPolicy::Fail)
    }

    pub fn rename(&self, source: &str, destination: &str) -> OperationTaskPtr {
        self.submit(Operation::Rename, &[source.to_owned()], destination, ConflictPolicy::Ask)
    }

    pub fn trash(&self, sources: &[String]) -> OperationTaskPtr {
        self.submit(Operation::Trash, sources, "", ConflictPolicy::Fail)
    }

    pub fn restore(&self, sources: &[String]) -> OperationTaskPtr {
        self.submit(Operation::Restore, sources, "", ConflictPolicy::Ask)
    }

    pub fn empty_trash(&self) -> OperationTaskPtr {
        self.submit(Operation::EmptyTrash, &[], "", ConflictPolicy::Fail)
    }

    /// `operation` 0 compresses the sources into the output, 1 extracts the one source.
    pub fn archive(&self, operation: i32, sources: &[String], output_path: &str) -> OperationTaskPtr {
        let snapshot = initial_snapshot(if operation == 0 { "compress" } else { "extract" }, sources, output_path);
        let task = OperationTask::new(snapshot);
        if self.bus.is_none() {
            return task;
        }
        let weak = self.this.clone();
        let pending = task.clone();
        let arguments: Arguments =
            vec![i32_value(operation), variant::string_list(sources), variant::string(output_path)];
        self.call(&self.manager, "SubmitArchive", arguments, move |reply| {
            let Some(client) = weak.upgrade() else { return };
            match bus::value::<OwnedObjectPath>(&reply, 0) {
                Some(path) => {
                    client.attach(path.as_str(), Some(pending), true);
                }
                None => {
                    pending.finish(&finish_snapshot(libc::EIO, &bus::error_of_reply(&reply).message));
                    client.announce(&pending);
                }
            }
        });
        task
    }

    pub fn undo(&self) {
        if !self.can_undo.get() {
            return;
        }
        self.take_back("Undo");
    }

    pub fn redo(&self) {
        if !self.can_redo.get() {
            return;
        }
        self.take_back("Redo");
    }

    fn take_back(&self, method: &str) {
        let weak = self.this.clone();
        self.call(&self.manager, method, Vec::new(), move |reply| {
            let Some(client) = weak.upgrade() else { return };
            // "/" means there was nothing to take back.
            if let Some(path) = bus::value::<OwnedObjectPath>(&reply, 0) {
                if path.as_str() != "/" {
                    client.attach(path.as_str(), Some(OperationTask::new(VariantMap::new())), true);
                }
            }
        });
    }
}
