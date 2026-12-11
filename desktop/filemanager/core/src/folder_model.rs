// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! One folder as a view shows it: its listing sorted, the selection, the
//! history, and what the menus do to its files.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use danphe_base::application_registry::ApplicationRegistry;
use danphe_base::i18n::{format, tr, trc, trn};
use danphe_base::signal::{Signal, Subscription};
use danphe_base::strings::{CaseSensitivity, ends_with, starts_with};
use danphe_base::timer::Timer;
use danphe_base::{event_loop, mime_database, url as base_url};
use danphe_framework::bus::{Bus, Proxy};
use danphe_framework::files::{self, LocalFileSystem, Url};
use danphe_framework::variant::{self, VariantMap};
use danphe_ui::clipboard::{Clipboard, ClipboardMode, MimeData};
use danphe_ui::drag::{COPY_ACTION, MOVE_ACTION, NO_ACTION, drop_actions};

use crate::dates;
use crate::file_item::{BUNDLE_ICON_FALLBACK, FileItem, FileItemList, FileItemPtr, format_size};
use crate::folder_contents::{ContentsChange, FolderContents, SortQuery};
use crate::folder_size_cache::FolderSizeCache;
use crate::launcher;
use crate::lister::DirectoryLister;
use crate::mounts::MountsClient;
use crate::operations::{OperationTask, OperationTaskPtr, OperationsClient};
use crate::path_history::PathHistory;
use crate::preferences::{Preferences, sort_column};
use crate::standard_folders::{
    can_move_standard_folder_to, clean_path, file_name, forget_standard_folder_names, home_path, is_on_same_volume,
    is_standard_folder, parent_path, standard_folder_name,
};
use crate::thumbnails;

const CUT_SELECTION: &str = "application/x-danphe-cutselection";

const ARCHIVE_MIME_TYPES: &[&str] = &[
    "application/gzip",
    "application/vnd.rar",
    "application/x-7z-compressed",
    "application/x-bzip",
    "application/x-bzip-compressed-tar",
    "application/x-bzip2",
    "application/x-bzip2-compressed-tar",
    "application/x-compressed-tar",
    "application/x-lzma",
    "application/x-lzma-compressed-tar",
    "application/x-rar",
    "application/x-tar",
    "application/x-xz",
    "application/x-xz-compressed-tar",
    "application/x-zip-compressed",
    "application/x-zstd-compressed-tar",
    "application/zip",
    "application/zstd",
];

const FOLDER_ARCHIVE_SUFFIXES: &[&str] = &[
    ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz", ".tar.zst", ".tzst", ".tar.lzma", ".tar", ".zip",
    ".7z", ".rar",
];

const SINGLE_FILE_SUFFIXES: &[&str] = &[".gz", ".bz2", ".xz", ".zst", ".lzma"];

// The length of the part number's suffix of a split archive, as in
// ".part2.rar", ".7z.001" or ".zip.0012", whatever its case; 0 for none.
fn split_suffix_length(name: &str) -> usize {
    let lower = name.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".rar") {
        let digits = stem.bytes().rev().take_while(u8::is_ascii_digit).count();
        if digits >= 1 && stem[..stem.len() - digits].ends_with(".part") {
            return ".part".len() + digits + ".rar".len();
        }
    }
    let digits = lower.bytes().rev().take_while(u8::is_ascii_digit).count();
    if digits >= 3 {
        let head = &lower[..lower.len() - digits];
        for kind in ["7z", "zip"] {
            if head.ends_with(&format!(".{kind}.")) {
                return 1 + kind.len() + 1 + digits;
            }
        }
    }
    0
}

/// The suffix extraction drops: "a.tar.gz" becomes the folder "a", while
/// "a.txt.gz" becomes the file "a.txt". Every part of a multi-part archive
/// ("a.part2.rar", "a.7z.002") extracts the whole of it to "a". Returns its
/// length in bytes (0 for none) and whether the archive is a single file.
fn archive_suffix(name: &str) -> (usize, bool) {
    let split = split_suffix_length(name);
    if split > 0 {
        return (split, false);
    }
    for suffix in FOLDER_ARCHIVE_SUFFIXES {
        if ends_with(name, suffix, CaseSensitivity::Insensitive) {
            return (suffix.len(), false);
        }
    }
    for suffix in SINGLE_FILE_SUFFIXES {
        if ends_with(name, suffix, CaseSensitivity::Insensitive) {
            return (suffix.len(), true);
        }
    }
    (0, false)
}

fn is_archive(item: &FileItem) -> bool {
    if !item.is_local_file() || item.is_dir {
        return false;
    }
    if ARCHIVE_MIME_TYPES.contains(&item.mime_type.as_str()) {
        return true;
    }
    archive_suffix(&item.name).0 > 0
}

