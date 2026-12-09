// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The installed applications: every .desktop file in the user's and the
//! system's applications folders, and the application bundles in
//! ~/Applications and /Applications when an entry runs them, read on a
//! thread and read again when they change or the session language does.
//!
//! What a program asks of it is answered at once from the last reading;
//! [`ApplicationRegistry::run`] has to run beside it on the program's
//! executor, to take in new readings and follow the folders.
//!
//! So far this holds what launching applications needs: looking entries up
//! by id and path, and bundles. Menus' sorted list and matching windows to
//! their applications are still to come.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::CString;
use std::future::Future;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use async_io::{Async, Timer};
use event_listener::Event;
use futures_lite::{FutureExt, StreamExt, future};
use zbus::{Connection, MatchRule, MessageStream};

use crate::application_bundle::{self, BUNDLE_TYPE};
use crate::desktop_entry::DesktopEntry;
use crate::language;
use crate::paths;

const DEBOUNCE: Duration = Duration::from_millis(100);
const WATCH_RETRY: Duration = Duration::from_millis(2000);
const WATCH_RETRY_LIMIT: Duration = Duration::from_millis(60000);
// How long a bundle outside the Applications folders, such as on a disk
// image, is taken as read before it is checked again.
const OTHER_BUNDLE_RECHECK: Duration = Duration::from_secs(2);

/// The installed applications; clones share one registry.
#[derive(Clone)]
pub struct ApplicationRegistry {
    shared: Arc<Shared>,
}

struct Shared {
    directories: Vec<String>,
    bundle_directories: Vec<String>,
    // One instance serves every watch; none when the system has none left.
    inotify: Option<Async<OwnedFd>>,
    state: Mutex<State>,
    // What the reading threads hand back, for run() to take in.
    arrivals: Mutex<Vec<Arrival>>,
    // Rung for run() when something arrived or a timer moved.
    wake: Event,
    // Told after each reading is taken in, and when a bundle outside the
    // Applications folders reads differently.
    listeners: Mutex<Vec<(u64, Listener)>>,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// Keeps a listener [`ApplicationRegistry::subscribe`] added; dropped, it
/// stops it.
pub struct ChangeListener {
    shared: Weak<Shared>,
    id: u64,
}

impl Drop for ChangeListener {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.listeners.lock().unwrap_or_else(|error| error.into_inner()).retain(|(id, _)| *id != self.id);
        }
    }
}

enum Arrival {
    Scanned(Vec<DesktopEntry>),
    OtherBundle(String, Option<DesktopEntry>),
}

#[derive(Default)]
struct State {
    loading: bool,
    scan_pending: bool,
    scan_queued: bool,
    language: String,
    by_id: BTreeMap<String, Arc<DesktopEntry>>,
    by_path: BTreeMap<String, Arc<DesktopEntry>>,
    entries: Vec<Arc<DesktopEntry>>,
    bundle_handler: Option<Arc<DesktopEntry>>,
    other_bundles: BTreeMap<String, OtherBundle>,
    watchers: Watchers,
    // The watches of the folders, made again after each reading.
    watches: Vec<u64>,
    debounce: Option<Instant>,
    // Brings back the watches that could not be made, such as when the
    // user's inotify watches ran out.
    watch_retry: Option<Instant>,
    watch_retry_delay: Duration,
}

// A bundle outside the Applications folders, as last read.
#[derive(Default)]
struct OtherBundle {
    entry: Option<Arc<DesktopEntry>>,
    read: Option<Instant>,
    pending: bool,
    // Sees the folder go, or the disk image it is on ejected.
    watch: Option<u64>,
}

// What a watched folder's change means.
#[derive(Clone)]
enum Purpose {
    Rescan,
    // Only a change of this entry.
    RescanFor(String),
    OtherBundle(String),
}

#[derive(Default)]
struct Watchers {
    by_id: BTreeMap<u64, (i32, Purpose)>,
    // Watches per inotify descriptor; inotify gives one per folder.
    users: HashMap<i32, usize>,
    next_id: u64,
}

const WATCH_MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

