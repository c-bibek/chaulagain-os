// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#![cfg(feature = "files")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use danphe_base::EventLoop;
use danphe_framework::files::internal;
use danphe_framework::files::internal::{Backend, Locations, Outcome, PackageDetails};
use danphe_framework::files::{
    ConflictPolicy, FileSystemUrl, LocalFileSystem, Operation, OperationContext, Task, TaskController,
    TaskRequest, TaskState, Url, application_name, application_package, is_packaged_application,
};

#[path = "support/mod.rs"]
mod support;
use support::wait_for;

static LOCK: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct FakeState {
    owners: BTreeMap<PathBuf, String>,
    built_in: BTreeSet<String>,
    running: BTreeSet<String>,
    package_details: BTreeMap<String, PackageDetails>,
    removal: Option<Outcome>,
    installation: Option<Outcome>,
    on_removed: Option<Box<dyn Fn(&str) + Send + Sync>>,
    on_installed: Option<Box<dyn Fn(&str) + Send + Sync>>,
    removed: Vec<String>,
    installed: Vec<String>,
}

struct FakeBackend {
    state: Mutex<FakeState>,
}

impl FakeBackend {
    fn new() -> Arc<FakeBackend> {
        Arc::new(FakeBackend {
            state: Mutex::new(FakeState {
                removal: Some(Outcome::Done),
                installation: Some(Outcome::Done),
                ..FakeState::default()
            }),
        })
    }
}

impl Backend for FakeBackend {
    fn owner(&self, path: &Path) -> String {
        self.state.lock().unwrap().owners.get(path).cloned().unwrap_or_default()
    }

    fn is_built_in(&self, package: &str) -> bool {
        self.state.lock().unwrap().built_in.contains(package)
    }

    fn is_running(&self, id: &str) -> bool {
        self.state.lock().unwrap().running.contains(id)
    }

    fn details(&self, package: &str) -> PackageDetails {
        self.state.lock().unwrap().package_details.get(package).cloned().unwrap_or_default()
    }

    fn remove(&self, package: &str, _ctx: &mut OperationContext) -> Outcome {
        let mut s = self.state.lock().unwrap();
        s.removed.push(package.to_owned());
        let outcome = s.removal.unwrap_or(Outcome::Done);
        if outcome == Outcome::Done {
            if let Some(cb) = s.on_removed.as_ref() {
                cb(package);
            }
        }
        outcome
    }

    fn install(&self, package: &str, _ctx: &mut OperationContext) -> Outcome {
        let mut s = self.state.lock().unwrap();
        s.installed.push(package.to_owned());
        let outcome = s.installation.unwrap_or(Outcome::Done);
        if outcome == Outcome::Done {
            if let Some(cb) = s.on_installed.as_ref() {
                cb(package);
            }
        }
        outcome
    }
}

struct Fixture {
    _guard: MutexGuard<'static, ()>,
    _loop: EventLoop,
    _root: tempfile::TempDir,
    base: String,
    folder: String,
    entries: String,
    icons: String,
    cache: String,
    camera_entry: String,
    camera: String,
    backend: Arc<FakeBackend>,
}

