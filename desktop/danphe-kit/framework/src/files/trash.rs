// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Moving items to the trash, putting them back and emptying it, as the
//! freedesktop.org trash specification lays the trash out.

use std::ffi::CStr;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

use super::error::{Error, Result, errno};
use super::file_system_url::{FileSystemUrl, local_path_of};
use super::local_file_system::{LocalFileSystem, erase_at, move_, remove};
use super::operation_context::{ConflictPolicy, OperationContext};
use super::packaged_applications::{self as applications, Application};
use super::path_utils::{
    absolute_file_path, absolute_path_of, c_path, canonical_path, clean_path, concat, lstat, make_path, os, stat,
};
use super::posix::{Fd, check, children, is_dir, native, open};
use super::trash_directory::{
    TrashDirectory, home_trash, home_trash_root, prepare_volume_trash, read_trash_file, read_trash_info,
    trash_directories, trash_directory, volume_takes_trash, volume_trash,
};
use super::url::{Url, percent_decoded};
use crate::i18n::tr;

fn ensure_home_trash() -> Result<()> {
    let root = home_trash_root();
    // SAFETY: a plain system call.
    let uid = unsafe { libc::getuid() };
    for path in [root.clone(), concat(&root, b"/files"), concat(&root, b"/info")] {
        if !make_path(&path) {
            return Err(Error::new(libc::EACCES, os(path)));
        }
        let c = native(&path)?;
        let Some(st) = lstat(c.as_bytes()) else { return Err(Error::last(os(path))) };
        if !is_dir(&st) || st.st_uid != uid {
            return Err(Error::new(libc::EACCES, os(path)));
        }
        // SAFETY: a terminated path.
        check(unsafe { libc::chmod(c.as_ptr(), 0o700) } as i64, &path)?;
    }
    Ok(())
}

// The home trash may not exist yet; the nearest folder that does stands in
// for it.
fn home_trash_device() -> Result<u64> {
    let mut path = home_trash_root();
    loop {
        native(&path)?;
        if let Some(st) = stat(&path) {
            return Ok(st.st_dev);
        }
        let parent = absolute_path_of(&path);
        if parent == path {
            return Err(Error::last(os(path)));
        }
        path = parent;
    }
}

// The mount point of the filesystem `path` is on, `path` being canonical.
fn mount_point_of(mut path: Vec<u8>) -> Result<Vec<u8>> {
    while path != b"/" {
        let c = native(&path)?;
        let root = super::file_item::statx(libc::AT_FDCWD, &c, libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT, 0)
            .and_then(|stx| super::file_item::is_mount_root(&stx));
        match root {
            Some(true) => return Ok(path),
            Some(false) => {}
            None => {
                // Kernels before 5.8 do not say; the device changes at a mount.
                if let (Some(st), Some(parent)) = (stat(&path), stat(&absolute_path_of(&path))) {
                    if st.st_dev != parent.st_dev {
                        return Ok(path);
                    }
                }
            }
        }
        path = absolute_path_of(&path);
    }
    Ok(path)
}

// Files on the home trash's filesystem go there. Others go to their own
// volume's trash, so trashing frees no space but costs no copy; only a
// volume that cannot take a trash (remote, read-only, no permission) sends
// them home.
fn trash_for(source: &[u8]) -> Result<TrashDirectory> {
    let parent = canonical_path(&absolute_path_of(source));
    let home = home_trash_device()?;
    if !parent.is_empty() && native(&parent).is_ok() && stat(&parent).is_some_and(|st| st.st_dev != home) {
        let topdir = mount_point_of(parent)?;
        if volume_takes_trash(&topdir) && native(&topdir).is_ok() && stat(&topdir).is_some_and(|st| st.st_dev != home) {
            for shared in [true, false] {
                let trash = volume_trash(&topdir, shared);
                if prepare_volume_trash(&trash) {
                    return Ok(trash);
                }
            }
        }
    }
    ensure_home_trash()?;
    Ok(home_trash())
}

fn is_inside(path: &[u8], directory: &[u8]) -> bool {
    let clean = clean_path(path);
    clean == directory || clean.starts_with(&concat(directory, b"/"))
}

fn exists_or_links(path: &[u8]) -> bool {
    lstat(path).is_some()
}

