// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The file manager process: its windows, its D-Bus services
//! (org.danphe.FileManager, org.freedesktop.FileManager1 and, for the session's
//! daemon, whatever else the program adds) and when it ends.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::event_loop::post;
use danphe_base::thread_pool::{Job, run_in_thread};
use danphe_base::timer::Timer;
use danphe_base::{LoopHandle, Subscription, application_bundle, mime_database, url};
use danphe_filemanager_core::file_item::FileItemList;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::lister::DirectoryLister;
use danphe_filemanager_core::mounts::MountsClient;
use danphe_filemanager_core::operations::OperationsClient;
use danphe_filemanager_core::standard_folders::{clean_path, parent_path};
use danphe_filemanager_core::{launcher, notifications};
use danphe_framework::bus::{Bus, NameWatch};
use danphe_framework::variant;
use danphe_ui::{SizeF, Window};

use crate::views::folder_page::Start;
use crate::views::folder_window::{ArchivePasswordPrompt, FileManagerHost, FolderWindow, Kind};
use crate::views::grid_view::ArrangedFolder;
use crate::views::sidebar::SidebarDialogs;

const SERVICE_NAME: &str = "org.danphe.FileManager";
const FREEDESKTOP_SERVICE_NAME: &str = "org.freedesktop.FileManager1";

/// The file manager's dialogs: confirmations, properties, Open With and the
/// progress of tasks. Each belongs to the window it was opened over, if any,
/// and closes with it; progress dialogs outlive their windows.
pub trait Dialogs {
    fn io_tasks_begin(&self) {}
    fn confirm_delete(&self, urls: &[String], parent: Option<&Window>);
    fn confirm_empty_trash(&self, parent: Option<&Window>);
    fn confirm_launch(&self, path: &str, parent: Option<&Window>);
    fn properties(&self, items: &FileItemList, parent: Option<&Window>);
    fn open_with(&self, url: &str, parent: Option<&Window>);
    /// The window goes: its dialogs go with it.
    fn close_owned_by(&self, window: &Window);
    fn is_empty(&self) -> bool;
    /// What the sidebar of every window asks through.
    fn sidebar_dialogs(&self) -> Option<Rc<dyn SidebarDialogs>> {
        None
    }
    fn archive_password_prompt(&self) -> Option<Rc<dyn ArchivePasswordPrompt>> {
        None
    }
    /// Called when a dialog opened or closed.
    fn set_on_changed(&self, handler: Box<dyn Fn()>);
}

/// The preview: its own window, served on the bus by the file manager that serves the session.
pub trait PreviewHost {
    /// Whether the type is a font, which opens in the preview.
    fn is_font_type(&self, mime_type: &str) -> bool;
    fn show(&self, urls: &[String]);
    fn is_visible(&self) -> bool;
    /// Called when the preview shows or hides.
    fn set_on_visibility_changed(&self, handler: Box<dyn Fn()>);
    /// Serves the preview's interface on the bus, before its name is requested.
    fn serve(&self, bus: &Bus);
}

/// Anything else the session's daemon serves on the bus, such as the portal's file dialogs.
pub trait DaemonService {
    fn serve(&self, bus: &Bus);
    fn name(&self) -> &str;
}

thread_local! {
    static APPLICATION: RefCell<Weak<Application>> = const { RefCell::new(Weak::new()) };
}

fn with_application(task: impl FnOnce(&Rc<Application>)) {
    if let Some(application) = APPLICATION.with(|slot| slot.borrow().upgrade()) {
        task(&application);
    }
}

struct FileManagerService {
    handle: LoopHandle,
}

#[zbus::interface(name = "org.danphe.FileManager")]
impl FileManagerService {
    #[zbus(name = "openFiles")]
    fn open_files(&self, paths: Vec<String>) {
        self.handle.post(move || with_application(|application| application.open_files(&paths)));
    }

    #[zbus(name = "moveToTrash")]
    fn move_to_trash(&self, paths: Vec<String>) {
        self.handle.post(move || with_application(|application| application.move_to_trash(&paths)));
    }

    #[zbus(name = "emptyTrash")]
    fn empty_trash(&self) {
        self.handle.post(|| with_application(|application| application.empty_trash()));
    }
}

