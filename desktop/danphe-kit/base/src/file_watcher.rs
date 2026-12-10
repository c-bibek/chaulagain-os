// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Following a file or folder through inotify, which one instance per loop
//! serves; a watch stops when it goes. Changes arrive once a writer closes
//! the file or renames it into place, not for every write, and each event
//! is handed on as it is read, without waiting or merging.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, OsStr, OsString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::rc::{Rc, Weak};

use crate::event_loop::{EventLoop, READABLE};

const MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_CLOSE_WRITE
    | libc::IN_ATTRIB
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

type Changed = Rc<RefCell<dyn FnMut(&OsStr)>>;
type Overflowed = Rc<RefCell<dyn FnMut()>>;

struct Watcher {
    descriptor: i32,
    // Empty for a directory watch.
    name: OsString,
    changed: Changed,
    // On a queue overflow; none to hear nothing of it.
    overflowed: Option<Overflowed>,
}

struct Inotify {
    fd: Option<OwnedFd>,
    next_id: Cell<u64>,
    watchers: RefCell<BTreeMap<u64, Watcher>>,
    // Watchers per inotify descriptor; inotify gives one per directory.
    users: RefCell<HashMap<i32, usize>>,
}

thread_local! {
    // The instance of each loop of this thread. It stays with the loop:
    // closing an inotify descriptor waits for the kernel to settle, which
    // takes milliseconds.
    static INSTANCES: RefCell<HashMap<usize, Rc<Inotify>>> = RefCell::new(HashMap::new());
}

impl Inotify {
    fn for_loop(event_loop: &EventLoop) -> Rc<Inotify> {
        let key = event_loop.key();
        if let Some(instance) = INSTANCES.with(|instances| instances.borrow().get(&key).cloned()) {
            return instance;
        }
        // SAFETY: a plain system call; the descriptor is owned below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        let fd = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
        let instance = Rc::new(Inotify {
            fd,
            next_id: Cell::new(1),
            watchers: RefCell::new(BTreeMap::new()),
            users: RefCell::new(HashMap::new()),
        });
        if let Some(fd) = &instance.fd {
            let weak: Weak<Inotify> = Rc::downgrade(&instance);
            let _ = event_loop.watch(fd.as_raw_fd(), READABLE, move |_| {
                if let Some(instance) = weak.upgrade() {
                    instance.read();
                }
            });
        }
        INSTANCES.with(|instances| instances.borrow_mut().insert(key, instance.clone()));
        event_loop.add_destroy_hook(move || {
            let gone = INSTANCES.with(|instances| instances.borrow_mut().remove(&key));
            drop(gone);
        });
        instance
    }

    fn add(&self, directory: &Path, name: OsString, changed: Changed, overflowed: Option<Overflowed>) -> u64 {
        let Some(fd) = &self.fd else { return 0 };
        let Ok(directory) = CString::new(directory.as_os_str().as_bytes()) else { return 0 };
        // SAFETY: our descriptor and a terminated path.
        let descriptor = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), directory.as_ptr(), MASK) };
        if descriptor < 0 {
            return 0;
        }
        *self.users.borrow_mut().entry(descriptor).or_insert(0) += 1;
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.watchers.borrow_mut().insert(id, Watcher { descriptor, name, changed, overflowed });
        id
    }

    fn remove(&self, id: u64) {
        let Some(watcher) = self.watchers.borrow_mut().remove(&id) else { return };
        let mut users = self.users.borrow_mut();
        let count = users.entry(watcher.descriptor).or_insert(1);
        *count -= 1;
        if *count == 0 {
            users.remove(&watcher.descriptor);
            if let Some(fd) = &self.fd {
                // SAFETY: our descriptor and a watch it gave.
                unsafe { libc::inotify_rm_watch(fd.as_raw_fd(), watcher.descriptor) };
            }
        }
        drop(users);
        // The callbacks go after the borrows: dropping them may drop more.
        drop(watcher);
    }

    fn read(&self) {
        let Some(fd) = &self.fd else { return };
        // Aligned for inotify_event.
        let mut buffer = vec![0u64; 8192 / 8];
        loop {
            // SAFETY: a buffer of the size given.
            let size = unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), 8192) };
            if size <= 0 {
                return;
            }
            // SAFETY: the bytes the kernel wrote.
            let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size as usize) };
            let header = std::mem::size_of::<libc::inotify_event>();
            let mut offset = 0;
            // Callbacks may add and remove watchers, so each event looks
            // them up again.
            while offset + header <= bytes.len() {
                // SAFETY: a whole event header within the bytes read.
                let event: libc::inotify_event = unsafe { std::ptr::read_unaligned(bytes[offset..].as_ptr().cast()) };
                let name_bytes = &bytes[offset + header..(offset + header + event.len as usize).min(bytes.len())];
                offset += header + event.len as usize;
                if event.mask & libc::IN_Q_OVERFLOW != 0 {
                    self.overflow();
                    continue;
                }
                let end = name_bytes.iter().position(|&b| b == 0).unwrap_or(name_bytes.len());
                let name = OsStr::from_bytes(&name_bytes[..end]);
                let own = event.mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0;

                let ids: Vec<u64> = self
                    .watchers
                    .borrow()
                    .iter()
                    .filter(|(_, w)| w.descriptor == event.wd && (w.name.is_empty() || own || w.name == name))
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    let changed = self.watchers.borrow().get(&id).map(|w| w.changed.clone());
                    // The callback may remove its own watcher.
                    if let Some(changed) = changed {
                        (changed.borrow_mut())(if own { OsStr::new("") } else { name });
                    }
                }
            }
        }
    }

    fn overflow(&self) {
        let ids: Vec<u64> = self.watchers.borrow().keys().copied().collect();
        for id in ids {
            let overflowed = self.watchers.borrow().get(&id).and_then(|w| w.overflowed.clone());
            if let Some(overflowed) = overflowed {
                (overflowed.borrow_mut())();
            }
        }
    }
}

