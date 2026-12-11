// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Local file system operations, trash layout and volume trash, MIME
//! sniffing, directory listing and search, file watching, async tasks and
//! undo/redo controller.

#![cfg(feature = "files")]

mod support;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use danphe_base::EventLoop;
use danphe_base::locale::Locale;
use danphe_framework::files::internal;
use danphe_framework::files::mime;
use danphe_framework::files::{
    ConflictPolicy, DirectoryLister, DropAction, FileEnumerator, FileItem, FileItemList, FileSystemUrl, FileTime,
    FileWatcher, LocalFileSystem, Operation, OperationContext, Task, TaskController, TaskProgress, TaskRequest,
    TaskState, Url, drop_urls, is_hidden_name, paste, up_url,
};
use support::{run_for, wait_for, wait_for_at_most};
use tempfile::TempDir;

// Global environment shared across the tests in this binary: a private home
// trash and mount table so no test ever reads or alters the host's own trash.
struct Env {
    _data: TempDir,
    mount_table: PathBuf,
    lock: Mutex<()>,
}

static ENV: OnceLock<Env> = OnceLock::new();

fn env() -> &'static Env {
    ENV.get_or_init(|| {
        let data = tempfile::tempdir().expect("tempdir for files tests");
        let trash = data.path().join("Trash");
        internal::set_home_trash_root(trash.as_os_str().as_bytes());
        assert_eq!(FileSystemUrl::trash_root(), trash);

        let mount_table = data.path().join("mountinfo");
        fs::write(&mount_table, b"").expect("write empty mountinfo");
        internal::set_mount_table(&mount_table.to_string_lossy());
        Env { _data: data, mount_table, lock: Mutex::new(()) }
    })
}

struct FilesGuard<'a> {
    _guard: MutexGuard<'a, ()>,
    mount_table: &'a Path,
}

impl<'a> FilesGuard<'a> {
    fn acquire() -> Self {
        let env = env();
        let guard = env.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut ctx = OperationContext::new();
        let _ = LocalFileSystem::empty_trash(&mut ctx);
        let _ = fs::write(&env.mount_table, b"");
        FilesGuard { _guard: guard, mount_table: &env.mount_table }
    }

    fn mount_table(&self) -> &Path {
        self.mount_table
    }
}

impl Drop for FilesGuard<'_> {
    fn drop(&mut self) {
        let _ = fs::write(self.mount_table, b"");
        let mut ctx = OperationContext::new();
        let _ = LocalFileSystem::empty_trash(&mut ctx);
        internal::set_applications_folder(b"/Applications");
    }
}

struct MountReset<'a>(&'a Path);
impl Drop for MountReset<'_> {
    fn drop(&mut self) {
        let _ = fs::write(self.0, b"");
    }
}

fn local(path: impl AsRef<Path>) -> Url {
    Url::from_local_file(path.as_ref())
}

fn write_bytes(path: impl AsRef<Path>, data: impl AsRef<[u8]>) {
    if let Some(parent) = path.as_ref().parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, data.as_ref()).expect("write file");
}

fn write_empty(path: impl AsRef<Path>) {
    write_bytes(path, b"");
}

fn read_bytes(path: impl AsRef<Path>) -> Vec<u8> {
    fs::read(path).expect("read file")
}

fn read_str(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).expect("read string")
}

fn entries(path: impl AsRef<Path>) -> Vec<String> {
    let Ok(rd) = fs::read_dir(path) else { return Vec::new() };
    rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()
}

fn file_size(path: impl AsRef<Path>) -> u64 {
    fs::symlink_metadata(path).expect("metadata").len()
}

fn is_symlink(path: impl AsRef<Path>) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn is_dir(path: impl AsRef<Path>) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_dir())
}

fn lstat_mode(path: impl AsRef<Path>) -> u32 {
    fs::symlink_metadata(path).map(|m| m.permissions().mode()).unwrap_or(0)
}

fn uid() -> u32 {
    // SAFETY: plain syscall.
    unsafe { libc::getuid() }
}

fn gid() -> u32 {
    // SAFETY: plain syscall.
    unsafe { libc::getgid() }
}

fn user_trash(topdir: impl AsRef<Path>) -> PathBuf {
    topdir.as_ref().join(format!(".Trash-{}", uid()))
}

fn trash_id(topdir: &[u8], shared: bool) -> String {
    let mut out = String::with_capacity(1 + topdir.len() * 2);
    out.push(if shared { 's' } else { 'u' });
    for &b in topdir {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn escaped_mount_point(point: &str) -> String {
    let mut result = String::new();
    for ch in point.chars() {
        match ch {
            '\\' => result.push_str("\\134"),
            ' ' => result.push_str("\\040"),
            c => result.push(c),
        }
    }
    result
}

fn write_mount_table(table: &Path, mounts: &[(&Path, &str)]) {
    let mut content = String::from("22 1 0:21 / /proc rw,nosuid shared:5 - proc proc rw\n");
    for (idx, (point, kind)) in mounts.iter().enumerate() {
        let id = 30 + idx;
        content.push_str(&format!(
            "{id} 1 8:1 / {} rw,relatime shared:1 - {kind} /dev/sda1 rw\n",
            escaped_mount_point(&point.to_string_lossy())
        ));
    }
    fs::write(table, content).expect("write mount table");
}

fn write_proc(path: &str, data: &[u8]) -> bool {
    let Ok(mut f) = OpenOptions::new().write(true).open(path) else { return false };
    f.write_all(data).is_ok()
}

fn has_mime_database() -> bool {
    Path::new("/usr/share/mime/mime.cache").exists()
}

#[test]
fn paths_and_urls() {
    let _guard = FilesGuard::acquire();

    assert_eq!(FileSystemUrl::new(Url::new("https://example.com/file")).unwrap_err().code, libc::ENOTSUP);
    assert_eq!(FileSystemUrl::new(Url::new("file://remote/tmp/a")).unwrap_err().code, libc::ENOTSUP);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/../a")).unwrap_err().code, libc::EINVAL);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/%2E%2E/a")).unwrap_err().code, libc::EINVAL);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/a")).unwrap_err().code, libc::EINVAL);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/u2F/a")).unwrap_err().code, libc::EINVAL);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/u2e2e/a")).unwrap_err().code, libc::EINVAL);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/u2f2e2e/a")).unwrap_err().code, libc::EINVAL);
    assert_eq!(FileSystemUrl::new(Url::new("trash:/x2f/a")).unwrap_err().code, libc::EINVAL);

    assert_eq!(
        FileSystemUrl::new(Url::new("trash:/home/a/b")).unwrap().local_path(),
        FileSystemUrl::trash_root().join("files/a/b")
    );
    assert_eq!(
        FileSystemUrl::new(Url::new(format!("trash:/{}/c", trash_id(b"/media/a b", false))))
            .unwrap()
            .local_path(),
        PathBuf::from(format!("/media/a b/.Trash-{}/files/c", uid()))
    );
    assert_eq!(
        FileSystemUrl::new(Url::new(format!("trash:/{}/c", trash_id(b"/", true))))
            .unwrap()
            .local_path(),
        PathBuf::from(format!("/.Trash/{}/files/c", uid()))
    );

    assert_eq!(
        FileSystemUrl::new(local("/tmp/a % # é")).unwrap().local_path(),
        PathBuf::from("/tmp/a % # é")
    );
    assert_eq!(up_url(&local("/tmp/a")), local("/tmp"));

    // URLs decode when read and percent-encode when written.
    assert_eq!(local("/tmp/a % # é").to_string(), "file:///tmp/a%20%25%20%23%20%C3%A9");
    assert_eq!(Url::new("file:///tmp/a%20b").path(), OsStr::new("/tmp/a b"));
    assert_eq!(Url::new("file:///tmp/a%20b"), local("/tmp/a b"));
    assert_eq!(Url::new("trash:/home/x").to_string(), "trash:/home/x");
    assert_eq!(Url::new("trash:/home/x").file_name(), OsStr::new("x"));
    assert!(Url::new("file://localhost/tmp").is_local_file());
    assert_eq!(Url::new("file://localhost/tmp").to_local_file(), PathBuf::from("/tmp"));
    assert_eq!(local("/tmp/a/").stripped_trailing_slash(), local("/tmp/a"));
    assert_eq!(local("/tmp/a/b").folder(), local("/tmp/a"));
    assert!(Url::default().is_empty());
    assert!(!Url::default().is_valid());

    // Non-UTF-8 bytes round-trip through file URLs.
    let raw = OsString::from_vec(b"/tmp/\xff\xfe".to_vec());
    assert_eq!(local(&raw).to_local_file().as_os_str(), raw.as_os_str());
}

#[test]
fn enumeration_and_metadata() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("file.txt"), b"hello");
    write_empty(dir.path().join(".hidden"));
    fs::create_dir(dir.path().join("sub")).unwrap();
    symlink("missing", dir.path().join("broken")).unwrap();

    let items = LocalFileSystem::enumerate(&local(dir.path()), true).unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(LocalFileSystem::enumerate(&local(dir.path()), false).unwrap().len(), 3);

    let item = FileItem::new(&local(dir.path().join("file.txt")));
    assert_eq!(item.size(), 5);
    assert!(item.is_file());
    assert!(item.time(FileTime::ModificationTime).is_some());
    if has_mime_database() {
        assert_eq!(item.mimetype(), "text/plain");
    }
    assert!(FileItem::new(&local(dir.path().join("broken"))).is_link());

    assert_eq!(
        LocalFileSystem::enumerate(&local(dir.path().join("missing")), true).unwrap_err().code,
        libc::ENOENT
    );
}

#[test]
fn system_folders_at_top_of_disk_are_hidden() {
    let _guard = FilesGuard::acquire();
    assert!(is_hidden_name(OsStr::new("/"), OsStr::new("usr")));
    assert!(is_hidden_name(OsStr::new("/"), OsStr::new("lib64")));
    assert!(is_hidden_name(OsStr::new("/"), OsStr::new("vmlinuz")));
    assert!(is_hidden_name(OsStr::new("/"), OsStr::new(".cache")));
    assert!(!is_hidden_name(OsStr::new("/"), OsStr::new("Applications")));
    assert!(!is_hidden_name(OsStr::new("/"), OsStr::new("home")));
    assert!(!is_hidden_name(OsStr::new("/"), OsStr::new("projects")));

    // Anywhere else only a dot hides a name.
    assert!(!is_hidden_name(OsStr::new("/home/someone"), OsStr::new("bin")));
    assert!(!is_hidden_name(OsStr::new("/usr"), OsStr::new("lib")));
    assert!(is_hidden_name(OsStr::new("/home/someone"), OsStr::new(".profile")));

    assert!(FileItem::new(&local("/usr")).is_hidden());
    assert!(!FileItem::new(&local("/home")).is_hidden());
    assert!(!FileItem::new(&local("/")).is_hidden());

    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("usr")).unwrap();
    assert!(!FileItem::new(&local(dir.path().join("usr"))).is_hidden());
    assert_eq!(LocalFileSystem::enumerate(&local(dir.path()), false).unwrap().len(), 1);

    let names = |items: FileItemList| -> Vec<String> {
        items.into_iter().map(|i| i.name().to_string_lossy().into_owned()).collect()
    };
    let shown = names(LocalFileSystem::enumerate(&local("/"), false).unwrap());
    assert!(!shown.iter().any(|n| n == "usr"));
    let all = names(LocalFileSystem::enumerate(&local("/"), true).unwrap());
    assert!(all.iter().any(|n| n == "usr"));
}

#[test]
fn copy_recursive_symlinks_and_permissions() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    fs::create_dir_all(source.join("a/b")).unwrap();
    write_bytes(source.join("a/b/file"), b"hello\0world");
    fs::set_permissions(source.join("a/b/file"), fs::Permissions::from_mode(0o751)).unwrap();
    symlink("..", source.join("a/loop")).unwrap();
    symlink("absent", source.join("broken")).unwrap();
    symlink("/etc/passwd", source.join("external")).unwrap();

    let mut ctx = OperationContext::new();
    let destination = dir.path().join("target");
    assert_eq!(LocalFileSystem::copy(&source, &destination, ConflictPolicy::Fail, &mut ctx).unwrap(), destination);
    assert_eq!(read_bytes(destination.join("a/b/file")), read_bytes(source.join("a/b/file")));
    assert_eq!(lstat_mode(destination.join("a/b/file")) & 0o777, 0o751);
    assert!(is_symlink(destination.join("broken")));
    assert!(is_symlink(destination.join("a/loop")));

    LocalFileSystem::remove(&destination, &mut ctx).unwrap();
    assert!(!destination.exists());
    assert!(Path::new("/etc/passwd").exists());
    assert!(source.join("a/b/file").exists());
}