impl Fixture {
    fn new() -> Fixture {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let event_loop = EventLoop::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(root.path()).unwrap().to_string_lossy().into_owned();
        let folder = format!("{base}/Applications");
        let entries = format!("{base}/share/applications");
        let icons = format!("{base}/icons");
        let cache = format!("{base}/cache/trashed-applications");
        for path in [
            format!("{folder}/Utilities"),
            entries.clone(),
            icons.clone(),
            format!("{base}/pixmaps"),
            format!("{base}/Trash"),
        ] {
            fs::create_dir_all(&path).unwrap();
        }
        let mountinfo = format!("{base}/mountinfo");
        fs::write(&mountinfo, "").unwrap();
        internal::set_mount_table(&mountinfo);
        internal::set_home_trash_root(&format!("{base}/Trash"));
        internal::set_applications_folder(&folder);
        internal::set_locations(Locations {
            entry_directories: vec![entries.clone()],
            icons: icons.clone(),
            pixmaps: format!("{base}/pixmaps"),
            icon_cache: cache.clone(),
        });

        let backend = FakeBackend::new();
        internal::set_backend(Some(backend.clone()));

        fs::create_dir_all(format!("{icons}/Danphe/apps/scalable")).unwrap();
        fs::write(format!("{icons}/Danphe/apps/scalable/camera-app.svg"), "<svg/>").unwrap();
        let camera_entry = format!("{entries}/danphe-camera.desktop");
        fs::write(
            &camera_entry,
            "[Desktop Entry]\nType=Application\nName=Camera\nExec=danphe-camera\nIcon=camera-app\nCategories=AudioVideo;\n\n[Desktop Action photo]\nName=Take a Photo\nExec=danphe-camera --photo\nIcon=photo\n",
        )
        .unwrap();
        let camera = format!("{folder}/danphe-camera.desktop");
        symlink(&camera_entry, &camera).unwrap();

        {
            let mut s = backend.state.lock().unwrap();
            s.owners.insert(PathBuf::from(&camera_entry), "danphe-camera".to_owned());
            s.package_details.insert(
                "danphe-camera".to_owned(),
                PackageDetails { version: "1.2-1".to_owned(), installed_size: 2048 },
            );
            let cam_link = camera.clone();
            let cam_entry = camera_entry.clone();
            s.on_removed = Some(Box::new(move |_| {
                let _ = fs::remove_file(&cam_link);
                let _ = fs::remove_file(&cam_entry);
            }));
            let cam_link2 = camera.clone();
            let cam_entry2 = camera_entry.clone();
            s.on_installed = Some(Box::new(move |_| {
                let _ = fs::write(
                    &cam_entry2,
                    "[Desktop Entry]\nType=Application\nName=Camera\nExec=danphe-camera\nIcon=camera-app\n",
                );
                let _ = symlink(&cam_entry2, &cam_link2);
            }));
        }

        Fixture {
            _guard: guard,
            _loop: event_loop,
            _root: root,
            base,
            folder,
            entries,
            icons,
            cache,
            camera_entry,
            camera,
            backend,
        }
    }

    fn trash_files(&self) -> PathBuf {
        FileSystemUrl::trash_root().join("files")
    }

    fn trash_info(&self) -> PathBuf {
        FileSystemUrl::trash_root().join("info")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        internal::set_backend(None);
        internal::set_locations(Locations::default());
        internal::set_applications_folder("/Applications");
        internal::set_home_trash_root("");
        internal::set_mount_table("");
    }
}

fn dir_entries(path: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(path) else { return Vec::new() };
    let mut out: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    out.sort();
    out
}

