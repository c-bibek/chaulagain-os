// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A listing's items sorted on a worker as the folder view shows them:
//! numbers in names compare by value, standard folders sort by their shown
//! names, the URL breaks ties. A folder shows once listed, a search as it
//! finds.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::Duration;

use danphe_base::collator::Collator;
use danphe_base::signal::{Signal, Subscription};
use danphe_base::thread_pool::{Job, ThreadPool};
use danphe_base::timer::Timer;
use danphe_framework::files as framework;

use crate::file_item::{FileItem, FileItemList, FileItemPtr};
use crate::lister::DirectoryLister;
use crate::preferences::sort_column;
use crate::standard_folders::{home_path, parent_path, standard_folder_names};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortQuery {
    /// A [`sort_column`]; -1 keeps the rows in the order they came, new ones
    /// last, as the desktop wants.
    pub column: i32,
    pub descending: bool,
    pub directories_first: bool,
}

impl Default for SortQuery {
    fn default() -> Self {
        SortQuery { column: 0, descending: false, directories_first: true }
    }
}

/// What one update of the rows did, for views that keep state per file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentsChange {
    pub removed: Vec<String>,
    pub added: Vec<String>,
    /// The rows of files whose metadata changed, in the new order.
    pub changed_rows: Vec<i32>,
    pub reordered: bool,
    /// Renames this model asked for whose row stayed: old URL, new URL.
    pub renamed: Vec<(String, String)>,
}

/// Which items show, asked on the sorting worker.
pub type Filter = Arc<dyn Fn(&FileItem) -> bool + Send + Sync>;

// What the sort compares, read once per item instead of once per comparison.
#[derive(Default)]
struct SortEntry {
    name_key: Vec<u8>,
    mime_type: String,
    origin_key: Vec<u8>,
    modified: i64,
    deleted: i64,
    size: u64,
    dir: bool,
}

struct Prepared {
    listed: FileItemList,
    listing_generation: u64,
    ordered: FileItemList,
    rows: HashMap<String, i32>,
    change: ContentsChange,
}

pub struct FolderContents {
    this: Weak<FolderContents>,
    lister: RefCell<Option<Rc<DirectoryLister>>>,
    items_changed: RefCell<Option<Subscription>>,
    items: RefCell<FileItemList>,
    rows: RefCell<HashMap<String, i32>>,
    renames: RefCell<BTreeMap<String, String>>,
    query: Cell<SortQuery>,
    filter: RefCell<Option<Filter>>,
    // Every listed file's snapshot, before the filter: a new sort or filter
    // reuses them while the listing is unchanged.
    listed: RefCell<FileItemList>,
    listed_generation: Cell<u64>,
    listing_generation: Cell<u64>,
    timer: Timer,
    job: RefCell<Job>,
    cancelled: RefCell<Option<Arc<AtomicBool>>>,

    pub preparation_started: Signal<()>,
    pub preparation_finished: Signal<()>,
    pub rows_changed: Signal<ContentsChange>,
    pub reset: Signal<()>,
}