#[test]
fn conflicts() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let target = dir.path().join("target.txt");
    write_bytes(&source, b"new");
    write_bytes(&target, b"old");

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::copy(&source, &target, ConflictPolicy::Fail, &mut ctx).unwrap_err().code,
        libc::EEXIST
    );
    assert_eq!(read_str(&target), "old");

    assert!(LocalFileSystem::copy(&source, &target, ConflictPolicy::Skip, &mut ctx).unwrap().as_os_str().is_empty());

    assert_eq!(
        LocalFileSystem::copy(&source, &target, ConflictPolicy::KeepBoth, &mut ctx).unwrap(),
        dir.path().join("target (1).txt")
    );
    assert_eq!(read_str(dir.path().join("target (1).txt")), "new");

    let moved = dir.path().join("moved.txt");
    write_bytes(&moved, b"moved");
    assert_eq!(
        LocalFileSystem::move_(&moved, &target, ConflictPolicy::KeepBoth, &mut ctx).unwrap(),
        dir.path().join("target (2).txt")
    );
    assert_eq!(read_str(dir.path().join("target (2).txt")), "moved");
    assert!(!moved.exists());

    assert_eq!(LocalFileSystem::copy(&source, &target, ConflictPolicy::Replace, &mut ctx).unwrap(), target);
    assert_eq!(read_str(&target), "new");

    for name in entries(dir.path()) {
        assert!(!name.starts_with(".danphe-"), "leftover {name}");
    }
}

#[test]
fn directory_conflict_preserves_destination() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("source/sub")).unwrap();
    fs::create_dir_all(dir.path().join("target/sub")).unwrap();
    write_empty(dir.path().join("target/sub/keep"));
    write_empty(dir.path().join("source/sub/new"));

    let mut ctx = OperationContext::new();
    LocalFileSystem::copy(dir.path().join("source"), dir.path().join("target"), ConflictPolicy::Replace, &mut ctx)
        .unwrap();

    assert!(dir.path().join("target/sub/new").exists());
    assert!(dir.path().join("target/sub/keep").exists());
}

#[test]
fn application_bundle_conflict_replaces_it_whole() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("source/Editor.app/Contents")).unwrap();
    fs::create_dir_all(dir.path().join("target/Editor.app/Contents")).unwrap();
    write_empty(dir.path().join("source/Editor.app/Contents/new"));
    write_empty(dir.path().join("target/Editor.app/Contents/old"));

    let mut ctx = OperationContext::new();
    LocalFileSystem::copy(
        dir.path().join("source/Editor.app"),
        dir.path().join("target/Editor.app"),
        ConflictPolicy::Replace,
        &mut ctx,
    )
    .unwrap();

    assert!(dir.path().join("target/Editor.app/Contents/new").exists());
    assert!(!dir.path().join("target/Editor.app/Contents/old").exists());
    assert_eq!(entries(dir.path().join("target")), vec!["Editor.app"]);
}

#[test]
fn shared_folder_gets_group_writable_items() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("source/Editor.app/Contents")).unwrap();
    write_empty(dir.path().join("source/Editor.app/Contents/Info.plist"));
    fs::set_permissions(dir.path().join("source/Editor.app/Contents/Info.plist"), fs::Permissions::from_mode(0o444))
        .unwrap();
    fs::set_permissions(dir.path().join("source/Editor.app/Contents"), fs::Permissions::from_mode(0o555)).unwrap();
    write_empty(dir.path().join("source/Moved"));
    fs::set_permissions(dir.path().join("source/Moved"), fs::Permissions::from_mode(0o644)).unwrap();
    fs::create_dir_all(dir.path().join("shared")).unwrap();
    fs::set_permissions(dir.path().join("shared"), fs::Permissions::from_mode(0o2775)).unwrap();

    let mut ctx = OperationContext::new();
    LocalFileSystem::copy(
        dir.path().join("source/Editor.app"),
        dir.path().join("shared/Editor.app"),
        ConflictPolicy::Fail,
        &mut ctx,
    )
    .unwrap();
    assert_eq!(lstat_mode(dir.path().join("shared/Editor.app/Contents")) & 0o777, 0o575);
    assert_eq!(lstat_mode(dir.path().join("shared/Editor.app/Contents/Info.plist")) & 0o777, 0o464);

    LocalFileSystem::move_(
        dir.path().join("source/Moved"),
        dir.path().join("shared/Moved"),
        ConflictPolicy::Fail,
        &mut ctx,
    )
    .unwrap();
    assert_eq!(lstat_mode(dir.path().join("shared/Moved")) & 0o777, 0o664);

    // Elsewhere, items keep their own modes.
    LocalFileSystem::copy(
        dir.path().join("source/Editor.app"),
        dir.path().join("Editor.app"),
        ConflictPolicy::Fail,
        &mut ctx,
    )
    .unwrap();
    assert_eq!(lstat_mode(dir.path().join("Editor.app/Contents/Info.plist")) & 0o777, 0o444);

    let _ = fs::set_permissions(dir.path().join("source/Editor.app/Contents"), fs::Permissions::from_mode(0o755));
    let _ = fs::set_permissions(dir.path().join("shared/Editor.app/Contents"), fs::Permissions::from_mode(0o775));
    let _ = fs::set_permissions(dir.path().join("Editor.app/Contents"), fs::Permissions::from_mode(0o755));
}

#[test]
fn self_and_descendant_protection() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));
    fs::create_dir(dir.path().join("sub")).unwrap();
    symlink(dir.path(), dir.path().join("alias")).unwrap();

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::copy(dir.path().join("file"), dir.path().join("file"), ConflictPolicy::Replace, &mut ctx)
            .unwrap_err()
            .code,
        libc::EINVAL
    );
    assert_eq!(
        LocalFileSystem::copy(dir.path(), dir.path().join("sub/copy"), ConflictPolicy::Fail, &mut ctx)
            .unwrap_err()
            .code,
        libc::EINVAL
    );
    assert_eq!(
        LocalFileSystem::move_(dir.path(), dir.path().join("alias/copy"), ConflictPolicy::Fail, &mut ctx)
            .unwrap_err()
            .code,
        libc::EINVAL
    );
    assert_eq!(LocalFileSystem::remove("/", &mut ctx).unwrap_err().code, libc::EINVAL);
}

#[test]
fn replacing_a_folder_that_holds_the_source_is_refused() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("b/b/b")).unwrap();
    write_bytes(dir.path().join("b/b/b/inner"), b"inner");
    write_bytes(dir.path().join("b/b/file"), b"file");
    write_bytes(dir.path().join("b/keep"), b"keep");

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::copy(dir.path().join("b/b"), dir.path().join("b"), ConflictPolicy::Replace, &mut ctx)
            .unwrap_err()
            .code,
        libc::EINVAL
    );
    assert_eq!(
        LocalFileSystem::move_(dir.path().join("b/b"), dir.path().join("b"), ConflictPolicy::Replace, &mut ctx)
            .unwrap_err()
            .code,
        libc::EINVAL
    );

    assert_eq!(read_str(dir.path().join("b/b/b/inner")), "inner");
    assert_eq!(read_str(dir.path().join("b/b/file")), "file");
    assert_eq!(read_str(dir.path().join("b/keep")), "keep");
    assert!(!dir.path().join("b/file").exists());

    assert_eq!(
        LocalFileSystem::move_(dir.path().join("b/b"), dir.path().join("b"), ConflictPolicy::KeepBoth, &mut ctx).unwrap(),
        dir.path().join("b (1)")
    );
    assert_eq!(read_str(dir.path().join("b (1)/b/inner")), "inner");

    for name in entries(dir.path()) {
        assert!(!name.starts_with(".danphe-"), "leftover {name}");
    }
}

#[test]
fn destination_symlink_is_not_followed() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("source"), b"new");
    write_bytes(dir.path().join("victim"), b"unchanged");
    symlink("victim", dir.path().join("target")).unwrap();

    let mut ctx = OperationContext::new();
    LocalFileSystem::copy(dir.path().join("source"), dir.path().join("target"), ConflictPolicy::Replace, &mut ctx)
        .unwrap();

    assert_eq!(read_str(dir.path().join("victim")), "unchanged");
    assert_eq!(read_str(dir.path().join("target")), "new");
    assert!(!is_symlink(dir.path().join("target")));
}

#[test]
fn cancellation_cleans_staging() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("source"), vec![b'x'; 8 * 1024 * 1024]);
    write_bytes(dir.path().join("target"), b"original");

    let mut ctx = OperationContext::new();
    let flag = ctx.canceled.clone();
    ctx.progress = Some(Box::new(move |bytes, _| {
        if bytes >= 1024 * 1024 {
            flag.store(true, Ordering::SeqCst);
        }
    }));

    assert_eq!(
        LocalFileSystem::copy(dir.path().join("source"), dir.path().join("target"), ConflictPolicy::Replace, &mut ctx)
            .unwrap_err()
            .code,
        libc::ECANCELED
    );
    assert_eq!(read_str(dir.path().join("target")), "original");
    assert_eq!(file_size(dir.path().join("source")), 8 * 1024 * 1024);
    for name in entries(dir.path()) {
        assert!(!name.starts_with(".danphe-"), "leftover {name}");
    }
}

#[test]
fn cancel_before_mutation() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("source"));

    let mut ctx = OperationContext::new();
    ctx.canceled.store(true, Ordering::SeqCst);
    assert_eq!(
        LocalFileSystem::move_(dir.path().join("source"), dir.path().join("target"), ConflictPolicy::Fail, &mut ctx)
            .unwrap_err()
            .code,
        libc::ECANCELED
    );
    assert_eq!(LocalFileSystem::remove(dir.path().join("source"), &mut ctx).unwrap_err().code, libc::ECANCELED);
    assert!(dir.path().join("source").exists());
}

#[test]
fn size_does_not_follow_symlinks() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    write_bytes(dir.path().join("sub/file"), vec![b'x'; 50]);
    symlink("..", dir.path().join("sub/loop")).unwrap();

    let mut ctx = OperationContext::new();
    assert_eq!(LocalFileSystem::directory_size(dir.path(), &mut ctx).unwrap(), 52);
    assert_eq!(ctx.bytes, 52);

    ctx.canceled.store(true, Ordering::SeqCst);
    assert_eq!(LocalFileSystem::directory_size(dir.path(), &mut ctx).unwrap_err().code, libc::ECANCELED);
}

#[test]
fn sparse_large_file() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let length: u64 = (5u64 << 30) + 17;
    {
        let f = File::create(&source).unwrap();
        f.set_len(length).unwrap();
        use std::os::unix::fs::FileExt;
        f.write_all_at(b"tail", length - 4).unwrap();
    }

    let mut ctx = OperationContext::new();
    let target = dir.path().join("target");
    LocalFileSystem::copy(&source, &target, ConflictPolicy::Fail, &mut ctx).unwrap();
    assert_eq!(file_size(&target), length);
    assert_eq!(ctx.bytes, length);

    let f = File::open(&target).unwrap();
    let mut buf = [0u8; 4];
    use std::os::unix::fs::FileExt;
    f.read_exact_at(&mut buf, length - 4).unwrap();
    assert_eq!(&buf, b"tail");
    f.read_exact_at(&mut buf, 0).unwrap();
    assert_eq!(&buf, &[0u8; 4]);
}