fn is_symlink(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

#[test]
fn finds_only_the_links_the_system_keeps() {
    let f = Fixture::new();
    let camera = internal::find_application(&f.camera).unwrap();
    assert_eq!(camera.link, PathBuf::from(&f.camera));
    assert_eq!(camera.entry, PathBuf::from(&f.camera_entry));
    assert_eq!(camera.id, "danphe-camera");
    assert!(is_packaged_application(&f.camera));

    let term_entry = format!("{}/danphe-terminal.desktop", f.entries);
    fs::write(&term_entry, "[Desktop Entry]\nType=Application\nName=Terminal\nExec=t\n").unwrap();
    let term_link = format!("{}/Utilities/danphe-terminal.desktop", f.folder);
    symlink(&term_entry, &term_link).unwrap();
    let terminal = internal::find_application(&term_link).unwrap();
    assert_eq!(terminal.id, "danphe-terminal");

    let rel_link = format!("{}/relative.desktop", f.folder);
    symlink("../share/applications/danphe-terminal.desktop", &rel_link).unwrap();
    assert!(internal::find_application(&rel_link).is_some());

    fs::write(format!("{}/own.desktop", f.folder), "[Desktop Entry]\nType=Application\nName=Own\nExec=own\n").unwrap();
    let elsewhere = format!("{}/elsewhere.desktop", f.base);
    fs::write(&elsewhere, "[Desktop Entry]\nType=Application\nName=E\nExec=e\n").unwrap();
    symlink(&elsewhere, format!("{}/elsewhere.desktop", f.folder)).unwrap();
    fs::create_dir_all(format!("{}/Games", f.folder)).unwrap();
    symlink(&f.camera_entry, format!("{}/Games/danphe-camera.desktop", f.folder)).unwrap();
    symlink(format!("{}/gone.desktop", f.entries), format!("{}/gone.desktop", f.folder)).unwrap();
    symlink(&f.camera_entry, format!("{}/Camera", f.folder)).unwrap();

    for name in ["own.desktop", "elsewhere.desktop", "Games/danphe-camera.desktop", "gone.desktop", "Camera"] {
        assert!(internal::find_application(format!("{}/{name}", f.folder)).is_none(), "{name}");
    }
    assert!(internal::find_application(&f.camera_entry).is_none());
}

#[test]
fn goes_by_its_own_name_not_its_files() {
    let f = Fixture::new();
    assert_eq!(application_name(&f.camera), "Camera");
    assert_eq!(application_name(&f.camera_entry), "");
    assert_eq!(Task::new(TaskRequest::new(Operation::Trash, vec![Url::from_local_file(&f.camera)], Url::default(), ConflictPolicy::Fail)).source_name(), "Camera");

    let reported = Arc::new(Mutex::new(Vec::<String>::new()));
    let reported_cb = reported.clone();
    let mut ctx = OperationContext::new();
    ctx.current_item = Some(Box::new(move |p| {
        reported_cb.lock().unwrap().push(p.to_string_lossy().into_owned());
    }));
    let trashed = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();
    assert!(reported.lock().unwrap().is_empty());

    assert_eq!(application_name(f.trash_files().join("danphe-camera.desktop")), "Camera");
    assert_eq!(Task::new(TaskRequest::new(Operation::Restore, vec![trashed.clone()], Url::default(), ConflictPolicy::Ask)).source_name(), "Camera");
    LocalFileSystem::restore(&trashed, ConflictPolicy::Ask, &mut ctx).unwrap();
    assert!(reported.lock().unwrap().is_empty());

    let own = format!("{}/own.desktop", f.base);
    fs::write(&own, "[Desktop Entry]\nType=Application\nName=Own\nExec=own\n").unwrap();
    assert_eq!(application_name(&own), "");
    assert_eq!(Task::new(TaskRequest::new(Operation::Trash, vec![Url::from_local_file(&own)], Url::default(), ConflictPolicy::Fail)).source_name(), "own.desktop");
}

#[test]
fn an_application_danphe_ships_stays() {
    let f = Fixture::new();
    f.backend.state.lock().unwrap().built_in.insert("danphe-camera".to_owned());
    let mut ctx = OperationContext::new();
    let err = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap_err();
    assert_eq!(err.code, libc::EPERM);
    assert_eq!(err.message, "“Camera” can’t be moved to the Trash because it’s required by Danphe.");
    assert!(err.path.is_empty());
    assert!(f.backend.state.lock().unwrap().removed.is_empty());
    assert!(is_symlink(&f.camera));
    assert!(dir_entries(&f.trash_files()).is_empty());
}

#[test]
fn an_open_application_stays() {
    let f = Fixture::new();
    f.backend.state.lock().unwrap().running.insert("danphe-camera".to_owned());
    let mut ctx = OperationContext::new();
    let err = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap_err();
    assert_eq!(err.code, libc::EBUSY);
    assert_eq!(err.message, "“Camera” can’t be moved to the Trash because it’s open. Quit it, then try again.");
    assert!(f.backend.state.lock().unwrap().removed.is_empty());
    assert!(is_symlink(&f.camera));
    assert!(dir_entries(&f.trash_files()).is_empty());
}

#[test]
fn an_application_others_need_stays() {
    let f = Fixture::new();
    f.backend.state.lock().unwrap().removal = Some(Outcome::NeededByOthers);
    let mut ctx = OperationContext::new();
    let err = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap_err();
    assert_eq!(err.code, libc::EBUSY);
    assert_eq!(err.message, "“Camera” can’t be moved to the Trash because other apps need it.");
    assert_eq!(f.backend.state.lock().unwrap().removed, vec!["danphe-camera"]);
    assert!(is_symlink(&f.camera));
    assert!(dir_entries(&f.trash_files()).is_empty());
    assert!(dir_entries(Path::new(&f.cache)).is_empty());
}

#[test]
fn a_cancelled_password_prompt_changes_nothing() {
    let f = Fixture::new();
    f.backend.state.lock().unwrap().removal = Some(Outcome::Cancelled);
    let mut ctx = OperationContext::new();
    let err = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap_err();
    assert_eq!(err.code, libc::ECANCELED);
    assert_eq!(f.backend.state.lock().unwrap().removed, vec!["danphe-camera"]);
    assert!(is_symlink(&f.camera));
    assert!(dir_entries(&f.trash_files()).is_empty());
    assert!(dir_entries(&f.trash_info()).is_empty());
    assert!(dir_entries(Path::new(&f.cache)).is_empty());
}

#[test]
fn a_removed_application_leaves_a_record_in_the_trash() {
    let f = Fixture::new();
    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();
    assert_eq!(trashed.to_string(), "trash:/home/danphe-camera.desktop");
    assert_eq!(f.backend.state.lock().unwrap().removed, vec!["danphe-camera"]);

    let icon = format!("{}/danphe-camera.svg", f.cache);
    assert_eq!(fs::read_to_string(&icon).unwrap(), "<svg/>");
    let record = f.trash_files().join("danphe-camera.desktop");
    assert_eq!(
        fs::read_to_string(&record).unwrap(),
        format!(
            "[Desktop Entry]\nType=Application\nName=Camera\nExec=danphe-camera\nIcon={icon}\nCategories=AudioVideo;\n\nX-Danphe-Package=danphe-camera\nX-Danphe-Package-Version=1.2-1\nX-Danphe-Package-Installed-Size=2048\n[Desktop Action photo]\nName=Take a Photo\nExec=danphe-camera --photo\nIcon=photo\n"
        )
    );
    let info = fs::read_to_string(f.trash_info().join("danphe-camera.desktop.trashinfo")).unwrap();
    assert!(info.starts_with(&format!("[Trash Info]\nPath={}\nDeletionDate=", f.camera)), "{info}");

    let listed = LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].original_path(), Path::new(&f.camera));
    assert!(is_packaged_application(&record));
    let package = application_package(&record).unwrap();
    assert_eq!(package.package, "danphe-camera");
    assert_eq!(package.version, "1.2-1");
    assert_eq!(package.size, 2048 * 1024);

    if let Some(cb) = f.backend.state.lock().unwrap().on_installed.as_ref() {
        cb("danphe-camera");
    }
    let second = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();
    assert!(second.file_name().as_bytes().starts_with(b"danphe-camera-"));
    assert_eq!(dir_entries(&f.trash_files()).len(), 2);
}

