// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The files library's lister, with its items read into the views'
//! snapshots ([`FileItem`]) on whichever thread asks: the sorting worker
//! for a listing.

use std::cell::{Ref, RefCell};
use std::rc::Rc;

use danphe_base::signal::{Signal, Subscription};
use danphe_base::{application_bundle, desktop_entry::DesktopEntry, language};
use danphe_framework::files::{self, FileSystemUrl, Url};

use crate::file_item::{BUNDLE_ICON_FALLBACK, FileItem};
use crate::standard_folders::clean_path;

/// The lister of a folder view.
pub struct DirectoryLister {
    lister: Rc<files::DirectoryLister>,
    root_item: Rc<RefCell<FileItem>>,
    subscriptions: RefCell<Vec<Subscription>>,

    pub started: Rc<Signal<()>>,
    pub completed: Rc<Signal<()>>,
    pub canceled: Rc<Signal<()>>,
    pub error: Rc<Signal<String>>,
    pub items_changed: Rc<Signal<()>>,
    pub directory_changed: Rc<Signal<()>>,
}

impl DirectoryLister {
    pub fn new() -> DirectoryLister {
        let lister = files::DirectoryLister::new();
        // A launcher shows under its own name and icon, an application bundle
        // under its folder's name.
        lister.set_item_preparer(|item: &mut files::FileItem| {
            if item.is_dir() && !application_bundle::bundle_path(&item.local_path().to_string_lossy()).is_empty() {
                let path = item.local_path().to_string_lossy().into_owned();
                if let Some(bundle) = application_bundle::read(&path, &DesktopEntry::default()) {
                    item.set_mime_type(application_bundle::BUNDLE_TYPE);
                    item.set_icon_name(if bundle.icon.is_empty() { BUNDLE_ICON_FALLBACK } else { &bundle.icon });
                }
                return;
            }
            if !item.is_desktop_file() || !item.is_file() {
                return;
            }
            let Ok(contents) = std::fs::read(item.local_path()) else { return };
            let name = item.name().to_string_lossy().into_owned();
            let path = item.local_path().to_string_lossy().into_owned();
            if let Some(entry) =
                DesktopEntry::parse(&name, &path, &String::from_utf8_lossy(&contents), &language::display_language())
            {
                item.set_display_name(&entry.name);
                if !entry.icon.is_empty() {
                    item.set_icon_name(&entry.icon);
                }
            }
        });

        let root_item = Rc::new(RefCell::new(FileItem::default()));
        let this = DirectoryLister {
            lister: lister.clone(),
            root_item: root_item.clone(),
            subscriptions: RefCell::new(Vec::new()),
            started: Rc::new(Signal::new()),
            completed: Rc::new(Signal::new()),
            canceled: Rc::new(Signal::new()),
            error: Rc::new(Signal::new()),
            items_changed: Rc::new(Signal::new()),
            directory_changed: Rc::new(Signal::new()),
        };

        let mut subscriptions = Vec::new();
        let started = this.started.clone();
        subscriptions.push(lister.started.connect(move |_| started.emit(&())));
        let (completed, source, root) = (this.completed.clone(), lister.clone(), root_item.clone());
        subscriptions.push(lister.completed.connect(move |_| {
            *root.borrow_mut() = DirectoryLister::snapshot(&source.root_item());
            completed.emit(&());
        }));
        let canceled = this.canceled.clone();
        subscriptions.push(lister.canceled.connect(move |_| canceled.emit(&())));
        let error = this.error.clone();
        subscriptions.push(lister.error.connect(move |message: &String| error.emit(message)));
        let (changed, source, root) = (this.items_changed.clone(), lister.clone(), root_item);
        subscriptions.push(lister.items_changed.connect(move |_| {
            *root.borrow_mut() = DirectoryLister::snapshot(&source.root_item());
            changed.emit(&());
        }));
        let directory = this.directory_changed.clone();
        subscriptions.push(lister.directory_changed.connect(move |_| directory.emit(&())));
        *this.subscriptions.borrow_mut() = subscriptions;
        this
    }

    /// As given to open_url, or the trash's root.
    pub fn url(&self) -> String {
        self.lister.url().to_string()
    }

    pub fn is_listing(&self) -> bool {
        self.lister.is_listing()
    }

    pub fn root_item(&self) -> FileItem {
        self.root_item.borrow().clone()
    }

    pub fn items(&self) -> Ref<'_, files::FileItemList> {
        self.lister.items()
    }

    pub fn set_show_hidden_files(&self, show: bool) {
        self.lister.set_show_hidden_files(show);
    }

    pub fn set_auto_update(&self, enabled: bool) {
        self.lister.set_auto_update(enabled);
    }

    pub fn open_url(&self, url: &str) {
        *self.root_item.borrow_mut() = FileItem::default();
        self.lister.open_url(&Url::new(url));
    }

    pub fn search(&self, root_url: &str, text: &str) {
        self.lister.search(&Url::new(root_url), text);
    }

    pub fn is_searching(&self) -> bool {
        self.lister.is_searching()
    }

    pub fn refresh(&self) {
        self.lister.update_directory(&self.lister.url());
    }

    pub fn stop(&self) {
        self.lister.stop();
    }

    /// The local file a URL names (trash:/ items included); empty otherwise.
    pub fn local_path_for_url(url: &str) -> String {
        if url.starts_with('/') {
            return clean_path(url);
        }
        let parsed = Url::new(url);
        if parsed.is_local_file() {
            return clean_path(&parsed.to_local_file().to_string_lossy());
        }
        if parsed.scheme() == "trash" {
            return match FileSystemUrl::new(parsed) {
                Ok(system) => system.local_path().to_string_lossy().into_owned(),
                Err(_) => String::new(),
            };
        }
        String::new()
    }

    /// The snapshot of a library item; any thread.
    pub fn snapshot(item: &files::FileItem) -> FileItem {
        let mut result = FileItem::default();
        if item.is_null() {
            return result;
        }
        result.url = item.url().to_string();
        result.path = item.local_path().to_string_lossy().into_owned();
        result.name = item.name().to_string_lossy().into_owned();
        let text = item.text().to_string_lossy().into_owned();
        if text != result.name {
            result.display_name = text;
        }
        result.mime_type = item.mimetype();
        result.icon_name = item.icon_name();
        result.type_description = item.type_description();
        let target = item.target_url();
        if !target.is_empty() {
            result.target_url = target.to_string();
        }
        result.original_path = item.original_path().to_string_lossy().into_owned();
        result.deletion_time = item.deletion_time().unwrap_or(0);
        result.size = item.size();
        result.modified = item.time(files::FileTime::ModificationTime).unwrap_or(0);
        result.accessed = item.time(files::FileTime::AccessTime).unwrap_or(0);
        result.created = item.time(files::FileTime::CreationTime).unwrap_or(0);
        result.is_bundle = item.is_dir() && result.mime_type == application_bundle::BUNDLE_TYPE;
        result.is_dir = item.is_dir() && !result.is_bundle;
        result.is_file = item.is_file();
        result.is_link = item.is_link();
        result.is_application = result.is_link && result.is_desktop_file() && files::is_packaged_application(&result.path);
        result.is_hidden = item.is_hidden();
        result.is_writable = item.is_writable();
        result
    }

    /// A snapshot of one file by path, read now.
    pub fn make_item(path: &str) -> FileItem {
        let mut item = files::FileItem::new(&Url::from_local_file(path));
        item.prepare_metadata();
        DirectoryLister::snapshot(&item)
    }
}

impl Default for DirectoryLister {
    fn default() -> Self {
        DirectoryLister::new()
    }
}