#[test]
fn data_around_holes_copies_exactly() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let mut head = vec![0u8; 9 * 1024 * 1024 + 3];
    let mut tail = vec![0u8; 5 * 1024 * 1024 + 11];
    for (i, b) in head.iter_mut().enumerate() {
        *b = ((i * 7 + i / 4099) & 0xff) as u8;
    }
    for (i, b) in tail.iter_mut().enumerate() {
        *b = ((i * 13 + i / 8191) & 0xff) as u8;
    }

    let gap: u64 = 64 * 1024 * 1024;
    let source = dir.path().join("source");
    {
        let mut f = File::create(&source).unwrap();
        f.write_all(&head).unwrap();
        use std::os::unix::fs::FileExt;
        f.write_all_at(&tail, head.len() as u64 + gap).unwrap();
    }

    let length = head.len() as u64 + gap + tail.len() as u64;
    let previous = Rc::new(Cell::new(0u64));
    let prev_clone = previous.clone();
    let mut ctx = OperationContext::new();
    ctx.progress = Some(Box::new(move |bytes, _| {
        assert!(bytes >= prev_clone.get());
        prev_clone.set(bytes);
    }));

    let target = dir.path().join("target");
    LocalFileSystem::copy(&source, &target, ConflictPolicy::Fail, &mut ctx).unwrap();
    assert_eq!(ctx.bytes, length);

    let copied = read_bytes(&target);
    assert_eq!(copied.len() as u64, length);
    assert_eq!(&copied[..head.len()], &head[..]);
    assert!(copied[head.len()..head.len() + gap as usize].iter().all(|&b| b == 0));
    assert_eq!(&copied[copied.len() - tail.len()..], &tail[..]);

    use std::os::unix::fs::MetadataExt;
    let blocks = fs::metadata(&target).unwrap().blocks();
    assert!(blocks * 512 < length - gap / 2);
}

#[test]
fn special_files_rejected() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    let c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::copy(&fifo, dir.path().join("target"), ConflictPolicy::Fail, &mut ctx).unwrap_err().code,
        libc::ENOTSUP
    );
    assert!(!dir.path().join("target").exists());
}

#[test]
fn remove_stops_at_mounts() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("tree/mount")).unwrap();
    write_empty(dir.path().join("tree/file"));

    let u = uid();
    let g = gid();
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
            unsafe { libc::_exit(77) };
        }
        if !write_proc("/proc/self/uid_map", format!("0 {u} 1").as_bytes())
            || !write_proc("/proc/self/setgroups", b"deny")
            || !write_proc("/proc/self/gid_map", format!("0 {g} 1").as_bytes())
        {
            unsafe { libc::_exit(77) };
        }
        let target = CString::new(dir.path().join("tree/mount").as_os_str().as_bytes()).unwrap();
        let src = CString::new("none").unwrap();
        let fstype = CString::new("tmpfs").unwrap();
        if unsafe { libc::mount(src.as_ptr(), target.as_ptr(), fstype.as_ptr(), 0, std::ptr::null()) } != 0 {
            unsafe { libc::_exit(77) };
        }
        write_empty(dir.path().join("tree/mount/kept"));
        let mut ctx = OperationContext::new();
        let code = LocalFileSystem::remove(dir.path().join("tree"), &mut ctx).unwrap_err().code;
        let ok = code == libc::EBUSY && dir.path().join("tree/mount/kept").exists();
        unsafe { libc::_exit(if ok { 0 } else { 1 }) };
    }

    let mut status = 0;
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert!(libc::WIFEXITED(status));
    if libc::WEXITSTATUS(status) == 77 {
        eprintln!("skipped: unprivileged user namespaces unavailable");
        return;
    }
    assert_eq!(libc::WEXITSTATUS(status), 0);
}

#[test]
fn rename_to_a_new_case_where_names_ignore_case() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let mount = dir.path().join("mount");
    fs::create_dir_all(&mount).unwrap();

    const FS_IOC_GETFLAGS: libc::c_ulong = 0x8008_6601;
    const FS_IOC_SETFLAGS: libc::c_ulong = 0x4008_6602;
    const FS_CASEFOLD_FL: libc::c_int = 0x4000_0000;

    let u = uid();
    let g = gid();
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
            unsafe { libc::_exit(77) };
        }
        if !write_proc("/proc/self/uid_map", format!("0 {u} 1").as_bytes())
            || !write_proc("/proc/self/setgroups", b"deny")
            || !write_proc("/proc/self/gid_map", format!("0 {g} 1").as_bytes())
        {
            unsafe { libc::_exit(77) };
        }
        let target = CString::new(mount.as_os_str().as_bytes()).unwrap();
        let src = CString::new("none").unwrap();
        let fstype = CString::new("tmpfs").unwrap();
        let opts = CString::new("casefold").unwrap();
        if unsafe { libc::mount(src.as_ptr(), target.as_ptr(), fstype.as_ptr(), 0, opts.as_ptr().cast()) } != 0 {
            unsafe { libc::_exit(77) };
        }

        let folder = mount.join("folder");
        if fs::create_dir(&folder).is_err() {
            unsafe { libc::_exit(2) };
        }
        let c_folder = CString::new(folder.as_os_str().as_bytes()).unwrap();
        let fd = unsafe { libc::open(c_folder.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
        let mut flags: libc::c_int = 0;
        if fd < 0 || unsafe { libc::ioctl(fd, FS_IOC_GETFLAGS as _, &mut flags) } != 0 {
            unsafe { libc::_exit(77) };
        }
        flags |= FS_CASEFOLD_FL;
        if unsafe { libc::ioctl(fd, FS_IOC_SETFLAGS as _, &flags) } != 0 {
            unsafe { libc::_exit(77) };
        }
        unsafe { libc::close(fd) };

        write_bytes(folder.join("photo.JPG"), b"photo");
        if fs::create_dir(folder.join("album")).is_err() {
            unsafe { libc::_exit(2) };
        }
        let mut ctx = OperationContext::new();
        let f_ok = LocalFileSystem::move_(
            folder.join("photo.JPG"),
            folder.join("photo.jpg"),
            ConflictPolicy::Ask,
            &mut ctx,
        )
        .ok()
            == Some(folder.join("photo.jpg"));
        let d_ok = LocalFileSystem::move_(
            folder.join("album"),
            folder.join("Album"),
            ConflictPolicy::Ask,
            &mut ctx,
        )
        .ok()
            == Some(folder.join("Album"));
        let mut names = entries(&folder);
        names.sort();
        let ok = f_ok && d_ok && names == vec!["Album", "photo.jpg"] && read_str(folder.join("photo.jpg")) == "photo";
        unsafe { libc::_exit(if ok { 0 } else { 1 }) };
    }

    let mut status = 0;
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert!(libc::WIFEXITED(status));
    if libc::WEXITSTATUS(status) == 77 {
        eprintln!("skipped: casefold tmpfs mount unavailable");
        return;
    }
    assert_eq!(libc::WEXITSTATUS(status), 0);
}

#[test]
fn moving_a_hard_link_onto_its_twin_is_refused() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("a"), b"data");
    fs::hard_link(dir.path().join("a"), dir.path().join("b")).unwrap();

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::move_(dir.path().join("a"), dir.path().join("b"), ConflictPolicy::Replace, &mut ctx)
            .unwrap_err()
            .code,
        libc::EINVAL
    );
    assert!(dir.path().join("a").exists());
    assert!(dir.path().join("b").exists());
}

#[test]
fn permission_errors() {
    let _guard = FilesGuard::acquire();
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: permission checks require an unprivileged user");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("source"));
    fs::create_dir(dir.path().join("blocked")).unwrap();
    fs::set_permissions(dir.path().join("blocked"), fs::Permissions::from_mode(0o500)).unwrap();

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::copy(
            dir.path().join("source"),
            dir.path().join("blocked/target"),
            ConflictPolicy::Fail,
            &mut ctx
        )
        .unwrap_err()
        .code,
        libc::EACCES
    );

    fs::set_permissions(dir.path().join("source"), fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        LocalFileSystem::copy(dir.path().join("source"), dir.path().join("target"), ConflictPolicy::Fail, &mut ctx)
            .unwrap_err()
            .code,
        libc::EACCES
    );

    let _ = fs::set_permissions(dir.path().join("blocked"), fs::Permissions::from_mode(0o700));
    let _ = fs::set_permissions(dir.path().join("source"), fs::Permissions::from_mode(0o600));
}

#[test]
fn trash_restore_and_conflicts() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("é % #\n.txt");
    write_bytes(&path, b"original");

    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&local(&path), &mut ctx).unwrap();
    assert!(!path.exists());
    assert_eq!(read_str(FileSystemUrl::new(trashed.clone()).unwrap().local_path()), "original");

    write_bytes(&path, b"replacement");
    assert_eq!(LocalFileSystem::restore(&trashed, ConflictPolicy::Fail, &mut ctx).unwrap_err().code, libc::EEXIST);

    assert!(FileSystemUrl::new(trashed.clone()).unwrap().local_path().exists());
    assert_eq!(LocalFileSystem::restore(&trashed, ConflictPolicy::Replace, &mut ctx).unwrap(), local(&path));
    assert_eq!(read_str(&path), "original");

    assert!(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().is_empty());
    let mut info_name = trashed.file_name().to_os_string();
    info_name.push(".trashinfo");
    assert!(!FileSystemUrl::trash_root().join("info").join(info_name).exists());
}

#[test]
fn trash_recursive_duplicate_and_empty() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("tree/sub")).unwrap();
    write_empty(dir.path().join("tree/sub/file"));

    let mut ctx = OperationContext::new();
    let first = LocalFileSystem::trash(&local(dir.path().join("tree")), &mut ctx).unwrap();
    fs::create_dir_all(dir.path().join("tree/sub")).unwrap();
    let second = LocalFileSystem::trash(&local(dir.path().join("tree")), &mut ctx).unwrap();
    assert_ne!(first, second);
    assert_eq!(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().len(), 2);

    LocalFileSystem::empty_trash(&mut ctx).unwrap();
    assert!(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().is_empty());
    assert!(entries(FileSystemUrl::trash_root().join("info")).is_empty());
}

#[test]
fn trash_forgets_cached_directory_sizes() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("a folder")).unwrap();
    fs::create_dir_all(dir.path().join("kept")).unwrap();

    let mut ctx = OperationContext::new();
    let folder = LocalFileSystem::trash(&local(dir.path().join("a folder")), &mut ctx).unwrap();
    let kept = LocalFileSystem::trash(&local(dir.path().join("kept")), &mut ctx).unwrap();

    let sizes = FileSystemUrl::trash_root().join("directorysizes");
    write_bytes(&sizes, b"4096 1760000000000 a%20folder\n8192 1760000000000 kept\n");

    assert_eq!(LocalFileSystem::restore(&folder, ConflictPolicy::Fail, &mut ctx).unwrap(), local(dir.path().join("a folder")));
    assert_eq!(read_str(&sizes), "8192 1760000000000 kept\n");

    let again = LocalFileSystem::trash(&local(dir.path().join("a folder")), &mut ctx).unwrap();
    write_bytes(&sizes, b"4096 1760000000000 a%20folder\n8192 1760000000000 kept\n");
    LocalFileSystem::remove_url(&again, &mut ctx).unwrap();
    assert!(!FileSystemUrl::new(again).unwrap().local_path().exists());
    assert_eq!(read_str(&sizes), "8192 1760000000000 kept\n");

    LocalFileSystem::empty_trash(&mut ctx).unwrap();
    assert!(!FileSystemUrl::new(kept).unwrap().local_path().exists());
    assert!(!sizes.exists());
}

#[test]
fn long_trash_name_and_orphan_metadata() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a".repeat(250));
    write_empty(&path);

    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&local(&path), &mut ctx).unwrap();
    assert_eq!(LocalFileSystem::restore(&trashed, ConflictPolicy::Fail, &mut ctx).unwrap(), local(&path));

    write_bytes(FileSystemUrl::trash_root().join("info/orphan.trashinfo"), b"[Trash Info]\nPath=/missing\n");
    LocalFileSystem::empty_trash(&mut ctx).unwrap();
    assert!(entries(FileSystemUrl::trash_root().join("info")).is_empty());
}

#[test]
fn restore_recreates_folder() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone/inner/file");
    fs::create_dir_all(dir.path().join("gone/inner")).unwrap();
    write_empty(&path);

    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&local(&path), &mut ctx).unwrap();
    fs::remove_dir_all(dir.path().join("gone")).unwrap();
    assert_eq!(LocalFileSystem::restore(&trashed, ConflictPolicy::Fail, &mut ctx).unwrap(), local(&path));
    assert!(path.exists());
}