#[test]
fn put_back_installs_the_package_again() {
    let f = Fixture::new();
    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();
    assert!(!is_symlink(&f.camera));

    assert_eq!(LocalFileSystem::restore(&trashed, ConflictPolicy::Ask, &mut ctx).unwrap(), Url::from_local_file(&f.camera));
    assert_eq!(f.backend.state.lock().unwrap().installed, vec!["danphe-camera"]);
    assert!(is_symlink(&f.camera));
    assert!(dir_entries(&f.trash_files()).is_empty());
    assert!(dir_entries(&f.trash_info()).is_empty());
    assert!(dir_entries(Path::new(&f.cache)).is_empty());
}

#[test]
fn put_back_that_fails_keeps_the_record() {
    let f = Fixture::new();
    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();

    f.backend.state.lock().unwrap().installation = Some(Outcome::Failed);
    let err = LocalFileSystem::restore(&trashed, ConflictPolicy::Ask, &mut ctx).unwrap_err();
    assert_eq!(err.code, libc::EIO);
    assert_eq!(err.message, "“Camera” couldn’t be put back. Check your internet connection and try again.");

    f.backend.state.lock().unwrap().installation = Some(Outcome::Cancelled);
    let err = LocalFileSystem::restore(&trashed, ConflictPolicy::Ask, &mut ctx).unwrap_err();
    assert_eq!(err.code, libc::ECANCELED);

    assert_eq!(f.backend.state.lock().unwrap().installed, vec!["danphe-camera", "danphe-camera"]);
    assert_eq!(dir_entries(&f.trash_files()), vec!["danphe-camera.desktop"]);
    assert_eq!(dir_entries(&f.trash_info()), vec!["danphe-camera.desktop.trashinfo"]);
    assert_eq!(dir_entries(Path::new(&f.cache)), vec!["danphe-camera.svg"]);
}