fn is_directory(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// ~/.local/share/applications, then the system's.
pub fn desktop_paths() -> Vec<String> {
    let mut result = vec![paths::lexically_normal(&format!("{}/applications", paths::data_home()))];
    for directory in paths::data_directories() {
        let path = paths::lexically_normal(&format!("{directory}/applications"));
        if !result.contains(&path) {
            result.push(path);
        }
    }
    result
}

// An entry that runs bundles.
fn opens_bundles(entry: &DesktopEntry) -> bool {
    !entry.hidden && !entry.bundle && !entry.exec.is_empty() && entry.mime_types.iter().any(|t| t == BUNDLE_TYPE)
}

// Trimmed and in lower case, as ids are compared when their case differs.
fn normalized(value: &str) -> String {
    value.trim_matches([' ', '\t', '\r', '\n']).to_lowercase()
}

// Every regular file under `root` whose name has the .desktop extension,
// sorted; folders that cannot be read are passed over, and the walk ends
// at any other error. Linked folders are not entered.
fn desktop_files(root: &str) -> Vec<String> {
    fn walk(folder: &str, files: &mut Vec<String>, root: bool) -> bool {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return true,
            Err(_) => return root,
        };
        for entry in entries {
            let Ok(entry) = entry else { return false };
            let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
            let name = paths::file_name(&path);
            if name.len() > 8 && name.ends_with(".desktop") && std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
                files.push(path.clone());
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !walk(&path, files, false) {
                return false;
            }
        }
        true
    }
    let mut files = Vec::new();
    walk(root, &mut files, true);
    files.sort();
    files
}

// The folders under `root`, in no order, linked ones too but not what is in
// those; as desktop_files() walks them.
fn folders_under(root: &str) -> Vec<String> {
    fn walk(folder: &str, folders: &mut Vec<String>) -> bool {
        let entries = match std::fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(error) => return error.kind() == std::io::ErrorKind::PermissionDenied,
        };
        for entry in entries {
            let Ok(entry) = entry else { return false };
            let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
            if is_directory(&path) {
                folders.push(path.clone());
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !walk(&path, folders) {
                return false;
            }
        }
        true
    }
    let mut folders = Vec::new();
    walk(root, &mut folders);
    folders
}

// The entries of a folder, by path; nothing when it cannot be read.
fn folder_entries(folder: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut result = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { break };
        let separator = if folder.ends_with('/') { "" } else { "/" };
        result.push(format!("{folder}{separator}{}", entry.file_name().to_string_lossy()));
    }
    result
}

fn scan_bundles(directory: &str, handler: &DesktopEntry) -> Vec<DesktopEntry> {
    let mut found: Vec<String> = folder_entries(directory)
        .into_iter()
        .filter(|path| !application_bundle::bundle_path(path).is_empty() && is_directory(path))
        .collect();
    found.sort();
    found.iter().filter_map(|path| application_bundle::read(path, handler)).collect()
}

fn scan(directories: &[String], bundle_directories: &[String], language: &str) -> Vec<DesktopEntry> {
    let mut results = Vec::new();
    let mut selected = BTreeSet::new();
    for root in directories {
        if !is_directory(root) {
            continue;
        }
        for path in desktop_files(root) {
            let id = path[root.len() + 1..path.len() - ".desktop".len()].replace('/', "-");
            if selected.contains(&id) {
                continue;
            }
            let Ok(contents) = std::fs::read(&path) else { continue };
            if let Some(entry) = DesktopEntry::parse(&id, &path, &String::from_utf8_lossy(&contents), language) {
                selected.insert(id);
                results.push(entry);
            }
        }
    }

    // Without a program that runs them, bundles keep their names and icons
    // and have no command.
    let handler = results.iter().find(|entry| opens_bundles(entry)).cloned().unwrap_or_default();
    for directory in bundle_directories {
        results.extend(scan_bundles(directory, &handler));
    }
    results
}