// The trash's lock, held while it changes.
struct TrashLock {
    _fd: Fd,
}

impl TrashLock {
    fn new(trash: &TrashDirectory, ctx: &OperationContext) -> Result<TrashLock> {
        let c = native(&concat(&trash.path, b"/.lock"))?;
        let fd = open(&c, libc::O_CREAT | libc::O_RDWR | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600);
        check(fd.value() as i64, &trash.path)?;
        // SAFETY: our descriptor.
        while unsafe { libc::flock(fd.value(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
            let code = errno();
            if code != libc::EWOULDBLOCK && code != libc::EINTR {
                return Err(Error::new(code, os(trash.path.clone())));
            }
            ctx.checkpoint(b"")?;
            std::thread::sleep(Duration::from_millis(25));
        }
        ctx.checkpoint(b"")?;
        Ok(TrashLock { _fd: fd })
    }
}

// The trash of an item at the top of one, and its name there.
fn trashed_item(url: &Url) -> Result<(TrashDirectory, Vec<u8>)> {
    FileSystemUrl::new(url.clone())?;
    let (trash, name) = trash_directory(url)?;
    if name.is_empty() || name.contains(&b'/') {
        return Err(Error::new(libc::EINVAL, url.to_string()));
    }
    Ok((trash, name))
}

fn info_path(trash: &TrashDirectory, name: &[u8]) -> Vec<u8> {
    let mut path = concat(&trash.path, b"/info/");
    path.extend_from_slice(name);
    path.extend_from_slice(b".trashinfo");
    path
}

// The trash specification's cache of trashed folders' sizes, which other
// implementations write: a line of size, info file time and encoded name
// each.
fn directory_sizes_path(trash: &TrashDirectory) -> Vec<u8> {
    concat(&trash.path, b"/directorysizes")
}

// A size cached for an item no longer in the trash would be read for the
// next item of that name.
fn forget_directory_size(trash: &TrashDirectory, name: &[u8]) {
    let path = directory_sizes_path(trash);
    let Some(contents) = read_trash_file(&path) else { return };
    let mut kept = Vec::new();
    let mut forgotten = false;
    for line in contents.split(|&c| c == b'\n') {
        let size = line.iter().position(|&c| c == b' ');
        let time = size.and_then(|size| line[size + 1..].iter().position(|&c| c == b' ').map(|p| p + size + 1));
        if let Some(time) = time {
            if percent_decoded(&line[time + 1..]) == name {
                forgotten = true;
                continue;
            }
        }
        if !line.is_empty() {
            kept.extend_from_slice(line);
            kept.push(b'\n');
        }
    }
    if forgotten {
        let _ = danphe_base::file::write_atomically(os(path), kept);
    }
}

fn unlink(path: &[u8]) -> i32 {
    let c = c_path(path);
    // SAFETY: a terminated path.
    unsafe { libc::unlink(c.as_ptr()) }
}

// Removes a path, but a missing one is no failure.
fn unlink_existing(path: &[u8]) -> Result<()> {
    let c = native(path)?;
    // SAFETY: a terminated path.
    if unsafe { libc::unlink(c.as_ptr()) } < 0 && errno() != libc::ENOENT {
        return Err(Error::last(os(path.to_vec())));
    }
    Ok(())
}

// Removes an item of the local file system or of a trash; an item at the
// top of a trash takes its info file along.
pub(crate) fn remove_url(url: &Url, ctx: &mut OperationContext) -> Result<()> {
    let path = local_path_of(url)?;
    if url.is_local_file() {
        return remove(&path, ctx);
    }
    let (trash, inside) = trash_directory(url)?;
    if inside.is_empty() {
        return Err(Error::new(libc::EINVAL, url.to_string()));
    }
    if trash.topdir.is_empty() {
        ensure_home_trash()?;
    }
    let _lock = TrashLock::new(&trash, ctx)?;
    // A trashed application's icon goes with its record.
    let icon = if trash.topdir.is_empty() && !inside.contains(&b'/') { applications::cached_icon(&path) } else { String::new() };
    remove(&path, ctx)?;
    if !icon.is_empty() {
        unlink(icon.as_bytes());
    }
    if !inside.contains(&b'/') {
        unlink_existing(&info_path(&trash, &inside))?;
        forget_directory_size(&trash, &inside);
    }
    Ok(())
}

// Drops the last character, never part of one.
fn chop_character(text: &mut Vec<u8>) {
    while text.last().is_some_and(|&c| c & 0xC0 == 0x80) {
        text.pop();
    }
    text.pop();
}

fn uuid_hex() -> String {
    danphe_base::uuid::Uuid::generate().simple()
}

// Takes a free name in the trash, stem and then stem-<id>, each followed by
// the extension: its info file is made, empty and open for writing.
fn reserve_name(trash: &TrashDirectory, mut stem: Vec<u8>, extension: &[u8]) -> Result<(Fd, Vec<u8>, Vec<u8>)> {
    while stem.len() > 180 {
        chop_character(&mut stem);
    }
    let mut i = 0;
    loop {
        let mut name = stem.clone();
        if i > 0 {
            name.push(b'-');
            name.extend_from_slice(uuid_hex().as_bytes());
        }
        name.extend_from_slice(extension);
        i += 1;
        let mut file = concat(&trash.path, b"/files/");
        file.extend_from_slice(&name);
        if exists_or_links(&file) {
            continue;
        }
        let info = info_path(trash, &name);
        let c = native(&info)?;
        let fd = open(&c, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600);
        if fd.value() >= 0 {
            return Ok((fd, name, info));
        }
        if errno() != libc::EEXIST {
            return Err(Error::last(os(info)));
        }
    }
}

fn write_all(fd: &Fd, contents: &[u8], path: &[u8]) -> Result<()> {
    super::error::set_errno(0);
    // SAFETY: our descriptor and buffer.
    let written = unsafe { libc::write(fd.value(), contents.as_ptr().cast(), contents.len()) };
    if written != contents.len() as isize {
        let code = errno();
        return Err(Error::new(if code != 0 { code } else { libc::EIO }, os(path.to_vec())));
    }
    // SAFETY: our descriptor.
    check(unsafe { libc::fsync(fd.value()) } as i64, path)
}

// The local time now, as an info file writes it.
pub(crate) fn deletion_date() -> String {
    // SAFETY: plain C library calls with buffers of our own.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut local: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut local);
        let mut date = [0 as libc::c_char; 32];
        let length = libc::strftime(date.as_mut_ptr(), date.len(), c"%Y-%m-%dT%H:%M:%S".as_ptr(), &local);
        String::from_utf8_lossy(&CStr::from_ptr(date.as_ptr()).to_bytes()[..length]).into_owned()
    }
}

// Fills an info file reserve_name made: where the item was, and when it went.
fn write_info(file: &Fd, info: &[u8], original: &[u8]) -> Result<()> {
    let content = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        danphe_base::url::percent_encoded(original, "/"),
        deletion_date()
    );
    write_all(file, content.as_bytes(), info)
}