#[test]
fn malformed_trash_info() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));

    let mut ctx = OperationContext::new();
    let url = LocalFileSystem::trash(&local(dir.path().join("file")), &mut ctx).unwrap();
    let mut info_name = url.file_name().to_os_string();
    info_name.push(".trashinfo");
    write_bytes(FileSystemUrl::trash_root().join("info").join(info_name), b"[Trash Info]\nPath=relative\n");

    assert_eq!(LocalFileSystem::restore(&url, ConflictPolicy::Fail, &mut ctx).unwrap_err().code, libc::EINVAL);
    assert!(FileSystemUrl::new(url).unwrap().local_path().exists());
}

#[test]
fn trash_info_that_is_no_file() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("piped"));
    write_empty(dir.path().join("linked"));
    write_empty(dir.path().join("plain"));

    let mut ctx = OperationContext::new();
    let piped = LocalFileSystem::trash(&local(dir.path().join("piped")), &mut ctx).unwrap();
    let linked = LocalFileSystem::trash(&local(dir.path().join("linked")), &mut ctx).unwrap();
    let plain = LocalFileSystem::trash(&local(dir.path().join("plain")), &mut ctx).unwrap();

    let info_dir = FileSystemUrl::trash_root().join("info");
    let info_of = |url: &Url| {
        let mut name = url.file_name().to_os_string();
        name.push(".trashinfo");
        info_dir.join(name)
    };
    fs::remove_file(info_of(&piped)).unwrap();
    let c_piped = CString::new(info_of(&piped).as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_piped.as_ptr(), 0o600) }, 0);
    fs::remove_file(info_of(&linked)).unwrap();
    symlink(info_of(&piped), info_of(&linked)).unwrap();

    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe { libc::alarm(10) };
        let mut by_name: HashMap<OsString, FileItem> = HashMap::new();
        for item in LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap() {
            by_name.insert(item.name().to_owned(), item);
        }
        let mut child = OperationContext::new();
        let passed = by_name.len() == 3
            && by_name[piped.file_name()].original_path().as_os_str().is_empty()
            && by_name[linked.file_name()].original_path().as_os_str().is_empty()
            && by_name[plain.file_name()].original_path() == dir.path().join("plain")
            && FileItem::new(&piped).original_path().as_os_str().is_empty()
            && LocalFileSystem::restore(&linked, ConflictPolicy::Fail, &mut child).unwrap_err().code == libc::EACCES;
        unsafe { libc::_exit(if passed { 0 } else { 1 }) };
    }

    let mut status = 0;
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert!(libc::WIFEXITED(status));
    assert_eq!(libc::WEXITSTATUS(status), 0);

    LocalFileSystem::empty_trash(&mut ctx).unwrap();
    assert!(entries(&info_dir).is_empty());
}

#[test]
fn volume_trash_lists_restores_and_empties() {
    let guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("disk one");
    let automount = dir.path().join("auto");
    let share = dir.path().join("share");
    let bound = dir.path().join("bound");
    fs::create_dir_all(user_trash(&volume).join("files")).unwrap();
    fs::create_dir_all(user_trash(&volume).join("info")).unwrap();
    fs::create_dir_all(user_trash(&automount).join("files")).unwrap();
    write_empty(user_trash(&automount).join("files/unseen"));
    fs::create_dir_all(user_trash(&share).join("files")).unwrap();
    write_empty(user_trash(&share).join("files/remote"));
    symlink(&volume, &bound).unwrap();

    write_mount_table(
        guard.mount_table(),
        &[(&volume, "ext4"), (&bound, "ext4"), (&automount, "autofs"), (&share, "nfs")],
    );
    let _reset = MountReset(guard.mount_table());

    write_bytes(user_trash(&volume).join("files/old.txt"), b"old");
    write_bytes(
        user_trash(&volume).join("info/old.txt.trashinfo"),
        b"[Trash Info]\nPath=docs/old%20one.txt\nDeletionDate=2026-01-02T03:04:05\n",
    );
    write_empty(user_trash(&volume).join("files/orphan"));

    write_empty(dir.path().join("local"));
    let mut ctx = OperationContext::new();
    let trashed = LocalFileSystem::trash(&local(dir.path().join("local")), &mut ctx).unwrap();
    assert_eq!(trashed.path(), OsStr::new("/home/local"));

    let mut items: HashMap<String, FileItem> = HashMap::new();
    for item in LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap() {
        items.insert(item.name().to_string_lossy().into_owned(), item);
    }
    assert_eq!(items.len(), 3);

    let mut expected: libc::tm = unsafe { std::mem::zeroed() };
    expected.tm_year = 2026 - 1900;
    expected.tm_mon = 0;
    expected.tm_mday = 2;
    expected.tm_hour = 3;
    expected.tm_min = 4;
    expected.tm_sec = 5;
    expected.tm_isdst = -1;
    let deletion = unsafe { libc::mktime(&mut expected) } as i64 * 1000;

    let vol_id = trash_id(volume.as_os_str().as_bytes(), false);
    let old = &items["old.txt"];
    assert_eq!(old.url().path(), OsStr::new(&format!("/{vol_id}/old.txt")));
    assert_eq!(old.original_path(), volume.join("docs/old one.txt"));
    assert_eq!(old.deletion_time(), Some(deletion));
    assert_eq!(read_str(old.local_path()), "old");
    assert_eq!(FileItem::new(old.url()).original_path(), old.original_path());
    assert_eq!(FileItem::new(old.url()).deletion_time(), old.deletion_time());

    let orphan = &items["orphan"];
    assert!(orphan.original_path().as_os_str().is_empty());
    assert!(orphan.deletion_time().is_none());

    let alone = LocalFileSystem::enumerate(&up_url(orphan.url()), true).unwrap();
    assert_eq!(alone.len(), 2);
    for item in &alone {
        let name = item.name().to_string_lossy().into_owned();
        assert_eq!(item.original_path(), items[&name].original_path());
    }

    let home = &items["local"];
    assert_eq!(home.url(), &trashed);
    assert_eq!(home.original_path(), dir.path().join("local"));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    assert!((home.deletion_time().unwrap() / 1000 - now).abs() < 60);

    assert_eq!(LocalFileSystem::restore(orphan.url(), ConflictPolicy::Fail, &mut ctx).unwrap_err().code, libc::ENOENT);

    fs::create_dir_all(volume.join("docs")).unwrap();
    assert_eq!(
        LocalFileSystem::restore(old.url(), ConflictPolicy::Fail, &mut ctx).unwrap(),
        local(volume.join("docs/old one.txt"))
    );
    assert_eq!(read_str(volume.join("docs/old one.txt")), "old");
    assert!(!user_trash(&volume).join("info/old.txt.trashinfo").exists());

    LocalFileSystem::empty_trash(&mut ctx).unwrap();
    assert!(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().is_empty());
    assert!(entries(user_trash(&volume).join("files")).is_empty());
    assert!(entries(FileSystemUrl::trash_root().join("info")).is_empty());
    assert!(user_trash(&automount).join("files/unseen").exists());
    assert!(user_trash(&share).join("files/remote").exists());
}