#[test]
fn other_files_of_the_trash_go_back_as_before() {
    let f = Fixture::new();
    let own = format!("{}/own.desktop", f.base);
    fs::write(&own, "[Desktop Entry]\nType=Application\nName=Own\nExec=own\nX-Danphe-Package=danphe-camera\n").unwrap();
    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&Url::from_local_file(&own), &mut ctx).unwrap();
    assert!(!Path::new(&own).exists());
    assert_eq!(LocalFileSystem::restore(&trashed, ConflictPolicy::Ask, &mut ctx).unwrap(), Url::from_local_file(&own));
    assert!(Path::new(&own).exists());
    assert!(f.backend.state.lock().unwrap().removed.is_empty());
    assert!(f.backend.state.lock().unwrap().installed.is_empty());
}

#[test]
fn emptying_the_trash_takes_the_icon_along() {
    let f = Fixture::new();
    let mut ctx = OperationContext::new();
    let first = LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();
    assert_eq!(dir_entries(Path::new(&f.cache)).len(), 1);
    LocalFileSystem::remove_url(&first, &mut ctx).unwrap();
    assert!(dir_entries(Path::new(&f.cache)).is_empty());
    assert!(dir_entries(&f.trash_files()).is_empty());

    if let Some(cb) = f.backend.state.lock().unwrap().on_installed.as_ref() {
        cb("danphe-camera");
    }
    LocalFileSystem::trash(&Url::from_local_file(&f.camera), &mut ctx).unwrap();
    let mine = format!("{}/mine.png", f.base);
    fs::write(&mine, "png").unwrap();
    let forged = format!("{}/forged.desktop", f.base);
    fs::write(&forged, format!("[Desktop Entry]\nType=Application\nName=F\nExec=f\nIcon={mine}\nX-Danphe-Package=danphe-camera\n")).unwrap();
    LocalFileSystem::trash(&Url::from_local_file(&forged), &mut ctx).unwrap();
    assert_eq!(dir_entries(Path::new(&f.cache)).len(), 1);

    LocalFileSystem::empty_trash(&mut ctx).unwrap();
    assert!(dir_entries(Path::new(&f.cache)).is_empty());
    assert!(dir_entries(&f.trash_files()).is_empty());
    assert_eq!(fs::read_to_string(&mine).unwrap(), "png");
}