fn trash_url(trash: &TrashDirectory, name: &[u8]) -> Url {
    let mut result = Url::new("trash:/");
    let mut path = format!("/{}/", trash.id).into_bytes();
    path.extend_from_slice(name);
    result.set_path(os(path));
    result
}

// An application of the Applications folder goes with its package: the
// package is removed, and the home trash keeps a record of the application
// to put it back by.
fn trash_application(application: &Application, ctx: &mut OperationContext) -> Result<Url> {
    let record = applications::remove(application, ctx)?;
    // The package is gone, so the record is written whatever becomes of the
    // operation.
    let recording = OperationContext::new();
    ensure_home_trash()?;
    let trash = home_trash();
    let _lock = TrashLock::new(&trash, &recording)?;
    let (info_file, name, info) = reserve_name(&trash, application.id.as_bytes().to_vec(), b".desktop")?;
    let mut file = concat(&trash.path, b"/files/");
    file.extend_from_slice(&name);
    let mut created = false;
    let written = (|| -> Result<()> {
        write_info(&info_file, &info, application.link.as_os_str().as_bytes())?;
        let c = native(&file)?;
        let output = open(&c, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o600);
        check(output.value() as i64, &file)?;
        created = true;
        write_all(&output, record.as_bytes(), &file)
    })();
    if let Err(error) = written {
        if created {
            unlink(&file);
        }
        unlink(&info);
        return Err(error);
    }
    Ok(trash_url(&trash, &name))
}