#[test]
fn volume_trash_keeps_items_on_volume() {
    let guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("stick");
    let outside = dir.path().join("outside");
    fs::create_dir_all(user_trash(&volume).join("files")).unwrap();
    fs::create_dir_all(user_trash(&volume).join("info")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(dir.path().join("stick2")).unwrap();
    symlink(&outside, volume.join("link")).unwrap();

    write_mount_table(guard.mount_table(), &[(&volume, "ext4")]);
    let _reset = MountReset(guard.mount_table());

    let infos = [
        ("away", outside.join("away").to_string_lossy().into_owned()),
        ("sibling", dir.path().join("stick2/sibling").to_string_lossy().into_owned()),
        ("climb", format!("{}/../outside/climb", volume.display())),
        ("relativeClimb", "docs/../../outside/relativeClimb".to_owned()),
        ("linked", "link/linked".to_owned()),
        ("inside", format!("{}/docs/inside", volume.display())),
        ("relative", "notes/relative".to_owned()),
    ];
    for (name, path) in &infos {
        write_bytes(user_trash(&volume).join("files").join(name), name.as_bytes());
        write_bytes(
            user_trash(&volume).join("info").join(format!("{name}.trashinfo")),
            format!("[Trash Info]\nPath={path}\n").as_bytes(),
        );
    }

    let mut items: HashMap<String, FileItem> = HashMap::new();
    for item in LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap() {
        items.insert(item.name().to_string_lossy().into_owned(), item);
    }
    assert_eq!(items.len(), infos.len());
    assert!(items["away"].original_path().as_os_str().is_empty());
    assert!(items["sibling"].original_path().as_os_str().is_empty());
    assert!(items["climb"].original_path().as_os_str().is_empty());
    assert!(items["relativeClimb"].original_path().as_os_str().is_empty());
    assert_eq!(items["linked"].original_path(), volume.join("link/linked"));
    assert_eq!(items["inside"].original_path(), volume.join("docs/inside"));
    assert_eq!(items["relative"].original_path(), volume.join("notes/relative"));

    for name in ["away", "sibling", "climb", "relativeClimb"] {
        let mut ctx = OperationContext::new();
        let err = LocalFileSystem::restore(items[name].url(), ConflictPolicy::Replace, &mut ctx).unwrap_err();
        assert_eq!(err.code, libc::EINVAL, "for {name}");
        assert_eq!(err.path, OsStr::new(name));
        assert_eq!(err.message, "The original location is not known");
        assert_eq!(read_str(user_trash(&volume).join("files").join(name)), name);
        assert!(user_trash(&volume).join("info").join(format!("{name}.trashinfo")).exists());
    }

    let mut ctx = OperationContext::new();
    let linked = LocalFileSystem::restore(items["linked"].url(), ConflictPolicy::Replace, &mut ctx).unwrap_err();
    assert_eq!(linked.code, libc::EXDEV);
    assert_eq!(linked.message, "The original location is outside the volume it was deleted on");
    assert!(user_trash(&volume).join("files/linked").exists());
    assert!(entries(&outside).is_empty());
    assert!(!dir.path().join("stick2/sibling").exists());
}

#[test]
fn trash_on_another_filesystem() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("volume");
    fs::create_dir_all(&volume).unwrap();
    let table = dir.path().join("mountinfo");

    #[repr(C)]
    struct CapHeader {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CapData {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;

    let u = uid();
    let g = gid();
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        if unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) } != 0 {
            unsafe { libc::_exit(77) };
        }
        if !write_proc("/proc/self/uid_map", format!("{u} {u} 1").as_bytes())
            || !write_proc("/proc/self/setgroups", b"deny")
            || !write_proc("/proc/self/gid_map", format!("{g} {g} 1").as_bytes())
        {
            unsafe { libc::_exit(77) };
        }
        let target = CString::new(volume.as_os_str().as_bytes()).unwrap();
        let src = CString::new("none").unwrap();
        let fstype = CString::new("tmpfs").unwrap();
        let opts = CString::new("mode=0755").unwrap();
        if unsafe { libc::mount(src.as_ptr(), target.as_ptr(), fstype.as_ptr(), 0, opts.as_ptr().cast()) } != 0 {
            unsafe { libc::_exit(77) };
        }
        let mut header = CapHeader { version: LINUX_CAPABILITY_VERSION_3, pid: 0 };
        let caps = [CapData::default(); 2];
        if unsafe { libc::syscall(libc::SYS_capset, &mut header, caps.as_ptr()) } != 0 {
            unsafe { libc::_exit(76) };
        }

        internal::set_mount_table(&table.to_string_lossy());
        let mut step = 0;
        let mut expect = |ok: bool| {
            step += 1;
            if !ok {
                unsafe { libc::_exit(step) };
            }
        };

        let mut ctx = OperationContext::new();
        let trash = user_trash(&volume);
        let shared = volume.join(format!(".Trash/{u}"));
        let vol_bytes = volume.as_os_str().as_bytes();

        write_mount_table(&table, &[(&volume, "nfs")]);
        write_empty(volume.join("remote"));
        let remote = LocalFileSystem::trash(&local(volume.join("remote")), &mut ctx).unwrap();
        expect(remote.path() == OsStr::new("/home/remote"));
        expect(!volume.join("remote").exists() && !trash.exists());
        expect(LocalFileSystem::restore(&remote, ConflictPolicy::Fail, &mut ctx).unwrap() == local(volume.join("remote")));
        write_mount_table(&table, &[(&volume, "ext4")]);

        fs::create_dir_all(volume.join("sub")).unwrap();
        fs::set_permissions(&volume, fs::Permissions::from_mode(0o555)).unwrap();
        write_empty(volume.join("sub/sent"));
        let sent = LocalFileSystem::trash(&local(volume.join("sub/sent")), &mut ctx).unwrap();
        expect(sent.path() == OsStr::new("/home/sent"));
        expect(!volume.join("sub/sent").exists() && !trash.exists());
        fs::set_permissions(&volume, fs::Permissions::from_mode(0o755)).unwrap();

        write_bytes(volume.join("sub/file"), b"data");
        let url = LocalFileSystem::trash(&local(volume.join("sub/file")), &mut ctx).unwrap();
        expect(url.path() == OsStr::new(&format!("/{}/file", trash_id(vol_bytes, false))));
        expect(read_str(trash.join("files/file")) == "data");
        expect(read_str(trash.join("info/file.trashinfo")).starts_with("[Trash Info]\nPath=sub/file\nDeletionDate="));
        expect(lstat_mode(&trash) & 0o7777 == 0o700);

        let items = LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap();
        expect(items.len() == 2);
        let found = items.iter().find(|entry| entry.url() == &url);
        expect(found.is_some_and(|e| e.original_path() == volume.join("sub/file") && e.deletion_time().is_some()));

        expect(LocalFileSystem::restore(&url, ConflictPolicy::Fail, &mut ctx).unwrap() == local(volume.join("sub/file")));
        expect(read_str(volume.join("sub/file")) == "data");
        expect(!trash.join("info/file.trashinfo").exists());

        fs::create_dir(volume.join(".Trash")).unwrap();
        fs::set_permissions(volume.join(".Trash"), fs::Permissions::from_mode(0o755)).unwrap();
        let plain = LocalFileSystem::trash(&local(volume.join("sub/file")), &mut ctx).unwrap();
        expect(plain.path() == OsStr::new(&format!("/{}/file", trash_id(vol_bytes, false))));

        fs::set_permissions(volume.join(".Trash"), fs::Permissions::from_mode(0o1555)).unwrap();
        write_empty(volume.join("sub/second"));
        let unwritable = LocalFileSystem::trash(&local(volume.join("sub/second")), &mut ctx).unwrap();
        expect(unwritable.path() == OsStr::new(&format!("/{}/second", trash_id(vol_bytes, false))));

        fs::set_permissions(volume.join(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        write_empty(volume.join("sub/third"));
        let sticky = LocalFileSystem::trash(&local(volume.join("sub/third")), &mut ctx).unwrap();
        expect(sticky.path() == OsStr::new(&format!("/{}/third", trash_id(vol_bytes, true))));
        expect(shared.join("files/third").exists() && (lstat_mode(&shared) & 0o7777 == 0o700));

        fs::rename(volume.join(".Trash"), volume.join(".Trash-real")).unwrap();
        symlink(".Trash-real", volume.join(".Trash")).unwrap();
        write_empty(volume.join("sub/fourth"));
        let linked = LocalFileSystem::trash(&local(volume.join("sub/fourth")), &mut ctx).unwrap();
        expect(linked.path() == OsStr::new(&format!("/{}/fourth", trash_id(vol_bytes, false))));
        fs::remove_file(volume.join(".Trash")).unwrap();
        fs::rename(volume.join(".Trash-real"), volume.join(".Trash")).unwrap();

        expect(
            LocalFileSystem::trash(&local(trash.join("files/fourth")), &mut ctx).unwrap_err().code == libc::EINVAL,
        );
        expect(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().len() == 5);
        LocalFileSystem::empty_trash(&mut ctx).unwrap();
        expect(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().is_empty());
        expect(entries(trash.join("info")).is_empty() && entries(shared.join("info")).is_empty());
        expect(entries(FileSystemUrl::trash_root().join("files")).is_empty());
        unsafe { libc::_exit(0) };
    }

    let mut status = 0;
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert!(libc::WIFEXITED(status));
    if libc::WEXITSTATUS(status) == 77 {
        eprintln!("skipped: unprivileged user namespaces unavailable");
        return;
    }
    assert_eq!(libc::WEXITSTATUS(status), 0);
}

#[test]
fn trash_listing_follows_volumes() {
    let guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let volume = dir.path().join("volume");
    fs::create_dir_all(&volume).unwrap();
    write_mount_table(guard.mount_table(), &[(&volume, "ext4")]);
    let _reset = MountReset(guard.mount_table());

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));

    lister.open_url(&Url::new("trash:/"));
    assert!(wait_for(&event_loop, || listed.get() == 1));
    assert_eq!(lister.items().len(), 0);

    fs::create_dir_all(user_trash(&volume).join("files")).unwrap();
    write_empty(user_trash(&volume).join("files/first"));
    assert!(wait_for(&event_loop, || lister.items().len() == 1));
    assert!(lister.items()[0].original_path().as_os_str().is_empty());

    write_empty(user_trash(&volume).join("files/second"));
    assert!(wait_for(&event_loop, || lister.items().len() == 2));

    write_empty(dir.path().join("local"));
    let mut ctx = OperationContext::new();
    LocalFileSystem::trash(&local(dir.path().join("local")), &mut ctx).unwrap();
    assert!(wait_for(&event_loop, || lister.items().len() == 3));

    let items = lister.items();
    let found = items.iter().find(|i| i.url() == &Url::new("trash:/home/local")).unwrap();
    assert_eq!(found.original_path(), dir.path().join("local"));
    assert!(found.deletion_time().is_some());
}

#[test]
fn watcher_and_lister_follow_directory_changes() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("first"));

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));

    lister.open_url(&local(dir.path()));
    assert!(wait_for(&event_loop, || lister.items().len() == 1));

    write_empty(dir.path().join("second"));
    assert!(wait_for(&event_loop, || lister.items().len() == 2));

    write_bytes(dir.path().join("first"), b"modified contents");
    assert!(wait_for(&event_loop, || {
        lister.items().iter().find(|i| i.name() == OsStr::new("first")).is_some_and(|i| i.size() == 17)
    }));

    fs::rename(dir.path().join("second"), dir.path().join("renamed")).unwrap();
    assert!(wait_for(&event_loop, || {
        lister.items().iter().any(|i| i.url() == &local(dir.path().join("renamed")))
    }));

    fs::remove_file(dir.path().join("renamed")).unwrap();
    assert!(wait_for(&event_loop, || lister.items().len() == 1));

    write_empty(dir.path().join(".hidden"));
    lister.set_show_hidden_files(true);
    lister.emit_changes();
    assert!(wait_for(&event_loop, || lister.items().len() == 2));
    assert!(listed.get() >= 4);
}

#[test]
fn search_finds_names_at_any_depth() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("Projects/Report Drafts/old")).unwrap();
    fs::create_dir_all(dir.path().join(".cache/report")).unwrap();
    write_empty(dir.path().join("annual report.txt"));
    write_empty(dir.path().join("Projects/REPORT final.pdf"));
    write_empty(dir.path().join("Projects/Report Drafts/old/report-1.txt"));
    write_empty(dir.path().join("Projects/notes.txt"));
    write_empty(dir.path().join(".cache/report/report.bin"));
    symlink(dir.path().join("Projects"), dir.path().join("Projects/loop")).unwrap();

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));

    lister.open_url(&local(dir.path().join("Projects")));
    assert!(wait_for(&event_loop, || listed.get() == 1));

    let names = || -> Vec<String> {
        let mut out: Vec<String> = lister
            .items()
            .iter()
            .map(|i| {
                i.local_path()
                    .strip_prefix(dir.path())
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        out.sort();
        out
    };

    lister.search(&local(dir.path()), "  report ");
    assert!(lister.is_searching());
    assert!(wait_for(&event_loop, || listed.get() == 2));
    assert_eq!(
        names(),
        vec![
            "Projects/REPORT final.pdf",
            "Projects/Report Drafts",
            "Projects/Report Drafts/old/report-1.txt",
            "annual report.txt",
        ]
    );
    assert_eq!(lister.url(), local(dir.path().join("Projects")));

    lister.search(&local(dir.path()), "report TXT");
    assert!(wait_for(&event_loop, || listed.get() == 3));
    assert_eq!(names(), vec!["Projects/Report Drafts/old/report-1.txt", "annual report.txt"]);

    lister.set_show_hidden_files(true);
    lister.emit_changes();
    assert!(wait_for(&event_loop, || listed.get() == 4));
    assert_eq!(names(), vec!["Projects/Report Drafts/old/report-1.txt", "annual report.txt"]);

    lister.search(&local(dir.path()), "report");
    assert!(wait_for(&event_loop, || listed.get() == 5));
    assert!(names().iter().any(|n| n == ".cache/report/report.bin"));

    lister.search(&Url::default(), " ");
    assert!(!lister.is_searching());
    assert!(wait_for(&event_loop, || listed.get() == 6));
    assert_eq!(
        names(),
        vec!["Projects/REPORT final.pdf", "Projects/Report Drafts", "Projects/loop", "Projects/notes.txt"]
    );
}

#[test]
fn search_stops_when_a_folder_opens() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("inner")).unwrap();
    write_empty(dir.path().join("inner/match"));

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));

    lister.search(&local(dir.path()), "match");
    lister.open_url(&local(dir.path().join("inner")));
    assert!(!lister.is_searching());
    assert!(wait_for(&event_loop, || listed.get() == 1));
    assert_eq!(lister.items().len(), 1);
    assert_eq!(lister.items()[0].name(), OsStr::new("match"));
}

#[test]
fn refresh_detects_changed_contents() {
    let _guard = FilesGuard::acquire();
    if !has_mime_database() {
        eprintln!("skipped: no shared-mime-info database");
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("changed"), b"%PDF-1.4\n");
    write_bytes(dir.path().join("kept"), b"%PDF-1.4\n");

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));
    lister.open_url(&local(dir.path()));
    assert!(wait_for(&event_loop, || listed.get() == 1));

    let type_of = |name: &str| -> String {
        lister
            .items()
            .iter()
            .find(|i| i.name() == OsStr::new(name))
            .map(|i| i.mimetype())
            .unwrap_or_default()
    };
    assert_eq!(type_of("changed"), "application/pdf");
    assert_eq!(type_of("kept"), "application/pdf");

    write_bytes(dir.path().join("changed"), b"#!/bin/sh\necho\n");
    assert!(wait_for(&event_loop, || type_of("changed") == "application/x-shellscript"));
    assert_eq!(type_of("kept"), "application/pdf");
}

#[test]
fn sniffs_types_by_name_and_contents() {
    let _guard = FilesGuard::acquire();
    if !has_mime_database() {
        eprintln!("skipped: no shared-mime-info database");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut elf = fs::read("/proc/self/exe").unwrap();
    elf.truncate(20000);
    let mut transport = vec![0u8; 376];
    transport[0] = 0x47;
    transport[188] = 0x47;

    let cases: Vec<(&[u8], Vec<u8>, &str)> = vec![
        (b"program", elf.clone(), "application/x-executable"),
        (b"libsample.so.6", elf, "application/x-sharedlib"),
        (b"page.1", b"plain words\n".to_vec(), "application/x-troff-man"),
        (b"script", b"#!/bin/sh\necho\n".to_vec(), "application/x-shellscript"),
        (b"empty", vec![], "application/x-zerosize"),
        (b"empty.ts", vec![], "text/vnd.trolltech.linguist"),
        (b"strings.ts", b"<?xml version=\"1.0\"?>\n<TS version=\"2.1\"></TS>\n".to_vec(), "text/vnd.trolltech.linguist"),
        (b"video.ts", transport, "text/vnd.trolltech.linguist"),
        (b"function.m", b"function y = f(x)\nend\n".to_vec(), "text/x-matlab"),
        (b"README", b"read me\n".to_vec(), "text/x-readme"),
        (b"Makefile", b"all:\n".to_vec(), "text/x-makefile"),
        (b"PHOTO.JPG", b"\xff\xd8\xff\xe0".to_vec(), "image/jpeg"),
        (b"source.C", b"int main() {}\n".to_vec(), "text/x-c++src"),
        (b"binary", vec![0x00, 0x01, 0x02, 0x03], "application/octet-stream"),
        (b"document", b"%PDF-1.4\n".to_vec(), "application/pdf"),
        (b"notes~", b"backup\n".to_vec(), "application/x-trash"),
        (b"123.vdr", b"recording".to_vec(), "video/mpeg"),
        (b"callgrind.out.1", b"events: Ir\n".to_vec(), "application/x-troff-man"),
        (b"x.anim5", b"zz".to_vec(), "video/x-anim"),
        (b"photo.jpeg.txt", b"hello\n".to_vec(), "text/plain"),
        (b"\xc3\x84RGER.TXT", b"x\n".to_vec(), "text/plain"),
        (b"archive.tar.gz", b"\x1f\x8b".to_vec(), "application/x-compressed-tar"),
    ];
    for (name, data, expected) in cases {
        let path = dir.path().join(OsStr::from_bytes(name));
        write_bytes(&path, &data);
        let got = internal::mime_type_for_file(path.as_os_str().as_bytes());
        assert_eq!(got, expected, "for {:?}", String::from_utf8_lossy(name));
    }
}

#[test]
fn listing_detects_every_type() {
    let _guard = FilesGuard::acquire();
    if !has_mime_database() {
        eprintln!("skipped: no shared-mime-info database");
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for i in 0..400 {
        write_bytes(
            dir.path().join(i.to_string()),
            if i % 2 != 0 { b"%PDF-1.4\n".as_slice() } else { b"#!/bin/sh\n".as_slice() },
        );
    }

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));
    lister.open_url(&local(dir.path()));
    assert!(wait_for(&event_loop, || listed.get() == 1));
    assert_eq!(lister.items().len(), 400);
    for item in lister.items().iter() {
        let n: i32 = item.name().to_str().unwrap().parse().unwrap();
        let expected = if n % 2 != 0 { "application/pdf" } else { "application/x-shellscript" };
        assert_eq!(item.mimetype(), expected);
    }
}

