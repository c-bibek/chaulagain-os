// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Each user's desktop background as the login screen shows it, and the
//! user's language, kept where the login screen can read them: the user's
//! home may be closed to it or not mounted yet. <user>.conf has
//! services.conf's [Appearance] keys and [Language] the locale variables;
//! <user>.picture is a copy of the picture it names.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::rc::{Rc, Weak};

use danphe_base::settings_file::SettingsFile;

use crate::jobs::{Job, run_in_thread};
use crate::users;

/// The largest picture copied, in bytes.
pub const MAXIMUM_PICTURE_SIZE: i64 = 64 * 1024 * 1024;

const SETTINGS_SUFFIX: &str = ".conf";
const PICTURE_SUFFIX: &str = ".picture";

const LANGUAGE_KEYS: [&str; 14] = [
    "LANG",
    "LANGUAGE",
    "LC_CTYPE",
    "LC_NUMERIC",
    "LC_TIME",
    "LC_COLLATE",
    "LC_MONETARY",
    "LC_MESSAGES",
    "LC_PAPER",
    "LC_NAME",
    "LC_ADDRESS",
    "LC_TELEPHONE",
    "LC_MEASUREMENT",
    "LC_IDENTIFICATION",
];

fn is_language_key(name: &str) -> bool {
    name == "LC_ALL" || LANGUAGE_KEYS.contains(&name)
}

fn is_language_value(value: &str) -> bool {
    value.len() <= 256 && value.bytes().all(|c| c >= 0x20 && c != 0x7f)
}

fn is_color(color: &str) -> bool {
    matches!(color.len(), 4 | 7 | 9)
        && color.starts_with('#')
        && color.bytes().skip(1).all(|c| c.is_ascii_hexdigit())
}

// The whole file from its start, or nothing for anything but a regular
// file within the limit. The descriptor is the caller's, so its offset is
// left alone.
fn read_picture(fd: &OwnedFd) -> Option<Vec<u8>> {
    // SAFETY: fstat and pread on a descriptor we hold, into our own memory.
    unsafe {
        let mut info: libc::stat = std::mem::zeroed();
        if libc::fstat(fd.as_raw_fd(), &mut info) != 0
            || info.st_mode & libc::S_IFMT != libc::S_IFREG
            || info.st_size > MAXIMUM_PICTURE_SIZE
        {
            return None;
        }
        let mut bytes = vec![0u8; info.st_size as usize];
        let mut done = 0;
        while done < bytes.len() {
            let count = libc::pread(
                fd.as_raw_fd(),
                bytes[done..].as_mut_ptr().cast(),
                bytes.len() - done,
                done as libc::off_t,
            );
            if count < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            if count <= 0 {
                return None;
            }
            done += count as usize;
        }
        (!bytes.is_empty()).then_some(bytes)
    }
}

struct Inner {
    directory: String,
    last_request: Cell<u64>,
    // The latest request for each user.
    latest: RefCell<HashMap<String, u64>>,
    copies: RefCell<HashMap<u64, Job>>,
}

pub struct Backgrounds {
    inner: Rc<Inner>,
}

impl Backgrounds {
    pub fn new(directory: &str) -> Backgrounds {
        Backgrounds {
            inner: Rc::new(Inner {
                directory: directory.to_owned(),
                last_request: Cell::new(0),
                latest: RefCell::new(HashMap::new()),
                copies: RefCell::new(HashMap::new()),
            }),
        }
    }

    pub fn settings_path(&self, user: &str) -> String {
        format!("{}/{user}{SETTINGS_SUFFIX}", self.inner.directory)
    }

    pub fn picture_path(&self, user: &str) -> String {
        format!("{}/{user}{PICTURE_SUFFIX}", self.inner.directory)
    }

