// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! How many entries the folders of a listing hold, counted on two threads
//! of their own as the list view asks; -1 until counted.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::rc::{Rc, Weak};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use danphe_base::signal::Signal;
use danphe_base::thread_pool::{Job, ThreadPool};

fn count_pool() -> &'static ThreadPool {
    static POOL: OnceLock<ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| ThreadPool::new(2))
}

struct Count {
    entries: i64,
    stale: bool,
}

pub struct FolderSizeCache {
    this: Weak<FolderSizeCache>,
    counts: RefCell<BTreeMap<String, Count>>,
    cancelled: RefCell<Arc<AtomicBool>>,
    jobs: RefCell<Vec<Job>>,

    /// A folder's count arrived; its path.
    pub ready: Signal<String>,
}

impl FolderSizeCache {
    pub fn new() -> Rc<FolderSizeCache> {
        Rc::new_cyclic(|this| FolderSizeCache {
            this: this.clone(),
            counts: RefCell::new(BTreeMap::new()),
            cancelled: RefCell::new(Arc::new(AtomicBool::new(false))),
            jobs: RefCell::new(Vec::new()),
            ready: Signal::new(),
        })
    }

    /// Has each folder counted again when next asked for, which answers with
    /// the count it had until the new one arrives.
    pub fn clear(&self) {
        for count in self.counts.borrow_mut().values_mut() {
            count.stale = true;
        }
    }

    /// Forgets them and drops those under way, for another folder.
    pub fn reset(&self) {
        self.cancelled.borrow().store(true, Ordering::Relaxed);
        *self.cancelled.borrow_mut() = Arc::new(AtomicBool::new(false));
        self.jobs.borrow_mut().clear();
        self.counts.borrow_mut().clear();
    }

    pub fn count(&self, path: &str) -> i64 {
        let known = {
            let mut counts = self.counts.borrow_mut();
            match counts.get_mut(path) {
                Some(known) if !known.stale => return known.entries,
                Some(known) => {
                    known.stale = false;
                    known.entries
                }
                None => {
                    counts.insert(path.to_owned(), Count { entries: -1, stale: false });
                    -1
                }
            }
        };

        let cancelled = self.cancelled.borrow().clone();
        let (weak, owned) = (self.this.clone(), path.to_owned());
        let flag = cancelled.clone();
        self.jobs.borrow_mut().retain(Job::is_pending);
        let job = count_pool().run(
            {
                let owned = owned.clone();
                move || {
                    let mut count = 0i64;
                    if let Ok(entries) = std::fs::read_dir(&owned) {
                        for entry in entries {
                            if flag.load(Ordering::Relaxed) {
                                break;
                            }
                            let Ok(entry) = entry else { break };
                            // Hidden entries are not counted.
                            if entry.file_name().as_bytes().first() != Some(&b'.') {
                                count += 1;
                            }
                        }
                    }
                    count
                }
            },
            move |count| {
                let Some(cache) = weak.upgrade() else { return };
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                {
                    let mut counts = cache.counts.borrow_mut();
                    let counted = counts.entry(owned.clone()).or_insert(Count { entries: -1, stale: false });
                    counted.stale = false;
                    if counted.entries == count {
                        return;
                    }
                    counted.entries = count;
                }
                cache.ready.emit(&owned);
            },
        );
        self.jobs.borrow_mut().push(job);
        known
    }
}