struct FreedesktopService {
    handle: LoopHandle,
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FreedesktopService {
    #[zbus(name = "ShowFolders")]
    fn show_folders(&self, uris: Vec<String>, _startup_id: String) {
        self.handle.post(move || {
            with_application(|application| {
                let folders: Vec<String> = Application::to_urls(&uris)
                    .into_iter()
                    .map(|folder| url::to_local_file(&folder).map(|path| path.to_string_lossy().into_owned()).unwrap_or(folder))
                    .collect();
                application.open_files(&folders);
            })
        });
    }

    #[zbus(name = "ShowItems")]
    fn show_items(&self, uris: Vec<String>, _startup_id: String) {
        self.handle.post(move || with_application(|application| application.show_items(&Application::to_urls(&uris))));
    }

    #[zbus(name = "ShowItemProperties")]
    fn show_item_properties(&self, uris: Vec<String>, _startup_id: String) {
        self.handle
            .post(move || with_application(|application| application.show_item_properties(&Application::to_urls(&uris))));
    }
}

pub struct Application {
    this: Weak<Application>,
    app: danphe_ui::Application,
    bus: Option<Bus>,
    daemon: bool,
    #[allow(dead_code)]
    dbus_activated: bool,
    windows: RefCell<Vec<Rc<FolderWindow>>>,
    // Disk images' arrangements being read for their windows, by URL.
    disk_image_reads: RefCell<BTreeMap<String, Job>>,
    dialogs: RefCell<Option<Rc<dyn Dialogs>>>,
    preview: RefCell<Option<Rc<dyn PreviewHost>>>,
    daemon_services: RefCell<Vec<Rc<dyn DaemonService>>>,
    name_watch: RefCell<Option<NameWatch>>,
    quit_pending: Cell<bool>,
    heap_trim: Timer,
    services_registered: Cell<bool>,
    idle_check_scheduled: Cell<bool>,
    exit_code: Cell<i32>,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl Application {
    pub fn new(app: &danphe_ui::Application, daemon: bool, dbus_activated: bool) -> Rc<Application> {
        let application = Rc::new_cyclic(|this| Application {
            this: this.clone(),
            app: app.clone(),
            bus: Bus::session(),
            daemon,
            dbus_activated,
            windows: RefCell::new(Vec::new()),
            disk_image_reads: RefCell::new(BTreeMap::new()),
            dialogs: RefCell::new(None),
            preview: RefCell::new(None),
            daemon_services: RefCell::new(Vec::new()),
            name_watch: RefCell::new(None),
            quit_pending: Cell::new(false),
            heap_trim: Timer::new(),
            services_registered: Cell::new(false),
            idle_check_scheduled: Cell::new(false),
            exit_code: Cell::new(0),
            subscriptions: RefCell::new(Vec::new()),
        });
        APPLICATION.with(|slot| *slot.borrow_mut() = Rc::downgrade(&application));
        launcher::set_activation_token_source(Some(Rc::new(|done: Box<dyn FnOnce(&str)>| {
            for window in Window::all_windows() {
                if window.is_active() && !window.is_popup() {
                    window.request_activation_token(move |token| done(&token));
                    return;
                }
            }
            done("");
        })));
        let weak = application.this.clone();
        application.subscriptions.borrow_mut().push(OperationsClient::instance().active_task_count_changed.connect(move |_| {
            if let Some(application) = weak.upgrade() {
                application.schedule_idle_check();
            }
        }));

        application.heap_trim.set_single_shot(true);
        // Past the deferred deletes of the windows that just went.
        application.heap_trim.set_interval(Duration::from_secs(10));
        let weak = application.this.clone();
        application.heap_trim.set_on_timeout(move || {
            let Some(application) = weak.upgrade() else { return };
            if !application.is_idle() {
                return;
            }
            // glibc's arenas keep what closed windows freed; the trim locks one
            // arena after another, so not on the GUI thread.
            std::thread::spawn(|| {
                // SAFETY: malloc_trim only returns memory to the system.
                unsafe { libc::malloc_trim(0) };
            });
        });
        application
    }

    /// The process's dialogs: the program that has them gives them here.
    pub fn set_dialogs(&self, dialogs: Rc<dyn Dialogs>) {
        let weak = self.this.clone();
        dialogs.set_on_changed(Box::new(move || {
            if let Some(application) = weak.upgrade() {
                application.schedule_idle_check();
            }
        }));
        *self.dialogs.borrow_mut() = Some(dialogs);
    }

    pub fn set_preview(&self, preview: Rc<dyn PreviewHost>) {
        let weak = self.this.clone();
        preview.set_on_visibility_changed(Box::new(move || {
            if let Some(application) = weak.upgrade() {
                application.schedule_idle_check();
            }
        }));
        *self.preview.borrow_mut() = Some(preview);
    }

    pub fn add_daemon_service(&self, service: Rc<dyn DaemonService>) {
        self.daemon_services.borrow_mut().push(service);
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_code.get()
    }

    pub fn windows(&self) -> Vec<Rc<FolderWindow>> {
        self.windows.borrow().clone()
    }

    pub fn bus(&self) -> Option<Bus> {
        self.bus.clone()
    }

    fn dialogs(&self) -> Option<Rc<dyn Dialogs>> {
        self.dialogs.borrow().clone()
    }

    fn export_objects(&self) {
        let Some(bus) = &self.bus else { return };
        let handle = bus.handle().clone();
        bus.serve_later("/FileManager", FileManagerService { handle: handle.clone() }, |_| {});
        bus.serve_later("/org/freedesktop/FileManager1", FreedesktopService { handle }, |_| {});
    }

    // Queued: another file manager may hold it, and this one takes over when it goes.
    fn request_name_queued(bus: &Bus, name: &str) {
        if let Ok(name) = zbus::names::WellKnownName::try_from(name.to_owned()) {
            let _ = zbus::block_on(bus.connection().request_name_with_flags(name, zbus::fdo::RequestNameFlags::AllowReplacement.into()));
        }
    }

    /// Takes the D-Bus names; false if another instance holds them.
    pub fn register_services(&self) -> bool {
        if self.services_registered.get() {
            return true;
        }
        let Some(bus) = self.bus.clone() else { return false };

        // Objects first, so a call arriving as soon as the name is ours finds them.
        if !self.services_registered.get() {
            self.export_objects();
        }
        if !bus.request_name(SERVICE_NAME) {
            return false;
        }

        Self::request_name_queued(&bus, FREEDESKTOP_SERVICE_NAME);

        // Only the instance that serves the file manager hosts the preview.
        if let Some(preview) = self.preview.borrow().as_ref() {
            preview.serve(&bus);
            bus.request_name("org.danphe.FilePreview");
        }

        // Only the session daemon serves the portal's dialogs; the session
        // restarts it when it dies.
        if self.daemon {
            for service in self.daemon_services.borrow().iter() {
                service.serve(&bus);
                bus.request_name(service.name());
            }
        }
        self.services_registered.set(true);
        true
    }

    fn unregister_services(&self) {
        if !self.services_registered.get() {
            return;
        }
        let Some(bus) = &self.bus else { return };
        bus.release_name(SERVICE_NAME);
        bus.release_name("org.danphe.FilePreview");
        for service in self.daemon_services.borrow().iter() {
            bus.release_name(service.name());
        }
        bus.release_name(FREEDESKTOP_SERVICE_NAME);
        self.services_registered.set(false);
    }

    /// Serves the session from its start until it ends, with or without windows.
    pub fn start_daemon(&self) {
        if self.register_services() {
            return;
        }
        self.take_names_when_free();
    }

    // An instance started before the session's daemon gives the names up once it
    // is idle, and the daemon takes them over then.
    fn take_names_when_free(&self) {
        let Some(bus) = &self.bus else { return };
        let weak = self.this.clone();
        *self.name_watch.borrow_mut() = Some(bus.watch_name(SERVICE_NAME, move |owner| {
            if !owner.is_empty() {
                return;
            }
            let weak = weak.clone();
            post(move || {
                let Some(application) = weak.upgrade() else { return };
                if application.register_services() {
                    *application.name_watch.borrow_mut() = None;
                }
            });
        }));
    }

    pub fn open_files(&self, paths: &[String]) {
        // Font files open in the preview, all of them in its one window.
        let mut fonts: Vec<String> = Vec::new();
        let preview = self.preview.borrow().clone();
        for path in paths {
            let local = url::to_local_file(&FolderModel::resolve(path));
            if let (Some(local), Some(preview)) = (&local, &preview) {
                if preview.is_font_type(&mime_database::type_for_file(local)) {
                    fonts.push(url::from_local_file(local));
                    continue;
                }
            }
            let local_text = local.as_ref().map(|local| local.to_string_lossy().into_owned());
            if let Some(local) = &local_text {
                if FolderModel::is_archive_file(local) {
                    let start = Start {
                        url: FolderModel::resolve(&parent_path(&clean_path(local))),
                        extract: local.clone(),
                        ..Start::default()
                    };
                    self.open_folder_window(&start, None);
                    continue;
                }
                // A disk image mounts, and its volume opens in a window of its own.
                if mime_database::type_for_file(local) == "application/x-apple-diskimage" {
                    let weak = self.this.clone();
                    MountsClient::instance().request_mount(
                        local,
                        &variant::VariantMap::new(),
                        Box::new(move |status, details| {
                            let value: String = variant::entry_or(details, if status == "mounted" { "path" } else { "message" }, String::new());
                            let Some(application) = weak.upgrade() else { return };
                            if value.is_empty() {
                                return;
                            }
                            if status == "mounted" {
                                application.open_disk_image_window(&value);
                            } else {
                                notifications::show("danphe-filemanager", "drive-removable-media", &value, 5000, None);
                            }
                        }),
                    );
                    continue;
                }
                if !application_bundle::bundle_path(local).is_empty()
                    && !launcher::registry().runs_bundles()
                    && launcher::can_get_bundle_runner()
                {
                    launcher::launch_file(local);
                    continue;
                }
            }
            self.open_window(path, &[]);
        }
        if !fonts.is_empty() {
            if let Some(preview) = &preview {
                preview.show(&fonts);
            }
        }
    }

    pub fn move_to_trash(&self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let urls: Vec<String> = paths.iter().map(|path| url::from_local_file(path)).collect();
        OperationsClient::instance().trash(&urls);
    }

    pub fn empty_trash(&self) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.confirm_empty_trash(None);
        }
    }