#[test]
fn listed_names_match_their_urls() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let names: &[&[u8]] = &[
        b"a%20b",
        b"100%",
        b"c#d",
        b"e?f",
        b"g h",
        b"[x]",
        b"semi;colon",
        b"back\\slash",
        b"\xc3\xbc",
        b"x\xff",
        b"plus+sign",
    ];
    for &name in names {
        File::create(dir.path().join(OsStr::from_bytes(name))).unwrap();
    }

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));
    lister.open_url(&local(dir.path()));
    assert!(wait_for(&event_loop, || listed.get() == 1));
    assert_eq!(lister.items().len(), names.len());
    for item in lister.items().iter() {
        assert_eq!(item.name(), item.url().file_name());
        assert_eq!(item.local_path().file_name().unwrap(), item.name());
        assert_eq!(Url::new(item.url().to_string()), *item.url());
    }
}

#[test]
fn large_listing_has_every_file_once() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    const COUNT: usize = 20500;
    for i in 0..COUNT {
        File::create(dir.path().join(i.to_string())).unwrap();
    }

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));
    lister.open_url(&local(dir.path()));
    assert!(wait_for_at_most(&event_loop, Duration::from_secs(30), &mut || listed.get() == 1));

    let mut seen = vec![false; COUNT];
    for item in lister.items().iter() {
        let index: usize = item.name().to_str().unwrap().parse().unwrap();
        assert!(!seen[index]);
        seen[index] = true;
        assert_eq!(item.url(), &local(dir.path().join(item.name())));
        assert_eq!(item.local_path(), dir.path().join(item.name()));
    }
    assert!(seen.into_iter().all(|s| s));
}

#[test]
fn listing_keeps_colliding_utf8_lossy_names() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let names: &[&[u8]] = &[b"a\xff", b"a\xfe", b"b"];
    for &name in names {
        File::create(dir.path().join(OsStr::from_bytes(name))).unwrap();
    }

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));
    lister.open_url(&local(dir.path()));
    assert!(wait_for(&event_loop, || listed.get() == 1));
    assert_eq!(lister.items().len(), 3);

    for round in 0..4 {
        let before = listed.get();
        write_empty(dir.path().join(format!("new{round}")));
        assert!(wait_for(&event_loop, || listed.get() > before));
        assert_eq!(lister.items().len(), 4 + round);
    }
}

#[test]
fn watcher_ignores_unrelated_siblings() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let watched = dir.path().join("watched");
    fs::create_dir(&watched).unwrap();

    let watcher = FileWatcher::new();
    let changed = Rc::new(Cell::new(0usize));
    let c = changed.clone();
    let _s1 = watcher.changed.connect(move |_| c.set(c.get() + 1));
    assert!(watcher.watch_path(&watched));

    write_empty(dir.path().join("unrelated"));
    run_for(&event_loop, Duration::from_millis(80));
    assert_eq!(changed.get(), 0);

    write_empty(watched.join("inside"));
    assert!(wait_for(&event_loop, || changed.get() == 1));
}

#[test]
fn watcher_follows_recreated_directory() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let watched = dir.path().join("watched");
    fs::create_dir(&watched).unwrap();

    let watcher = FileWatcher::new();
    let changed = Rc::new(Cell::new(0usize));
    let c = changed.clone();
    let _s1 = watcher.changed.connect(move |_| c.set(c.get() + 1));
    assert!(watcher.watch_path(&watched));

    fs::remove_dir_all(&watched).unwrap();
    fs::create_dir(&watched).unwrap();
    assert!(wait_for(&event_loop, || changed.get() > 0));
    assert!(watcher.watch_path(&watched));

    run_for(&event_loop, Duration::from_millis(80));
    changed.set(0);
    write_empty(watched.join("inside"));
    assert!(wait_for(&event_loop, || changed.get() > 0));
}

#[test]
fn watcher_directory_removal() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a/b");
    fs::create_dir_all(&path).unwrap();
    write_empty(dir.path().join("sibling"));

    let lister = DirectoryLister::new();
    let listed = Rc::new(Cell::new(0usize));
    let failed = Rc::new(Cell::new(0usize));
    let l = listed.clone();
    let _s1 = lister.completed.connect(move |_| l.set(l.get() + 1));
    let f = failed.clone();
    let _s2 = lister.error.connect(move |_| f.set(f.get() + 1));

    lister.open_url(&local(&path));
    assert!(wait_for(&event_loop, || listed.get() == 1));

    fs::remove_dir_all(dir.path().join("a")).unwrap();
    assert!(wait_for(&event_loop, || lister.url() == local(dir.path())));
    assert!(wait_for(&event_loop, || lister.items().len() == 1));
    assert_eq!(lister.items()[0].name(), OsStr::new("sibling"));
    assert_eq!(failed.get(), 0);
}

#[test]
fn missing_directory_reports_once() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing");

    let lister = DirectoryLister::new();
    let failed = Rc::new(Cell::new(0usize));
    let f = failed.clone();
    let _s1 = lister.error.connect(move |_| f.set(f.get() + 1));
    lister.open_url(&local(&path));
    assert!(wait_for(&event_loop, || failed.get() == 1));

    lister.emit_changes();
    run_for(&event_loop, Duration::from_millis(2500));
    assert_eq!(failed.get(), 1);
    assert_eq!(lister.url(), local(&path));
}

#[test]
fn stale_listing_and_destruction() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("a")).unwrap();
    fs::create_dir(dir.path().join("b")).unwrap();
    for i in 0..100 {
        write_empty(dir.path().join("a").join(i.to_string()));
    }
    write_empty(dir.path().join("b/only"));

    let lister = DirectoryLister::new();
    lister.open_url(&local(dir.path().join("a")));
    lister.open_url(&local(dir.path().join("b")));
    assert!(wait_for(&event_loop, || lister.items().len() == 1 && lister.items()[0].name() == OsStr::new("only")));

    let pending = DirectoryLister::new();
    pending.open_url(&local(dir.path().join("a")));
    drop(pending);
}

#[test]
fn asynchronous_tasks_and_paste() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("source"), b"payload");

    let copy_task = paste(&[local(dir.path().join("source"))], false, &local(dir.path().join("target")));
    let copied = Rc::new(Cell::new(0usize));
    let c = copied.clone();
    let _s1 = copy_task.result.connect(move |_| c.set(c.get() + 1));
    assert!(wait_for(&event_loop, || copied.get() == 1));
    assert_eq!(read_str(dir.path().join("target/source")), "payload");
    assert!(dir.path().join("source").exists());

    let move_task = paste(&[local(dir.path().join("source"))], true, &local(dir.path().join("target")));
    let asked = Rc::new(RefCell::new(Vec::<(u32, PathBuf, PathBuf)>::new()));
    let moved = Rc::new(Cell::new(0usize));
    let a = asked.clone();
    let _s2 = move_task
        .conflict_requested
        .connect(move |(id, src, dst)| a.borrow_mut().push((*id, src.clone(), dst.clone())));
    let m = moved.clone();
    let _s3 = move_task.result.connect(move |_| m.set(m.get() + 1));
    assert!(wait_for(&event_loop, || asked.borrow().len() == 1));
    let (id, src, dst) = asked.borrow()[0].clone();
    assert_eq!(src, dir.path().join("source"));
    assert_eq!(dst, dir.path().join("target/source"));
    assert!(move_task.resolve_conflict(id, ConflictPolicy::KeepBoth as i32, false));
    assert!(wait_for(&event_loop, || moved.get() == 1));
    assert!(!dir.path().join("source").exists());
    assert_eq!(read_str(dir.path().join("target/source (1)")), "payload");

    let rename = Task::new(TaskRequest::new(
        Operation::Rename,
        vec![local(dir.path().join("target/source (1)"))],
        local(dir.path().join("renamed")),
        ConflictPolicy::Fail,
    ));
    let renamed = Rc::new(Cell::new(0usize));
    let r = renamed.clone();
    let _s4 = rename.result.connect(move |_| r.set(r.get() + 1));
    rename.start();
    rename.start();
    assert!(wait_for(&event_loop, || renamed.get() == 1));
    assert_eq!(rename.state(), TaskState::Succeeded);

    let remove = Task::new(TaskRequest::new(
        Operation::Delete,
        vec![local(dir.path().join("target"))],
        Url::default(),
        ConflictPolicy::Fail,
    ));
    let removed = Rc::new(Cell::new(0usize));
    let rm = removed.clone();
    let _s5 = remove.result.connect(move |_| rm.set(rm.get() + 1));
    remove.start();
    assert!(wait_for(&event_loop, || removed.get() == 1));
    assert!(!dir.path().join("target").exists());
}

#[test]
fn conflict_resolution_applies_to_all() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("a"), b"new a");
    write_bytes(dir.path().join("b"), b"new b");
    write_bytes(dir.path().join("target/a"), b"old a");
    write_bytes(dir.path().join("target/b"), b"old b");

    let task = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("a")), local(dir.path().join("b"))],
        local(dir.path().join("target")),
        ConflictPolicy::Ask,
    ));
    let conflicts = Rc::new(RefCell::new(Vec::<u32>::new()));
    let finished = Rc::new(Cell::new(0usize));
    let c = conflicts.clone();
    let _s1 = task.conflict_requested.connect(move |(id, _, _)| c.borrow_mut().push(*id));
    let f = finished.clone();
    let _s2 = task.result.connect(move |_| f.set(f.get() + 1));

    task.start();
    assert!(wait_for(&event_loop, || conflicts.borrow().len() == 1));
    let first = conflicts.borrow()[0];
    assert!(task.resolve_conflict(first, ConflictPolicy::Replace as i32, true));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert_eq!(conflicts.borrow().len(), 1);
    assert_eq!(task.state(), TaskState::Succeeded);
    assert_eq!(read_str(dir.path().join("target/a")), "new a");
    assert_eq!(read_str(dir.path().join("target/b")), "new b");
}

