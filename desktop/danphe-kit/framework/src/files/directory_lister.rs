// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Lists a folder, or the whole trash for trash:/, on a pool thread and keeps
//! the listing up to date while auto update is on. A refresh keeps the
//! detected types of files whose kind, size and times are unchanged.

use std::cell::{Ref, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_base::Signal;
use danphe_base::Subscription;
use danphe_base::thread_pool::{Job, ThreadPool};
use danphe_base::timer::Timer;

use super::error::{Error, Result};
use super::file_enumerator::FileEnumerator;
use super::file_item::{FileItem, FileItemList, TypeDetails};
use super::file_system_url::local_path_of;
use super::file_watcher::{Entries, FileWatcher};
use super::helpers::{LARGE_FOLDER, block_helpers, run_on_free_threads};
use super::mime_sniffer::mime_directories;
use super::operation_context::{Cancellation, OperationContext};
use super::path_utils::{absolute_file_path, absolute_path_of, is_directory, modified_ms, os, stat};
use super::posix::is_reg;
use super::trash_directory::trash_watches;
use super::url::Url;
use crate::i18n::tr;

/// What prepares each item further, on the listing's threads.
pub type ItemPreparer = Arc<dyn Fn(&mut FileItem) + Send + Sync>;

// The MIME database as of a listing. The sniffer rereads it at most every
// five seconds, so types detected sooner after a change may be the old ones.
struct TypeDatabase {
    version: String,
    settled: bool,
}

fn current_type_database() -> TypeDatabase {
    let mut version = String::new();
    let mut newest = 0i64;
    for directory in mime_directories() {
        for path in [format!("{directory}/mime.cache"), format!("{directory}/packages")] {
            let Some(st) = stat(path.as_bytes()) else { continue };
            let modified = modified_ms(&st);
            newest = newest.max(modified);
            version.push_str(&format!("{path} {modified}\n"));
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    TypeDatabase { version, settled: now - newest > 6000 }
}

fn is_trash_root(url: &Url) -> bool {
    url.scheme() == "trash" && url.path() == "/"
}

fn existing_ancestor(mut path: Vec<u8>) -> Vec<u8> {
    while !is_directory(&path) {
        let parent = absolute_path_of(&path);
        if parent == path {
            break;
        }
        path = parent;
    }
    path
}

// Stats every item and reads the files whose names do not decide their
// type, spread over helper threads for a first listing or a large folder.
fn prepare_items(
    items: &mut FileItemList,
    previous_by_name: &HashMap<Vec<u8>, Option<&FileItem>>,
    preparer: &Option<ItemPreparer>,
    cancellation: &Cancellation,
) -> Result<()> {
    const BLOCK_SIZE: usize = 64;
    let count = items.len();
    let blocks = count.div_ceil(BLOCK_SIZE);
    // A refresh keeps most types and only stats. Threads cut that from 220 to
    // 40 ms for 50,000 files, for 5-15% more CPU time per refresh; at 10,000
    // they saved nothing.
    let spread = previous_by_name.is_empty() || count >= LARGE_FOLDER;
    let chunks = Mutex::new(items.chunks_mut(BLOCK_SIZE));
    let none = FileItem::default();
    run_on_free_threads(if spread { block_helpers(blocks) } else { 0 }, |stop| {
        let mut details = TypeDetails::new();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            let next = chunks.lock().unwrap_or_else(|e| e.into_inner()).next();
            let Some(block) = next else { return Ok(()) };
            for item in block {
                cancellation.checkpoint()?;
                let old = previous_by_name.get(item.name().as_bytes()).copied().flatten().unwrap_or(&none);
                if !item.prepare_metadata_from(old, Some(&mut details)) {
                    if let Some(preparer) = preparer {
                        preparer(item);
                    }
                }
            }
        }
    })
}

struct Listing {
    items: FileItemList,
    root_item: FileItem,
    url: Url,
    error: Error,
    type_database: String,
    types_settled: bool,
    // What changes the trash, which spans folders on every volume.
    trash_paths: Vec<OsString>,
    trash_entries: Entries,
}

// What a running search found since the last look.
#[derive(Default)]
struct Found {
    items: Mutex<FileItemList>,
}

#[derive(Default)]
struct State {
    url: Url,
    root_item: FileItem,
    items: FileItemList,
    hidden: bool,
    auto_update: bool,
    pending: bool,
    listed: bool,
    last_error: String,
    type_database: String,
    types_settled: bool,
    generation: u64,
    trash_paths: Vec<OsString>,
    trash_entries: Entries,
    context: Option<Arc<AtomicBool>>,
    item_preparer: Option<ItemPreparer>,
    search_root: Url,
    search_words: Vec<String>,
    found: Option<Arc<Found>>,
}

/// Lists a folder and follows it. Lives on its loop's thread, as its
/// signals do.
pub struct DirectoryLister {
    this: Weak<DirectoryLister>,
    state: RefCell<State>,
    watch: Rc<FileWatcher>,
    subscriptions: RefCell<Vec<Subscription>>,
    debounce: Timer,
    retry: Timer,
    found_timer: Timer,
    job: RefCell<Job>,

    pub started: Signal<()>,
    pub completed: Signal<()>,
    pub canceled: Signal<()>,
    pub error: Signal<String>,
    pub items_changed: Signal<()>,
    pub directory_changed: Signal<()>,
}

impl DirectoryLister {
    /// On the calling thread's loop.
    pub fn new() -> Rc<DirectoryLister> {
        let lister = Rc::new_cyclic(|this: &Weak<DirectoryLister>| DirectoryLister {
            this: this.clone(),
            state: RefCell::new(State { auto_update: true, ..State::default() }),
            watch: FileWatcher::new(),
            subscriptions: RefCell::new(Vec::new()),
            debounce: Timer::new(),
            retry: Timer::new(),
            found_timer: Timer::new(),
            job: RefCell::new(Job::default()),
            started: Signal::new(),
            completed: Signal::new(),
            canceled: Signal::new(),
            error: Signal::new(),
            items_changed: Signal::new(),
            directory_changed: Signal::new(),
        });
        lister.debounce.set_single_shot(true);
        lister.debounce.set_interval(Duration::from_millis(40));
        lister.retry.set_interval(Duration::from_millis(2000));
        lister.found_timer.set_interval(Duration::from_millis(100));

        let weak = lister.this.clone();
        let changed = lister.watch.changed.connect(move |_| {
            if let Some(lister) = weak.upgrade() {
                if lister.state.borrow().auto_update {
                    lister.debounce.start();
                }
            }
        });
        let weak = lister.this.clone();
        let failed = lister.watch.error.connect(move |message| {
            if let Some(lister) = weak.upgrade() {
                lister.report_error(message);
            }
        });
        lister.subscriptions.borrow_mut().extend([changed, failed]);

        let weak = lister.this.clone();
        lister.debounce.set_on_timeout(move || {
            if let Some(lister) = weak.upgrade() {
                lister.refresh();
            }
        });
        let weak = lister.this.clone();
        lister.retry.set_on_timeout(move || {
            if let Some(lister) = weak.upgrade() {
                if lister.state.borrow().auto_update {
                    lister.refresh();
                }
            }
        });
        let weak = lister.this.clone();
        lister.found_timer.set_on_timeout(move || {
            if let Some(lister) = weak.upgrade() {
                lister.take_found();
            }
        });
        lister
    }

    /// As given to open_url, or where the listing moved to.
    pub fn url(&self) -> Url {
        self.state.borrow().url.clone()
    }

    pub fn is_listing(&self) -> bool {
        self.job.borrow().is_pending()
    }

    pub fn root_item(&self) -> FileItem {
        self.state.borrow().root_item.clone()
    }

    pub fn items(&self) -> Ref<'_, FileItemList> {
        Ref::map(self.state.borrow(), |state| &state.items)
    }

    pub fn set_show_hidden_files(&self, show: bool) {
        self.state.borrow_mut().hidden = show;
    }

    pub fn set_auto_update(&self, enabled: bool) {
        self.state.borrow_mut().auto_update = enabled;
    }

    /// Runs on the listing's threads, for several items at once, and must
    /// not touch anything of the interface's thread.
    pub fn set_item_preparer(&self, preparer: impl Fn(&mut FileItem) + Send + Sync + 'static) {
        self.state.borrow_mut().item_preparer = Some(Arc::new(preparer));
    }

    fn cancel_listing(&self) {
        let mut state = self.state.borrow_mut();
        if let Some(context) = state.context.take() {
            context.store(true, Ordering::SeqCst);
        }
        // Workers own their inputs and can outlive a view or navigation request.
        self.job.borrow_mut().cancel();
        state.pending = false;
        self.found_timer.stop();
        state.found = None;
    }

    fn take_found(&self) {
        let Some(found) = self.state.borrow().found.clone() else { return };
        let found = std::mem::take(&mut *found.items.lock().unwrap_or_else(|e| e.into_inner()));
        if found.is_empty() {
            return;
        }
        self.state.borrow_mut().items.extend(found);
        self.items_changed.fire();
    }

    // Starts over at `url`, or a search.
    fn restart(&self, url: Option<Url>, search: Option<(Url, Vec<String>)>) {
        {
            let mut state = self.state.borrow_mut();
            state.generation += 1;
        }
        self.cancel_listing();
        self.debounce.stop();
        {
            let mut state = self.state.borrow_mut();
            if let Some(url) = url {
                state.url = url;
                state.search_root = Url::default();
                state.search_words.clear();
            }
            if let Some((root, words)) = search {
                state.search_root = if words.is_empty() { Url::default() } else { root };
                state.search_words = words;
            }
            state.root_item = FileItem::default();
            state.items.clear();
            state.listed = false;
            state.last_error.clear();
        }
        self.watch.clear();
        self.retry.stop();
        self.directory_changed.fire();
        self.refresh();
    }

    pub fn open_url(&self, url: &Url) {
        self.restart(Some(url.clone()), None);
    }

    /// Lists the files at any depth under `root` whose names contain every
    /// word of `text`, in place of the folder's own, which an empty text
    /// lists again. The first search hands found files on while it runs; it
    /// keeps no watch.
    pub fn search(&self, root: &Url, text: &str) {
        let words: Vec<String> = danphe_base::strings::simplified(text)
            .split(' ')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect();
        {
            let state = self.state.borrow();
            if words == state.search_words && (words.is_empty() || *root == state.search_root) {
                return;
            }
        }
        self.restart(None, Some((root.clone(), words)));
    }

    pub fn is_searching(&self) -> bool {
        !self.state.borrow().search_words.is_empty()
    }

    pub fn update_directory(&self, url: &Url) {
        if *url == self.state.borrow().url {
            self.refresh();
        }
    }

    pub fn emit_changes(&self) {
        self.refresh();
    }

    pub fn stop(&self) {
        self.state.borrow_mut().generation += 1;
        self.cancel_listing();
        self.debounce.stop();
        self.retry.stop();
        self.watch.clear();
        self.canceled.fire();
    }

    fn watch_directory(&self) {
        // A watch on every folder searched would cost more than searching again.
        if self.is_searching() {
            self.watch.clear();
            self.retry.stop();
            return;
        }
        let url = self.url();
        // Mounts and unmounts add and remove volumes' trash, so a folder
        // listed can be gone by now.
        if is_trash_root(&url) {
            let (paths, entries) = {
                let state = self.state.borrow();
                let paths: Vec<OsString> =
                    state.trash_paths.iter().filter(|path| is_directory(path.as_bytes())).cloned().collect();
                (paths, state.trash_entries.clone())
            };
            if self.watch.watch(&paths, &entries, true) {
                self.retry.stop();
            } else {
                self.retry.start();
            }
            return;
        }
        match local_path_of(&url) {
            Ok(path) => {
                // A path that is gone gets no watch and no polling; the
                // listing either moves to its parent or reports it once.
                if !is_directory(&path) {
                    self.watch.clear();
                    self.retry.stop();
                } else if self.watch.watch_path(os(path)) {
                    self.retry.stop();
                } else {
                    self.retry.start();
                }
            }
            Err(_) => {
                self.watch.clear();
                self.retry.stop();
            }
        }
    }

    // Polling repeats the same failure every interval; show it once.
    fn report_error(&self, message: &str) {
        {
            let mut state = self.state.borrow_mut();
            if message == state.last_error {
                return;
            }
            state.last_error = message.to_owned();
        }
        self.error.emit(&message.to_owned());
    }

    fn refresh(&self) {
        if self.state.borrow().url.is_empty() {
            return;
        }
        if self.job.borrow().is_pending() {
            self.state.borrow_mut().pending = true;
            return;
        }
        // The trash's folders come with its listing; those of the last one
        // can be gone.
        if !is_trash_root(&self.url()) {
            self.watch_directory();
        }

        let canceled = Arc::new(AtomicBool::new(false));
        let found = {
            let mut state = self.state.borrow_mut();
            state.context = Some(canceled.clone());
            // Later searches of the same words replace the results at once
            // instead of emptying them first.
            if !state.search_words.is_empty() && !state.listed {
                let found = Arc::new(Found::default());
                state.found = Some(found.clone());
                Some(found)
            } else {
                None
            }
        };
        if found.is_some() {
            self.found_timer.start();
        }

        let (generation, work) = {
            let state = self.state.borrow();
            let url = state.url.clone();
            let hidden = state.hidden;
            let search_root = state.search_root.clone();
            let words = state.search_words.clone();
            let preparer = state.item_preparer.clone();
            let listed = state.listed;
            // A refresh of the listed folder keeps the detected types of
            // unchanged files.
            let previous = if listed { state.items.clone() } else { FileItemList::new() };
            let known_database = state.type_database.clone();
            let known_settled = state.types_settled;
            let generation = state.generation;
            let work = move || list(url, hidden, canceled, found, search_root, words, preparer, listed, previous, known_database, known_settled);
            (generation, work)
        };

        let weak = self.this.clone();
        let job = ThreadPool::global().run(work, move |listing: Listing| {
            if let Some(lister) = weak.upgrade() {
                lister.listed(generation, listing);
            }
        });
        *self.job.borrow_mut() = job;
        self.started.fire();
    }

    fn generation(&self) -> u64 {
        self.state.borrow().generation
    }

    fn listed(&self, generation: u64, listing: Listing) {
        if generation != self.generation() {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.context = None;
            state.found = None;
            state.type_database = listing.type_database.clone();
            state.types_settled = listing.types_settled;
        }
        self.found_timer.stop();

        if is_trash_root(&listing.url) {
            {
                let mut state = self.state.borrow_mut();
                state.trash_paths = listing.trash_paths.clone();
                state.trash_entries = listing.trash_entries.clone();
            }
            self.watch_directory();
        }

        if listing.url.is_valid() && listing.url != self.url() {
            self.state.borrow_mut().url = listing.url.clone();
            self.watch_directory();
            self.directory_changed.fire();
            if generation != self.generation() {
                return;
            }
        }

        // Not released in the background: the model frees the old rows.
        {
            let mut state = self.state.borrow_mut();
            state.items = listing.items;
            state.root_item = listing.root_item;
        }
        self.items_changed.fire();
        if generation != self.generation() {
            return;
        }

        if listing.error.is_set() {
            // TRANSLATORS: why a folder can't be listed, then the folder, such as "Permission denied: /root".
            let message = danphe_base::i18n::format(
                &tr("{error}: {path}"),
                &[("error", &listing.error.message), ("path", &listing.error.path.to_string_lossy())],
            );
            self.report_error(&message);
            if generation == self.generation() {
                self.canceled.fire();
            }
        } else {
            self.state.borrow_mut().listed = true;
            self.completed.fire();
        }

        let pending = generation == self.generation() && self.state.borrow().pending;
        if pending {
            self.state.borrow_mut().pending = false;
            self.refresh();
        }
    }
}

impl Drop for DirectoryLister {
    fn drop(&mut self) {
        self.cancel_listing();
    }
}

// The listing itself, on a pool thread.
#[allow(clippy::too_many_arguments)]
fn list(
    url: Url,
    hidden: bool,
    canceled: Arc<AtomicBool>,
    found: Option<Arc<Found>>,
    search_root: Url,
    words: Vec<String>,
    preparer: Option<ItemPreparer>,
    listed: bool,
    previous: FileItemList,
    known_database: String,
    known_settled: bool,
) -> Listing {
    let database = current_type_database();
    let mut result = Listing {
        items: FileItemList::new(),
        root_item: FileItem::default(),
        url: Url::default(),
        error: Error::default(),
        type_database: database.version.clone(),
        types_settled: database.settled,
        trash_paths: Vec::new(),
        trash_entries: Entries::new(),
    };
    let mut context = OperationContext::new();
    context.canceled = canceled;

    let outcome = (|| -> Result<()> {
        context.checkpoint(b"")?;
        result.url = url.clone();

        if !words.is_empty() {
            let mut on_found = |item: &mut FileItem| {
                if let Some(preparer) = &preparer {
                    preparer(item);
                }
                if let Some(found) = &found {
                    found.items.lock().unwrap_or_else(|e| e.into_inner()).push(item.clone());
                }
            };
            result.items = FileEnumerator::search(&search_root, &words, hidden, Some(&context), Some(&mut on_found))?;
            result.root_item = FileItem::new(&url);
            result.root_item.prepare_metadata();
            return Ok(());
        }

        if url.is_local_file() {
            let target = absolute_file_path(url.to_local_file().as_os_str().as_bytes());
            let st = stat(&target);
            if st.is_some_and(|st| is_reg(&st)) {
                result.url = Url::from_local_file(os(absolute_path_of(&target)));
            } else if listed && st.is_none() {
                result.url = Url::from_local_file(os(existing_ancestor(target)));
            }
        }

        // Looking for the trash folders reads the mount table and stats each mount.
        if is_trash_root(&result.url) {
            trash_watches(&mut result.trash_paths, &mut result.trash_entries);
        }

        result.items = FileEnumerator::list(&result.url, hidden, Some(&context))?;
        result.root_item = FileItem::new(&result.url);
        result.root_item.prepare_metadata();

        let mut previous_by_name: HashMap<Vec<u8>, Option<&FileItem>> = HashMap::new();
        if result.url == url && known_settled && database.version == known_database {
            previous_by_name.reserve(previous.len());
            // Two files listed under one name cannot tell their entries apart.
            for item in &previous {
                previous_by_name
                    .entry(item.name().as_bytes().to_vec())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(item));
            }
        }
        prepare_items(&mut result.items, &previous_by_name, &preparer, &context.cancellation())
    })();
    if let Err(failure) = outcome {
        result.error = failure;
    }
    result
}
