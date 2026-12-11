// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Thumbnails for the views: remembered in memory, read from the disk cache
//! at once when they are there, else made on a worker.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::OnceLock;

use danphe_base::EventLoop;
use danphe_base::geometry::Size;
use danphe_base::thread_pool::ThreadPool;
use danphe_framework::files::ThumbnailCache;
use danphe_framework::files::internal::runtime_directory;
use danphe_ui::bitmap::Bitmap;

/// Whether files of the type get a thumbnail instead of their type's icon.
pub fn can_thumbnail(mime_type: &str) -> bool {
    ThumbnailCache::instance().can_thumbnail(mime_type)
}

/// Under a mount of danphe-mountd: a phone's or a server's file, which a
/// thumbnail would read whole.
pub fn is_on_mount(path: &str) -> bool {
    static MOUNTS: OnceLock<String> = OnceLock::new();
    path.starts_with(MOUNTS.get_or_init(|| format!("{}/mounts/", runtime_directory())).as_str())
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    path: String,
    modified: i64,
    width: i32,
    height: i32,
}

type Waiting = Vec<Box<dyn FnOnce(&Bitmap)>>;

#[derive(Default)]
struct Cache {
    images: BTreeMap<Key, Bitmap>,
    order: VecDeque<Key>,
    waiting: BTreeMap<Key, Waiting>,
}

// About 50 MB of 256 px thumbnails.
const CACHE_SIZE: usize = 200;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

fn pool() -> &'static ThreadPool {
    static THREADS: OnceLock<ThreadPool> = OnceLock::new();
    THREADS.get_or_init(|| ThreadPool::new(2))
}

fn remember(key: &Key, image: &Bitmap) {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if !cache.images.contains_key(key) {
            cache.images.insert(key.clone(), image.clone());
            cache.order.push_back(key.clone());
        }
        while cache.order.len() > CACHE_SIZE {
            if let Some(oldest) = cache.order.pop_front() {
                cache.images.remove(&oldest);
            }
        }
    });
}

fn known(key: &Key) -> Option<Bitmap> {
    CACHE.with(|cache| cache.borrow().images.get(key).cloned())
}

/// A file's thumbnail for a box of device pixels: from memory, else the disk
/// cache's entry read at once, so a first frame has it, else null. A changed
/// modification time makes a new entry.
pub fn cached(path: &str, modified: i64, width: i32, height: i32) -> Bitmap {
    let key = Key { path: path.to_owned(), modified, width, height };
    if let Some(image) = known(&key) {
        return image;
    }
    let thumbnails = ThumbnailCache::instance();
    let size = Size { width, height };
    if !thumbnails.has_cached_thumbnail(path, size) {
        return Bitmap::default();
    }
    let image = thumbnails.cached_thumbnail(path, size).image;
    if !image.is_null() {
        remember(&key, &image);
    }
    image
}

/// Loads it on a worker, `done` called here once it is there.
pub fn load(path: &str, modified: i64, width: i32, height: i32, done: impl FnOnce(&Bitmap) + 'static) {
    let key = Key { path: path.to_owned(), modified, width, height };
    if let Some(image) = known(&key) {
        done(&image);
        return;
    }

    let first = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let waiting = cache.waiting.entry(key.clone()).or_default();
        waiting.push(Box::new(done));
        waiting.len() == 1
    });
    if !first {
        return;
    }

    let Some(event_loop) = EventLoop::current() else { return };
    let handle = event_loop.handle();
    pool().post(move || {
        let image = ThumbnailCache::instance().request_thumbnail(&key.path, Size { width: key.width, height: key.height }).image;
        handle.post(move || {
            if !image.is_null() {
                remember(&key, &image);
            }
            let callbacks = CACHE.with(|cache| cache.borrow_mut().waiting.remove(&key)).unwrap_or_default();
            for callback in callbacks {
                callback(&image);
            }
        });
    });
}