fn compare_numbers<T: PartialOrd>(left: T, right: T) -> Ordering {
    if left < right {
        Ordering::Less
    } else if left > right {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

impl FolderContents {
    pub fn new() -> Rc<FolderContents> {
        let contents = Rc::new_cyclic(|this| FolderContents {
            this: this.clone(),
            lister: RefCell::new(None),
            items_changed: RefCell::new(None),
            items: RefCell::new(Vec::new()),
            rows: RefCell::new(HashMap::new()),
            renames: RefCell::new(BTreeMap::new()),
            query: Cell::new(SortQuery::default()),
            filter: RefCell::new(None),
            listed: RefCell::new(Vec::new()),
            listed_generation: Cell::new(0),
            listing_generation: Cell::new(1),
            timer: Timer::new(),
            job: RefCell::new(Job::default()),
            cancelled: RefCell::new(None),
            preparation_started: Signal::new(),
            preparation_finished: Signal::new(),
            rows_changed: Signal::new(),
            reset: Signal::new(),
        });
        contents.timer.set_single_shot(true);
        contents.timer.set_interval(Duration::from_millis(0));
        let weak = contents.this.clone();
        contents.timer.set_on_timeout(move || {
            if let Some(contents) = weak.upgrade() {
                contents.prepare();
            }
        });
        contents
    }

    pub fn count(&self) -> i32 {
        self.items.borrow().len() as i32
    }

    pub fn items(&self) -> std::cell::Ref<'_, FileItemList> {
        self.items.borrow()
    }

    /// None past the end.
    pub fn item(&self, row: i32) -> Option<FileItemPtr> {
        if row >= 0 { self.items.borrow().get(row as usize).cloned() } else { None }
    }

    pub fn row_for_url(&self, url: &str) -> i32 {
        self.rows.borrow().get(url).copied().unwrap_or(-1)
    }

    pub fn row_for_local_path(&self, path: &str) -> i32 {
        self.items.borrow().iter().position(|item| item.path == path).map_or(-1, |row| row as i32)
    }

    pub fn query(&self) -> SortQuery {
        self.query.get()
    }

    /// The folder an item at the top of the trash was trashed from, home
    /// written as ~; empty for any other item.
    pub fn original_location(item: &FileItem) -> String {
        if item.original_path.is_empty() {
            return String::new();
        }

        let folder = parent_path(&item.original_path);
        let home = home_path();
        if folder == home {
            return "~".to_owned();
        }
        if home != "/" && folder.starts_with(&format!("{home}/")) {
            return format!("~{}", &folder[home.len()..]);
        }
        folder
    }

    pub fn set_lister(&self, lister: Option<Rc<DirectoryLister>>) {
        {
            let current = self.lister.borrow();
            match (&*current, &lister) {
                (Some(a), Some(b)) if Rc::ptr_eq(a, b) => return,
                (None, None) => return,
                _ => {}
            }
        }

        *self.items_changed.borrow_mut() = None;
        self.clear();
        *self.lister.borrow_mut() = lister.clone();
        let Some(lister) = lister else { return };

        let weak = self.this.clone();
        let subscription = lister.items_changed.connect(move |_| {
            if let Some(contents) = weak.upgrade() {
                contents.listing_generation.set(contents.listing_generation.get() + 1);
                contents.schedule_preparation();
            }
        });
        *self.items_changed.borrow_mut() = Some(subscription);
        if !lister.items().is_empty() {
            self.schedule_preparation();
        }
    }

    pub fn set_query(&self, query: SortQuery) {
        self.query.set(query);
        self.schedule_preparation();
    }

    pub fn set_filter(&self, filter: Option<Filter>) {
        *self.filter.borrow_mut() = filter;
        self.schedule_preparation();
    }

    /// Lets the next listing take `from` reappearing as `to` as the same row.
    pub fn expect_rename(&self, from: &str, to: &str) {
        self.renames.borrow_mut().insert(from.to_owned(), to.to_owned());
    }

    /// Drops the expectation of a rename that did not happen.
    pub fn forget_rename(&self, from: &str, to: &str) {
        let mut renames = self.renames.borrow_mut();
        if renames.get(from).is_some_and(|expected| expected == to) {
            renames.remove(from);
        }
    }

    /// Takes every file's snapshot anew and sorts again: the standard
    /// folders' shown names, which they sort by, follow the language.
    pub fn retake_snapshots(&self) {
        if self.lister.borrow().is_none() {
            return;
        }
        self.listed.borrow_mut().clear();
        self.listing_generation.set(self.listing_generation.get() + 1);
        self.schedule_preparation();
    }

    pub fn cancel_preparation(&self) {
        if let Some(cancelled) = &*self.cancelled.borrow() {
            cancelled.store(true, AtomicOrdering::SeqCst);
        }
        self.timer.stop();
        self.job.borrow_mut().cancel();
    }

    pub fn is_preparing(&self) -> bool {
        self.job.borrow().is_pending() || self.timer.is_active()
    }

    pub fn clear(&self) {
        self.cancel_preparation();
        self.items.borrow_mut().clear();
        self.rows.borrow_mut().clear();
        self.renames.borrow_mut().clear();
        self.listed.borrow_mut().clear();
        self.listing_generation.set(self.listing_generation.get() + 1);
        self.reset.fire();
    }

    fn is_settled(&self) -> bool {
        match &*self.lister.borrow() {
            Some(lister) => !lister.is_listing() || lister.is_searching(),
            None => false,
        }
    }

    pub fn schedule_preparation(&self) {
        self.cancel_preparation();
        if self.lister.borrow().is_some() && self.is_settled() {
            self.timer.start();
        }
    }

    fn prepare(&self) {
        let Some(lister) = self.lister.borrow().clone() else { return };
        if !self.is_settled() {
            return;
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        *self.cancelled.borrow_mut() = Some(cancelled.clone());

        let offered: Vec<String> = self.renames.borrow().keys().cloned().collect();

        // A new sort or filter of an unchanged listing reuses its snapshots.
        let relist = self.listed_generation.get() != self.listing_generation.get();
        let listed: Vec<framework::FileItem> = if relist { lister.items().clone() } else { Vec::new() };
        let kept = self.listed.borrow().clone();
        let generation = self.listing_generation.get();
        let previous = self.items.borrow().clone();
        let query = self.query.get();
        let renames = self.renames.borrow().clone();
        let filter = self.filter.borrow().clone();
        let worker_cancelled = cancelled.clone();

        let weak = self.this.clone();
        let job = ThreadPool::global().run(
            move || {
                Self::sort_listing(listed, relist, kept, generation, previous, query, renames, filter, &worker_cancelled)
            },
            move |prepared: Option<Prepared>| {
                let Some(contents) = weak.upgrade() else { return };
                let Some(prepared) = prepared else { return };
                if cancelled.load(AtomicOrdering::SeqCst) {
                    return;
                }
                // A rename this listing did not match had its chance; only ones
                // expected since it started stay.
                {
                    let mut renames = contents.renames.borrow_mut();
                    for from in &offered {
                        renames.remove(from);
                    }
                }
                contents.publish(prepared);
            },
        );
        *self.job.borrow_mut() = job;

        self.preparation_started.fire();
    }

    #[allow(clippy::too_many_arguments)]
    fn sort_listing(
        listed: Vec<framework::FileItem>,
        relist: bool,
        kept: FileItemList,
        generation: u64,
        previous: FileItemList,
        query: SortQuery,
        renames: BTreeMap<String, String>,
        filter: Option<Filter>,
        cancelled: &AtomicBool,
    ) -> Option<Prepared> {
        let checkpoint = || if cancelled.load(AtomicOrdering::SeqCst) { None } else { Some(()) };
        let mut result = Prepared {
            listed: Vec::new(),
            listing_generation: generation,
            ordered: Vec::new(),
            rows: HashMap::new(),
            change: ContentsChange::default(),
        };

        if relist {
            // The previous snapshot of a file whose stat is unchanged is kept.
            let known: HashMap<&str, &FileItemPtr> = kept.iter().map(|item| (item.url.as_str(), item)).collect();
            // Numbers in names compare by value: "img2" before "img10".
            let mut collator = Collator::default();
            collator.set_numeric_mode(true);
            let standard_names = standard_folder_names();
            result.listed.reserve(listed.len());
            for file in &listed {
                checkpoint()?;
                let mut snapshot = DirectoryLister::snapshot(file);
                if let Some(existing) = known.get(snapshot.url.as_str()) {
                    if existing.same_metadata(&snapshot) {
                        result.listed.push(Arc::clone(existing));
                        continue;
                    }
                }
                // Standard folders and launchers sort by the name they are shown under.
                let mut name = snapshot.name.clone();
                if snapshot.is_dir && snapshot.is_local_file() {
                    if let Some(standard) = standard_names.get(&snapshot.path) {
                        name = standard.clone();
                    }
                } else if snapshot.is_desktop_file() && !snapshot.display_name.is_empty() {
                    name = snapshot.display_name.clone();
                }
                snapshot.sort_key = collator.sort_key(&name);
                result.listed.push(Arc::new(snapshot));
            }
        } else {
            result.listed = kept;
        }
        let incoming: FileItemList =
            result.listed.iter().filter(|item| filter.as_ref().is_none_or(|filter| filter(item))).cloned().collect();

        // Rows by URL, in listing order until the sort renumbers them.
        let mut listed_rows: HashMap<&str, i32> = HashMap::with_capacity(incoming.len());
        for (row, item) in incoming.iter().enumerate() {
            listed_rows.insert(item.url.as_str(), row as i32);
        }

        let mut positions: Vec<usize> = (0..incoming.len()).collect();

        if query.column >= 0 {
            let mut collator = Collator::default();
            collator.set_numeric_mode(true);

            let mut entries: Vec<SortEntry> = Vec::with_capacity(incoming.len());
            for item in &incoming {
                checkpoint()?;
                let mut entry = SortEntry { dir: item.is_dir, name_key: item.sort_key.clone(), ..SortEntry::default() };
                match query.column {
                    sort_column::SIZE => entry.size = item.size,
                    sort_column::MODIFIED_TIME => entry.modified = item.modified,
                    sort_column::TYPE => entry.mime_type = item.mime_type.clone(),
                    sort_column::ORIGINAL_PATH => {
                        entry.origin_key = collator.sort_key(&FolderContents::original_location(item));
                    }
                    sort_column::DELETION_TIME => entry.deleted = item.deletion_time,
                    _ => {}
                }
                entries.push(entry);
            }

            let order_of = |a: usize, b: usize| -> Ordering {
                let (left, right) = (&entries[a], &entries[b]);

                if (query.directories_first || query.column == sort_column::SIZE) && left.dir != right.dir {
                    return if left.dir { Ordering::Less } else { Ordering::Greater };
                }

                let mut order = Ordering::Equal;
                if query.column == sort_column::SIZE && !left.dir {
                    order = compare_numbers(left.size, right.size);
                } else if query.column == sort_column::MODIFIED_TIME {
                    order = compare_numbers(left.modified, right.modified);
                } else if query.column == sort_column::TYPE {
                    order = left.mime_type.as_bytes().cmp(right.mime_type.as_bytes());
                } else if query.column == sort_column::ORIGINAL_PATH {
                    order = left.origin_key.cmp(&right.origin_key);
                } else if query.column == sort_column::DELETION_TIME {
                    order = compare_numbers(left.deleted, right.deleted);
                }
                if order == Ordering::Equal {
                    order = left.name_key.cmp(&right.name_key);
                }
                if order == Ordering::Equal {
                    order = incoming[a].url.as_bytes().cmp(incoming[b].url.as_bytes());
                }
                if query.descending { order.reverse() } else { order }
            };

            checkpoint()?;
            positions.sort_by(|a, b| order_of(*a, *b));
        }

        // Which listed files a previous row keeps, and those that are new.
        let mut retained = vec![false; incoming.len()];
        let mut previous_rows = vec![-1i32; previous.len()];
        for (row, item) in previous.iter().enumerate() {
            checkpoint()?;
            let mut found = -1;
            let mut renamed_here = false;
            if let Some(&listed_row) = listed_rows.get(item.url.as_str()) {
                found = listed_row;
            }
            if found < 0 {
                // A rename we made ourselves: the file went away under its old
                // name and is back under the new one; the row stays.
                if let Some(renamed) = renames.get(&item.url) {
                    if let Some(&listed_row) = listed_rows.get(renamed.as_str()) {
                        found = listed_row;
                        renamed_here = true;
                    }
                }
            }
            // A rename onto an existing name keeps one row, not two.
            if found >= 0 && retained[found as usize] {
                found = -1;
            }
            if found < 0 {
                result.change.removed.push(item.url.clone());
                continue;
            }
            retained[found as usize] = true;
            previous_rows[row] = found;
            if renamed_here {
                result.change.renamed.push((item.url.clone(), incoming[found as usize].url.clone()));
            }
        }

        if query.column < 0 {
            // Unsorted views keep their rows in place; new files come last.
            positions.clear();
            for &previous_row in &previous_rows {
                if previous_row >= 0 {
                    positions.push(previous_row as usize);
                }
            }
            for (i, kept_row) in retained.iter().enumerate() {
                if !kept_row {
                    positions.push(i);
                }
            }
        }

        result.ordered.reserve(positions.len());
        let mut old_rows: HashMap<&str, i32> = HashMap::new();
        for (row, &previous_row) in previous_rows.iter().enumerate() {
            if previous_row >= 0 {
                old_rows.insert(incoming[previous_row as usize].url.as_str(), row as i32);
            }
        }
        for (row, &position) in positions.iter().enumerate() {
            let item = &incoming[position];
            result.ordered.push(Arc::clone(item));
            result.rows.insert(item.url.clone(), row as i32);
            if !retained[position] {
                result.change.added.push(item.url.clone());
                continue;
            }
            let old = old_rows.get(item.url.as_str()).copied().unwrap_or(0);
            if old != row as i32 {
                result.change.reordered = true;
            }
            let before = &previous[old as usize];
            if !before.same_metadata(item) || before.url != item.url {
                result.change.changed_rows.push(row as i32);
            }
        }
        if !result.change.removed.is_empty() || !result.change.added.is_empty() {
            result.change.reordered = true;
        }
        Some(result)
    }

    fn publish(&self, prepared: Prepared) {
        // The old lists are freed on a worker: tens of thousands of entries
        // take milliseconds the UI thread does not have.
        let old = (
            std::mem::replace(&mut *self.listed.borrow_mut(), prepared.listed),
            std::mem::replace(&mut *self.items.borrow_mut(), prepared.ordered),
            std::mem::replace(&mut *self.rows.borrow_mut(), prepared.rows),
        );
        self.listed_generation.set(prepared.listing_generation);
        self.rows_changed.emit(&prepared.change);
        self.preparation_finished.fire();
        ThreadPool::global().post(move || drop(old));
    }
}

impl Drop for FolderContents {
    fn drop(&mut self) {
        self.cancel_preparation();
    }
}