fn exists(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn unique_path(directory: &str, name: &str, directory_path: bool) -> String {
    let mut stem = name.to_owned();
    let mut suffix = String::new();
    if !directory_path {
        if let Some(dot) = name.rfind('.') {
            if dot > 0 && dot + 1 < name.len() {
                suffix = name[dot..].to_owned();
                stem = name[..dot].to_owned();
            }
        }
    }

    let mut candidate = format!("{directory}/{name}");
    let mut index = 1;
    while exists(&candidate) {
        candidate = format!("{directory}/{stem} {index}{suffix}");
        index += 1;
    }
    candidate
}

// The folder a URL is in; empty past the root.
fn up_url(url: &str) -> String {
    let up = files::up_url(&Url::new(url));
    if up.is_valid() && !up.is_empty() { up.to_string() } else { String::new() }
}

fn local_path_of(url: &str) -> String {
    DirectoryLister::local_path_for_url(url)
}

// Every URL is directly in the folder: a drop between two views of it.
fn is_drop_between_shared_views(urls: &[String], folder_url: &str) -> bool {
    let folder = local_path_of(folder_url);
    urls.iter().all(|url| parent_path(&local_path_of(url)) == folder)
}

/// What a folder model asks of the windows around it: dialogs, other windows
/// and messages. The browser and the desktop answer it each their own way.
pub trait FolderModelHost {
    fn open_folders(&self, paths: &[String]);
    fn show_properties(&self, items: &FileItemList);
    fn show_open_with(&self, url: &str);
    fn confirm_delete(&self, urls: &[String]);
    fn confirm_empty_trash(&self);
    fn confirm_launch(&self, path: &str);
    /// A message in the window, for a few seconds.
    fn notify(&self, message: &str);
    /// The volume of a disk image just opened, in the window the image arranges.
    fn open_disk_image_window(&self, path: &str) {
        self.open_folders(&[path.to_owned()]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    None,
    Ready,
    Listing,
    Canceled,
}

/// A menu entry's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub text: String,
    pub visible: bool,
    pub enabled: bool,
}

impl Default for Action {
    fn default() -> Self {
        Action { text: String::new(), visible: true, enabled: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabState {
    pub back: Vec<String>,
    pub forward: Vec<String>,
    pub selection: Vec<String>,
}

// Runs once when the task ends, or at once when it has.
fn when_finished(task: &OperationTaskPtr, settle: impl FnOnce(&OperationTask) + 'static) {
    if task.is_finished() {
        settle(task);
        return;
    }

    let weak = Rc::downgrade(task);
    let subscription: Rc<RefCell<Option<Subscription>>> = Rc::new(RefCell::new(None));
    let keep = subscription.clone();
    let settle = RefCell::new(Some(settle));
    let connection = task.finished.connect(move |_| {
        if let Some(finished) = weak.upgrade() {
            if let Some(settle) = settle.borrow_mut().take() {
                settle(&finished);
            }
        }
        // The subscription goes with the next loop turn, not inside its own call.
        let keep = keep.clone();
        event_loop::post(move || {
            *keep.borrow_mut() = None;
        });
    });
    *subscription.borrow_mut() = Some(connection);
}

// A cut stays on the clipboard until its move is done: after a move that
// failed or was cancelled, it holds what is still in its place, so pasting
// again moves the rest. Nothing changes once something else was put there.
fn settle_cut(uri_list: Vec<u8>, urls: Vec<String>, moved: &OperationTask) {
    let mut remaining = Vec::new();
    if moved.error() != 0 || moved.was_canceled() {
        for url in &urls {
            let path = local_path_of(url);
            if path.is_empty() || std::fs::symlink_metadata(&path).is_ok() {
                remaining.push(url.clone());
            }
        }
    }
    if remaining.len() == urls.len() {
        return;
    }

    let types = Clipboard::mime_types(ClipboardMode::Clipboard);
    if !types.iter().any(|kind| kind == CUT_SELECTION) {
        return;
    }
    Clipboard::request_data("text/uri-list", ClipboardMode::Clipboard, move |data| {
        if data.as_deref() != Some(uri_list.as_slice()) {
            return;
        }
        if remaining.is_empty() {
            Clipboard::clear(ClipboardMode::Clipboard);
            return;
        }
        let mut mime = MimeData::new();
        mime.set_urls(&remaining);
        mime.set_data(CUT_SELECTION, "1");
        Clipboard::set_mime_data(&mime, ClipboardMode::Clipboard);
    });
}

fn new_action(text: &str) -> Action {
    Action { text: text.to_owned(), visible: true, enabled: true }
}

pub struct FolderModel {
    this: Weak<FolderModel>,
    host: RefCell<Option<Weak<dyn FolderModelHost>>>,
    is_desktop: bool,
    folders_in_windows: Cell<bool>,
    lister: Rc<DirectoryLister>,
    contents: Rc<FolderContents>,
    folder_sizes: Rc<FolderSizeCache>,
    history: RefCell<PathHistory>,
    url: RefCell<String>,
    status: Cell<Status>,
    sort_mode: Cell<i32>,
    sort_desc: Cell<bool>,
    sort_dirs_first: Cell<bool>,
    show_hidden_files: Cell<bool>,
    search_text: RefCell<String>,
    search_home: Cell<bool>,
    search_busy: Cell<bool>,

    // Selected files by URL, which survives reordering; the rows follow it.
    selection: RefCell<BTreeSet<String>>,
    pinned: RefCell<BTreeSet<String>>,
    selected_rows: RefCell<Vec<bool>>,
    current_index: Cell<i32>,
    pending_selection: RefCell<Vec<String>>,
    need_select_urls: RefCell<Vec<String>>,
    need_select_timer: Timer,
    new_document_url: RefCell<String>,
    // Names asked for by renames still under way, by the file's old URL.
    renaming_names: RefCell<BTreeMap<String, String>>,

    // The desktop.
    new_document_x: Cell<i32>,
    new_document_y: Cell<i32>,
    new_document_cell: Cell<i32>,
    drop_target_positions: RefCell<BTreeMap<String, (i32, i32)>>,
    new_document_cells: RefCell<BTreeMap<String, i32>>,
    drop_target_positions_cleanup: Timer,
    dragging: Cell<bool>,
    drag_urls: RefCell<BTreeSet<String>>,

    actions: RefCell<BTreeMap<String, Action>>,
    clipboard_types: RefCell<Vec<String>>,

    archive: RefCell<Option<OperationTaskPtr>>,
    archive_cancelling: Cell<bool>,
    archive_operation: RefCell<String>,
    archive_output_path: RefCell<String>,
    archive_password_id: Cell<u32>,
    archive_password_retry: Cell<bool>,
    archive_task_changed: RefCell<Option<Subscription>>,
    archive_task_finished: RefCell<Option<Subscription>>,

    subscriptions: RefCell<Vec<Subscription>>,

    pub url_changed: Signal<()>,
    /// A rename was asked for: the file shows under the second URL once done.
    pub renaming: Signal<(String, String)>,
    /// That rename failed or was cancelled: the file keeps its first URL.
    pub rename_failed: Signal<(String, String)>,
    pub status_changed: Signal<()>,
    pub history_changed: Signal<()>,
    pub selection_changed: Signal<()>,
    pub count_changed: Signal<()>,
    /// Rows changed in content or order; views lay out and bind again.
    pub rows_changed: Signal<ContentsChange>,
    /// A row's data changed (a folder's item count arrived).
    pub row_data_changed: Signal<i32>,
    pub sort_changed: Signal<()>,
    pub search_changed: Signal<()>,
    pub show_hidden_files_changed: Signal<()>,
    pub archive_changed: Signal<()>,
    pub listing_completed: Signal<()>,
    pub about_to_leave_folder: Signal<()>,
    pub request_rename: Signal<()>,
    pub scroll_to_item: Signal<i32>,
    pub open_tab_requested: Signal<String>,
    pub notification: Signal<String>,
    pub actions_changed: Signal<()>,
    pub dragging_changed: Signal<()>,
    /// The desktop: files dropped inside it move to where they were dropped.
    /// x, y and the URLs (the C++ model's `move`).
    pub items_moved: Signal<(i32, i32, Vec<String>)>,
    /// The desktop: a file arrived where a drop or new document wanted it.
    pub place_arrived: Signal<(i32, i32, Vec<String>)>,
}

impl FolderModel {
    pub fn new(host: Option<&Rc<dyn FolderModelHost>>, desktop: bool) -> Rc<FolderModel> {
        let model = Rc::new_cyclic(|this| FolderModel {
            this: this.clone(),
            host: RefCell::new(host.map(Rc::downgrade)),
            is_desktop: desktop,
            folders_in_windows: Cell::new(false),
            lister: Rc::new(DirectoryLister::new()),
            contents: FolderContents::new(),
            folder_sizes: FolderSizeCache::new(),
            history: RefCell::new(PathHistory::new()),
            url: RefCell::new(String::new()),
            status: Cell::new(Status::None),
            sort_mode: Cell::new(0),
            sort_desc: Cell::new(false),
            sort_dirs_first: Cell::new(true),
            show_hidden_files: Cell::new(false),
            search_text: RefCell::new(String::new()),
            search_home: Cell::new(true),
            search_busy: Cell::new(false),
            selection: RefCell::new(BTreeSet::new()),
            pinned: RefCell::new(BTreeSet::new()),
            selected_rows: RefCell::new(Vec::new()),
            current_index: Cell::new(-1),
            pending_selection: RefCell::new(Vec::new()),
            need_select_urls: RefCell::new(Vec::new()),
            need_select_timer: Timer::new(),
            new_document_url: RefCell::new(String::new()),
            renaming_names: RefCell::new(BTreeMap::new()),
            new_document_x: Cell::new(-1),
            new_document_y: Cell::new(-1),
            new_document_cell: Cell::new(-1),
            drop_target_positions: RefCell::new(BTreeMap::new()),
            new_document_cells: RefCell::new(BTreeMap::new()),
            drop_target_positions_cleanup: Timer::new(),
            dragging: Cell::new(false),
            drag_urls: RefCell::new(BTreeSet::new()),
            actions: RefCell::new(BTreeMap::new()),
            clipboard_types: RefCell::new(Vec::new()),
            archive: RefCell::new(None),
            archive_cancelling: Cell::new(false),
            archive_operation: RefCell::new(String::new()),
            archive_output_path: RefCell::new(String::new()),
            archive_password_id: Cell::new(0),
            archive_password_retry: Cell::new(false),
            archive_task_changed: RefCell::new(None),
            archive_task_finished: RefCell::new(None),
            subscriptions: RefCell::new(Vec::new()),
            url_changed: Signal::new(),
            renaming: Signal::new(),
            rename_failed: Signal::new(),
            status_changed: Signal::new(),
            history_changed: Signal::new(),
            selection_changed: Signal::new(),
            count_changed: Signal::new(),
            rows_changed: Signal::new(),
            row_data_changed: Signal::new(),
            sort_changed: Signal::new(),
            search_changed: Signal::new(),
            show_hidden_files_changed: Signal::new(),
            archive_changed: Signal::new(),
            listing_completed: Signal::new(),
            about_to_leave_folder: Signal::new(),
            request_rename: Signal::new(),
            scroll_to_item: Signal::new(),
            open_tab_requested: Signal::new(),
            notification: Signal::new(),
            actions_changed: Signal::new(),
            dragging_changed: Signal::new(),
            items_moved: Signal::new(),
            place_arrived: Signal::new(),
        });
        model.init();
        model
    }

    fn init(&self) {
        let preferences = Preferences::instance();
        self.show_hidden_files.set(preferences.show_hidden_files());

        self.need_select_timer.set_single_shot(true);
        self.need_select_timer.set_interval(Duration::from_millis(50));
        let weak = self.this.clone();
        self.need_select_timer.set_on_timeout(move || {
            if let Some(model) = weak.upgrade() {
                model.update_need_select_urls();
            }
        });

        self.drop_target_positions_cleanup.set_single_shot(true);
        self.drop_target_positions_cleanup.set_interval(Duration::from_secs(10));
        let weak = self.this.clone();
        self.drop_target_positions_cleanup.set_on_timeout(move || {
            if let Some(model) = weak.upgrade() {
                model.drop_target_positions.borrow_mut().clear();
                model.new_document_cells.borrow_mut().clear();
            }
        });

        self.lister.set_auto_update(true);
        self.lister.set_show_hidden_files(self.show_hidden_files.get());
        self.contents.set_lister(Some(self.lister.clone()));

        let mut subscriptions = Vec::new();
        let weak = self.this.clone();
        subscriptions.push(preferences.changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.follow_show_hidden_files();
            }
        }));
        let weak = self.this.clone();
        subscriptions.push(self.lister.items_changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.folder_sizes.clear();
            }
        }));
        let weak = self.this.clone();
        subscriptions.push(self.folder_sizes.ready.connect(move |path: &String| {
            let Some(model) = weak.upgrade() else { return };
            let mut row = model.contents.row_for_url(&base_url::from_local_file(path));
            // Items of the trash carry trash:/ URLs, so only their local path matches.
            if row < 0 {
                row = model.contents.row_for_local_path(path);
            }
            if row >= 0 {
                model.row_data_changed.emit(&row);
            }
        }));
        let weak = self.this.clone();
        subscriptions.push(self.lister.error.connect(move |message: &String| {
            if let Some(model) = weak.upgrade() {
                model.notification.emit(message);
            }
        }));
        let weak = self.this.clone();
        subscriptions.push(self.lister.started.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            model.set_status(Status::Listing);
            model.set_search_busy(model.lister.is_searching());
        }));
        let weak = self.this.clone();
        subscriptions.push(self.lister.canceled.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            model.set_status(Status::Canceled);
            model.set_search_busy(false);
        }));
        let weak = self.this.clone();
        subscriptions.push(self.lister.completed.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            model.set_search_busy(false);
            if !model.contents.is_preparing() && model.lister.items().is_empty() && model.contents.count() == 0 {
                model.set_status(Status::Ready);
                model.listing_completed.fire();
            }
        }));
        // Results are not watched; whatever a file operation changed shows once it ends.
        let weak = self.this.clone();
        subscriptions.push(OperationsClient::instance().active_task_count_changed.connect(move |count: &i32| {
            let Some(model) = weak.upgrade() else { return };
            if *count == 0 && model.lister.is_searching() {
                model.contents.schedule_preparation();
            }
        }));

        let weak = self.this.clone();
        subscriptions.push(self.contents.preparation_started.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.set_status(Status::Listing);
            }
        }));
        let weak = self.this.clone();
        subscriptions.push(self.contents.rows_changed.connect(move |change: &ContentsChange| {
            let Some(model) = weak.upgrade() else { return };
            for (from, to) in &change.renamed {
                model.renaming_names.borrow_mut().remove(from);
                if model.selection.borrow_mut().remove(from) {
                    model.selection.borrow_mut().insert(to.clone());
                }
                if model.pinned.borrow_mut().remove(from) {
                    model.pinned.borrow_mut().insert(to.clone());
                }
            }
            for url in &change.removed {
                model.renaming_names.borrow_mut().remove(url);
            }
            model.contents_changed(change);
        }));
        let weak = self.this.clone();
        subscriptions.push(self.contents.preparation_finished.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            model.set_status(Status::Ready);
            model.apply_pending_selection();
            model.listing_completed.fire();
            model.update_actions();
        }));
        let weak = self.this.clone();
        subscriptions.push(self.contents.reset.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            model.renaming_names.borrow_mut().clear();
            model.current_index.set(-1);
            model.sync_selection_rows();
            model.count_changed.fire();
            model.rows_changed.emit(&ContentsChange { reordered: true, ..ContentsChange::default() });
        }));

        self.create_actions();
        let weak = self.this.clone();
        subscriptions.push(Clipboard::changed(|signal| {
            signal.connect(move |mode: &ClipboardMode| {
                if *mode == ClipboardMode::Clipboard {
                    if let Some(model) = weak.upgrade() {
                        model.update_actions();
                    }
                }
            })
        }));
        let weak = self.this.clone();
        subscriptions.push(OperationsClient::instance().history_changed.connect(move |_| {
            if let Some(model) = weak.upgrade() {
                model.update_actions();
            }
        }));
        *self.subscriptions.borrow_mut() = subscriptions;

        self.rebuild_contents();
    }

    fn host(&self) -> Option<Rc<dyn FolderModelHost>> {
        self.host.borrow().as_ref().and_then(Weak::upgrade)
    }

    pub fn set_host(&self, host: Option<&Rc<dyn FolderModelHost>>) {
        *self.host.borrow_mut() = host.map(Rc::downgrade);
    }

    pub fn is_desktop(&self) -> bool {
        self.is_desktop
    }

    /// Folders opened here, and the enclosing one, open in windows of their
    /// own, as on the desktop.
    pub fn set_opens_folders_in_windows(&self, in_windows: bool) {
        if in_windows == self.folders_in_windows.get() {
            return;
        }
        self.folders_in_windows.set(in_windows);
        self.update_actions();
    }

    pub fn opens_folders_in_windows(&self) -> bool {
        self.is_desktop || self.folders_in_windows.get()
    }

    // Rows.

    pub fn count(&self) -> i32 {
        self.contents.count()
    }

    pub fn item(&self, row: i32) -> Option<FileItemPtr> {
        self.contents.item(row)
    }

    pub fn row_for_url(&self, url: &str) -> i32 {
        self.contents.row_for_url(url)
    }

    pub fn contents(&self) -> &Rc<FolderContents> {
        &self.contents
    }

    pub fn lister(&self) -> &Rc<DirectoryLister> {
        &self.lister
    }

    pub fn root_item(&self) -> FileItem {
        self.lister.root_item()
    }

    // What the views show for a row.

    pub fn display_name(&self, row: i32) -> String {
        let Some(file) = self.item(row) else { return String::new() };
        // The typed name shows at once, not the old one until the folder is listed again.
        if let Some(renaming) = self.renaming_names.borrow().get(&file.url) {
            if file.display_name.is_empty() {
                return renaming.clone();
            }
        }
        if file.is_dir && file.is_local_file() {
            let standard = standard_folder_name(&file.path);
            if !standard.is_empty() {
                return standard;
            }
        }
        file.text().to_owned()
    }

    pub fn file_size_text(&self, row: i32) -> String {
        let Some(file) = self.item(row) else { return String::new() };
        if file.is_dir {
            let count = self.folder_sizes.count(&file.path);
            if count < 0 {
                return String::new();
            }
            return trn("{n} item", "{n} items", count as u64);
        }
        // The folder's own size says nothing about the application's.
        if file.is_bundle {
            return String::new();
        }
        format_size(file.size)
    }

    pub fn modified_text(&self, row: i32) -> String {
        self.item(row).map(|file| dates::friendly_time(file.modified)).unwrap_or_default()
    }

    pub fn modified_date_text(&self, row: i32) -> String {
        self.item(row).map(|file| dates::column_time(file.modified)).unwrap_or_default()
    }

    pub fn file_type_text(&self, row: i32) -> String {
        let Some(file) = self.item(row) else { return String::new() };
        if file.is_dir {
            return tr("Folder");
        }
        if file.is_bundle {
            return tr("Application");
        }
        if file.type_description.is_empty() { file.mime_type.clone() } else { file.type_description.clone() }
    }

    pub fn original_path_text(&self, row: i32) -> String {
        self.item(row).map(|file| FolderContents::original_location(&file)).unwrap_or_default()
    }

    pub fn deleted_date_text(&self, row: i32) -> String {
        self.item(row).map(|file| dates::column_time(file.deletion_time)).unwrap_or_default()
    }

    /// Whether the row shows a thumbnail instead of its type's icon.
    pub fn shows_thumbnail(&self, row: i32) -> bool {
        let Some(file) = self.item(row) else { return false };
        // Thumbnails of a phone's or a server's files would read each one whole.
        if !file.is_local_file() || file.is_dir || thumbnails::is_on_mount(&file.path) {
            return false;
        }
        // A bundle that names an icon file shows that; only one whose icon is
        // elsewhere needs its thumbnailer.
        if file.is_bundle && file.icon_name != BUNDLE_ICON_FALLBACK {
            return false;
        }
        thumbnails::can_thumbnail(&file.mime_type)
    }

    /// After the session language changed: the actions' text made again and
    /// the rows sorted by the standard folders' new names. The views read
    /// their text again themselves.
    pub fn retranslate(&self) {
        forget_standard_folder_names();
        // Unsorted rows keep their order whatever the names.
        if self.sort_mode.get() >= 0 {
            self.contents.retake_snapshots();
        }
        self.create_actions();
        self.update_actions();
    }

    // Location.

    pub fn url(&self) -> String {
        self.url.borrow().clone()
    }

    pub fn resolved_url(&self) -> String {
        self.lister.url()
    }

    pub fn is_trash(&self) -> bool {
        self.resolved_url().starts_with("trash:")
    }

    pub fn status(&self) -> Status {
        self.status.get()
    }

    /// ~, ~/x, absolute paths and URLs, as the path bar takes them.
    pub fn resolve(url: &str) -> String {
        if url == "~" {
            return base_url::from_local_file(home_path());
        }
        if let Some(rest) = url.strip_prefix("~/") {
            return base_url::from_local_file(clean_path(&format!("{}/{rest}", home_path())));
        }
        if url.starts_with('/') {
            return base_url::from_local_file(clean_path(url));
        }

        if let Some(colon) = url.find(':').filter(|&colon| colon > 0) {
            let scheme = url[..colon].bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'-' || c == b'.');
            if scheme {
                return url.to_owned();
            }
        }

        let directory = std::env::current_dir().map(|path| path.to_string_lossy().into_owned()).unwrap_or_else(|_| home_path());
        base_url::from_local_file(clean_path(&format!("{directory}/{url}")))
    }

    pub fn set_url(&self, url: &str) {
        if url.is_empty() {
            return;
        }

        let trash = url.starts_with("trash:/");
        let resolved = if trash { "trash:/".to_owned() } else { FolderModel::resolve(url) };

        // Opening a folder ends a search; opening the searched one lists it again.
        let was_searching = !self.search_text.borrow().is_empty();
        if was_searching {
            self.search_text.borrow_mut().clear();
            self.search_changed.fire();
            if resolved == self.resolved_url() {
                self.update_search();
                self.history_changed.fire();
                return;
            }
        }

        if resolved == self.resolved_url() {
            self.refresh();
            self.history_changed.fire();
            return;
        }

        self.set_status(Status::Listing);
        self.pending_selection.borrow_mut().clear();

        let append = {
            let history = self.history.borrow();
            history.is_empty() || history.last() != resolved
        };
        if append {
            // The results' scroll offset is not the folder's.
            if !was_searching {
                self.leave_folder();
            }
            self.history.borrow_mut().append(&resolved);
        }

        *self.url.borrow_mut() = match base_url::to_local_file(&resolved) {
            Some(local) => local.to_string_lossy().into_owned(),
            None => resolved.clone(),
        };
        self.drag_urls.borrow_mut().clear();
        self.selection.borrow_mut().clear();
        self.contents.clear();
        self.folder_sizes.reset();
        self.lister.open_url(&resolved);

        self.url_changed.fire();
        self.history_changed.fire();
        self.selection_changed.fire();
    }

    /// The folder's name for its tab: a standard folder's shown name, Trash, or the last segment.
    pub fn folder_name(&self) -> String {
        let url = self.url();
        if url.starts_with("trash:/") {
            return tr("Trash");
        }
        let mut path = url;
        while path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
        let standard = standard_folder_name(&path);
        if !standard.is_empty() {
            return standard;
        }
        let name = file_name(&path);
        if name.is_empty() { "/".to_owned() } else { name }
    }

    // Sorting.

    pub fn sort_mode(&self) -> i32 {
        self.sort_mode.get()
    }

    pub fn set_sort_mode(&self, mode: i32) {
        if mode < -1 || mode > sort_column::DELETION_TIME || self.sort_mode.get() == mode {
            return;
        }
        self.sort_mode.set(mode);
        self.rebuild_contents();
        self.sort_changed.fire();
    }

    pub fn sort_desc(&self) -> bool {
        self.sort_desc.get()
    }

    pub fn set_sort_desc(&self, descending: bool) {
        if self.sort_desc.get() == descending {
            return;
        }
        self.sort_desc.set(descending);
        self.rebuild_contents();
        self.sort_changed.fire();
    }

    pub fn set_sort_dirs_first(&self, first: bool) {
        self.sort_dirs_first.set(first);
        self.rebuild_contents();
    }

    fn rebuild_contents(&self) {
        self.contents.set_query(SortQuery {
            column: self.sort_mode.get(),
            descending: self.sort_desc.get(),
            directories_first: self.sort_dirs_first.get(),
        });
    }

    fn set_status(&self, status: Status) {
        if self.status.get() == status {
            return;
        }
        self.status.set(status);
        self.status_changed.fire();
    }

    fn contents_changed(&self, change: &ContentsChange) {
        // New files placed where a drop or a new document wanted them.
        if !self.drop_target_positions.borrow().is_empty() && self.sort_mode.get() >= 0 && !change.added.is_empty() {
            self.set_sort_mode(-1);
        }

        self.sync_selection_rows();
        if change.reordered {
            let rows = self.selected_rows();
            self.current_index.set(rows.first().copied().unwrap_or(-1));
        }
        self.count_changed.fire();
        self.rows_changed.emit(change);

        if change.added.is_empty() {
            return;
        }

        // A drop or a new document said where these go.
        let mut rename_url = String::new();
        for url in &change.added {
            let name = file_name(&local_path_of(url));
            self.new_document_cells.borrow_mut().remove(&name);
            let found = self.drop_target_positions.borrow_mut().remove(&name);
            if let Some((x, y)) = found {
                // Later: the views are still taking the new rows in.
                let (weak, url) = (self.this.clone(), url.clone());
                event_loop::post(move || {
                    if let Some(model) = weak.upgrade() {
                        model.items_moved.emit(&(x, y, vec![url]));
                    }
                });
            }
            if *url == *self.new_document_url.borrow() {
                rename_url = url.clone();
                self.new_document_url.borrow_mut().clear();
            }
        }

        // A new folder is selected before its rename starts.
        if !rename_url.is_empty() {
            self.after(Duration::from_millis(60), move |model| {
                let row = model.contents.row_for_url(&rename_url);
                if row >= 0 {
                    model.set_selected(row);
                    model.request_rename.fire();
                }
            });
        }

        self.need_select_timer.start();
    }

    // Runs once after the time, as a timer of its own that goes with the call.
    fn after(&self, time: Duration, call: impl FnOnce(&FolderModel) + 'static) {
        let slot: Rc<RefCell<Option<Timer>>> = Rc::new(RefCell::new(None));
        let timer = Timer::new();
        timer.set_single_shot(true);
        let (weak, keep, call) = (self.this.clone(), slot.clone(), RefCell::new(Some(call)));
        timer.set_on_timeout(move || {
            if let (Some(model), Some(call)) = (weak.upgrade(), call.borrow_mut().take()) {
                call(&model);
            }
            // Not from inside its own callback.
            let timer = keep.borrow_mut().take();
            event_loop::post(move || drop(timer));
        });
        timer.start_with(time);
        *slot.borrow_mut() = Some(timer);
    }

    // History.

    pub fn can_go_back(&self) -> bool {
        !self.search_text.borrow().is_empty() || self.history.borrow().can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.borrow().can_go_forward()
    }

    pub fn up(&self) {
        let child = self.resolved_url();
        let parent = up_url(&child);
        if parent.is_empty() {
            return;
        }
        if self.opens_folders_in_windows() {
            self.open_in_new_window(&parent);
            return;
        }
        self.set_url(&parent);
        self.select_when_listed(vec![child]);
    }

    pub fn go_back(&self) {
        if !self.search_text.borrow().is_empty() {
            self.set_search_text("");
            return;
        }
        if !self.history.borrow().can_go_back() {
            return;
        }

        self.leave_folder();
        let previous = self.history.borrow_mut().previous_path();
        self.set_url(&previous);
        let selection = self.history.borrow().current_selection();
        self.select_when_listed(selection);
    }

    pub fn go_forward(&self) {
        if !self.history.borrow().can_go_forward() {
            return;
        }

        if self.search_text.borrow().is_empty() {
            self.leave_folder();
        }
        let next = self.history.borrow_mut().posterior_path();
        self.set_url(&next);
        let selection = self.history.borrow().current_selection();
        self.select_when_listed(selection);
    }

    fn leave_folder(&self) {
        self.about_to_leave_folder.fire();
        let urls = self.selected_urls();
        self.history.borrow_mut().set_current_selection(urls);
    }

    pub fn refresh(&self) {
        self.lister.refresh();
    }

    pub fn view_position(&self) -> f64 {
        self.history.borrow().current_position()
    }

    pub fn set_view_position(&self, position: f64) {
        self.history.borrow_mut().set_current_position(position);
    }

    pub fn tab_state(&self) -> TabState {
        let history = self.history.borrow();
        TabState { back: history.backward(), forward: history.forward(), selection: self.selected_urls() }
    }

    pub fn restore_history(&self, back: &[String], forward: &[String]) {
        self.history.borrow_mut().restore(back, forward);
        self.history_changed.fire();
    }

    // Selection, by row.

    fn sync_selection_rows(&self) {
        {
            let mut rows = self.selected_rows.borrow_mut();
            rows.clear();
            rows.resize(self.count() as usize, false);
        }
        let mut kept = BTreeSet::new();
        let urls: Vec<String> = self.selection.borrow().iter().cloned().collect();
        let total = urls.len();
        for url in urls {
            let row = self.contents.row_for_url(&url);
            if row >= 0 {
                self.selected_rows.borrow_mut()[row as usize] = true;
                kept.insert(url);
            }
        }
        if kept.len() != total {
            *self.selection.borrow_mut() = kept;
            self.selection_changed.fire();
            self.update_actions();
        }
        if self.current_index.get() >= self.count() {
            self.current_index.set(-1);
        }
    }

    pub fn has_selection(&self) -> bool {
        !self.selection.borrow().is_empty()
    }

    pub fn selection_count(&self) -> i32 {
        self.selection.borrow().len() as i32
    }

    pub fn is_selected(&self, row: i32) -> bool {
        row >= 0 && self.selected_rows.borrow().get(row as usize).copied().unwrap_or(false)
    }

    fn select(&self, row: i32) {
        if let Some(file) = self.item(row) {
            self.selection.borrow_mut().insert(file.url.clone());
            if let Some(selected) = self.selected_rows.borrow_mut().get_mut(row as usize) {
                *selected = true;
            }
        }
    }

    fn deselect(&self, row: i32) {
        if let Some(file) = self.item(row) {
            self.selection.borrow_mut().remove(&file.url);
            if let Some(selected) = self.selected_rows.borrow_mut().get_mut(row as usize) {
                *selected = false;
            }
        }
    }

    pub fn set_selected(&self, row: i32) {
        if row < 0 {
            return;
        }
        let was = self.is_selected(row);
        self.select(row);
        self.current_index.set(row);
        if !was {
            self.selection_changed.fire();
            self.update_actions();
        }
    }

    pub fn toggle_selected(&self, row: i32) {
        if row < 0 {
            return;
        }
        if self.is_selected(row) {
            self.deselect(row);
        } else {
            self.select(row);
        }
        self.selection_changed.fire();
        self.update_actions();
    }

    pub fn set_range_selected(&self, anchor: i32, to: i32) {
        if anchor < 0 || to < 0 {
            return;
        }
        self.selection.borrow_mut().clear();
        self.selected_rows.borrow_mut().fill(false);
        for row in anchor.min(to)..=anchor.max(to) {
            self.select(row);
        }
        self.selection_changed.fire();
        self.update_actions();
    }

    /// Replaces the selection with the rows; toggle or extend apply them to the pinned one.
    pub fn update_selection(&self, rows: &[i32], toggle: bool, extend: bool) {
        let mut next: BTreeSet<String> =
            if toggle || extend { self.pinned.borrow().clone() } else { BTreeSet::new() };
        for &row in rows {
            if row < 0 {
                return;
            }
            let Some(file) = self.item(row) else { continue };
            if toggle && next.contains(&file.url) {
                next.remove(&file.url);
            } else {
                next.insert(file.url.clone());
            }
        }
        if next == *self.selection.borrow() {
            return;
        }
        *self.selection.borrow_mut() = next;
        {
            let mut selected = self.selected_rows.borrow_mut();
            selected.clear();
            selected.resize(self.count() as usize, false);
        }
        let urls: Vec<String> = self.selection.borrow().iter().cloned().collect();
        for url in urls {
            let row = self.contents.row_for_url(&url);
            if row >= 0 {
                self.selected_rows.borrow_mut()[row as usize] = true;
            }
        }
        self.selection_changed.fire();
        self.update_actions();
    }

    pub fn select_all(&self) {
        self.set_range_selected(0, self.count() - 1);
    }

    pub fn clear_selection(&self) {
        if self.selection.borrow().is_empty() {
            return;
        }
        self.selection.borrow_mut().clear();
        self.selected_rows.borrow_mut().fill(false);
        self.selection_changed.fire();
        self.update_actions();
    }

    pub fn pin_selection(&self) {
        *self.pinned.borrow_mut() = self.selection.borrow().clone();
    }

    pub fn unpin_selection(&self) {
        self.pinned.borrow_mut().clear();
    }

    pub fn selected_rows(&self) -> Vec<i32> {
        self.selected_rows
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, selected)| **selected)
            .map(|(row, _)| row as i32)
            .collect()
    }

    pub fn selected_urls(&self) -> Vec<String> {
        self.selected_rows().into_iter().filter_map(|row| self.item(row)).map(|file| file.url.clone()).collect()
    }

    /// The local path of the one selected item; empty for none or several.
    pub fn selected_path(&self) -> String {
        let rows = self.selected_rows();
        if rows.len() == 1 { self.item(rows[0]).map(|file| file.path.clone()).unwrap_or_default() } else { String::new() }
    }

    pub fn current_index(&self) -> i32 {
        self.current_index.get()
    }

    pub fn select_urls_when_listed(&self, urls: &[String]) {
        let resolved: Vec<String> = urls.iter().map(|url| FolderModel::resolve(url)).collect();
        self.select_when_listed(resolved);
    }

    fn select_when_listed(&self, urls: Vec<String>) {
        *self.pending_selection.borrow_mut() = urls;
        if self.status.get() == Status::Ready {
            self.apply_pending_selection();
        }
    }

    fn apply_pending_selection(&self) {
        if self.pending_selection.borrow().is_empty() {
            return;
        }

        let urls = std::mem::take(&mut *self.pending_selection.borrow_mut());
        let mut first = -1;
        for url in &urls {
            let row = self.contents.row_for_url(url);
            if row < 0 {
                continue;
            }
            if first < 0 {
                self.clear_selection();
                first = row;
            }
            self.set_selected(row);
        }
        if first >= 0 {
            self.scroll_to_item.emit(&first);
        }
    }

    fn update_need_select_urls(&self) {
        let urls = std::mem::take(&mut *self.need_select_urls.borrow_mut());
        let rows: Vec<i32> = urls.iter().map(|url| self.contents.row_for_url(url)).filter(|row| *row >= 0).collect();
        if rows.is_empty() {
            return;
        }
        self.clear_selection();
        for row in rows {
            self.set_selected(row);
        }
    }

    pub fn keyboard_search(&self, text: &str) {
        if self.count() == 0 {
            return;
        }

        let rows = self.selected_rows();
        let current = rows.first().copied().unwrap_or(-1);
        let start = (current + 1) % self.count();
        let matches = |row: i32| {
            self.item(row).is_some_and(|file| starts_with(file.text(), text, CaseSensitivity::Insensitive))
        };

        let mut found = -1;
        let mut row = start;
        while row < self.count() && found < 0 {
            if matches(row) {
                found = row;
            }
            row += 1;
        }
        let mut row = 0;
        while row < start && found < 0 {
            if matches(row) {
                found = row;
            }
            row += 1;
        }
        if found < 0 || found == current {
            return;
        }

        self.clear_selection();
        self.set_selected(found);
        self.scroll_to_item.emit(&found);
    }

    /// Where a rename's selection ends: before the extension.
    pub fn file_extension_boundary(&self, row: i32) -> i32 {
        let Some(file) = self.item(row) else { return 0 };
        let name = &file.name;
        if file.is_dir {
            return name.len() as i32;
        }

        // The extension the type's glob names, else the last dot's.
        let kind = mime_database::type_for_file_name(name);
        let mut suffix = "";
        for known in FOLDER_ARCHIVE_SUFFIXES {
            if name.ends_with(known) {
                suffix = &known[1..];
                break;
            }
        }
        if !suffix.is_empty() && kind != "application/octet-stream" {
            return (name.len() - suffix.len() - 1) as i32;
        }

        match name.rfind('.') {
            Some(dot) if dot >= 1 => dot as i32,
            _ => name.len() as i32,
        }
    }

    // Search.

    pub fn search_text(&self) -> String {
        self.search_text.borrow().clone()
    }

    pub fn set_search_text(&self, text: &str) {
        if *self.search_text.borrow() == text {
            return;
        }
        *self.search_text.borrow_mut() = text.to_owned();
        self.update_search();
        self.search_changed.fire();
        self.history_changed.fire();
    }

    pub fn search_home(&self) -> bool {
        self.search_home.get()
    }

    pub fn set_search_home(&self, home: bool) {
        if self.search_home.get() == home {
            return;
        }
        self.search_home.set(home);
        self.update_search();
        self.search_changed.fire();
    }

    pub fn search_busy(&self) -> bool {
        self.search_busy.get()
    }

    fn set_search_busy(&self, busy: bool) {
        if self.search_busy.get() == busy {
            return;
        }
        self.search_busy.set(busy);
        self.search_changed.fire();
    }

    fn update_search(&self) {
        self.pending_selection.borrow_mut().clear();
        self.drag_urls.borrow_mut().clear();
        let root = if self.search_home.get() { base_url::from_local_file(home_path()) } else { self.resolved_url() };
        self.selection.borrow_mut().clear();
        self.contents.clear();
        let text = self.search_text();
        if text.is_empty() {
            self.lister.open_url(&self.resolved_url());
        } else {
            self.lister.search(&root, &text);
        }

        self.selection_changed.fire();
    }

    pub fn show_in_folder(&self) {
        let rows = self.selected_rows();
        if rows.len() != 1 {
            return;
        }
        let Some(file) = self.item(rows[0]) else { return };
        let url = file.url.clone();
        self.set_url(&up_url(&url));
        self.select_when_listed(vec![url]);
    }

    pub fn is_searching(&self) -> bool {
        self.lister.is_searching()
    }

    pub fn show_hidden_files(&self) -> bool {
        self.show_hidden_files.get()
    }

    /// In every folder model of the process, the desktop's included.
    pub fn set_show_hidden_files(&self, show: bool) {
        Preferences::instance().set_show_hidden_files(show);
    }

    fn follow_show_hidden_files(&self) {
        let show = Preferences::instance().show_hidden_files();
        if self.show_hidden_files.get() == show {
            return;
        }
        self.show_hidden_files.set(show);
        self.lister.set_show_hidden_files(show);
        self.lister.refresh();
        self.show_hidden_files_changed.fire();
        self.update_actions();
    }

    #[allow(dead_code)]
    fn root_url(&self) -> String {
        let root = self.root_item();
        if root.url.is_empty() { self.resolved_url() } else { root.url }
    }

    fn remember_new_document_position(&self, name: &str) {
        if self.new_document_x.get() < 0 || self.new_document_y.get() < 0 {
            return;
        }
        self.drop_target_positions.borrow_mut().insert(name.to_owned(), (self.new_document_x.get(), self.new_document_y.get()));
        if self.new_document_cell.get() >= 0 {
            self.new_document_cells.borrow_mut().insert(name.to_owned(), self.new_document_cell.get());
        }
        self.drop_target_positions_cleanup.start();
        self.new_document_x.set(-1);
        self.new_document_y.set(-1);
        self.new_document_cell.set(-1);
    }

    /// The desktop: where a new folder, file or drop should land.
    pub fn set_new_document_position(&self, x: i32, y: i32, cell: i32) {
        self.new_document_x.set(x);
        self.new_document_y.set(y);
        self.new_document_cell.set(cell);
    }

    pub fn new_document_cell(&self, name: &str) -> i32 {
        self.new_document_cells.borrow().get(name).copied().unwrap_or(-1)
    }

    pub fn reserve_cell(&self, name: &str, cell: i32) {
        if cell < 0 {
            return;
        }
        self.new_document_cells.borrow_mut().insert(name.to_owned(), cell);
        self.drop_target_positions_cleanup.start();
    }

    // What the menus do.

    pub fn new_folder(&self) {
        let root = self.root_item().path;
        if root.is_empty() {
            return;
        }

        let base = trc("default file name", "New Folder");
        let mut name = base.clone();
        let mut i = 1;
        while exists(&format!("{root}/{name}")) {
            name = format!("{base}{i}");
            i += 1;
        }

        let url = base_url::from_local_file(format!("{root}/{name}"));
        *self.new_document_url.borrow_mut() = url.clone();
        self.remember_new_document_position(&name);
        OperationsClient::instance().mkdir(&url);
    }

    pub fn new_text_file(&self) {
        let root = self.root_item().path;
        if root.is_empty() {
            return;
        }

        let base = trc("default file name", "New Text");
        let mut name = base.clone();
        let mut i = 1;
        while exists(&format!("{root}/{name}")) {
            name = format!("{base}{i}");
            i += 1;
        }

        *self.new_document_url.borrow_mut() = base_url::from_local_file(format!("{root}/{name}"));
        self.remember_new_document_position(&name);

        if let Ok(path) = CString::new(format!("{root}/{name}")) {
            // SAFETY: a valid C string; the descriptor is closed here.
            unsafe {
                let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC, 0o644);
                if fd >= 0 {
                    let _ = libc::write(fd, b"\n".as_ptr().cast(), 1);
                    libc::close(fd);
                }
            }
        }
    }

    pub fn rename(&self, row: i32, name: &str) {
        if row < 0 || name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
            return;
        }

        let Some(file) = self.item(row) else { return };
        if !file.is_local_file() {
            return;
        }

        let destination = base_url::from_local_file(format!("{}/{name}", parent_path(&file.path)));
        self.contents.expect_rename(&file.url, &destination);
        self.renaming_names.borrow_mut().insert(file.url.clone(), name.to_owned());
        self.renaming.emit(&(file.url.clone(), destination.clone()));
        let task = OperationsClient::instance().rename(&file.url, &destination);
        let (weak, from) = (self.this.clone(), file.url.clone());
        when_finished(&task, move |outcome| {
            let Some(model) = weak.upgrade() else { return };
            if outcome.error() != 0 || outcome.was_canceled() {
                model.contents.forget_rename(&from, &destination);
                let removed = model.renaming_names.borrow_mut().remove(&from).is_some();
                if removed {
                    let row = model.row_for_url(&from);
                    if row >= 0 {
                        model.rows_changed.emit(&ContentsChange { changed_rows: vec![row], ..ContentsChange::default() });
                    }
                }
                model.rename_failed.emit(&(from, destination));
            }
        });
    }

    pub fn copy(&self) {
        if self.selection.borrow().is_empty() || !self.action("copy").enabled {
            return;
        }

        let mut data = MimeData::new();
        data.set_urls(&self.selected_urls());
        Clipboard::set_mime_data(&data, ClipboardMode::Clipboard);
    }

    pub fn cut(&self) {
        if self.selection.borrow().is_empty() || !self.action("cut").enabled {
            return;
        }

        let mut data = MimeData::new();
        data.set_urls(&self.selected_urls());
        data.set_data(CUT_SELECTION, "1");
        Clipboard::set_mime_data(&data, ClipboardMode::Clipboard);
    }

    pub fn paste(&self) {
        let root = self.root_item();
        if root.path.is_empty() || !root.is_writable {
            return;
        }

        self.paste_to(&self.resolved_url(), &root.path);
    }

    pub fn paste_into_selection(&self) {
        let rows = self.selected_rows();
        if rows.len() != 1 || self.is_trash() {
            return;
        }

        let Some(folder) = self.item(rows[0]) else { return };
        if !folder.is_dir || folder.path.is_empty() || !folder.is_writable {
            return;
        }

        self.paste_to(&folder.url, "");
    }

    fn paste_to(&self, destination: &str, select_in: &str) {
        let types = Clipboard::mime_types(ClipboardMode::Clipboard);
        if !types.iter().any(|kind| kind == "text/uri-list") {
            return;
        }

        let cut = types.iter().any(|kind| kind == CUT_SELECTION);
        let (weak, destination, select_in) = (self.this.clone(), destination.to_owned(), select_in.to_owned());
        Clipboard::request_data("text/uri-list", ClipboardMode::Clipboard, move |data| {
            let Some(model) = weak.upgrade() else { return };
            let Some(data) = data else { return };
            let mut mime = MimeData::new();
            mime.set_data("text/uri-list", data.clone());
            let urls = mime.urls();
            if urls.is_empty() {
                return;
            }
            if !select_in.is_empty() {
                for url in &urls {
                    model
                        .need_select_urls
                        .borrow_mut()
                        .push(base_url::from_local_file(format!("{select_in}/{}", file_name(&local_path_of(url)))));
                }
            }
            if !cut {
                OperationsClient::instance().copy(&urls, &destination);
                return;
            }
            // The clipboard is settled even after this view has gone.
            let task = OperationsClient::instance().move_to(&urls, &destination);
            when_finished(&task, move |moved| settle_cut(data, urls, moved));
        });
    }

    pub fn open_selected(&self) {
        if self.selection.borrow().is_empty() || self.is_trash() {
            return;
        }

        let rows = self.selected_rows();
        if !self.opens_folders_in_windows() && rows.len() == 1 {
            if let Some(file) = self.item(rows[0]).filter(|file| file.is_dir) {
                self.set_url(&file.url);
                return;
            }
        }

        if rows.len() == 1 && self.item(rows[0]).is_some_and(|file| is_archive(&file)) {
            self.extract_selected_archive();
            return;
        }

        for row in rows {
            let Some(file) = self.item(row) else { continue };
            if self.opens_folders_in_windows() && file.is_dir {
                self.open_in_new_window(&file.url);
                continue;
            }

            if file.is_bundle && file.is_local_file() {
                self.open_bundle(&file);
                continue;
            }

            let mime_type = file.mime_type.as_str();
            if mime_type == "application/x-apple-diskimage" && file.is_local_file() && !file.is_dir {
                self.mount_disk_image(&file.path);
                continue;
            }

            // Installed launchers run; any other one opens as text like a plain file.
            if mime_type == "application/x-desktop" && launcher::is_trusted(&file.path) {
                launcher::launch_file(&file.path);
                continue;
            }

            // A program's mode bits and owner come with the medium it is on, so every one asks first.
            if mime_type == "application/x-executable"
                || mime_type == "application/x-sharedlib"
                || mime_type == "application/x-iso9660-appimage"
                || mime_type == "application/vnd.appimage"
            {
                if let Some(host) = self.host() {
                    host.confirm_launch(&file.path);
                }
                continue;
            }

            let mut application = launcher::default_application(mime_type);
            // Without a default, the first of the applications for the type.
            if application.is_empty() {
                if let Some(first) = launcher::recommended_applications(mime_type).into_iter().next() {
                    application = first;
                }
            }
            if !application.is_empty() {
                launcher::launch_application(&application, &file.path);
                continue;
            }

            launcher::start_command(&["xdg-open".to_owned(), file.url.clone()], "", "");
        }
    }

    fn open_bundle(&self, file: &FileItem) {
        let registry: ApplicationRegistry = launcher::registry();
        if !registry.runs_bundles() && !launcher::can_get_bundle_runner() {
            // Without a program that runs bundles one is a folder like any other.
            if self.opens_folders_in_windows() {
                self.open_in_new_window(&file.url);
            } else {
                self.set_url(&file.url);
            }
            return;
        }
        // The program that runs bundles asks about one it has not seen before.
        launcher::launch_file(&file.path);
    }

    fn mount_disk_image(&self, path: &str) {
        let weak = self.this.clone();
        MountsClient::instance().request_mount(
            path,
            &VariantMap::new(),
            Box::new(move |status: &str, details: &VariantMap| {
                let Some(model) = weak.upgrade() else { return };
                // As on the platform, the volume opens in a window of its own.
                if status == "mounted" {
                    let mounted = variant::entry_or(details, "path", String::new());
                    if let Some(host) = model.host() {
                        if details.contains_key("path") && !mounted.is_empty() {
                            host.open_disk_image_window(&mounted);
                        }
                    }
                    return;
                }
                model.notification.emit(&variant::entry_or(details, "message", String::new()));
            }),
        );
    }

    pub fn show_open_with_dialog(&self) {
        let urls = self.selected_urls();
        if let (Some(first), Some(host)) = (urls.first(), self.host()) {
            host.show_open_with(first);
        }
    }

    pub fn open_with_application(&self, desktop_file: &str) -> bool {
        let rows = self.selected_rows();
        if rows.len() != 1 || desktop_file.is_empty() {
            return false;
        }
        let Some(file) = self.item(rows[0]) else { return false };
        launcher::launch_application(desktop_file, if file.is_local_file() { &file.path } else { &file.url })
    }

    pub fn delete_selected(&self) {
        if self.selection.borrow().is_empty() || !self.action("del").enabled {
            return;
        }
        OperationsClient::instance().remove(&self.selected_urls());
    }

    pub fn move_selected_to_trash(&self) {
        if self.selection.borrow().is_empty() || !self.action("trash").enabled {
            return;
        }
        OperationsClient::instance().trash(&self.selected_urls());
    }

    pub fn empty_trash(&self) {
        if let Some(host) = self.host() {
            host.confirm_empty_trash();
        }
    }

    pub fn key_delete_press(&self) {
        if self.selection.borrow().is_empty() {
            return;
        }
        if self.is_trash() {
            self.open_delete_dialog();
        } else {
            self.move_selected_to_trash();
        }
    }

    pub fn restore_from_trash(&self) {
        if self.selection.borrow().is_empty() || !self.action("restore").visible {
            return;
        }
        OperationsClient::instance().restore(&self.selected_urls());
    }

    pub fn support_set_as_wallpaper(mime_type: &str) -> bool {
        mime_type == "image/jpeg" || mime_type == "image/png"
    }

    pub fn is_archive_file(path: &str) -> bool {
        let file = DirectoryLister::make_item(path);
        file.is_file && is_archive(&file)
    }

    pub fn set_wallpaper_selected(&self) {
        let rows = self.selected_rows();
        let Some(file) = rows.first().and_then(|row| self.item(*row)) else { return };
        if !file.is_local_file() {
            return;
        }

        let appearance = Proxy::new(
            Bus::session().as_ref(),
            "org.danphe.Services",
            "/org/danphe/Services/Appearance",
            "org.danphe.Services.Appearance",
        );
        appearance.send("setWallpaper", &(file.path.as_str(),));
    }

    pub fn open_properties_dialog(&self) {
        let Some(host) = self.host() else { return };
        let mut items: FileItemList = Vec::new();
        let rows = self.selected_rows();
        if rows.is_empty() {
            items.push(Arc::new(self.root_item()));
        } else {
            for row in rows {
                if let Some(file) = self.item(row) {
                    items.push(file);
                }
            }
        }
        host.show_properties(&items);
    }

    pub fn open_in_terminal(&self) {
        let mut path = String::new();
        let rows = self.selected_rows();
        if let Some(first) = rows.first() {
            if let Some(file) = self.item(*first).filter(|file| file.is_dir) {
                path = file.path.clone();
            }
        } else {
            path = self.root_item().path;
        }
        launcher::launch_terminal(&path);
    }

    pub fn open_change_wallpaper_dialog(&self) {
        launcher::start_command(&["danphe-settings".to_owned(), "-m".to_owned(), "background".to_owned()], "", "");
    }

    pub fn open_delete_dialog(&self) {
        if let Some(host) = self.host() {
            if !self.selection.borrow().is_empty() {
                host.confirm_delete(&self.selected_urls());
            }
        }
    }

    /// Opens the folder in a window of its own; without a URL, every selected folder.
    pub fn open_in_new_window(&self, url: &str) {
        let Some(host) = self.host() else { return };
        if !url.is_empty() {
            // Callers pass either a local path or a folder URL.
            let target = match base_url::to_local_file(url) {
                Some(local) => local.to_string_lossy().into_owned(),
                None => url.to_owned(),
            };
            host.open_folders(&[target]);
            return;
        }

        // Without a URL, every selected folder.
        let mut folders = Vec::new();
        for row in self.selected_rows() {
            if let Some(file) = self.item(row).filter(|file| file.is_dir) {
                folders.push(file.path.clone());
            }
        }
        host.open_folders(&folders);
    }

    pub fn open_in_new_tab(&self) {
        for row in self.selected_rows() {
            if let Some(file) = self.item(row).filter(|file| file.is_dir) {
                self.open_tab_requested.emit(&file.url);
            }
        }
    }

    pub fn undo(&self) {
        let operations = OperationsClient::instance();
        if operations.undo_available() {
            operations.undo();
        }
    }

    pub fn redo(&self) {
        let operations = OperationsClient::instance();
        if operations.redo_available() {
            operations.redo();
        }
    }

    // Archives.

    /// The running archive job, for its password prompt.
    pub fn archive_busy(&self) -> bool {
        self.archive.borrow().is_some()
    }

    pub fn archive_cancelling(&self) -> bool {
        self.archive_cancelling.get()
    }

    pub fn archive_source_name(&self) -> String {
        self.archive.borrow().as_ref().map(|task| task.source_name()).unwrap_or_default()
    }

    /// The password request waiting for an answer; 0 when none is.
    pub fn archive_password_id(&self) -> u32 {
        self.archive_password_id.get()
    }

    pub fn archive_password_retry(&self) -> bool {
        self.archive_password_retry.get()
    }

    fn start_archive(&self, task: OperationTaskPtr, operation: &str, output_path: &str) {
        *self.archive.borrow_mut() = Some(task.clone());
        self.archive_cancelling.set(false);
        *self.archive_operation.borrow_mut() = operation.to_owned();
        *self.archive_output_path.borrow_mut() = output_path.to_owned();
        self.archive_password_id.set(0);
        self.archive_password_retry.set(false);
        self.archive_changed.fire();

        let weak = self.this.clone();
        let changed = task.changed.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            let Some(archive) = model.archive.borrow().clone() else { return };
            let password_id = if archive.waiting_for_password() { archive.password_id() } else { 0 };
            let password_retry = archive.password_retry();
            if password_id != model.archive_password_id.get() || password_retry != model.archive_password_retry.get() {
                model.archive_password_id.set(password_id);
                model.archive_password_retry.set(password_retry);
                model.archive_changed.fire();
            }
        });
        *self.archive_task_changed.borrow_mut() = Some(changed);
        let weak = self.this.clone();
        let finished = task.finished.connect(move |_| {
            let Some(model) = weak.upgrade() else { return };
            let Some(task) = model.archive.borrow().clone() else { return };
            let outputs = task.outputs();
            let output = outputs.first().cloned().unwrap_or_else(|| model.archive_output_path.borrow().clone());
            model.archive_finished(task.error() == 0 && !task.was_canceled(), task.was_canceled(), &output);
        });
        *self.archive_task_finished.borrow_mut() = Some(finished);
    }

    pub fn compress_selected(&self) {
        if self.archive.borrow().is_some()
            || self.selection.borrow().is_empty()
            || self.is_trash()
            || !self.root_item().is_writable
        {
            return;
        }

        let mut paths = Vec::new();
        for row in self.selected_rows() {
            let Some(file) = self.item(row) else { continue };
            if !file.is_local_file() || file.path.is_empty() {
                self.notification.emit(&tr("Only local files can be compressed."));
                return;
            }
            paths.push(file.path.clone());
        }

        let destination = self.root_item().path;
        if destination.is_empty() {
            return;
        }

        let base_name = if paths.len() == 1 { file_name(&paths[0]) } else { trc("default file name", "Archive") };
        let output_path = unique_path(&destination, &format!("{base_name}.zip"), false);
        let task = OperationsClient::instance().archive(0, &paths, &output_path);
        self.start_archive(task, "Compressing", &output_path);
    }

    pub fn extract_selected_archive(&self) {
        let rows = self.selected_rows();
        if rows.len() != 1 {
            return;
        }

        if let Some(file) = self.item(rows[0]) {
            self.extract_archive_item(&file);
        }
    }

    /// Extracts a local archive beside itself and selects the result, the way
    /// opening it in the folder does.
    pub fn extract_archive(&self, path: &str) {
        self.extract_archive_item(&DirectoryLister::make_item(path));
    }

    fn extract_archive_item(&self, file: &FileItem) {
        if self.archive.borrow().is_some() || !is_archive(file) || !file.is_file {
            return;
        }

        let (suffix, single_file) = archive_suffix(&file.name);
        let mut base_name = if suffix == 0 {
            // The base name runs up to the last dot.
            match file.name.rfind('.') {
                Some(dot) => file.name[..dot].to_owned(),
                None => file.name.clone(),
            }
        } else {
            file.name[..file.name.len() - suffix].to_owned()
        };
        if base_name.is_empty() {
            base_name = trc("default file name", "Extracted");
        }

        let output_path = unique_path(&parent_path(&file.path), &base_name, !single_file);
        let task = OperationsClient::instance().archive(1, &[file.path.clone()], &output_path);
        self.start_archive(task, "Extracting", &output_path);
    }

    pub fn cancel_archive(&self) {
        let Some(archive) = self.archive.borrow().clone() else { return };
        if self.archive_cancelling.get() {
            return;
        }
        self.archive_cancelling.set(true);
        self.archive_changed.fire();
        archive.cancel();
    }

    pub fn answer_archive_password(&self, request: u32, password: &str) {
        let archive = self.archive.borrow().clone();
        if let Some(archive) = archive {
            if request != 0 && request == self.archive_password_id.get() {
                archive.answer_password(request, password);
            }
        }
    }

    fn archive_finished(&self, success: bool, canceled: bool, output_path: &str) {
        let operation = self.archive_operation.borrow().clone();
        *self.archive.borrow_mut() = None;
        *self.archive_task_changed.borrow_mut() = None;
        self.archive_cancelling.set(false);
        self.archive_password_id.set(0);
        self.archive_password_retry.set(false);
        self.archive_changed.fire();
        self.update_actions();

        if success {
            self.need_select_urls.borrow_mut().push(base_url::from_local_file(output_path));
            self.refresh();
            self.after(Duration::from_millis(100), |model| model.update_need_select_urls());
        } else if canceled {
            self.notification.emit(&if operation == "Compressing" {
                tr("Compressing canceled.")
            } else {
                tr("Extracting canceled.")
            });
        }
        // A failure is shown by the task's own dialog.
    }

    // Drops: the folder of row, or the folder shown for -1.

    pub fn drop_target_url(&self, row: i32) -> String {
        if row >= 0 {
            let Some(file) = self.item(row).filter(|file| file.is_dir) else { return String::new() };
            return if file.path.is_empty() { file.url.clone() } else { base_url::from_local_file(&file.path) };
        }
        if self.lister.is_searching() {
            return String::new();
        }
        let root = self.root_item();
        if !root.path.is_empty() {
            return base_url::from_local_file(&root.path);
        }
        self.resolved_url()
    }

    pub fn can_drop_urls(&self, urls: &[String], row: i32, action: u32) -> bool {
        if urls.is_empty() || action == NO_ACTION {
            return false;
        }

        let target_url = self.drop_target_url(row);
        if target_url.is_empty() {
            return false;
        }

        let target_path = clean_path(&local_path_of(&target_url));
        if !target_url.starts_with("trash:") {
            let is_folder = !target_path.is_empty() && std::fs::metadata(&target_path).is_ok_and(|metadata| metadata.is_dir());
            if !is_folder || !LocalFileSystem::can_change(&target_path) {
                return false;
            }
        }

        if self.is_desktop && self.dragging.get() && row == -1 && is_drop_between_shared_views(urls, &target_url) {
            return true;
        }

        let moving = action == MOVE_ACTION;
        for url in urls {
            let source_path = clean_path(&local_path_of(url));
            if *url == target_url || source_path == target_path {
                return false;
            }

            if !source_path.is_empty() && !target_path.is_empty() && base_url::is_local_file(url) {
                if parent_path(&source_path) == target_path || target_path.starts_with(&format!("{source_path}/")) {
                    return false;
                }
                if moving && !LocalFileSystem::can_change(parent_path(&source_path)) {
                    return false;
                }
            }

            if moving && !can_move_standard_folder_to(&source_path, &target_path) {
                return false;
            }
        }
        true
    }

    /// The copy and move out of `source_actions` such a drop may take, as a
    /// drop-actions answer preferring a move within one volume and a copy to
    /// another; NO_ACTION when it takes neither.
    pub fn drop_actions(&self, urls: &[String], row: i32, source_actions: u32) -> u32 {
        let mut accepted = NO_ACTION;
        for action in [COPY_ACTION, MOVE_ACTION] {
            if source_actions & action != 0 && self.can_drop_urls(urls, row, action) {
                accepted |= action;
            }
        }
        if accepted == NO_ACTION {
            return NO_ACTION;
        }

        let target_url = self.drop_target_url(row);
        let mut same_volume = true;
        if target_url.starts_with("trash:") {
            if accepted & MOVE_ACTION != 0 {
                accepted = MOVE_ACTION;
            }
        } else {
            let paths: Vec<String> = urls.iter().map(|url| local_path_of(url)).collect();
            same_volume = is_on_same_volume(&paths, &local_path_of(&target_url));
        }
        let move_it = accepted & MOVE_ACTION != 0 && (same_volume || accepted & COPY_ACTION == 0);
        drop_actions(accepted, if move_it { MOVE_ACTION } else { COPY_ACTION })
    }

    /// `action` is a drop action; x and y where it landed in the view, for the desktop.
    pub fn drop(&self, urls: &[String], row: i32, action: u32, x: i32, y: i32) {
        // Whatever cell the view set for this drop is used up, whether it is used or not.
        let cell = self.new_document_cell.get();
        self.new_document_x.set(-1);
        self.new_document_y.set(-1);
        self.new_document_cell.set(-1);

        if !self.can_drop_urls(urls, row, action) {
            return;
        }

        let target_url = self.drop_target_url(row);

        if self.dragging.get() && row == -1 {
            // The files are here already: no rows come for them, so a position kept
            // for their names would only move some later file of the same name.
            self.set_sort_mode(-1);
            self.items_moved.emit(&(x, y, urls.to_vec()));
            return;
        }

        if !is_drop_between_shared_views(urls, &target_url) {
            if self.is_desktop && row == -1 {
                for url in urls {
                    self.drop_target_positions.borrow_mut().insert(file_name(&local_path_of(url)), (x, y));
                }
                // The first file takes the cell itself; the rest spread out from it.
                self.reserve_cell(&file_name(&local_path_of(&urls[0])), cell);
                self.drop_target_positions_cleanup.start();
            }

            let operations = OperationsClient::instance();
            if action == MOVE_ACTION {
                operations.move_to(urls, &target_url);
            } else if action == COPY_ACTION {
                operations.copy(urls, &target_url);
            } else {
                operations.link(urls, &target_url);
            }

            let root = self.root_item().path;
            for url in urls {
                self.need_select_urls
                    .borrow_mut()
                    .push(base_url::from_local_file(format!("{root}/{}", file_name(&local_path_of(url)))));
            }
        }
    }

    /// A drag of the selection out of this view is running.
    pub fn dragging(&self) -> bool {
        self.dragging.get()
    }

    pub fn set_dragging(&self, dragging: bool) {
        if self.dragging.get() == dragging {
            return;
        }
        self.dragging.set(dragging);
        if dragging {
            *self.drag_urls.borrow_mut() = self.selection.borrow().clone();
        } else {
            self.drag_urls.borrow_mut().clear();
        }
        self.dragging_changed.fire();
    }

    /// The rows a running drag carries, blank on the desktop while it lasts.
    pub fn is_blank(&self, row: i32) -> bool {
        if row < 0 {
            return true;
        }
        if !self.is_desktop || self.drag_urls.borrow().is_empty() {
            return false;
        }
        self.item(row).is_some_and(|file| self.drag_urls.borrow().contains(&file.url))
    }

    // Actions.

    pub fn prepare_context_menu(&self) {
        *self.clipboard_types.borrow_mut() = Clipboard::mime_types(ClipboardMode::Clipboard);
        self.update_actions();
    }

    pub fn action(&self, name: &str) -> Action {
        self.actions.borrow().get(name).cloned().unwrap_or(Action { text: String::new(), visible: false, enabled: false })
    }

    fn create_actions(&self) {
        let actions = [
            ("open", tr("Open")),
            ("openWith", tr("Open with")),
            ("showInFolder", tr("Show in Enclosing Folder")),
            ("compress", tr("Compress")),
            ("cut", tr("Cut")),
            ("copy", tr("Copy")),
            ("paste", tr("Paste")),
            ("pasteInto", tr("Paste")),
            ("newFolder", tr("New Folder")),
            ("newTextFile", tr("New Text")),
            ("trash", tr("Move To Trash")),
            ("emptyTrash", tr("Empty Trash")),
            ("del", tr("Delete")),
            ("rename", tr("Rename")),
            ("terminal", tr("Open in Terminal")),
            ("wallpaper", tr("Set as Wallpaper")),
            ("properties", tr("Properties")),
            ("changeBackground", tr("Change background")),
            ("restore", tr("Put Back")),
            ("showHidden", tr("Show Hidden Files")),
            ("openInNewWindow", tr("Open In New Window")),
            ("openInNewTab", tr("Open In New Tab")),
            ("undo", tr("Undo")),
            ("redo", tr("Redo")),
        ];
        let mut map = self.actions.borrow_mut();
        for (name, text) in actions {
            map.insert(name.to_owned(), new_action(&text));
        }
    }

    fn set_action(&self, name: &str, visible: bool, enabled: bool) {
        let mut actions = self.actions.borrow_mut();
        let entry = actions.entry(name.to_owned()).or_default();
        entry.visible = visible;
        entry.enabled = enabled;
    }

    fn update_actions(&self) {
        let rows = self.selected_rows();
        let mut items: FileItemList = Vec::new();
        let mut has_remote_files = false;
        let mut has_dir = false;
        let mut has_standard_folder = false;
        let trash = self.is_trash();
        let root = self.root_item();

        if rows.is_empty() {
            items.push(Arc::new(root.clone()));
        } else {
            for &row in &rows {
                let Some(file) = self.item(row) else { continue };
                has_remote_files |= file.path.is_empty();
                if file.is_dir {
                    has_dir = true;
                    has_standard_folder |= file.is_local_file() && is_standard_folder(&file.path);
                }
                items.push(file);
            }
        }

        let searching = self.lister.is_searching();
        // Search results come from many folders; each must let its file go.
        let can_move_items = !items.is_empty()
            && if searching {
                items.iter().all(|file| LocalFileSystem::can_change(parent_path(&file.path)))
            } else {
                root.is_writable
            };

        // An application of the Applications folder goes to the Trash with its
        // package, the system asking for an administrator, even out of a folder
        // the user may not change. Its record there tells about its package.
        let applications = !rows.is_empty()
            && items.iter().all(|file| {
                (file.is_link || !file.original_path.is_empty())
                    && file.is_desktop_file()
                    && files::is_packaged_application(&file.path)
            });
        // Such an application opens by itself, and stays where the folder keeps
        // it under the name its package gives it: nothing opens it, moves it,
        // renames it or packs its link into an archive.
        let installed = applications && !trash;

        let first = items.first().cloned();
        self.set_action("open", !trash && !has_dir, true);
        // The context menu only lists these with a selection; the desktop menu bar always.
        self.set_action("copy", !trash, !rows.is_empty());
        self.set_action("cut", !trash && !installed, !rows.is_empty() && can_move_items && !has_standard_folder && !installed);
        self.set_action("restore", !items.is_empty() && trash, true);
        self.set_action("openWith", items.len() == 1 && !trash && !has_dir && !installed, !installed);
        self.set_action("showInFolder", searching && rows.len() == 1, true);

        let can_compress = !rows.is_empty() && !trash && !installed && !has_remote_files && !searching && root.is_writable;
        let compress_enabled = can_compress && self.archive.borrow().is_none();
        self.set_action("compress", can_compress, compress_enabled);
        let compress_text = match (&first, rows.len() == 1) {
            (Some(first), true) => format(&tr("Compress “{name}”"), &[("name", &first.name)]),
            _ => tr("Compress Items"),
        };
        if let Some(action) = self.actions.borrow_mut().get_mut("compress") {
            action.text = compress_text;
        }

        self.set_action("newFolder", !trash && !searching, root.is_writable);
        self.set_action("newTextFile", !trash && !searching, root.is_writable);

        if self.clipboard_types.borrow().is_empty() {
            *self.clipboard_types.borrow_mut() = Clipboard::mime_types(ClipboardMode::Clipboard);
        }
        let clipboard_urls = self.clipboard_types.borrow().iter().any(|kind| kind == "text/uri-list");
        self.set_action("paste", !trash && !searching, clipboard_urls && !root.path.is_empty() && root.is_writable);
        let single_folder = rows.len() == 1 && has_dir;
        self.set_action(
            "pasteInto",
            single_folder && !trash && !has_remote_files,
            single_folder && clipboard_urls && first.as_ref().is_some_and(|file| file.is_writable),
        );
        self.clipboard_types.borrow_mut().clear();

        let first_standard = first.as_ref().is_some_and(|file| file.is_local_file() && is_standard_folder(&file.path));
        self.set_action("rename", !trash && !installed && !first_standard, can_move_items && !installed);
        self.set_action("trash", !trash, (can_move_items || applications) && !has_standard_folder);
        self.set_action("emptyTrash", trash && self.count() > 0, true);
        self.set_action("del", trash && can_move_items, true);
        self.set_action("terminal", items.len() == 1 && first.as_ref().is_some_and(|file| file.is_dir) && !trash, true);
        self.set_action(
            "wallpaper",
            items.len() == 1 && !trash && first.as_ref().is_some_and(|file| FolderModel::support_set_as_wallpaper(&file.mime_type)),
            true,
        );
        self.set_action("properties", !trash || (applications && rows.len() == 1), true);
        self.set_action("showHidden", !trash, true);
        // Plain text instead of a check mark: the label says what the item does.
        let hidden_text = if self.show_hidden_files.get() { tr("Hide Hidden Files") } else { tr("Show Hidden Files") };
        if let Some(action) = self.actions.borrow_mut().get_mut("showHidden") {
            action.text = hidden_text;
        }
        self.set_action("openInNewWindow", has_dir && !trash, true);
        self.set_action("openInNewTab", has_dir && !trash && !self.opens_folders_in_windows(), true);
        let operations = OperationsClient::instance();
        self.set_action("undo", true, operations.undo_available());
        self.set_action("redo", true, operations.redo_available());

        self.actions_changed.fire();
    }

    /// The path of a file as the lister saw it, for tools.
    pub fn local_path_of_url(url: &str) -> String {
        local_path_of(url)
    }
}

impl Drop for FolderModel {
    fn drop(&mut self) {
        // The listing and its worker stop with the model.
        self.contents.cancel_preparation();
        let _ = OsStrExt::as_bytes(std::ffi::OsStr::new(""));
    }
}