// Runs `work` on a thread of its own, or here when no thread can be made.
fn on_thread(work: impl FnOnce() + Send + 'static) {
    let work = Arc::new(Mutex::new(Some(work)));
    let spawned = {
        let work = work.clone();
        std::thread::Builder::new().name("applications".into()).spawn(move || {
            if let Some(work) = work.lock().unwrap_or_else(|e| e.into_inner()).take() {
                work();
            }
        })
    };
    if spawned.is_err() {
        if let Some(work) = work.lock().unwrap_or_else(|e| e.into_inner()).take() {
            work();
        }
    }
}

impl ApplicationRegistry {
    /// The registry of the user's and the system's applications folders
    /// and bundle folders. It starts reading them at once.
    pub fn system() -> Self {
        Self::new(desktop_paths(), application_bundle::applications_directories())
    }

    /// A registry of other folders, for tests.
    pub fn new(directories: Vec<String>, bundle_directories: Vec<String>) -> Self {
        // SAFETY: inotify_init1 takes flags only; a descriptor it returns is ours.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        let inotify = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) }).and_then(|fd| Async::new(fd).ok());
        let registry = ApplicationRegistry {
            shared: Arc::new(Shared {
                directories,
                bundle_directories,
                inotify,
                state: Mutex::new(State { watch_retry_delay: WATCH_RETRY, ..Default::default() }),
                arrivals: Mutex::new(Vec::new()),
                wake: Event::new(),
                listeners: Mutex::new(Vec::new()),
            }),
        };
        {
            let mut state = registry.shared.lock();
            registry.shared.monitor_paths(&mut state);
            registry.shared.start_scan(&mut state);
        }
        registry
    }

    /// Takes in what the threads read, follows the folders and the session
    /// language, and reads again when they change; runs until dropped. The
    /// language is followed on `connection`, from danphe-services.
    pub fn run(&self, connection: Option<Connection>) -> impl Future<Output = ()> + Send + 'static {
        let shared = self.shared.clone();
        async move { shared.run(connection).await }
    }

    /// Until the first reading has arrived, and while another runs.
    pub fn is_loading(&self) -> bool {
        self.shared.lock().loading
    }

    /// Whether an entry runs application bundles.
    pub fn runs_bundles(&self) -> bool {
        self.shared.lock().bundle_handler.is_some()
    }

    /// Every entry, the ones menus leave out included.
    pub fn entries(&self) -> Vec<Arc<DesktopEntry>> {
        self.shared.lock().entries.clone()
    }

    /// An exact id first, then one that differs only in case; a path to a
    /// bundle outside the Applications folders is read on a thread, nothing
    /// until then.
    pub fn by_id(&self, id: &str) -> Option<Arc<DesktopEntry>> {
        let mut state = self.shared.lock();
        if let Some(entry) = installed_by_id(&state, id) {
            return Some(entry);
        }
        // A bundle's id is its path.
        if id.starts_with('/') {
            return self.shared.other_bundle(&mut state, &application_bundle::bundle_path(id));
        }
        None
    }

    /// As by_id, but never a bundle outside the Applications folders.
    pub fn installed_by_id(&self, id: &str) -> Option<Arc<DesktopEntry>> {
        installed_by_id(&self.shared.lock(), id)
    }

    /// The entry read from the file at `path`; a bundle outside the
    /// Applications folders is read on a thread: nothing until then, and
    /// checked again when asked for later.
    pub fn by_path(&self, path: &str) -> Option<Arc<DesktopEntry>> {
        if path.is_empty() {
            return None;
        }
        let mut state = self.shared.lock();
        if let Some(entry) = state.by_path.get(&paths::absolute_normal(path)) {
            return Some(entry.clone());
        }
        self.shared.other_bundle(&mut state, &application_bundle::bundle_path(path))
    }

    /// The bundle at `path`, read now when it is not installed; nothing when
    /// it is no bundle.
    pub fn read_bundle(&self, path: &str) -> Option<Arc<DesktopEntry>> {
        let bundle = application_bundle::bundle_path(path);
        if bundle.is_empty() {
            return None;
        }
        let handler = {
            let state = self.shared.lock();
            if let Some(entry) = state.by_path.get(&bundle) {
                return Some(entry.clone());
            }
            state.bundle_handler.as_deref().cloned().unwrap_or_default()
        };
        let mut entry = application_bundle::read(&bundle, &handler)?;
        entry.no_display = true;
        Some(Arc::new(entry))
    }

    /// Calls `listener` after each reading is taken in, and when a bundle
    /// outside the Applications folders reads differently: on the thread
    /// [`ApplicationRegistry::run`] runs on, while the returned value is
    /// kept.
    pub fn subscribe(&self, listener: impl Fn() + Send + Sync + 'static) -> ChangeListener {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.shared.listeners.lock().unwrap_or_else(|error| error.into_inner()).push((id, Arc::new(listener)));
        ChangeListener { shared: Arc::downgrade(&self.shared), id }
    }

    /// Reads the folders again shortly, once changes have settled.
    pub fn schedule_scan(&self) {
        let mut state = self.shared.lock();
        self.shared.schedule_scan(&mut state);
    }
}