pub(crate) fn trash(url: &Url, ctx: &mut OperationContext) -> Result<Url> {
    if !url.is_local_file() {
        return Err(Error::new(libc::EINVAL, url.to_string()));
    }
    let source = local_path_of(url)?;
    if is_inside(&source, &home_trash_root()) {
        return Err(Error::new(libc::EINVAL, os(source)));
    }
    if let Some(application) = applications::find(os(source.clone())) {
        return trash_application(&application, ctx);
    }

    // Neither trash of a volume takes the other, or itself.
    let trash = trash_for(&source)?;
    let file_name = url.file_name().as_bytes();
    let canonical = concat(&concat(&canonical_path(&absolute_path_of(&source)), b"/"), file_name);
    if !trash.topdir.is_empty()
        && (is_inside(&canonical, &volume_trash(&trash.topdir, true).path)
            || is_inside(&canonical, &volume_trash(&trash.topdir, false).path))
    {
        return Err(Error::new(libc::EINVAL, os(source)));
    }

    let _lock = TrashLock::new(&trash, ctx)?;
    let (info_file, name, info) = reserve_name(&trash, file_name.to_vec(), b"")?;

    // A volume's trash records paths from its mount point, which can differ
    // next time.
    let original = if trash.topdir.is_empty() {
        absolute_file_path(&source)
    } else {
        let top = clean_path(&trash.topdir);
        if top == b"/" {
            canonical[1..].to_vec()
        } else if canonical.starts_with(&concat(&top, b"/")) {
            canonical[top.len() + 1..].to_vec()
        } else {
            canonical.clone()
        }
    };

    let mut target = concat(&trash.path, b"/files/");
    target.extend_from_slice(&name);
    let moved = write_info(&info_file, &info, &original).and_then(|()| move_(&source, &target, ConflictPolicy::Fail, ctx));
    if let Err(error) = moved {
        if !exists_or_links(&target) {
            unlink(&info);
        }
        return Err(error);
    }
    Ok(trash_url(&trash, &name))
}

// A link on a volume can lead anywhere: the folder an item goes back to, as
// far as it exists, resolves inside the volume.
fn stays_on_volume(trash: &TrashDirectory, mut folder: Vec<u8>) -> bool {
    while folder != b"/" && native(&folder).is_ok() && lstat(&folder).is_none() && errno() == libc::ENOENT {
        folder = absolute_path_of(&folder);
    }
    let real = canonical_path(&folder);
    let top = canonical_path(&trash.topdir);
    !real.is_empty() && !top.is_empty() && (top == b"/" || is_inside(&real, &top))
}

// An application's record puts its package back. That may wait for a
// download and an administrator's password, so the trash is not locked
// meanwhile. The system links the application into its folder again as it
// installs it.
fn restore_application(trash: &TrashDirectory, name: &[u8], ctx: &mut OperationContext) -> Result<Option<Url>> {
    let mut record = concat(&trash.path, b"/files/");
    record.extend_from_slice(name);
    if !trash.topdir.is_empty() {
        return Ok(None);
    }
    let Some(details) = read_trash_info(trash, name) else { return Ok(None) };
    let Some(package) = applications::recorded_package(&record, &details.path) else { return Ok(None) };

    applications::reinstall(&package, &record, ctx)?;

    // Installed, so the record goes whatever becomes of the operation.
    let cleanup = OperationContext::new();
    let _lock = TrashLock::new(trash, &cleanup)?;
    let icon = applications::cached_icon(&record);
    unlink_existing(&record)?;
    if !icon.is_empty() {
        unlink(icon.as_bytes());
    }
    unlink_existing(&info_path(trash, name))?;
    forget_directory_size(trash, name);
    Ok(Some(if exists_or_links(&details.path) { Url::from_local_file(os(details.path)) } else { Url::default() }))
}