#[test]
fn the_operation_says_why_and_undo_puts_back() {
    let f = Fixture::new();
    f.backend.state.lock().unwrap().built_in.insert("danphe-camera".to_owned());
    {
        let task = Task::new(TaskRequest::new(Operation::Trash, vec![Url::from_local_file(&f.camera)], Url::default(), ConflictPolicy::Fail));
        let finished = Arc::new(Mutex::new(0usize));
        let finished_cb = finished.clone();
        let _sub = task.result.connect(move |_| *finished_cb.lock().unwrap() += 1);
        task.start();
        assert!(wait_for(&f._loop, || *finished.lock().unwrap() == 1));
        assert_eq!(task.state(), TaskState::Failed);
        assert_eq!(task.error_string(), "“Camera” can’t be moved to the Trash because it’s required by Danphe.");
    }

    f.backend.state.lock().unwrap().built_in.clear();
    f.backend.state.lock().unwrap().removal = Some(Outcome::Cancelled);
    {
        let task = Task::new(TaskRequest::new(Operation::Trash, vec![Url::from_local_file(&f.camera)], Url::default(), ConflictPolicy::Fail));
        let finished = Arc::new(Mutex::new(0usize));
        let finished_cb = finished.clone();
        let _sub = task.result.connect(move |_| *finished_cb.lock().unwrap() += 1);
        task.start();
        assert!(wait_for(&f._loop, || *finished.lock().unwrap() == 1));
        assert_eq!(task.state(), TaskState::Canceled);
    }

    f.backend.state.lock().unwrap().removal = Some(Outcome::Done);
    let controller = TaskController::new();
    let finished = Arc::new(Mutex::new(0usize));
    let finished_cb = finished.clone();
    let _sub = controller.task_finished.connect(move |_| *finished_cb.lock().unwrap() += 1);
    controller.submit(&TaskRequest::new(Operation::Trash, vec![Url::from_local_file(&f.camera)], Url::default(), ConflictPolicy::Fail));
    assert!(wait_for(&f._loop, || *finished.lock().unwrap() == 1));
    assert!(!is_symlink(&f.camera));
    assert!(controller.is_undo_available());
    assert!(controller.undo().is_some());
    assert!(wait_for(&f._loop, || *finished.lock().unwrap() == 2));
    assert_eq!(f.backend.state.lock().unwrap().installed, vec!["danphe-camera"]);
    assert!(is_symlink(&f.camera));
    assert!(dir_entries(&f.trash_files()).is_empty());
}

#[test]
fn owner_from_dpkg_search() {
    assert_eq!(
        internal::owner_from_search("danphe-camera: /usr/share/applications/danphe-camera.desktop\n", "/usr/share/applications/danphe-camera.desktop"),
        "danphe-camera"
    );
    assert_eq!(
        internal::owner_from_search(
            "diversion by danphe-browser from: /usr/share/applications/web-browser.desktop\ndiversion by danphe-browser to: /usr/share/applications/web-browser.desktop.d\nweb-browser: /usr/share/applications/web-browser.desktop\n",
            "/usr/share/applications/web-browser.desktop"
        ),
        "web-browser"
    );
    assert_eq!(
        internal::owner_from_search(
            "diversion by danphe-settings from: /usr/share/applications/tool.desktop\ndiversion by danphe-settings to: /usr/share/applications/tool.desktop.d\nother-tool, danphe-settings: /usr/share/applications/tool.desktop\n",
            "/usr/share/applications/tool.desktop"
        ),
        "danphe-settings"
    );
    assert_eq!(
        internal::owner_from_search(
            "diversion by danphe-settings from: /usr/share/applications/tool.desktop\ndiversion by danphe-settings to: /usr/share/applications/tool.desktop.d\nother-tool:amd64, danphe-settings:amd64: /usr/share/applications/tool.desktop\n",
            "/usr/share/applications/tool.desktop"
        ),
        "danphe-settings"
    );
    assert_eq!(
        internal::owner_from_search(
            "diversion by danphe-settings from: /usr/share/applications/tool.desktop.old\nother-tool, danphe-settings: /usr/share/applications/tool.desktop\n",
            "/usr/share/applications/tool.desktop"
        ),
        "other-tool"
    );
    assert_eq!(
        internal::owner_from_search("libfoo:amd64, libfoo:i386: /usr/share/applications/foo.desktop\n", "/usr/share/applications/foo.desktop"),
        "libfoo"
    );
    assert_eq!(
        internal::owner_from_search("other: /opt/x/usr/share/applications/foo.desktop.bak\n", "/usr/share/applications/foo.desktop"),
        ""
    );
    assert_eq!(internal::owner_from_search("", "/usr/share/applications/foo.desktop"), "");
}