    /// Removes what belongs to no existing user, and copies left unfinished.
    pub fn remove_stale(&self) {
        let Ok(entries) = std::fs::read_dir(&self.inner.directory) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.as_bytes();
            let user = name
                .strip_suffix(SETTINGS_SUFFIX.as_bytes())
                .or_else(|| name.strip_suffix(PICTURE_SUFFIX.as_bytes()))
                .unwrap_or_default();
            if user.is_empty() || users::uid_of(user).is_none() {
                let path = entry.path();
                // A file, or a folder only when it is empty.
                let is_folder = std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir());
                let _ = if is_folder { std::fs::remove_dir(&path) } else { std::fs::remove_file(&path) };
            }
        }
    }

    /// Copies the picture `file` reads, on a thread. done(false) for
    /// anything but a readable regular file within the limit. Of two
    /// requests for one user, the later one wins whichever finishes first.
    pub fn set_picture(&self, user: &str, file: OwnedFd, done: impl FnOnce(bool) + 'static) {
        let inner = &self.inner;
        let request = inner.last_request.get() + 1;
        inner.last_request.set(request);
        inner.latest.borrow_mut().insert(user.to_owned(), request);

        let picture = self.picture_path(user);
        let settings_path = self.settings_path(user);
        let pending = format!("{picture}.{request}");
        let work_pending = pending.clone();
        let weak: Weak<Inner> = Rc::downgrade(inner);
        let user = user.to_owned();
        let job = run_in_thread(
            move || {
                let copied = read_picture(&file)
                    .is_some_and(|bytes| danphe_base::file::write_atomically(&work_pending, bytes).is_ok());
                drop(file);
                copied
            },
            move |copied: bool| {
                let Some(inner) = weak.upgrade() else { return };
                let job = inner.copies.borrow_mut().remove(&request);
                drop(job);
                let unlink = || {
                    let _ = std::fs::remove_file(OsStr::new(&pending));
                };
                if !copied {
                    unlink();
                    done(false);
                    return;
                }
                // A later request took over; it has its own answer.
                if inner.latest.borrow().get(&user).copied().unwrap_or(0) != request {
                    unlink();
                    done(true);
                    return;
                }
                if std::fs::rename(&pending, &picture).is_err() {
                    unlink();
                    done(false);
                    return;
                }
                let mut settings = SettingsFile::new(settings_path.as_str());
                settings.set_int("Appearance/BackgroundType", 0);
                settings.set_string("Appearance/Wallpaper", &picture);
                done(settings.sync());
            },
        );
        inner.copies.borrow_mut().insert(request, job);
    }

    /// #RGB, #RRGGBB or #AARRGGBB.
    pub fn set_color(&self, user: &str, color: &str) -> bool {
        if !is_color(color) {
            return false;
        }
        let inner = &self.inner;
        let request = inner.last_request.get() + 1;
        inner.last_request.set(request);
        inner.latest.borrow_mut().insert(user.to_owned(), request);

        let mut settings = SettingsFile::new(self.settings_path(user));
        settings.set_int("Appearance/BackgroundType", 1);
        settings.set_string("Appearance/BackgroundColor", color);
        settings.sync()
    }

    /// The locale variables (LANG, LANGUAGE, LC_*) for the login screen.
    pub fn set_language(&self, user: &str, environment: &BTreeMap<String, String>) -> bool {
        if environment.iter().any(|(name, value)| !is_language_key(name) || !is_language_value(value)) {
            return false;
        }
        let mut settings = SettingsFile::new(self.settings_path(user));
        for key in LANGUAGE_KEYS {
            let path = format!("Language/{key}");
            match environment.get(key).filter(|value| !value.is_empty()) {
                Some(value) => settings.set_string(&path, value),
                None => settings.remove(&path),
            }
        }
        settings.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::EventLoop;
    use danphe_base::file::{TemporaryDirectory, write_atomically};
    use danphe_base::settings::Settings;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn current_user() -> String {
        users::name_of(danphe_base::users::current_uid()).unwrap()
    }

    fn open(path: &std::path::Path) -> OwnedFd {
        std::fs::File::open(path).unwrap().into()
    }

    // Runs the loop until the copy answers; its answer.
    fn copy(event_loop: &EventLoop, backgrounds: &Backgrounds, user: &str, file: OwnedFd) -> Option<bool> {
        let answer = Rc::new(Cell::new(None));
        let a = answer.clone();
        backgrounds.set_picture(user, file, move |copied| a.set(Some(copied)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while answer.get().is_none() && Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        answer.get()
    }

    fn setup() -> (EventLoop, TemporaryDirectory, Backgrounds, String) {
        let event_loop = EventLoop::new().unwrap();
        let directory = TemporaryDirectory::new("/tmp", "dm-test").unwrap();
        let backgrounds = Backgrounds::new(directory.path().join("backgrounds").to_str().unwrap());
        (event_loop, directory, backgrounds, current_user())
    }

    #[test]
    fn backgrounds_keep_the_users_picture_and_colour() {
        let (event_loop, directory, backgrounds, user) = setup();
        let sky = directory.path().join("sky.jpg");
        write_atomically(&sky, "picture bytes").unwrap();
        let file = std::fs::File::open(&sky).unwrap();
        // The caller's offset is not where the copy starts.
        use std::io::{Seek, SeekFrom};
        let mut file = file;
        file.seek(SeekFrom::Start(4)).unwrap();
        let duplicate: OwnedFd = file.try_clone().unwrap().into();
        assert_eq!(copy(&event_loop, &backgrounds, &user, duplicate), Some(true));
        assert_eq!(file.stream_position().unwrap(), 4);
        assert_eq!(std::fs::read(backgrounds.picture_path(&user)).unwrap(), b"picture bytes");
        // The keys the login screen reads, as services.conf has them.
        let settings = SettingsFile::new(backgrounds.settings_path(&user));
        assert_eq!(settings.int_value("Appearance/BackgroundType", -1), 0);
        assert_eq!(settings.string_value("Appearance/Wallpaper", ""), backgrounds.picture_path(&user));
        // The login screen reads both as its own user.
        for path in [backgrounds.picture_path(&user), backgrounds.settings_path(&user)] {
            assert_ne!(std::fs::metadata(path).unwrap().permissions().mode() & 0o004, 0);
        }

        assert!(backgrounds.set_color(&user, "#2B8ADA"));
        let settings = SettingsFile::new(backgrounds.settings_path(&user));
        assert_eq!(settings.int_value("Appearance/BackgroundType", -1), 1);
        assert_eq!(settings.string_value("Appearance/BackgroundColor", ""), "#2B8ADA");
        assert!(!backgrounds.set_color(&user, "red"));
        assert!(!backgrounds.set_color(&user, "#12345"));
        assert!(!backgrounds.set_color(&user, "#12x456"));
        assert!(backgrounds.set_color(&user, "#abc"));
        assert!(backgrounds.set_color(&user, "#80FFFFFF"));
    }

    #[test]
    fn backgrounds_refuse_what_is_not_a_regular_file() {
        let (event_loop, directory, backgrounds, user) = setup();
        assert_eq!(copy(&event_loop, &backgrounds, &user, open(directory.path())), Some(false));
        let mut fds = [0; 2];
        assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        unsafe { libc::close(fds[1]) };
        let read_end = unsafe { <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fds[0]) };
        assert_eq!(copy(&event_loop, &backgrounds, &user, read_end), Some(false));
        let empty = directory.path().join("empty.jpg");
        write_atomically(&empty, "").unwrap();
        assert_eq!(copy(&event_loop, &backgrounds, &user, open(&empty)), Some(false));
        assert!(!std::path::Path::new(&backgrounds.settings_path(&user)).exists());
        assert!(!std::path::Path::new(&backgrounds.picture_path(&user)).exists());
    }

    #[test]
    fn backgrounds_keep_the_latest_request() {
        let (event_loop, directory, backgrounds, user) = setup();
        // A colour chosen while a picture is still being copied wins.
        let sky = directory.path().join("sky.jpg");
        write_atomically(&sky, "picture bytes").unwrap();
        let answer = Rc::new(Cell::new(None));
        let a = answer.clone();
        backgrounds.set_picture(&user, open(&sky), move |copied| a.set(Some(copied)));
        assert!(backgrounds.set_color(&user, "#000"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while answer.get().is_none() && Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        assert_eq!(answer.get(), Some(true));
        let settings = Settings::read(&backgrounds.settings_path(&user));
        assert_eq!(settings.string_value("Appearance/BackgroundType", ""), "1");
        assert!(!std::path::Path::new(&backgrounds.picture_path(&user)).exists());
        // No copy is left behind.
        let names: Vec<String> = std::fs::read_dir(directory.path().join("backgrounds"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [format!("{user}.conf")]);
    }

    #[test]
    fn a_copy_whose_backgrounds_went_answers_nothing() {
        let (event_loop, directory, backgrounds, user) = setup();
        let sky = directory.path().join("sky.jpg");
        write_atomically(&sky, "picture bytes").unwrap();
        let answer = Rc::new(Cell::new(None));
        let a = answer.clone();
        backgrounds.set_picture(&user, open(&sky), move |copied| a.set(Some(copied)));
        drop(backgrounds);
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            event_loop.turn(Some(Duration::from_millis(5)));
        }
        assert_eq!(answer.get(), None);
    }

    #[test]
    fn backgrounds_of_removed_users_are_dropped() {
        let (_event_loop, directory, backgrounds, user) = setup();
        let path = directory.path().join("backgrounds");
        assert!(backgrounds.set_color(&user, "#000"));
        for name in ["no-such-user-dm-test.conf", "no-such-user-dm-test.picture", &format!("{user}.picture.7"), ".conf"] {
            write_atomically(path.join(name), "").unwrap();
        }
        std::fs::create_dir(path.join("empty-folder")).unwrap();
        backgrounds.remove_stale();
        assert!(std::path::Path::new(&backgrounds.settings_path(&user)).exists());
        let names: Vec<String> =
            std::fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, [format!("{user}.conf")]);
    }

    #[test]
    fn backgrounds_keep_the_users_language() {
        let (_event_loop, _directory, backgrounds, user) = setup();
        assert!(backgrounds.set_color(&user, "#112233"));
        let environment: BTreeMap<String, String> = [
            ("LANG", "zh_TW.UTF-8"),
            ("LANGUAGE", "zh_TW:en_US"),
            ("LC_TIME", "zh_TW.UTF-8"),
            ("LC_ALL", ""),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
        assert!(backgrounds.set_language(&user, &environment));
        let saved = Settings::read(&backgrounds.settings_path(&user));
        assert_eq!(saved.string_value("Appearance/BackgroundColor", ""), "#112233");
        assert_eq!(saved.string_value("Language/LANG", ""), "zh_TW.UTF-8");
        assert_eq!(saved.string_value("Language/LANGUAGE", ""), "zh_TW:en_US");
        assert_eq!(saved.string_value("Language/LC_TIME", ""), "zh_TW.UTF-8");
        assert!(!saved.contains("Language/LC_ALL"));

        let only = |name: &str, value: &str| BTreeMap::from([(name.to_owned(), value.to_owned())]);
        assert!(backgrounds.set_language(&user, &only("LANG", "en_US.UTF-8")));
        let updated = Settings::read(&backgrounds.settings_path(&user));
        assert_eq!(updated.string_value("Language/LANG", ""), "en_US.UTF-8");
        assert!(!updated.contains("Language/LANGUAGE"));
        assert!(!updated.contains("Language/LC_TIME"));

        assert!(!backgrounds.set_language(&user, &only("PATH", "/tmp")));
        assert!(!backgrounds.set_language(&user, &only("LANG", "zh_TW.UTF-8\nEvil=1")));
        assert!(!backgrounds.set_language(&user, &only("LANG", &"x".repeat(257))));
        assert!(backgrounds.set_language(&user, &only("LANG", &"x".repeat(256))));
    }
}