    pub fn show_items(&self, urls: &[String]) {
        // One window per folder, with every item asked for in it selected.
        let mut folders: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for item in urls {
            let folder = match url::to_local_file(item) {
                Some(local) => parent_path(&clean_path(&local.to_string_lossy())),
                None => {
                    let mut trimmed = item.clone();
                    while trimmed.len() > 1 && trimmed.ends_with('/') {
                        trimmed.pop();
                    }
                    let end = trimmed.rfind('/').map_or(0, |slash| slash + 1);
                    trimmed[..end].to_owned()
                }
            };
            folders.entry(folder).or_default().push(item.clone());
        }
        for (folder, selection) in folders {
            self.open_window(&folder, &selection);
        }
    }

    pub fn show_item_properties(&self, urls: &[String]) {
        let mut items = FileItemList::new();
        for item in urls {
            let path = DirectoryLister::local_path_for_url(item);
            if !path.is_empty() {
                items.push(std::sync::Arc::new(DirectoryLister::make_item(&path)));
            }
        }
        if let Some(dialogs) = self.dialogs() {
            dialogs.properties(&items, None);
        }
    }

    pub fn open_window(&self, path: &str, selection: &[String]) -> Option<Rc<FolderWindow>> {
        let start = Start { url: FolderModel::resolve(path), selection: selection.to_vec(), ..Start::default() };
        self.make_window(&start, SizeF::default(), Kind::Browser)
    }