#[test]
fn package_names_of_relations() {
    assert_eq!(
        internal::package_names(
            "danphe-browser (>= 1.0~git1), danphe-core, libc6:any (>= 2.36)\ndpkg (>= 1.21)\ndanphe-calculator | danphe-calculator-lite, fonts-noto [amd64] <!nocheck>, danphe-calculator\n"
        ),
        vec!["danphe-browser", "danphe-core", "libc6", "dpkg", "danphe-calculator", "danphe-calculator-lite", "fonts-noto"]
    );
    assert!(internal::package_names("\n\n\n").is_empty());
}

#[test]
fn record_keeps_the_entry_and_adds_the_package() {
    assert_eq!(
        internal::record_contents(
            "[Desktop Entry]\r\nName=A\r\nX-Danphe-Package=forged\nIcon = a\n",
            "pkg",
            &PackageDetails { version: "2".to_owned(), installed_size: 0 },
            "/cache/a.png"
        ),
        "[Desktop Entry]\r\nName=A\r\nIcon=/cache/a.png\nX-Danphe-Package=pkg\nX-Danphe-Package-Version=2\n"
    );
    assert_eq!(
        internal::record_contents("# comment\n[Desktop Entry]\nIcon=a", "pkg", &PackageDetails::default(), ""),
        "# comment\n[Desktop Entry]\nIcon=a\nX-Danphe-Package=pkg\n"
    );
}

#[test]
fn icons_come_from_the_themes_largest_first() {
    let f = Fixture::new();
    fs::create_dir_all(format!("{}/hicolor/256x256/apps", f.icons)).unwrap();
    fs::write(format!("{}/hicolor/256x256/apps/camera-app.png", f.icons), "png").unwrap();
    assert_eq!(internal::find_icon("camera-app"), format!("{}/Danphe/apps/scalable/camera-app.svg", f.icons));

    let png = |width: u32| -> Vec<u8> {
        let mut h = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        h.extend_from_slice(&width.to_be_bytes());
        h.extend_from_slice(&[0u8; 4]);
        h
    };
    for size in ["16x16", "48x48", "128x128"] {
        fs::create_dir_all(format!("{}/hicolor/{size}/apps", f.icons)).unwrap();
    }
    fs::write(format!("{}/hicolor/16x16/apps/editor.png", f.icons), png(16)).unwrap();
    fs::write(format!("{}/hicolor/48x48/apps/editor.png", f.icons), png(512)).unwrap();
    fs::write(format!("{}/hicolor/128x128/apps/editor.png", f.icons), png(128)).unwrap();
    assert_eq!(internal::find_icon("editor"), format!("{}/hicolor/48x48/apps/editor.png", f.icons));

    fs::create_dir_all(format!("{}/Danphe/apps/symbolic", f.icons)).unwrap();
    fs::write(format!("{}/Danphe/apps/symbolic/editor.svg", f.icons), "<svg/>").unwrap();
    assert_eq!(internal::find_icon("editor"), format!("{}/hicolor/48x48/apps/editor.png", f.icons));

    fs::write(format!("{}/pixmaps/plain.xpm", f.base), "xpm").unwrap();
    assert_eq!(internal::find_icon("plain"), format!("{}/pixmaps/plain.xpm", f.base));
    assert_eq!(internal::find_icon("missing"), "");
    assert_eq!(internal::find_icon("../plain"), "");
}