/// A file or folder followed; it stops when it goes.
#[must_use = "the watch stops when it goes"]
#[derive(Default)]
pub struct FileWatch {
    inotify: Option<Rc<Inotify>>,
    id: u64,
}

impl FileWatch {
    /// Calls back when the file is written, replaced, created or removed.
    /// The folder is what is watched, so a file replaced by a rename,
    /// removed or not there yet keeps being followed; the folder must
    /// exist. On the calling thread's loop; inactive without one.
    pub fn file(path: impl AsRef<Path>, changed: impl FnMut() + 'static) -> FileWatch {
        match EventLoop::current() {
            Some(event_loop) => FileWatch::file_on(&event_loop, path, changed),
            None => FileWatch::default(),
        }
    }

    pub fn file_on(event_loop: &EventLoop, path: impl AsRef<Path>, changed: impl FnMut() + 'static) -> FileWatch {
        let path = path.as_ref();
        let directory = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let name = path.file_name().map(OsStr::to_os_string).unwrap_or_default();
        let shared: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(changed));
        let on_change = shared.clone();
        let changed: Changed = Rc::new(RefCell::new(move |_: &OsStr| (on_change.borrow_mut())()));
        let overflowed: Overflowed = Rc::new(RefCell::new(move || (shared.borrow_mut())()));
        FileWatch::add(event_loop, directory, name, changed, Some(overflowed))
    }

    /// Calls back with the name of an entry created, removed, renamed or
    /// written, or an empty name when the folder itself goes.
    pub fn directory(path: impl AsRef<Path>, changed: impl FnMut(&OsStr) + 'static) -> FileWatch {
        match EventLoop::current() {
            Some(event_loop) => FileWatch::directory_on(&event_loop, path, changed, None::<fn()>),
            None => FileWatch::default(),
        }
    }

    /// The same, and `overflowed` when the kernel's event queue overflowed
    /// and changes were lost, so a listing should be read again. A file
    /// watch takes an overflow as a change.
    pub fn directory_with_overflow(
        path: impl AsRef<Path>,
        changed: impl FnMut(&OsStr) + 'static,
        overflowed: impl FnMut() + 'static,
    ) -> FileWatch {
        match EventLoop::current() {
            Some(event_loop) => FileWatch::directory_on(&event_loop, path, changed, Some(overflowed)),
            None => FileWatch::default(),
        }
    }

    pub fn directory_on<O: FnMut() + 'static>(
        event_loop: &EventLoop,
        path: impl AsRef<Path>,
        changed: impl FnMut(&OsStr) + 'static,
        overflowed: Option<O>,
    ) -> FileWatch {
        let overflowed = overflowed.map(|o| Rc::new(RefCell::new(o)) as Overflowed);
        FileWatch::add(event_loop, path.as_ref(), OsString::new(), Rc::new(RefCell::new(changed)), overflowed)
    }

    fn add(event_loop: &EventLoop, directory: &Path, name: OsString, changed: Changed, overflowed: Option<Overflowed>) -> FileWatch {
        let inotify = Inotify::for_loop(event_loop);
        let id = inotify.add(directory, name, changed, overflowed);
        if id == 0 {
            return FileWatch::default();
        }
        FileWatch { inotify: Some(inotify), id }
    }

    pub fn is_active(&self) -> bool {
        self.id != 0
    }

    pub fn reset(&mut self) {
        if let Some(inotify) = self.inotify.take() {
            if self.id != 0 {
                inotify.remove(self.id);
            }
        }
        self.id = 0;
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        self.reset();
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::{TemporaryDirectory, write_atomically};
    use std::time::Duration;

    struct Fixture {
        event_loop: EventLoop,
        directory: TemporaryDirectory,
    }

    impl Fixture {
        fn new() -> Fixture {
            Fixture {
                event_loop: EventLoop::new().unwrap(),
                directory: TemporaryDirectory::new(std::env::temp_dir(), "watch-test-").unwrap(),
            }
        }

        fn path(&self, name: &str) -> std::path::PathBuf {
            self.directory.path().join(name)
        }

        fn run_for(&self, time: Duration) {
            let me = self.event_loop.clone();
            let id = self.event_loop.start_timer(time, false, move || me.quit(0));
            self.event_loop.run();
            self.event_loop.stop_timer(id);
        }
    }

    #[test]
    fn watches_a_file_through_its_directory() {
        let fixture = Fixture::new();
        let path = fixture.path("watched.conf");
        let changes = Rc::new(Cell::new(0));
        let (c, me) = (changes.clone(), fixture.event_loop.clone());
        let mut watch = FileWatch::file(&path, move || {
            c.set(c.get() + 1);
            me.quit(0);
        });
        assert!(watch.is_active());

        write_atomically(&path, "a").unwrap();
        fixture.run_for(Duration::from_secs(1));
        assert!(changes.get() >= 1);
        changes.set(0);
        write_atomically(&path, "b").unwrap();
        fixture.run_for(Duration::from_secs(1));
        assert!(changes.get() >= 1);
        changes.set(0);
        std::fs::remove_file(&path).unwrap();
        fixture.run_for(Duration::from_secs(1));
        assert_eq!(changes.get(), 1);

        // Another file in the directory is not this one.
        changes.set(0);
        write_atomically(fixture.path("other"), "x").unwrap();
        fixture.run_for(Duration::from_millis(100));
        assert_eq!(changes.get(), 0);

        watch.reset();
        write_atomically(&path, "c").unwrap();
        fixture.run_for(Duration::from_millis(100));
        assert_eq!(changes.get(), 0);
    }

    #[test]
    fn watches_directory_entries() {
        let fixture = Fixture::new();
        let names = Rc::new(RefCell::new(Vec::new()));
        let (n, me) = (names.clone(), fixture.event_loop.clone());
        let _watch = FileWatch::directory(fixture.directory.path(), move |name| {
            n.borrow_mut().push(name.to_os_string());
            me.quit(0);
        });
        let mut second = FileWatch::directory(fixture.directory.path(), |_| {});
        second.reset();
        write_atomically(fixture.path("entry"), "x").unwrap();
        fixture.run_for(Duration::from_secs(1));
        assert_eq!(names.borrow().last().map(|n| n.as_os_str()), Some(OsStr::new("entry")));
    }

    #[test]
    fn reports_a_queue_overflow() {
        let maximum: usize = std::fs::read_to_string("/proc/sys/fs/inotify/max_queued_events")
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(16384);
        if maximum > 200000 {
            eprintln!("skipped: the inotify queue is too long to fill");
            return;
        }
        let fixture = Fixture::new();
        let (overflows, changes, file_changes) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (o, c, f) = (overflows.clone(), changes.clone(), file_changes.clone());
        let _watch = FileWatch::directory_with_overflow(
            fixture.directory.path(),
            move |_| c.set(c.get() + 1),
            move || o.set(o.get() + 1),
        );
        let _plain = FileWatch::directory(fixture.directory.path(), |_| {});
        let _file = FileWatch::file(fixture.path("watched"), move || f.set(f.get() + 1));
        // Each file is a create and a close-write event: overfill while
        // nothing reads.
        for i in 0..maximum / 2 + 100 {
            std::fs::File::create(fixture.path(&format!("f{i}"))).unwrap();
        }
        fixture.run_for(Duration::from_millis(300));
        assert_eq!(overflows.get(), 1);
        assert!(changes.get() > 0);
        assert_eq!(file_changes.get(), 1);
    }

    // Watches made and dropped again and again, as by windows that each
    // watch a folder while they are open, leave nothing behind.
    #[test]
    fn watching_again_and_again_leaves_nothing() {
        let fixture = Fixture::new();
        for _ in 0..1000 {
            let watch = FileWatch::directory_on(&fixture.event_loop, fixture.directory.path(), |_| {}, None::<fn()>);
            assert!(watch.is_active());
        }
        let instance = Inotify::for_loop(&fixture.event_loop);
        assert!(instance.watchers.borrow().is_empty());
        assert!(instance.users.borrow().is_empty());
    }

    #[test]
    fn the_instance_goes_with_its_loop() {
        let key;
        {
            let event_loop = EventLoop::new().unwrap();
            key = event_loop.key();
            let watch = FileWatch::directory_on(&event_loop, std::env::temp_dir(), |_| {}, None::<fn()>);
            assert!(watch.is_active());
            assert!(INSTANCES.with(|i| i.borrow().contains_key(&key)));
            drop(watch);
        }
        assert!(!INSTANCES.with(|i| i.borrow().contains_key(&key)));
        assert!(!FileWatch::directory_on(&EventLoop::new().unwrap(), "/nonexistent/folder", |_| {}, None::<fn()>).is_active());
    }
}