    fn make_window(&self, start: &Start, size: SizeF, kind: Kind) -> Option<Rc<FolderWindow>> {
        let host: Rc<dyn FileManagerHost> = self.this.upgrade()?;
        let window = FolderWindow::new(&host, start, size, kind);
        self.windows.borrow_mut().push(window.clone());
        window.show();
        Some(window)
    }

    /// The paths and URLs of a command line or a D-Bus call as URLs: ~ and relative paths resolved.
    pub fn to_urls(inputs: &[String]) -> Vec<String> {
        inputs.iter().filter(|input| !input.is_empty()).map(|input| FolderModel::resolve(input)).collect()
    }

    fn is_idle(&self) -> bool {
        self.windows.borrow().is_empty()
            && self.disk_image_reads.borrow().is_empty()
            && self.dialogs().is_none_or(|dialogs| dialogs.is_empty())
            && self.preview.borrow().as_ref().is_none_or(|preview| !preview.is_visible())
            && OperationsClient::instance().active_task_count() == 0
    }

    pub fn schedule_idle_check(&self) {
        if self.idle_check_scheduled.replace(true) {
            return;
        }
        let weak = self.this.clone();
        post(move || {
            let Some(application) = weak.upgrade() else { return };
            application.idle_check_scheduled.set(false);
            application.quit_if_idle();
        });
    }

