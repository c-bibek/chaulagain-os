// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The operations themselves, blocking, on the calling thread. Copies and
//! moves stage their output under a hidden name and leave nothing behind
//! when they fail or are cancelled.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::applications_folder;
use super::error::{Error, Result, errno, set_errno};
use super::file_enumerator::FileEnumerator;
use super::file_item::{FileItemList, is_mount_root as statx_mount_root, statx};
use super::operation_context::{ConflictPolicy, OperationContext};
use super::path_utils::{absolute_path_of, canonical_path, clean_path, concat, file_name_of, joined, lstat, os, stat};
use super::posix::{Fd, Parent, check, children, fstat, fstatat, is_dir, is_lnk, is_reg, native, openat};
use super::url::Url;

pub(crate) const RENAME_NOREPLACE: u32 = 1;
pub(crate) const RENAME_EXCHANGE: u32 = 2;
// _IOW(0x94, 9, int)
pub(crate) const FICLONE: u64 = 0x4004_9409;

fn bytes_of(path: &impl AsRef<OsStr>) -> &[u8] {
    path.as_ref().as_bytes()
}

fn error_on(path: &[u8]) -> Error {
    Error::last(os(path.to_vec()))
}

// A mount is a different filesystem, or a bind of one; erasing through it
// would empty it.
fn is_mount_root(parent: i32, name: &CStr, st: &libc::stat) -> bool {
    if let Some(stx) = statx(parent, name, libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT, 0) {
        if let Some(root) = statx_mount_root(&stx) {
            return root;
        }
    }
    fstat(parent).is_some_and(|parent| parent.st_dev != st.st_dev)
}