pub(crate) fn restore(url: &Url, policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Url> {
    let (trash, name) = trashed_item(url)?;
    if trash.topdir.is_empty() {
        ensure_home_trash()?;
    }
    if let Some(application) = restore_application(&trash, &name, ctx)? {
        return Ok(application);
    }

    let _lock = TrashLock::new(&trash, ctx)?;
    let info = info_path(&trash, &name);
    let Some(details) = read_trash_info(&trash, &name) else {
        return Err(Error::new(if exists_or_links(&info) { libc::EACCES } else { libc::ENOENT }, os(info)));
    };
    if details.path.is_empty() {
        return Err(Error::with_message(libc::EINVAL, os(name), tr("The original location is not known")));
    }

    // A folder deleted since the item was trashed is made again.
    let parent = absolute_path_of(&details.path);
    if !trash.topdir.is_empty() && !stays_on_volume(&trash, parent.clone()) {
        return Err(Error::with_message(
            libc::EXDEV,
            os(name),
            tr("The original location is outside the volume it was deleted on"),
        ));
    }
    super::error::set_errno(0);
    if !make_path(&parent) {
        let code = errno();
        return Err(Error::new(if code != 0 { code } else { libc::EIO }, os(parent)));
    }

    let result = move_(&local_path_of(url)?, &details.path, policy, ctx)?;
    if result.is_empty() {
        return Ok(Url::default());
    }
    let c = native(&info)?;
    // SAFETY: a terminated path.
    check(unsafe { libc::unlink(c.as_ptr()) } as i64, &info)?;
    forget_directory_size(&trash, &name);
    Ok(Url::from_local_file(os(result)))
}

// Empties one trash, each item before its info file, so a cancelled run
// leaves no item without one.
fn empty(trash: &TrashDirectory, ctx: &mut OperationContext) -> Result<()> {
    if trash.topdir.is_empty() {
        ensure_home_trash()?;
    } else if !stat(&trash.path).is_some_and(|st| is_dir(&st)) {
        return Ok(());
    }
    let _lock = TrashLock::new(trash, ctx)?;

    let open_folder = |directory: &[u8]| -> Result<Option<Fd>> {
        let c = native(directory)?;
        let fd = open(&c, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
        if fd.value() < 0 && errno() == libc::ENOENT {
            return Ok(None);
        }
        check(fd.value() as i64, directory)?;
        Ok(Some(fd))
    };

    let files = concat(&trash.path, b"/files");
    if let Some(fd) = open_folder(&files)? {
        children(fd.value(), &files, |name, path| {
            // A trashed application's icon goes with its record.
            let icon = if trash.topdir.is_empty() { applications::cached_icon(path) } else { String::new() };
            erase_at(fd.value(), name, path, ctx, false)?;
            if !icon.is_empty() {
                unlink(icon.as_bytes());
            }
            unlink_existing(&info_path(trash, name.to_bytes()))
        })?;
    }

    let infos = concat(&trash.path, b"/info");
    if let Some(fd) = open_folder(&infos)? {
        children(fd.value(), &infos, |name, path| {
            if name.to_bytes().ends_with(b".trashinfo") {
                erase_at(fd.value(), name, path, ctx, false)?;
            }
            Ok(())
        })?;
    }

    unlink_existing(&directory_sizes_path(trash))
}

// A volume that fails to empty, being read-only say, does not keep the
// others full.
pub(crate) fn empty_trash(ctx: &mut OperationContext) -> Result<()> {
    let mut failure: Option<Error> = None;
    for trash in trash_directories() {
        if let Err(error) = empty(&trash, ctx) {
            if error.code == libc::ECANCELED {
                return Err(error);
            }
            failure.get_or_insert(error);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

impl LocalFileSystem {
    /// Removes an item of the local file system, or of a trash with its
    /// info file.
    pub fn remove_url(url: &Url, ctx: &mut OperationContext) -> Result<()> {
        remove_url(url, ctx)
    }

    /// Moves a local item to the trash of its volume, or the home trash;
    /// its URL there.
    pub fn trash(url: &Url, ctx: &mut OperationContext) -> Result<Url> {
        trash(url, ctx)
    }

    /// Puts an item at the top of a trash back where it was; its URL there,
    /// empty when skipped.
    pub fn restore(url: &Url, policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Url> {
        restore(url, policy, ctx)
    }

    pub fn empty_trash(ctx: &mut OperationContext) -> Result<()> {
        empty_trash(ctx)
    }
}