#[test]
fn duplicate_conflict_answer_is_refused() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("a"), b"new a");
    write_bytes(dir.path().join("b"), b"new b");
    write_bytes(dir.path().join("target/a"), b"old a");
    write_bytes(dir.path().join("target/b"), b"old b");

    let task = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("a")), local(dir.path().join("b"))],
        local(dir.path().join("target")),
        ConflictPolicy::Ask,
    ));
    let conflicts = Rc::new(RefCell::new(Vec::<(u32, PathBuf)>::new()));
    let finished = Rc::new(Cell::new(0usize));
    let c = conflicts.clone();
    let _s1 = task.conflict_requested.connect(move |(id, src, _)| c.borrow_mut().push((*id, src.clone())));
    let f = finished.clone();
    let _s2 = task.result.connect(move |_| f.set(f.get() + 1));

    task.start();
    assert!(wait_for(&event_loop, || conflicts.borrow().len() == 1));
    let first = conflicts.borrow()[0].0;
    assert!(!task.resolve_conflict(first + 1, ConflictPolicy::Replace as i32, false));
    assert!(task.resolve_conflict(first, ConflictPolicy::Replace as i32, false));

    std::thread::sleep(Duration::from_millis(300));
    assert!(!task.resolve_conflict(first, ConflictPolicy::Replace as i32, false));

    assert!(wait_for(&event_loop, || conflicts.borrow().len() == 2));
    let (second, ref second_src) = conflicts.borrow()[1];
    assert_ne!(second, first);
    assert_eq!(*second_src, dir.path().join("b"));
    assert_eq!(finished.get(), 0);
    assert!(task.resolve_conflict(second, ConflictPolicy::Skip as i32, false));
    assert!(!task.resolve_conflict(second, ConflictPolicy::Replace as i32, false));

    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert_eq!(task.state(), TaskState::Succeeded);
    assert_eq!(read_str(dir.path().join("target/a")), "new a");
    assert_eq!(read_str(dir.path().join("target/b")), "old b");
}

#[test]
fn paste_into_own_folder_duplicates_without_asking() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("source"), b"payload");

    let task = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("source"))],
        local(dir.path()),
        ConflictPolicy::Ask,
    ));
    let conflict = Rc::new(Cell::new(0usize));
    let finished = Rc::new(Cell::new(0usize));
    let c = conflict.clone();
    let _s1 = task.conflict_requested.connect(move |_| c.set(c.get() + 1));
    let f = finished.clone();
    let _s2 = task.result.connect(move |_| f.set(f.get() + 1));

    task.start();
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert_eq!(conflict.get(), 0);
    assert_eq!(task.state(), TaskState::Succeeded);
    assert_eq!(read_str(dir.path().join("source (1)")), "payload");
}

#[test]
fn asynchronous_conflict_and_cancel() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("source"), b"new");
    write_bytes(dir.path().join("target/source"), b"old");

    let req = TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("source"))],
        local(dir.path().join("target")),
        ConflictPolicy::Ask,
    );
    let task = Task::new(req.clone());
    let conflict = Rc::new(RefCell::new(Vec::<u32>::new()));
    let finished = Rc::new(Cell::new(0usize));
    let c = conflict.clone();
    let _s1 = task.conflict_requested.connect(move |(id, _, _)| c.borrow_mut().push(*id));
    let f = finished.clone();
    let _s2 = task.result.connect(move |_| f.set(f.get() + 1));
    task.start();
    assert!(wait_for(&event_loop, || conflict.borrow().len() == 1));
    let id = conflict.borrow()[0];
    assert!(task.resolve_conflict(id, ConflictPolicy::KeepBoth as i32, false));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert_eq!(task.state(), TaskState::Succeeded);
    assert_eq!(read_str(dir.path().join("target/source (1)")), "new");

    let canceled = Task::new(req);
    let waiting = Rc::new(Cell::new(0usize));
    let done = Rc::new(Cell::new(0usize));
    let w = waiting.clone();
    let _s3 = canceled.conflict_requested.connect(move |_| w.set(w.get() + 1));
    let d = done.clone();
    let _s4 = canceled.result.connect(move |_| d.set(d.get() + 1));
    canceled.start();
    assert!(wait_for(&event_loop, || waiting.get() == 1));
    canceled.cancel();
    assert!(wait_for(&event_loop, || done.get() == 1));
    assert_eq!(canceled.state(), TaskState::Canceled);
    assert_eq!(read_str(dir.path().join("target/source")), "old");
}

#[test]
fn administrator_folder_asks_before_the_helper() {
    let _guard = FilesGuard::acquire();
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipped: administrator folder checks require an unprivileged user");
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("Shared");
    fs::create_dir(&shared).unwrap();
    write_bytes(dir.path().join("source"), b"new");
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o555)).unwrap();
    let canonical = fs::canonicalize(&shared).unwrap();
    internal::set_applications_folder(canonical.as_os_str().as_bytes());

    let task = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("source"))],
        local(&shared),
        ConflictPolicy::Ask,
    ));
    let asked = Rc::new(RefCell::new(Vec::<(u32, PathBuf)>::new()));
    let finished = Rc::new(Cell::new(0usize));
    let a = asked.clone();
    let _s1 = task.authorization_requested.connect(move |(id, folder)| a.borrow_mut().push((*id, folder.clone())));
    let f = finished.clone();
    let _s2 = task.result.connect(move |_| f.set(f.get() + 1));
    task.start();
    assert!(wait_for(&event_loop, || asked.borrow().len() == 1));
    let (request, ref folder) = asked.borrow()[0];
    assert_eq!(folder, &canonical);
    assert!(!task.answer_authorization(request + 1, true));
    assert!(!task.resolve_conflict(request, ConflictPolicy::Replace as i32, false));
    assert!(task.answer_authorization(request, false));
    assert!(!task.answer_authorization(request, true));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert_eq!(task.state(), TaskState::Canceled);
    assert!(!shared.join("source").exists());

    let _ = fs::set_permissions(&shared, fs::Permissions::from_mode(0o755));
}

#[test]
fn controller_trash_undo() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    controller.submit(&TaskRequest::new(Operation::Trash, vec![local(dir.path().join("file"))], Url::default(), ConflictPolicy::Fail));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert!(controller.is_undo_available());

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 2));
    assert!(dir.path().join("file").exists());
    assert!(!controller.is_undo_available());
}

#[test]
fn controller_trash_redo() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    controller.submit(&TaskRequest::new(Operation::Trash, vec![local(dir.path().join("file"))], Url::default(), ConflictPolicy::Fail));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert!(!controller.is_redo_available());

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 2));
    assert!(controller.is_redo_available());

    assert!(controller.redo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 3));
    assert!(!dir.path().join("file").exists());
    assert!(!controller.is_redo_available());
    assert!(controller.is_undo_available());

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 4));
    assert!(controller.is_redo_available());
    write_empty(dir.path().join("other"));
    controller.submit(&TaskRequest::new(Operation::Trash, vec![local(dir.path().join("other"))], Url::default(), ConflictPolicy::Fail));
    assert!(wait_for(&event_loop, || finished.get() == 5));
    assert!(!controller.is_redo_available());
}

#[test]
fn controller_copy_undo() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("file"), b"data");
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    controller.submit(&TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("file"))],
        local(dir.path().join("target")),
        ConflictPolicy::Fail,
    ));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 2));
    assert!(!dir.path().join("target/file").exists());
    assert!(dir.path().join("file").exists());
    assert_eq!(LocalFileSystem::enumerate(&Url::new("trash:/"), true).unwrap().len(), 1);

    assert!(controller.redo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 3));
    assert_eq!(read_str(dir.path().join("target/file")), "data");
    assert!(controller.is_undo_available());
    assert!(!controller.is_redo_available());
}

#[test]
fn controller_merge_has_no_undo() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("source/folder")).unwrap();
    fs::create_dir_all(dir.path().join("target/folder")).unwrap();
    write_bytes(dir.path().join("source/folder/new"), b"new");
    write_bytes(dir.path().join("target/folder/old"), b"old");
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    for op in [Operation::Copy, Operation::Move] {
        finished.set(0);
        controller.submit(&TaskRequest::new(
            op,
            vec![local(dir.path().join("source/folder"))],
            local(dir.path().join("target")),
            ConflictPolicy::Replace,
        ));
        assert!(wait_for(&event_loop, || finished.get() > 0));
        assert_eq!(read_str(dir.path().join("target/folder/new")), "new");
        assert_eq!(read_str(dir.path().join("target/folder/old")), "old");
        assert!(!controller.is_undo_available());
    }
}

#[test]
fn controller_move_undo() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("a")).unwrap();
    fs::create_dir(dir.path().join("b")).unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("a/one"), b"one");
    write_bytes(dir.path().join("b/two"), b"two");
    write_bytes(dir.path().join("target/two"), b"old");
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let first_error = Rc::new(RefCell::new(String::from("unset")));
    let f = finished.clone();
    let fe = first_error.clone();
    let _s1 = controller.task_finished.connect(move |task| {
        f.set(f.get() + 1);
        if *fe.borrow() == "unset" {
            *fe.borrow_mut() = task.error_string();
        }
    });

    controller.submit(&TaskRequest::new(
        Operation::Move,
        vec![local(dir.path().join("a/one")), local(dir.path().join("b/two"))],
        local(dir.path().join("target")),
        ConflictPolicy::KeepBoth,
    ));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert_eq!(*first_error.borrow(), "");
    assert_eq!(read_str(dir.path().join("target/two (1)")), "two");

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 2));
    assert_eq!(read_str(dir.path().join("a/one")), "one");
    assert_eq!(read_str(dir.path().join("b/two")), "two");
    assert_eq!(read_str(dir.path().join("target/two")), "old");
    assert!(!dir.path().join("target/two (1)").exists());

    assert!(controller.redo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 3));
    assert_eq!(read_str(dir.path().join("target/one")), "one");
    assert_eq!(read_str(dir.path().join("target/two (1)")), "two");
}

#[test]
fn controller_rename_and_mkdir_undo() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    controller.submit(&TaskRequest::new(
        Operation::Mkdir,
        Vec::new(),
        local(dir.path().join("New Folder")),
        ConflictPolicy::Fail,
    ));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    controller.submit(&TaskRequest::new(
        Operation::Rename,
        vec![local(dir.path().join("New Folder"))],
        local(dir.path().join("Photos")),
        ConflictPolicy::Fail,
    ));
    assert!(wait_for(&event_loop, || finished.get() == 2));

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 3));
    assert!(is_dir(dir.path().join("New Folder")));
    assert!(!dir.path().join("Photos").exists());

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 4));
    assert!(!dir.path().join("New Folder").exists());
    assert!(!controller.is_undo_available());

    assert!(controller.redo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 5));
    assert!(controller.redo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 6));
    assert!(is_dir(dir.path().join("Photos")));
}

#[test]
fn controller_failed_undo_is_dropped() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    controller.submit(&TaskRequest::new(
        Operation::Rename,
        vec![local(dir.path().join("file"))],
        local(dir.path().join("renamed")),
        ConflictPolicy::Fail,
    ));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    fs::remove_file(dir.path().join("renamed")).unwrap();

    let task = controller.undo().unwrap();
    let error = Rc::new(Cell::new(0i32));
    let done = Rc::new(Cell::new(false));
    let e = error.clone();
    let d = done.clone();
    task.when_finished(move |finished_task| {
        e.set(finished_task.error());
        d.set(true);
    });
    assert!(wait_for(&event_loop, || done.get()));
    assert_eq!(error.get(), libc::ENOENT);
    assert!(!controller.is_undo_available());
    assert!(!controller.is_redo_available());
}

#[test]
fn controller_empty_trash_forgets_restores() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));
    write_empty(dir.path().join("other"));
    let controller = TaskController::new();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));

    controller.submit(&TaskRequest::new(Operation::Trash, vec![local(dir.path().join("file"))], Url::default(), ConflictPolicy::Fail));
    assert!(wait_for(&event_loop, || finished.get() == 1));
    controller.submit(&TaskRequest::new(
        Operation::Rename,
        vec![local(dir.path().join("other"))],
        local(dir.path().join("renamed")),
        ConflictPolicy::Fail,
    ));
    assert!(wait_for(&event_loop, || finished.get() == 2));
    controller.submit(&TaskRequest::new(Operation::EmptyTrash, Vec::new(), Url::default(), ConflictPolicy::Fail));
    assert!(wait_for(&event_loop, || finished.get() == 3));

    assert!(controller.undo().is_some());
    assert!(wait_for(&event_loop, || finished.get() == 4));
    assert!(dir.path().join("other").exists());
    assert!(!controller.is_undo_available());
}