/// Removes the item `name` of the open folder `parent`, a folder with
/// everything in it; `cleanup` makes folders writable first.
pub(crate) fn erase_at(parent: i32, name: &CStr, path: &[u8], ctx: &mut OperationContext, cleanup: bool) -> Result<()> {
    ctx.checkpoint(path)?;
    let Some(st) = fstatat(parent, name, libc::AT_SYMLINK_NOFOLLOW) else {
        if errno() == libc::ENOENT {
            return Ok(());
        }
        return Err(error_on(path));
    };
    if is_dir(&st) {
        if is_mount_root(parent, name, &st) {
            return Err(Error::new(libc::EBUSY, os(path.to_vec())));
        }
        let fd = openat(parent, name, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
        check(fd.value() as i64, path)?;
        if cleanup {
            // SAFETY: our descriptor.
            check(unsafe { libc::fchmod(fd.value(), 0o700) } as i64, path)?;
        }
        children(fd.value(), path, |child, child_path| erase_at(fd.value(), child, child_path, ctx, cleanup))?;
    }
    ctx.checkpoint(path)?;
    let flags = if is_dir(&st) { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: a descriptor and a terminated name.
    check(unsafe { libc::unlinkat(parent, name.as_ptr(), flags) } as i64, path)?;
    ctx.files += 1;
    ctx.advance(0);
    Ok(())
}

// Copies drive their own writeback so the page cache holds a bounded amount
// of unwritten data: progress follows the disk, and a slow drive can be
// ejected soon after the copy ends.
const WRITEBACK_CHUNK: i64 = 8 * 1024 * 1024;
const WRITEBACK_LIMIT: i64 = 32 * 1024 * 1024;
const WRITEBACK_FILES: usize = 256;

struct Range {
    fd: i32,
    offset: i64,
    length: i64,
    bytes: i64,
}

#[derive(Default)]
struct Writeback {
    ranges: VecDeque<Range>,
    pending: i64,
}

impl Drop for Writeback {
    fn drop(&mut self) {
        for range in &self.ranges {
            // SAFETY: descriptors this owns.
            unsafe { libc::close(range.fd) };
        }
    }
}

impl Writeback {
    // Starts writing the range back at once and waits only for the oldest
    // ranges, across files, so the drive always has work queued and nothing
    // forces a journal commit or cache flush.
    fn push(&mut self, fd: i32, offset: i64, length: i64, bytes: i64) {
        // SAFETY: plain system calls on descriptors of ours.
        let owned = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
        if owned < 0 {
            return;
        }
        unsafe { libc::sync_file_range(owned, offset, length, libc::SYNC_FILE_RANGE_WRITE) };
        self.ranges.push_back(Range { fd: owned, offset, length, bytes });
        self.pending += bytes;
        while self.pending > WRITEBACK_LIMIT || self.ranges.len() > WRITEBACK_FILES {
            let Some(range) = self.ranges.pop_front() else { break };
            // SAFETY: as above.
            unsafe {
                libc::sync_file_range(
                    range.fd,
                    range.offset,
                    range.length,
                    libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER,
                );
                libc::posix_fadvise(range.fd, range.offset, range.length, libc::POSIX_FADV_DONTNEED);
                libc::close(range.fd);
            }
            self.pending -= range.bytes;
        }
    }
}

fn set_times(fd: i32, st: &libc::stat, path: &[u8]) -> Result<()> {
    let times = [
        libc::timespec { tv_sec: st.st_atime, tv_nsec: st.st_atime_nsec },
        libc::timespec { tv_sec: st.st_mtime, tv_nsec: st.st_mtime_nsec },
    ];
    // SAFETY: our descriptor and two times.
    check(unsafe { libc::futimens(fd, times.as_ptr()) } as i64, path)
}

#[allow(clippy::too_many_arguments)]
fn copy_at(
    source_parent: i32,
    source: &CStr,
    target_parent: i32,
    target: &CStr,
    path: &[u8],
    ctx: &mut OperationContext,
    writeback: &mut Writeback,
) -> Result<()> {
    ctx.checkpoint(path)?;
    let Some(st) = fstatat(source_parent, source, libc::AT_SYMLINK_NOFOLLOW) else { return Err(error_on(path)) };

    if is_lnk(&st) {
        let mut link = vec![0u8; 256];
        loop {
            // SAFETY: a descriptor, a terminated name and a buffer of ours.
            let length = unsafe { libc::readlinkat(source_parent, source.as_ptr(), link.as_mut_ptr().cast(), link.len()) };
            check(length as i64, path)?;
            if (length as usize) < link.len() {
                link.truncate(length as usize);
                break;
            }
            link.resize(link.len() * 2, 0);
        }
        let link = CString::new(link).map_err(|_| Error::new(libc::EINVAL, os(path.to_vec())))?;
        // SAFETY: terminated strings and a descriptor.
        check(unsafe { libc::symlinkat(link.as_ptr(), target_parent, target.as_ptr()) } as i64, path)?;
    } else if is_dir(&st) {
        let input = openat(source_parent, source, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
        check(input.value() as i64, path)?;
        // SAFETY: a descriptor and a terminated name.
        check(unsafe { libc::mkdirat(target_parent, target.as_ptr(), 0o700) } as i64, path)?;
        let output = openat(target_parent, target, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
        check(output.value() as i64, path)?;
        children(input.value(), path, |child, child_path| {
            copy_at(input.value(), child, output.value(), child, child_path, ctx, writeback)
        })?;
        // SAFETY: our descriptor.
        check(unsafe { libc::fchmod(output.value(), st.st_mode & 0o777) } as i64, path)?;
        set_times(output.value(), &st, path)?;
    } else if is_reg(&st) {
        let input = openat(source_parent, source, libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
        check(input.value() as i64, path)?;
        let Some(opened) = fstat(input.value()) else { return Err(error_on(path)) };
        if !is_reg(&opened) || opened.st_ino != st.st_ino || opened.st_dev != st.st_dev {
            return Err(Error::new(libc::ESTALE, os(path.to_vec())));
        }
        let output = openat(
            target_parent,
            target,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        );
        check(output.value() as i64, path)?;

        let size = opened.st_size;
        let mut buffer: Vec<u8> = Vec::new();
        let mut position: i64 = 0;
        let mut sparse = true;
        let mut in_kernel = true;
        let mut flushed: i64 = 0;
        let mut unflushed: i64 = 0;
        let mut wrote = |bytes: i64, position: i64, writeback: &mut Writeback| {
            unflushed += bytes;
            if unflushed < WRITEBACK_CHUNK {
                return;
            }
            writeback.push(output.value(), flushed, position - flushed, unflushed);
            flushed = position;
            unflushed = 0;
        };

        // Filesystems that share extents clone the whole file; the rest refuse.
        // SAFETY: two descriptors of ours.
        if size > 0 && unsafe { libc::ioctl(output.value(), FICLONE as _, input.value()) } == 0 {
            ctx.advance(size as u64);
            position = size;
        }

        'file: while position < size {
            ctx.checkpoint(path)?;
            let mut extent_end = size;
            if sparse {
                // SAFETY: our descriptor.
                let data = unsafe { libc::lseek(input.value(), position, libc::SEEK_DATA) };
                if data < 0 && errno() == libc::ENXIO {
                    ctx.advance((size - position) as u64);
                    position = size;
                    break 'file;
                }
                if data < 0 && (errno() == libc::EINVAL || errno() == libc::ENOTSUP) {
                    sparse = false;
                } else {
                    if data < 0 {
                        return Err(error_on(path));
                    }
                    ctx.advance((data - position) as u64);
                    position = data;
                    // SAFETY: as above.
                    extent_end = unsafe { libc::lseek(input.value(), position, libc::SEEK_HOLE) };
                    if extent_end < 0 {
                        return Err(error_on(path));
                    }
                    extent_end = extent_end.min(size);
                }
            }

            while position < extent_end {
                ctx.checkpoint(path)?;
                if in_kernel {
                    let mut from = position;
                    let mut to = position;
                    let length = (4 * 1024 * 1024).min(extent_end - position) as usize;
                    // SAFETY: descriptors of ours and offsets they update.
                    let copied = unsafe {
                        libc::copy_file_range(input.value(), &mut from, output.value(), &mut to, length, 0)
                    };
                    if copied < 0 && errno() == libc::EINTR {
                        continue;
                    }
                    if copied > 0 {
                        ctx.advance(copied as u64);
                        position += copied as i64;
                        wrote(copied as i64, position, writeback);
                        continue;
                    }
                    // Refused (another filesystem, no support) or cut short: the
                    // buffered copy takes over and reports a genuine failure itself.
                    in_kernel = false;
                }
                if buffer.is_empty() {
                    buffer.resize(1024 * 1024, 0);
                }
                let wanted = (buffer.len() as i64).min(extent_end - position) as usize;
                // SAFETY: our descriptor and buffer.
                let count = unsafe { libc::pread(input.value(), buffer.as_mut_ptr().cast(), wanted, position) };
                if count < 0 && errno() == libc::EINTR {
                    continue;
                }
                check(count as i64, path)?;
                if count == 0 {
                    return Err(Error::new(libc::ESTALE, os(path.to_vec())));
                }
                let count = count as usize;
                let mut offset = 0usize;
                while offset < count {
                    ctx.checkpoint(path)?;
                    // SAFETY: as above.
                    let written = unsafe {
                        libc::pwrite(output.value(), buffer[offset..].as_ptr().cast(), count - offset, position + offset as i64)
                    };
                    if written < 0 && errno() == libc::EINTR {
                        continue;
                    }
                    check(written as i64, path)?;
                    if written == 0 {
                        return Err(Error::new(libc::EIO, os(path.to_vec())));
                    }
                    offset += written as usize;
                    ctx.advance(written as u64);
                }
                position += count as i64;
                wrote(count as i64, position, writeback);
            }
        }

        if unflushed != 0 {
            writeback.push(output.value(), flushed, position - flushed, unflushed);
        }
        // SAFETY: our descriptor.
        check(unsafe { libc::ftruncate(output.value(), size) } as i64, path)?;
        check(unsafe { libc::fchmod(output.value(), st.st_mode & 0o777) } as i64, path)?;
        set_times(output.value(), &st, path)?;
    } else {
        return Err(Error::new(libc::ENOTSUP, os(path.to_vec())));
    }
    ctx.files += 1;
    Ok(())
}

fn is_symbolic_link(path: &[u8]) -> bool {
    lstat(path).is_some_and(|st| is_lnk(&st))
}

// Both lstat()ed, the destination only when the source is there.
fn both_stats(source: &[u8], destination: &[u8]) -> Result<Option<(libc::stat, libc::stat)>> {
    let Some(a) = lstat(native(source)?.as_bytes()) else { return Ok(None) };
    let Some(b) = lstat(native(destination)?.as_bytes()) else { return Ok(None) };
    Ok(Some((a, b)))
}

fn same_inode(source: &[u8], destination: &[u8]) -> Result<bool> {
    Ok(both_stats(source, destination)?.is_some_and(|(a, b)| a.st_dev == b.st_dev && a.st_ino == b.st_ino))
}

fn validate_destination(source: &[u8], destination: &[u8]) -> Result<()> {
    let src = canonical_path(source);
    let destination_parent = canonical_path(&absolute_path_of(destination));
    if !src.is_empty()
        && !is_symbolic_link(source)
        && (destination_parent == src || destination_parent.starts_with(&concat(&src, b"/")))
    {
        return Err(Error::new(libc::EINVAL, os(destination.to_vec())));
    }
    if same_inode(source, destination)? {
        return Err(Error::new(libc::EINVAL, os(destination.to_vec())));
    }
    Ok(())
}

// Neither the source nor a folder that holds it can be replaced: a link
// would take the place of what it points to, and merging into the folder
// would write the source's copy into the source itself, which a move would
// then delete.
fn validate_replacement(source: &[u8], destination: &[u8]) -> Result<()> {
    if same_inode(source, destination)? {
        return Err(Error::new(libc::EINVAL, os(destination.to_vec())));
    }
    let source_parent = canonical_path(&absolute_path_of(source));
    let destination_parent = canonical_path(&absolute_path_of(destination));
    if source_parent.is_empty() || destination_parent.is_empty() {
        return Ok(());
    }
    let src = joined(&source_parent, file_name_of(source));
    let dst = joined(&destination_parent, file_name_of(destination));
    if src.starts_with(&concat(&dst, b"/")) {
        return Err(Error::new(libc::EINVAL, os(destination.to_vec())));
    }
    Ok(())
}

fn merge_staged(source: i32, target: i32, path: &[u8], ctx: &mut OperationContext) -> Result<()> {
    children(source, path, |name, child_path| {
        ctx.checkpoint(child_path)?;
        let Some(from) = fstatat(source, name, libc::AT_SYMLINK_NOFOLLOW) else { return Err(error_on(child_path)) };
        let to = fstatat(target, name, libc::AT_SYMLINK_NOFOLLOW);
        if is_dir(&from) && to.is_some_and(|to| is_dir(&to)) {
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            let input = openat(source, name, flags, 0);
            let output = openat(target, name, flags, 0);
            check(input.value() as i64, child_path)?;
            check(output.value() as i64, child_path)?;
            // SAFETY: our descriptor.
            check(unsafe { libc::fchmod(input.value(), 0o700) } as i64, child_path)?;
            merge_staged(input.value(), output.value(), child_path, ctx)?;
            // SAFETY: a descriptor and a terminated name.
            check(unsafe { libc::unlinkat(source, name.as_ptr(), libc::AT_REMOVEDIR) } as i64, child_path)?;
        } else {
            // SAFETY: descriptors and terminated names.
            check(unsafe { libc::renameat(source, name.as_ptr(), target, name.as_ptr()) } as i64, child_path)?;
        }
        Ok(())
    })
}

fn is_directory(path: &[u8]) -> bool {
    stat(path).is_some_and(|st| is_dir(&st))
}

// "name (n).ext", the name an item kept beside an existing one takes.
fn kept_name(destination: &[u8], suffix: i32) -> Result<CString> {
    // The extension follows the name's last dot, even a leading one; the
    // base name is everything before that dot.
    let name = file_name_of(destination);
    let dot = name.iter().rposition(|&c| c == b'.');
    let has_extension = !is_directory(destination) && dot.is_some_and(|dot| dot + 1 < name.len());
    let (base, extension) = match dot {
        Some(dot) if has_extension => (&name[..dot], &name[dot..]),
        _ => (name, &b""[..]),
    };
    let mut kept = base.to_vec();
    kept.extend_from_slice(format!(" ({suffix})").as_bytes());
    kept.extend_from_slice(extension);
    native(&kept)
}

fn temporary_name(prefix: &str) -> CString {
    let id = danphe_base::uuid::Uuid::generate().simple();
    CString::new(format!("{prefix}{id}")).unwrap_or_default()
}

// FUSE filesystems such as ntfs-3g reject rename flags with EINVAL.
fn rename_flags_unsupported(code: i32) -> bool {
    code == libc::EINVAL || code == libc::ENOSYS || code == libc::EOPNOTSUPP
}

fn renameat2(from_folder: i32, from: &CStr, to_folder: i32, to: &CStr, flags: u32) -> i64 {
    // SAFETY: descriptors and terminated names.
    unsafe { libc::syscall(libc::SYS_renameat2, from_folder, from.as_ptr(), to_folder, to.as_ptr(), flags) }
}

pub(crate) fn rename_no_replace(from_folder: i32, from: &CStr, to_folder: i32, to: &CStr) -> i32 {
    if renameat2(from_folder, from, to_folder, to, RENAME_NOREPLACE) == 0 {
        return 0;
    }
    if !rename_flags_unsupported(errno()) {
        return -1;
    }
    if fstatat(to_folder, to, libc::AT_SYMLINK_NOFOLLOW).is_some() {
        set_errno(libc::EEXIST);
        return -1;
    }
    if errno() != libc::ENOENT {
        return -1;
    }
    // SAFETY: descriptors and terminated names.
    unsafe { libc::renameat(from_folder, from.as_ptr(), to_folder, to.as_ptr()) }
}

// A folder that is setgid and group-writable is shared with its group,
// which may then change what arrives in it too.
fn shared_group(folder: i32) -> Option<libc::gid_t> {
    let st = fstat(folder)?;
    let wanted = libc::S_ISGID | libc::S_IWGRP;
    (st.st_mode & wanted == wanted).then_some(st.st_gid)
}

fn share_at(parent: i32, name: &CStr, group: libc::gid_t, path: &[u8]) -> Result<()> {
    let Some(st) = fstatat(parent, name, libc::AT_SYMLINK_NOFOLLOW) else { return Err(error_on(path)) };
    if st.st_gid != group {
        // SAFETY: a descriptor and a terminated name.
        check(unsafe { libc::fchownat(parent, name.as_ptr(), u32::MAX, group, libc::AT_SYMLINK_NOFOLLOW) } as i64, path)?;
    }
    if is_lnk(&st) {
        return Ok(());
    }
    if st.st_mode & libc::S_IWGRP == 0 {
        // SAFETY: as above.
        check(unsafe { libc::fchmodat(parent, name.as_ptr(), (st.st_mode & 0o7777) | libc::S_IWGRP, 0) } as i64, path)?;
    }
    if !is_dir(&st) {
        return Ok(());
    }
    let directory = openat(parent, name, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
    check(directory.value() as i64, path)?;
    children(directory.value(), path, |child, child_path| share_at(directory.value(), child, group, child_path))
}

fn share_with_folder(folder: i32, name: &CStr, path: &[u8]) -> Result<()> {
    match shared_group(folder) {
        Some(group) => share_at(folder, name, group, path),
        None => Ok(()),
    }
}

fn ask(policy: ConflictPolicy, source: &[u8], destination: &[u8], ctx: &mut OperationContext) -> Result<ConflictPolicy> {
    if policy != ConflictPolicy::Ask {
        return Ok(policy);
    }
    let answer = match &ctx.conflict {
        Some(conflict) => conflict(os(source.to_vec()).as_os_str(), os(destination.to_vec()).as_os_str()),
        None => ConflictPolicy::Fail,
    };
    ctx.checkpoint(destination)?;
    Ok(answer)
}

fn publish(
    parent: i32,
    temporary: &CStr,
    source: &[u8],
    destination: &[u8],
    mut policy: ConflictPolicy,
    ctx: &mut OperationContext,
) -> Result<Vec<u8>> {
    let mut name = native(file_name_of(destination))?;
    let mut suffix = 1;
    loop {
        if rename_no_replace(parent, temporary, parent, &name) == 0 {
            return Ok(concat(&concat(&absolute_path_of(destination), b"/"), name.as_bytes()));
        }
        if errno() != libc::EEXIST {
            return Err(error_on(destination));
        }
        policy = ask(policy, source, destination, ctx)?;
        match policy {
            ConflictPolicy::Skip => return Ok(Vec::new()),
            ConflictPolicy::Fail => return Err(Error::new(libc::EEXIST, os(destination.to_vec()))),
            ConflictPolicy::Replace => {
                validate_replacement(source, destination)?;
                // Copies are not synced one by one; the replacement must be on
                // disk before the original goes.
                // SAFETY: our descriptor.
                check(unsafe { libc::syncfs(parent) } as i64, destination)?;
                let Some(from) = fstatat(parent, temporary, libc::AT_SYMLINK_NOFOLLOW) else {
                    return Err(error_on(destination));
                };
                let Some(to) = fstatat(parent, &name, libc::AT_SYMLINK_NOFOLLOW) else {
                    return Err(error_on(destination));
                };
                if is_dir(&from) && is_dir(&to) && !danphe_base::application_bundle::bundle_path(&String::from_utf8_lossy(destination)).is_empty() {
                    // An application bundle is replaced whole: none of the old
                    // one's files belong to the new one.
                    let mut old = temporary.to_owned();
                    if renameat2(parent, temporary, parent, &name, RENAME_EXCHANGE) != 0 {
                        if !rename_flags_unsupported(errno()) {
                            return Err(error_on(destination));
                        }
                        old = temporary_name(".danphe-replaced-");
                        if rename_no_replace(parent, &name, parent, &old) != 0 {
                            return Err(error_on(destination));
                        }
                        // SAFETY: a descriptor and terminated names.
                        if unsafe { libc::renameat(parent, temporary.as_ptr(), parent, name.as_ptr()) } != 0 {
                            let code = errno();
                            // SAFETY: as above.
                            unsafe { libc::renameat(parent, old.as_ptr(), parent, name.as_ptr()) };
                            return Err(Error::new(code, os(destination.to_vec())));
                        }
                    }
                    let mut removal = OperationContext::new();
                    erase_at(parent, &old, destination, &mut removal, false)?;
                } else if is_dir(&from) && is_dir(&to) {
                    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
                    let input = openat(parent, temporary, flags, 0);
                    let output = openat(parent, &name, flags, 0);
                    check(input.value() as i64, destination)?;
                    check(output.value() as i64, destination)?;
                    // SAFETY: our descriptor.
                    check(unsafe { libc::fchmod(input.value(), 0o700) } as i64, destination)?;
                    merge_staged(input.value(), output.value(), destination, ctx)?;
                    // SAFETY: a descriptor and a terminated name.
                    check(unsafe { libc::unlinkat(parent, temporary.as_ptr(), libc::AT_REMOVEDIR) } as i64, destination)?;
                    ctx.merged = true;
                } else {
                    // SAFETY: a descriptor and terminated names.
                    check(unsafe { libc::renameat(parent, temporary.as_ptr(), parent, name.as_ptr()) } as i64, destination)?;
                }
                return Ok(destination.to_vec());
            }
            _ => {}
        }
        name = kept_name(destination, suffix)?;
        suffix += 1;
    }
}

// Into the Applications folder as a user who may not change it: copied into
// a staging folder of the user's own there, then published by the helper.
// An item is replaced whole, folders included.
fn copy_through_helper(source: &[u8], destination: &[u8], mut policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Vec<u8>> {
    applications_folder::authorize(ctx)?;
    let staging = applications_folder::prepare()?;
    let attempt = (|| -> Result<Vec<u8>> {
        let name = native(file_name_of(destination))?;
        copy(source, &concat(&concat(&staging, b"/"), name.as_bytes()), ConflictPolicy::Fail, ctx)?;
        let mut target = name.as_bytes().to_vec();
        let mut replace = false;
        let mut suffix = 1;
        loop {
            let candidate = concat(&concat(&absolute_path_of(destination), b"/"), &target);
            if lstat(&candidate).is_none() {
                break;
            }
            policy = ask(policy, source, destination, ctx)?;
            match policy {
                ConflictPolicy::Skip => {
                    applications_folder::discard(&staging)?;
                    return Ok(Vec::new());
                }
                ConflictPolicy::Fail => return Err(Error::new(libc::EEXIST, os(destination.to_vec()))),
                ConflictPolicy::Replace => {
                    validate_replacement(source, destination)?;
                    replace = true;
                    break;
                }
                _ => {}
            }
            target = kept_name(destination, suffix)?.into_bytes();
            suffix += 1;
        }
        if target != name.as_bytes() {
            let from = super::path_utils::c_path(&concat(&concat(&staging, b"/"), name.as_bytes()));
            let to = super::path_utils::c_path(&concat(&concat(&staging, b"/"), &target));
            // SAFETY: terminated paths.
            check(unsafe { libc::rename(from.as_ptr(), to.as_ptr()) } as i64, destination)?;
        }
        applications_folder::publish(&staging, &target, replace)
    })();
    if attempt.is_err() {
        let _ = applications_folder::discard(&staging);
    }
    attempt
}

/// Copies `source` to `destination`, folders with everything in them; the
/// path the item went to, or empty when skipped.
pub(crate) fn copy(source: &[u8], destination: &[u8], mut policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Vec<u8>> {
    // Pasting an item back into its own folder always means "make a copy":
    // there is nothing to replace, so never ask.
    let duplicate = clean_path(source) == clean_path(destination);
    if duplicate && policy == ConflictPolicy::Ask {
        policy = ConflictPolicy::KeepBoth;
    }
    if !duplicate || policy != ConflictPolicy::KeepBoth {
        validate_destination(source, destination)?;
    }
    if applications_folder::needs_helper(&absolute_path_of(destination)) {
        return copy_through_helper(source, destination, policy, ctx);
    }

    ctx.checkpoint(source)?;
    let input = Parent::new(source)?;
    let output = Parent::new(destination)?;
    let temporary = temporary_name(".danphe-copy-");

    let attempt = (|| -> Result<Vec<u8>> {
        let mut writeback = Writeback::default();
        copy_at(input.fd.value(), &input.name, output.fd.value(), &temporary, source, ctx, &mut writeback)?;
        drop(writeback);
        share_with_folder(output.fd.value(), &temporary, destination)?;
        ctx.checkpoint(source)?;
        publish(output.fd.value(), &temporary, source, destination, policy, ctx)
    })();
    match attempt {
        Ok(result) if !result.is_empty() => Ok(result),
        Ok(_) => {
            let mut cleanup = OperationContext::new();
            erase_at(output.fd.value(), &temporary, destination, &mut cleanup, true)?;
            Ok(Vec::new())
        }
        Err(error) => {
            let mut cleanup = OperationContext::new();
            let _ = erase_at(output.fd.value(), &temporary, destination, &mut cleanup, true);
            Err(error)
        }
    }
}

pub(crate) fn link(source: &[u8], destination: &[u8], policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Vec<u8>> {
    ctx.checkpoint(source)?;
    let output = Parent::new(destination)?;
    let temporary = temporary_name(".danphe-link-");
    let target = native(source)?;
    // SAFETY: terminated strings and a descriptor.
    check(unsafe { libc::symlinkat(target.as_ptr(), output.fd.value(), temporary.as_ptr()) } as i64, destination)?;
    let result = publish(output.fd.value(), &temporary, source, destination, policy, ctx);
    if !matches!(&result, Ok(path) if !path.is_empty()) {
        // SAFETY: a descriptor and a terminated name.
        unsafe { libc::unlinkat(output.fd.value(), temporary.as_ptr(), 0) };
    }
    result
}

// Where names ignore case, the new case of a name finds the item itself. A
// hard link in the same folder is the same inode too, but only under
// another name.
fn is_new_case(source: &[u8], destination: &[u8]) -> Result<bool> {
    let source_parent = canonical_path(&absolute_path_of(source));
    if file_name_of(source) == file_name_of(destination)
        || source_parent.is_empty()
        || source_parent != canonical_path(&absolute_path_of(destination))
    {
        return Ok(false);
    }
    Ok(both_stats(source, destination)?
        .is_some_and(|(a, b)| a.st_dev == b.st_dev && a.st_ino == b.st_ino && (is_dir(&a) || a.st_nlink == 1)))
}

// Out of the Applications folder as a user who may not change it: the
// helper hands the item over in a staging folder, from where it moves on;
// it goes back when it does not.
fn move_out_through_helper(source: &[u8], destination: &[u8], policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Vec<u8>> {
    applications_folder::authorize(ctx)?;
    let name = native(file_name_of(source))?;
    let staging = applications_folder::release(name.as_bytes())?;
    let result = match move_(&concat(&concat(&staging, b"/"), name.as_bytes()), destination, policy, ctx) {
        Ok(result) => result,
        Err(error) => {
            let _ = applications_folder::publish(&staging, name.as_bytes(), false);
            return Err(error);
        }
    };
    if result.is_empty() {
        applications_folder::publish(&staging, name.as_bytes(), false)?;
    } else {
        applications_folder::discard(&staging)?;
    }
    Ok(result)
}

pub(crate) fn move_(source: &[u8], destination: &[u8], mut policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<Vec<u8>> {
    if is_new_case(source, destination)? {
        ctx.checkpoint(source)?;
        let input = Parent::new(source)?;
        let output = Parent::new(destination)?;
        // Renaming an item to itself does nothing, so it goes by way of
        // another name.
        let temporary = temporary_name(".danphe-rename-");
        if rename_no_replace(input.fd.value(), &input.name, input.fd.value(), &temporary) != 0 {
            return Err(error_on(source));
        }
        if rename_no_replace(input.fd.value(), &temporary, output.fd.value(), &output.name) != 0 {
            let code = errno();
            // SAFETY: a descriptor and terminated names.
            unsafe { libc::renameat(input.fd.value(), temporary.as_ptr(), input.fd.value(), input.name.as_ptr()) };
            return Err(Error::new(code, os(destination.to_vec())));
        }
        return Ok(destination.to_vec());
    }

    validate_destination(source, destination)?;
    ctx.checkpoint(source)?;
    let input = Parent::new(source)?;
    let output = Parent::new(destination)?;

    if rename_no_replace(input.fd.value(), &input.name, output.fd.value(), &output.name) == 0 {
        share_with_folder(output.fd.value(), &output.name, destination)?;
        return Ok(destination.to_vec());
    }

    let code = errno();
    if code == libc::EACCES && applications_folder::needs_helper(&absolute_path_of(source)) {
        return move_out_through_helper(source, destination, policy, ctx);
    }
    // Into the Applications folder through the helper, as a copy.
    let through_helper = code == libc::EACCES && applications_folder::needs_helper(&absolute_path_of(destination));
    if code == libc::EEXIST {
        policy = ask(policy, source, destination, ctx)?;
    }
    if code == libc::EEXIST && policy == ConflictPolicy::Skip {
        return Ok(Vec::new());
    }
    if code == libc::EEXIST && policy == ConflictPolicy::Fail {
        return Err(Error::new(code, os(destination.to_vec())));
    }
    if code == libc::EEXIST && policy == ConflictPolicy::KeepBoth {
        let mut suffix = 1;
        loop {
            let name = kept_name(destination, suffix)?;
            if rename_no_replace(input.fd.value(), &input.name, output.fd.value(), &name) == 0 {
                share_with_folder(output.fd.value(), &name, destination)?;
                return Ok(concat(&concat(&absolute_path_of(destination), b"/"), name.as_bytes()));
            }
            if errno() != libc::EEXIST {
                break;
            }
            suffix += 1;
        }
    }

    if code == libc::EEXIST && policy == ConflictPolicy::Replace {
        validate_replacement(source, destination)?;
        // SAFETY: descriptors and terminated names.
        if unsafe { libc::renameat(input.fd.value(), input.name.as_ptr(), output.fd.value(), output.name.as_ptr()) } == 0 {
            share_with_folder(output.fd.value(), &output.name, destination)?;
            return Ok(destination.to_vec());
        }
        let failed = errno();
        if failed != libc::EXDEV
            && failed != libc::ENOTEMPTY
            && failed != libc::EEXIST
            && !(failed == libc::EACCES && applications_folder::needs_helper(&absolute_path_of(destination)))
        {
            return Err(Error::new(failed, os(destination.to_vec())));
        }
    } else if code != libc::EXDEV && code != libc::EEXIST && !through_helper {
        return Err(Error::new(code, os(destination.to_vec())));
    }

    let result = copy(source, destination, policy, ctx)?;
    // Once a cross-device copy is published, finish removal without
    // cancellation.
    if !result.is_empty() {
        // The source is the only durable copy until the target reaches the disk.
        // SAFETY: our descriptor.
        check(unsafe { libc::syncfs(output.fd.value()) } as i64, &result)?;
        let mut removal = OperationContext::new();
        remove(source, &mut removal)?;
    }
    Ok(result)
}

pub(crate) fn remove(path: &[u8], ctx: &mut OperationContext) -> Result<()> {
    if applications_folder::needs_helper(&absolute_path_of(path)) {
        ctx.checkpoint(path)?;
        applications_folder::authorize(ctx)?;
        let name = native(file_name_of(path))?;
        let staging = applications_folder::release(name.as_bytes())?;
        return applications_folder::discard(&staging);
    }
    let parent = Parent::new(path)?;
    erase_at(parent.fd.value(), &parent.name, path, ctx, false)
}

/// The operations of the local file system.
pub struct LocalFileSystem;

impl LocalFileSystem {
    /// The items of a folder, or of every trash for trash:/.
    pub fn enumerate(url: &Url, hidden: bool) -> Result<FileItemList> {
        FileEnumerator::list(url, hidden, None)
    }

    pub fn directory_size(path: impl AsRef<OsStr>, ctx: &mut OperationContext) -> Result<u64> {
        FileEnumerator::size(Path::new(path.as_ref()), ctx)
    }

    /// The path the item went to, or empty when skipped.
    pub fn copy(source: impl AsRef<OsStr>, destination: impl AsRef<OsStr>, policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<PathBuf> {
        copy(bytes_of(&source), bytes_of(&destination), policy, ctx).map(|path| PathBuf::from(os(path)))
    }

    pub fn link(source: impl AsRef<OsStr>, destination: impl AsRef<OsStr>, policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<PathBuf> {
        link(bytes_of(&source), bytes_of(&destination), policy, ctx).map(|path| PathBuf::from(os(path)))
    }

    pub fn move_(source: impl AsRef<OsStr>, destination: impl AsRef<OsStr>, policy: ConflictPolicy, ctx: &mut OperationContext) -> Result<PathBuf> {
        move_(bytes_of(&source), bytes_of(&destination), policy, ctx).map(|path| PathBuf::from(os(path)))
    }

    pub fn remove(path: impl AsRef<OsStr>, ctx: &mut OperationContext) -> Result<()> {
        remove(bytes_of(&path), ctx)
    }

    pub fn mkdir(path: impl AsRef<OsStr>) -> Result<()> {
        let path = bytes_of(&path);
        let c = native(path)?;
        // SAFETY: a terminated path.
        check(unsafe { libc::mkdir(c.as_ptr(), 0o777) } as i64, path)
    }

    /// Whether items may be added to the folder or taken out of it, by the
    /// user or, for the shared Applications folder, once an administrator
    /// agreed.
    pub fn can_change(folder: impl AsRef<OsStr>) -> bool {
        let folder = bytes_of(&folder);
        let Ok(c) = native(folder) else { return false };
        // SAFETY: a terminated path.
        unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) == 0 } || applications_folder::needs_helper(folder)
    }
}