    fn quit_if_idle(&self) {
        if !self.is_idle() || self.quit_pending.get() {
            return;
        }

        if self.daemon {
            self.heap_trim.start();
            return;
        }

        // Give up the names first, then look again: a request already on its
        // way is delivered in between and keeps the process alive.
        self.unregister_services();
        self.quit_pending.set(true);
        let weak = self.this.clone();
        post(move || {
            let Some(application) = weak.upgrade() else { return };
            application.quit_pending.set(false);
            if application.is_idle() {
                application.app.quit(application.exit_code.get());
                return;
            }
            application.register_services();
        });
    }
}

impl FileManagerHost for Application {
    fn open_folder_window(&self, start: &Start, from: Option<&Window>) -> Option<Rc<FolderWindow>> {
        self.make_window(start, from.map_or(SizeF::default(), |window| window.size()), Kind::Browser)
    }

    fn open_folders(&self, paths: &[String]) {
        for path in paths {
            self.open_window(path, &[]);
        }
    }

    fn show_properties(&self, items: &FileItemList, parent: Option<&Window>) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.properties(items, parent);
        }
    }

    fn show_open_with(&self, url: &str, parent: Option<&Window>) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.open_with(url, parent);
        }
    }

    fn confirm_delete(&self, urls: &[String], parent: Option<&Window>) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.confirm_delete(urls, parent);
        }
    }

    fn confirm_empty_trash(&self, parent: Option<&Window>) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.confirm_empty_trash(parent);
        }
    }

    fn confirm_launch(&self, path: &str, parent: Option<&Window>) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.confirm_launch(path, parent);
        }
    }

    fn window_closed(&self, window: &Rc<FolderWindow>) {
        if let Some(dialogs) = self.dialogs() {
            dialogs.close_owned_by(window.window());
        }
        let gone = {
            let mut windows = self.windows.borrow_mut();
            windows.iter().position(|entry| Rc::ptr_eq(entry, window)).map(|index| windows.remove(index))
        };
        let Some(gone) = gone else { return };
        post(move || drop(gone));
        self.schedule_idle_check();
    }

    fn open_disk_image_window(&self, path: &str) {
        let url = FolderModel::resolve(path);
        let local = if url.starts_with('/') { Some(url.clone()) } else { url::to_local_file(&url).map(|local| local.to_string_lossy().into_owned()) };
        let Some(local) = local else {
            self.open_window(path, &[]);
            return;
        };
        // Opened again, the image's window comes forward.
        for window in self.windows.borrow().iter() {
            if window.kind() == Kind::DiskImage && window.current_page().is_some_and(|page| page.current_url() == url) {
                window.window().activate();
                return;
            }
        }
        if self.disk_image_reads.borrow().contains_key(&url) {
            return;
        }
        // Read before the window opens, so it opens at the size the image asks for.
        let weak = self.this.clone();
        let (work_url, done_url) = (url.clone(), url.clone());
        let job = run_in_thread(
            move || ArrangedFolder::read(&work_url, &local),
            move |arranged| {
                let Some(application) = weak.upgrade() else { return };
                application.disk_image_reads.borrow_mut().remove(&done_url);
                let start = Start { url: done_url.clone(), arrangement: arranged.map(Rc::new), ..Start::default() };
                application.make_window(&start, SizeF::default(), Kind::DiskImage);
            },
        );
        self.disk_image_reads.borrow_mut().insert(url, job);
    }

    fn sidebar_dialogs(&self) -> Option<Rc<dyn SidebarDialogs>> {
        self.dialogs().and_then(|dialogs| dialogs.sidebar_dialogs())
    }

    fn archive_password_prompt(&self) -> Option<Rc<dyn ArchivePasswordPrompt>> {
        self.dialogs().and_then(|dialogs| dialogs.archive_password_prompt())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_become_urls_and_empty_ones_are_skipped() {
        let urls = Application::to_urls(&["".to_owned(), "/tmp".to_owned(), "trash:///".to_owned()]);
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0], FolderModel::resolve("/tmp"));
        assert_eq!(urls[1], FolderModel::resolve("trash:///"));
    }
}