#[test]
fn cross_device_move() {
    let _guard = FilesGuard::acquire();
    let Ok(source) = tempfile::tempdir_in(".") else {
        eprintln!("skipped: current directory is not writable");
        return;
    };
    let runtime = PathBuf::from(internal::runtime_directory());
    let Ok(target) = tempfile::tempdir_in(&runtime) else {
        eprintln!("skipped: runtime directory is not writable");
        return;
    };

    use std::os::unix::fs::MetadataExt;
    if fs::metadata(source.path()).unwrap().dev() == fs::metadata(target.path()).unwrap().dev() {
        eprintln!("skipped: runtime directory is on the build tree's filesystem");
        return;
    }

    fs::create_dir_all(source.path().join("tree/sub")).unwrap();
    write_bytes(source.path().join("tree/sub/file"), vec![b'x'; 4 * 1024 * 1024]);
    symlink("sub/file", source.path().join("tree/link")).unwrap();

    let mut ctx = OperationContext::new();
    LocalFileSystem::move_(source.path().join("tree"), target.path().join("tree"), ConflictPolicy::Fail, &mut ctx)
        .unwrap();
    assert!(!source.path().join("tree").exists());
    assert_eq!(file_size(target.path().join("tree/sub/file")), 4 * 1024 * 1024);
    assert!(is_symlink(target.path().join("tree/link")));

    let mut cancel = OperationContext::new();
    let flag = cancel.canceled.clone();
    cancel.progress = Some(Box::new(move |bytes, _| {
        if bytes > 0 {
            flag.store(true, Ordering::SeqCst);
        }
    }));
    assert_eq!(
        LocalFileSystem::move_(target.path().join("tree"), source.path().join("tree"), ConflictPolicy::Fail, &mut cancel)
            .unwrap_err()
            .code,
        libc::ECANCELED
    );
    assert!(target.path().join("tree/sub/file").exists());
    assert!(!source.path().join("tree").exists());
}

#[test]
fn progress_includes_totals_and_current_path() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("source/nested")).unwrap();
    fs::create_dir(dir.path().join("target")).unwrap();
    write_bytes(dir.path().join("source/nested/one"), vec![b'x'; 4 * 1024 * 1024]);
    write_bytes(dir.path().join("two"), vec![b'y'; 2 * 1024 * 1024]);

    let task = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(dir.path().join("source")), local(dir.path().join("two"))],
        local(dir.path().join("target")),
        ConflictPolicy::Fail,
    ));
    let snapshots = Rc::new(RefCell::new(Vec::<TaskProgress>::new()));
    let main_thread = std::thread::current().id();
    let s = snapshots.clone();
    let t = task.clone();
    let _s1 = task.progress_info_changed.connect(move |_| {
        assert_eq!(std::thread::current().id(), main_thread);
        s.borrow_mut().push(t.progress_info());
    });
    let done = Rc::new(Cell::new(0usize));
    let d = done.clone();
    let _s2 = task.result.connect(move |_| d.set(d.get() + 1));

    task.start();
    assert!(wait_for(&event_loop, || done.get() == 1));
    assert_eq!(task.state(), TaskState::Succeeded);
    let snapshots = snapshots.borrow();
    assert!(!snapshots.is_empty());
    assert!(snapshots[0].preparing);
    assert!(!snapshots[0].current_path.as_os_str().is_empty());

    let last = task.progress_info();
    assert!(!last.preparing);
    assert!(last.totals_known);
    assert_eq!(last.total_bytes, 6 * 1024 * 1024);
    assert_eq!(last.processed_bytes, last.total_bytes);
    assert_eq!(last.total_items, 4);
    assert_eq!(last.processed_items, last.total_items);

    let mut previous = 0;
    for snap in snapshots.iter() {
        if snap.preparing {
            continue;
        }
        assert!(snap.processed_bytes >= previous);
        assert!(snap.processed_bytes <= snap.total_bytes);
        previous = snap.processed_bytes;
    }
    assert_eq!(task.operation_name(), "copy");
    assert_eq!(task.destination_name(), "target");
}

#[test]
fn copy_that_cannot_fit_fails_before_writing() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let runtime = PathBuf::from(internal::runtime_directory());
    let Ok(target) = tempfile::tempdir_in(&runtime) else {
        eprintln!("skipped: runtime directory is not writable");
        return;
    };

    let c_target = CString::new(target.path().as_os_str().as_bytes()).unwrap();
    let mut fs_info: libc::statvfs = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::statvfs(c_target.as_ptr(), &mut fs_info) }, 0);
    let available = fs_info.f_bavail as i64 * fs_info.f_frsize as i64;
    if available > (8i64 << 30) {
        eprintln!("skipped: runtime directory has too much free space to fill");
        return;
    }

    let Ok(source) = tempfile::tempdir_in(".") else {
        eprintln!("skipped: current directory is not writable");
        return;
    };
    let length = available + 64 * 1024 * 1024;
    let full = source.path().join("full");
    let c_full = CString::new(full.as_os_str().as_bytes()).unwrap();
    let fd = unsafe { libc::open(c_full.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_CLOEXEC, 0o600) };
    assert!(fd >= 0);
    let allocated = unsafe { libc::posix_fallocate(fd, 0, length) };
    unsafe { libc::close(fd) };
    if allocated != 0 {
        eprintln!("skipped: build tree has no room for a source larger than target");
        return;
    }

    let copy = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(fs::canonicalize(&full).unwrap())],
        local(target.path()),
        ConflictPolicy::Fail,
    ));
    let failed = Rc::new(Cell::new(0usize));
    let f = failed.clone();
    let _s1 = copy.result.connect(move |_| f.set(f.get() + 1));
    copy.start();
    assert!(wait_for_at_most(&event_loop, Duration::from_secs(30), &mut || failed.get() == 1));
    assert_eq!(copy.error(), libc::ENOSPC);
    assert!(entries(target.path()).is_empty());

    let sparse = source.path().join("sparse");
    {
        let file = File::create(&sparse).unwrap();
        file.set_len(length as u64).unwrap();
        use std::os::unix::fs::FileExt;
        file.write_all_at(b"tail", (length - 4) as u64).unwrap();
    }
    let fits = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![local(fs::canonicalize(&sparse).unwrap())],
        local(target.path()),
        ConflictPolicy::Fail,
    ));
    let done = Rc::new(Cell::new(0usize));
    let d = done.clone();
    let _s2 = fits.result.connect(move |_| d.set(d.get() + 1));
    fits.start();
    assert!(wait_for_at_most(&event_loop, Duration::from_secs(30), &mut || done.get() == 1));
    assert_eq!(fits.state(), TaskState::Succeeded);
    assert_eq!(file_size(target.path().join("sparse")), length as u64);
}

#[test]
fn preparation_shares_cancellation() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("nested")).unwrap();
    write_empty(dir.path().join("nested/file"));

    let task = OperationContext::new();
    let mut scan = OperationContext::new();
    let flag = task.canceled.clone();
    scan.cancel_flag = Some(task.canceled.clone());
    scan.current_item = Some(Box::new(move |_| {
        flag.store(true, Ordering::SeqCst);
    }));

    assert_eq!(FileEnumerator::size(dir.path(), &mut scan).unwrap_err().code, libc::ECANCELED);
    assert!(dir.path().join("nested/file").exists());
}

#[test]
fn task_destruction_while_waiting() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("source"));
    write_empty(dir.path().join("target"));

    let task = Task::new(TaskRequest::new(
        Operation::Rename,
        vec![local(dir.path().join("source"))],
        local(dir.path().join("target")),
        ConflictPolicy::Ask,
    ));
    let conflict = Rc::new(Cell::new(0usize));
    let c = conflict.clone();
    let _s1 = task.conflict_requested.connect(move |_| c.set(c.get() + 1));
    task.start();
    assert!(wait_for(&event_loop, || conflict.get() == 1));

    drop(_s1);
    drop(task);
    assert!(dir.path().join("source").exists());
}

#[test]
fn asynchronous_errors_and_mkdir() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();

    let mkdir_task = Task::new(TaskRequest::new(
        Operation::Mkdir,
        Vec::new(),
        local(dir.path().join("folder")),
        ConflictPolicy::Fail,
    ));
    let made = Rc::new(Cell::new(0usize));
    let m = made.clone();
    let _s1 = mkdir_task.result.connect(move |_| m.set(m.get() + 1));
    mkdir_task.start();
    assert!(wait_for(&event_loop, || made.get() == 1));
    assert_eq!(mkdir_task.state(), TaskState::Succeeded);

    let unsupported = Task::new(TaskRequest::new(
        Operation::Copy,
        vec![Url::new("https://example.invalid/file")],
        local(dir.path()),
        ConflictPolicy::Fail,
    ));
    let failed = Rc::new(Cell::new(0usize));
    let f = failed.clone();
    let _s2 = unsupported.result.connect(move |_| f.set(f.get() + 1));
    unsupported.start();
    assert!(wait_for(&event_loop, || failed.get() == 1));
    assert_eq!(unsupported.error(), libc::ENOTSUP);

    let canceled = Task::new(TaskRequest::new(
        Operation::Mkdir,
        Vec::new(),
        local(dir.path().join("canceled")),
        ConflictPolicy::Fail,
    ));
    let done = Rc::new(Cell::new(0usize));
    let d = done.clone();
    let _s3 = canceled.result.connect(move |_| d.set(d.get() + 1));
    canceled.cancel();
    canceled.start();
    assert!(wait_for(&event_loop, || done.get() == 1));
    assert_eq!(canceled.state(), TaskState::Canceled);
    assert!(!dir.path().join("canceled").exists());
}

#[test]
fn link_drop() {
    let _guard = FilesGuard::acquire();
    let event_loop = EventLoop::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_empty(dir.path().join("file"));
    fs::create_dir(dir.path().join("target")).unwrap();

    let controller = TaskController::instance();
    let finished = Rc::new(Cell::new(0usize));
    let f = finished.clone();
    let _s1 = controller.task_finished.connect(move |_| f.set(f.get() + 1));
    drop_urls(&[local(dir.path().join("file"))], &local(dir.path().join("target")), DropAction::Link);
    assert!(wait_for(&event_loop, || finished.get() == 1));
    assert!(is_symlink(dir.path().join("target/file")));
    assert!(dir.path().join("file").exists());
}

#[test]
fn link_does_not_replace_what_it_points_to() {
    let _guard = FilesGuard::acquire();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("real")).unwrap();
    write_bytes(dir.path().join("real/file"), b"data");
    symlink("real", dir.path().join("alias")).unwrap();

    let mut ctx = OperationContext::new();
    assert_eq!(
        LocalFileSystem::link(
            dir.path().join("real/file"),
            dir.path().join("alias/file"),
            ConflictPolicy::Replace,
            &mut ctx
        )
        .unwrap_err()
        .code,
        libc::EINVAL
    );
    assert!(!is_symlink(dir.path().join("real/file")));
    assert_eq!(read_str(dir.path().join("real/file")), "data");
    for name in entries(dir.path().join("real")) {
        assert!(!name.starts_with(".danphe-"), "leftover {name}");
    }
}

#[test]
fn type_descriptions_and_icons() {
    let _guard = FilesGuard::acquire();
    if !has_mime_database() {
        eprintln!("skipped: no shared-mime-info database");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    write_bytes(dir.path().join("notes.txt"), b"words\n");
    fs::create_dir(dir.path().join("folder")).unwrap();

    let mut text = FileItem::new(&local(dir.path().join("notes.txt")));
    text.prepare_metadata();
    assert_eq!(text.mimetype(), "text/plain");
    assert!(!text.type_description().is_empty());
    if Locale::system().language() == "en" {
        assert_eq!(text.type_description(), "Plain text document");
        assert_eq!(mime::description("inode/directory"), "Folder");
        assert_eq!(mime::description("application/x-compressed-tar"), "Tar archive (gzip-compressed)");
    }
    assert_eq!(text.icon_name(), "text-plain");

    let mut folder = FileItem::new(&local(dir.path().join("folder")));
    folder.prepare_metadata();
    assert_eq!(folder.mimetype(), "inode/directory");
    assert_eq!(folder.icon_name(), "folder");

    let mut home = FileItem::new(&local(danphe_base::paths::home()));
    home.prepare_metadata();
    assert_eq!(home.icon_name(), "folder-home");

    assert_eq!(mime::canonical_name("application/x-pdf"), "application/pdf");
    assert!(mime::inherits("application/x-shellscript", "text/plain"));
    assert_eq!(mime::type_for_file(dir.path().join("folder")), "inode/directory");
}