fn installed_by_id(state: &State, id: &str) -> Option<Arc<DesktopEntry>> {
    if let Some(entry) = state.by_id.get(id) {
        return Some(entry.clone());
    }
    if id.starts_with('/') {
        return state.by_path.get(&paths::absolute_normal(id)).cloned();
    }
    let lower = normalized(id);
    state.by_id.iter().find(|(key, _)| normalized(key) == lower).map(|(_, entry)| entry.clone())
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn arrive(&self, arrival: Arrival) {
        self.arrivals.lock().unwrap_or_else(|error| error.into_inner()).push(arrival);
        self.wake.notify(usize::MAX);
    }

    fn schedule_scan(&self, state: &mut State) {
        state.debounce = Some(Instant::now() + DEBOUNCE);
        self.wake.notify(usize::MAX);
    }

    fn start_scan(self: &Arc<Self>, state: &mut State) {
        if state.loading && state.scan_pending {
            state.scan_queued = true;
            return;
        }
        state.loading = true;
        state.scan_pending = true;
        state.language = language::display_language();
        let (directories, bundle_directories, language) =
            (self.directories.clone(), self.bundle_directories.clone(), state.language.clone());
        let shared = self.clone();
        on_thread(move || {
            let results = scan(&directories, &bundle_directories, &language);
            shared.arrive(Arrival::Scanned(results));
        });
    }

    fn apply_scan(self: &Arc<Self>, state: &mut State, results: Vec<DesktopEntry>) {
        state.loading = false;
        state.scan_pending = false;
        state.by_id.clear();
        state.by_path.clear();
        state.entries.clear();
        state.bundle_handler = None;
        for entry in results {
            let entry = Arc::new(entry);
            state.by_id.insert(entry.id.clone(), entry.clone());
            state.by_path.insert(paths::absolute_normal(&entry.path), entry.clone());
            state.entries.push(entry);
        }
        state.bundle_handler = state.entries.iter().find(|entry| opens_bundles(entry)).cloned();
        // Their command is the handler's, which may have changed.
        for other in state.other_bundles.values_mut() {
            other.read = None;
        }

        self.monitor_paths(state);
        if state.scan_queued {
            state.scan_queued = false;
            self.start_scan(state);
        }
    }

    // A bundle outside the Applications folders: a disk image may hang, so
    // it is never read on the caller's thread.
    fn other_bundle(self: &Arc<Self>, state: &mut State, path: &str) -> Option<Arc<DesktopEntry>> {
        if path.is_empty() {
            return None;
        }
        if let Some(entry) = state.by_path.get(path) {
            return Some(entry.clone());
        }
        let handler = state.bundle_handler.as_deref().cloned().unwrap_or_default();
        let other = state.other_bundles.entry(path.to_owned()).or_default();
        if !other.pending && other.read.is_none_or(|read| read.elapsed() > OTHER_BUNDLE_RECHECK) {
            other.read = Some(Instant::now());
            other.pending = true;
            let (shared, path) = (self.clone(), path.to_owned());
            on_thread(move || {
                let entry = application_bundle::read(&path, &handler);
                shared.arrive(Arrival::OtherBundle(path, entry));
            });
        }
        other.entry.clone()
    }

    // True when the bundle reads differently than before.
    fn other_bundle_read(&self, state: &mut State, path: String, mut entry: Option<DesktopEntry>) -> bool {
        // Kept out of menus: only the Applications folders hold installed
        // applications.
        if let Some(entry) = &mut entry {
            entry.no_display = true;
        }
        let watch = state.other_bundles.get(&path).and_then(|other| other.watch);
        let new_watch = match (&entry, watch) {
            // Made here once a read on a thread got through, so the folder answers.
            (Some(_), None) => self.watch(state, &path, Purpose::OtherBundle(path.clone())),
            (None, Some(watch)) => {
                self.unwatch(state, watch);
                None
            }
            (_, watch) => watch,
        };
        let other = state.other_bundles.entry(path).or_default();
        other.pending = false;
        other.watch = new_watch;
        let same = match (&other.entry, &entry) {
            (None, None) => true,
            (Some(old), Some(new)) => old.name == new.name && old.icon == new.icon && old.exec == new.exec,
            _ => false,
        };
        if !same {
            other.entry = entry.map(Arc::new);
        }
        !same
    }

    fn watch(&self, state: &mut State, directory: &str, purpose: Purpose) -> Option<u64> {
        let inotify = self.inotify.as_ref()?;
        let path = CString::new(directory).ok()?;
        // SAFETY: a valid descriptor and NUL-terminated path.
        let descriptor = unsafe { libc::inotify_add_watch(inotify.as_raw_fd(), path.as_ptr(), WATCH_MASK) };
        if descriptor < 0 {
            return None;
        }
        let watchers = &mut state.watchers;
        *watchers.users.entry(descriptor).or_default() += 1;
        watchers.next_id += 1;
        watchers.by_id.insert(watchers.next_id, (descriptor, purpose));
        Some(watchers.next_id)
    }

    fn unwatch(&self, state: &mut State, id: u64) {
        let Some((descriptor, _)) = state.watchers.by_id.remove(&id) else { return };
        let users = state.watchers.users.entry(descriptor).or_default();
        *users = users.saturating_sub(1);
        if *users == 0 {
            state.watchers.users.remove(&descriptor);
            if let Some(inotify) = &self.inotify {
                // SAFETY: a valid descriptor; a watch already gone is harmless.
                unsafe { libc::inotify_rm_watch(inotify.as_raw_fd(), descriptor) };
            }
        }
    }

    fn monitor_paths(&self, state: &mut State) {
        for id in std::mem::take(&mut state.watches) {
            self.unwatch(state, id);
        }
        let mut complete = true;
        let mut watch = |state: &mut State, path: &str, purpose: Purpose| match self.watch(state, path, purpose) {
            Some(id) => state.watches.push(id),
            None => complete = false,
        };

        for root in &self.directories {
            if !is_directory(root) {
                // The closest folder that exists sees the applications
                // folder appear.
                let mut parent = root.as_str();
                while !paths::parent_path(parent).is_empty()
                    && parent != paths::parent_path(parent)
                    && !is_directory(parent)
                {
                    parent = paths::parent_path(parent);
                }
                if is_directory(parent) {
                    watch(state, parent, Purpose::Rescan);
                }
                continue;
            }
            watch(state, root, Purpose::Rescan);
            for folder in folders_under(root) {
                watch(state, &folder, Purpose::Rescan);
            }
        }

        // Copies arrive in them whole, renamed into place, so their own
        // entries are all there is to follow.
        for bundle_directory in &self.bundle_directories {
            if is_directory(bundle_directory) {
                watch(state, bundle_directory, Purpose::Rescan);
                // A bundle written in place, by an archive tool or a
                // recursive copy, shows its folder before its Info.plist.
                for path in folder_entries(bundle_directory) {
                    let path = paths::absolute_normal(&path);
                    if application_bundle::bundle_path(&path).is_empty()
                        || !is_directory(&path)
                        || state.by_path.contains_key(&path)
                    {
                        continue;
                    }
                    watch(state, &path, Purpose::Rescan);
                    let contents = format!("{path}/Contents");
                    if is_directory(&contents) {
                        watch(state, &contents, Purpose::Rescan);
                    }
                }
            } else {
                let name = paths::file_name(bundle_directory).to_owned();
                watch(state, paths::parent_path(bundle_directory), Purpose::RescanFor(name));
            }
        }

        if complete {
            state.watch_retry = None;
            state.watch_retry_delay = WATCH_RETRY;
        } else if state.watch_retry.is_none() {
            state.watch_retry = Some(Instant::now() + state.watch_retry_delay);
        }
    }

    // What inotify has to say, each event to the watches of its folder.
    fn read_inotify(self: &Arc<Self>) {
        let Some(inotify) = &self.inotify else { return };
        let mut events = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            // SAFETY: the buffer is valid for writes of its length.
            let size = unsafe { libc::read(inotify.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
            if size <= 0 {
                break;
            }
            let mut offset = 0;
            let header = std::mem::size_of::<libc::inotify_event>();
            while offset + header <= size as usize {
                // SAFETY: the kernel wrote a whole event header here; it may
                // be unaligned in the byte buffer.
                let event: libc::inotify_event = unsafe { std::ptr::read_unaligned(buffer[offset..].as_ptr().cast()) };
                let name_bytes = &buffer[offset + header..(offset + header + event.len as usize).min(size as usize)];
                let name = name_bytes.split(|&c| c == 0).next().unwrap_or_default();
                events.push((event.wd, event.mask, String::from_utf8_lossy(name).into_owned()));
                offset += header + event.len as usize;
            }
        }

        let mut state = self.lock();
        for (descriptor, mask, name) in events {
            if mask & libc::IN_Q_OVERFLOW != 0 {
                continue;
            }
            let own = mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0;
            let changed = if own { String::new() } else { name };
            let purposes: Vec<Purpose> = state
                .watchers
                .by_id
                .values()
                .filter(|(watched, _)| *watched == descriptor)
                .map(|(_, purpose)| purpose.clone())
                .collect();
            for purpose in purposes {
                match purpose {
                    Purpose::Rescan => self.schedule_scan(&mut state),
                    Purpose::RescanFor(wanted) if wanted == changed => self.schedule_scan(&mut state),
                    Purpose::RescanFor(_) => {}
                    Purpose::OtherBundle(path) => {
                        if !changed.is_empty() && changed != "Contents" {
                            continue;
                        }
                        if let Some(other) = state.other_bundles.get_mut(&path) {
                            other.read = None;
                        }
                        let _ = self.other_bundle(&mut state, &path);
                    }
                }
            }
        }
    }

    fn take_in(self: &Arc<Self>) {
        let arrivals = std::mem::take(&mut *self.arrivals.lock().unwrap_or_else(|error| error.into_inner()));
        let mut state = self.lock();
        let mut changes = 0;
        for arrival in arrivals {
            match arrival {
                Arrival::Scanned(results) => {
                    self.apply_scan(&mut state, results);
                    changes += 1;
                }
                Arrival::OtherBundle(path, entry) => {
                    if self.other_bundle_read(&mut state, path, entry) {
                        changes += 1;
                    }
                }
            }
        }
        if changes > 0 {
            // Told outside the lock, so a listener may ask the registry.
            drop(state);
            let listeners: Vec<Listener> = self
                .listeners
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .iter()
                .map(|(_, listener)| listener.clone())
                .collect();
            for _ in 0..changes {
                for listener in &listeners {
                    listener();
                }
            }
            state = self.lock();
        }
        let now = Instant::now();
        if state.debounce.is_some_and(|at| at <= now) {
            state.debounce = None;
            self.start_scan(&mut state);
        }
        if state.watch_retry.is_some_and(|at| at <= now) {
            state.watch_retry = None;
            state.watch_retry_delay = (state.watch_retry_delay * 2).min(WATCH_RETRY_LIMIT);
            let watched = state.watches.len();
            self.monitor_paths(&mut state);
            // What changed in a folder while it went unwatched is only seen
            // by reading it again.
            if state.watches.len() > watched {
                self.schedule_scan(&mut state);
            }
        }
    }

    fn language_changed(&self) {
        let mut state = self.lock();
        if language::display_language() != state.language {
            self.schedule_scan(&mut state);
        }
    }

    async fn run(self: Arc<Self>, connection: Option<Connection>) {
        let mut language = match connection {
            Some(connection) => language_changes(&connection).await,
            None => None,
        };
        enum Woken {
            Inotify,
            Language(bool),
            Other,
        }
        loop {
            let listener = self.wake.listen();
            self.take_in();
            let deadline = {
                let state = self.lock();
                [state.debounce, state.watch_retry].into_iter().flatten().min()
            };
            let inotify = async {
                match &self.inotify {
                    Some(inotify) if inotify.readable().await.is_ok() => Woken::Inotify,
                    _ => future::pending().await,
                }
            };
            let signal = async {
                match &mut language {
                    Some(stream) => Woken::Language(stream.next().await.is_some()),
                    None => future::pending().await,
                }
            };
            let timer = async {
                match deadline {
                    Some(deadline) => {
                        Timer::at(deadline).await;
                    }
                    None => future::pending::<()>().await,
                }
                Woken::Other
            };
            let woken = async {
                listener.await;
                Woken::Other
            };
            match inotify.or(signal).or(timer).or(woken).await {
                Woken::Inotify => self.read_inotify(),
                Woken::Language(true) => self.language_changed(),
                // The connection closed.
                Woken::Language(false) => language = None,
                Woken::Other => {}
            }
        }
    }
}

// danphe-services' word that the session language changed.
async fn language_changes(connection: &Connection) -> Option<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.danphe.Services")
        .ok()?
        .path("/org/danphe/Services/Language")
        .ok()?
        .interface("org.danphe.Services.Language")
        .ok()?
        .member("languageChanged")
        .ok()?
        .build();
    MessageStream::for_match_rule(rule, connection, None).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::TemporaryDirectory;

    fn handler() -> String {
        format!("[Desktop Entry]\nType=Application\nName=Bundle Runner\nExec=runner --open %f\nMimeType={BUNDLE_TYPE};\n")
    }

    fn entry(name: &str, exec: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n")
    }

    fn bundle(path: &str, name: &str) {
        std::fs::create_dir_all(format!("{path}/Contents")).unwrap();
        let info = format!("<plist><dict><key>CFBundleName</key><string>{name}</string></dict></plist>");
        std::fs::write(format!("{path}/Contents/Info.plist"), info).unwrap();
    }

    fn settle(registry: &ApplicationRegistry, condition: impl Fn(&ApplicationRegistry) -> bool) -> bool {
        let driver = registry.run(None);
        async_io::block_on(
            async {
                for _ in 0..200 {
                    if condition(registry) {
                        return true;
                    }
                    Timer::after(Duration::from_millis(25)).await;
                }
                condition(registry)
            }
            .or(async {
                driver.await;
                false
            }),
        )
    }

    struct Folders {
        _root: TemporaryDirectory,
        applications: String,
        system: String,
        bundles: String,
    }

    fn folders() -> Folders {
        let root = TemporaryDirectory::new(std::env::temp_dir(), "danphe-test-").unwrap();
        let base = root.path().to_string_lossy().into_owned();
        let folders = Folders {
            applications: format!("{base}/user"),
            system: format!("{base}/system"),
            bundles: format!("{base}/Applications"),
            _root: root,
        };
        std::fs::create_dir_all(format!("{}/vendor", folders.applications)).unwrap();
        std::fs::create_dir_all(&folders.system).unwrap();
        folders
    }

    #[test]
    fn finds_entries_by_id_path_and_case() {
        let f = folders();
        std::fs::write(format!("{}/org.example.Editor.desktop", f.applications), entry("Editor", "editor %F")).unwrap();
        std::fs::write(format!("{}/vendor/tool.desktop", f.applications), entry("Tool", "tool")).unwrap();
        std::fs::write(format!("{}/org.example.Editor.desktop", f.system), entry("System Editor", "x")).unwrap();
        std::fs::write(format!("{}/.desktop", f.system), entry("Nameless", "x")).unwrap();
        let registry = ApplicationRegistry::new(vec![f.applications.clone(), f.system.clone()], vec![f.bundles.clone()]);
        assert!(registry.is_loading());
        assert!(registry.by_id("org.example.Editor").is_none());
        assert!(settle(&registry, |r| !r.is_loading()));

        let editor = registry.by_id("org.example.Editor").unwrap();
        assert_eq!(editor.name, "Editor");
        assert_eq!(registry.by_id(" ORG.example.editor\n").unwrap().id, "org.example.Editor");
        assert_eq!(registry.by_id("vendor-tool").unwrap().name, "Tool");
        let path = format!("{}/vendor/../vendor/tool.desktop", f.applications);
        assert_eq!(registry.by_path(&path).unwrap().id, "vendor-tool");
        assert_eq!(registry.by_id(&path).unwrap().id, "vendor-tool");
        assert_eq!(registry.entries().len(), 2);
        assert!(!registry.runs_bundles());
        assert!(registry.by_id("").is_none());
    }

    #[test]
    fn follows_the_folders() {
        let f = folders();
        let registry = ApplicationRegistry::new(vec![f.applications.clone()], vec![f.bundles.clone()]);
        assert!(settle(&registry, |r| !r.is_loading()));
        std::fs::write(format!("{}/vendor/later.desktop", f.applications), entry("Later", "later")).unwrap();
        assert!(settle(&registry, |r| r.by_id("vendor-later").is_some()));

        // The bundle folder appears, with a bundle in it.
        bundle(&format!("{}/Viewer.app", f.bundles), "Viewer");
        assert!(settle(&registry, |r| r.by_path(&format!("{}/Viewer.app", f.bundles)).is_some()));
        let viewer = registry.by_id(&format!("{}/Viewer.app/", f.bundles)).unwrap();
        assert!(viewer.bundle);
        assert_eq!(viewer.exec, "");

        std::fs::write(format!("{}/runner.desktop", f.applications), handler()).unwrap();
        assert!(settle(&registry, |r| r.runs_bundles()));
        let viewer = registry.by_id(&format!("{}/Viewer.app", f.bundles)).unwrap();
        assert_eq!(viewer.command(), ["runner", "--open", &format!("{}/Viewer.app", f.bundles)]);
    }

    #[test]
    fn reads_other_bundles_on_a_thread() {
        let f = folders();
        let other = format!("{}/elsewhere/Player.app", f.system);
        bundle(&other, "Player");
        let registry = ApplicationRegistry::new(vec![f.applications.clone()], vec![f.bundles.clone()]);
        assert!(settle(&registry, |r| !r.is_loading()));

        let read = registry.read_bundle(&other).unwrap();
        assert_eq!(read.name, "Player");
        assert!(read.no_display);
        assert!(registry.read_bundle("/no/bundle/here").is_none());

        assert!(registry.by_id(&other).is_none());
        assert!(settle(&registry, |r| r.by_id(&other).is_some()));
        assert!(registry.by_path(&other).unwrap().no_display);
    }

    #[test]
    fn tells_its_listeners_of_each_reading() {
        let f = folders();
        let registry = ApplicationRegistry::new(vec![f.applications.clone()], vec![f.bundles.clone()]);
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = told.clone();
        let listener = registry.subscribe(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(settle(&registry, |_| told.load(std::sync::atomic::Ordering::SeqCst) == 1));
        assert!(!registry.is_loading());
        std::fs::write(format!("{}/runner.desktop", f.applications), handler()).unwrap();
        assert!(settle(&registry, |r| r.runs_bundles()));
        assert!(settle(&registry, |_| told.load(std::sync::atomic::Ordering::SeqCst) >= 2));
        // Dropped, the listener hears no more.
        drop(listener);
        let before = told.load(std::sync::atomic::Ordering::SeqCst);
        std::fs::write(format!("{}/later.desktop", f.applications), entry("Later", "later")).unwrap();
        assert!(settle(&registry, |r| r.by_id("later").is_some()));
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), before);
    }
}
