// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Reading folders: the items of one, or of every trash, a search at any
//! depth, and the size of a tree.

use std::collections::VecDeque;
use std::ffi::CStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use super::error::{Error, Result, errno};
use super::file_item::{FileItem, FileItemList, TypeDetails, is_hidden_name};
use super::file_system_url::local_path_of;
use super::helpers::{LARGE_FOLDER, block_helpers, run_on_free_threads};
use super::mime_sniffer::{fold_case, utf16};
use super::operation_context::OperationContext;
use super::path_utils::{concat, os, os_str};
use super::posix::{Fd, Parent, check, children, fstatat, is_dir, is_lnk, is_reg, native, openat};
use super::trash_directory::{TrashDirectory, read_trash_info, trash_directories, trash_directory};
use super::url::Url;

fn size_at(parent: i32, name: &CStr, path: &[u8], ctx: &mut OperationContext) -> Result<u64> {
    ctx.checkpoint(path)?;
    let st = fstatat(parent, name, libc::AT_SYMLINK_NOFOLLOW);
    let Some(st) = st else { return Err(Error::last(os(path.to_vec()))) };
    let mut size = 0;
    if is_dir(&st) {
        let fd = openat(parent, name, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0);
        check(fd.value() as i64, path)?;
        children(fd.value(), path, |child, child_path| {
            size += size_at(fd.value(), child, child_path, ctx)?;
            Ok(())
        })?;
    } else if is_reg(&st) || is_lnk(&st) {
        size = st.st_size as u64;
        if is_reg(&st) {
            ctx.allocated += (st.st_size as u64).min(st.st_blocks as u64 * 512);
        }
        ctx.advance(size);
    }
    ctx.files += 1;
    Ok(size)
}

// Kernel interfaces, whose trees are huge or never end and hold no user files.
fn is_kernel_file_system(fd: i32) -> bool {
    // SAFETY: a descriptor and a buffer of our own.
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(fd, &mut fs) } < 0 {
        return false;
    }
    const PROC_SUPER_MAGIC: i64 = 0x9fa0;
    const SYSFS_MAGIC: i64 = 0x6265_6572;
    const DEVPTS_SUPER_MAGIC: i64 = 0x1cd1;
    const CGROUP_SUPER_MAGIC: i64 = 0x0027_e0eb;
    const CGROUP2_SUPER_MAGIC: i64 = 0x6367_7270;
    const DEBUGFS_MAGIC: i64 = 0x6462_6720;
    const TRACEFS_MAGIC: i64 = 0x7472_6163;
    const SECURITYFS_MAGIC: i64 = 0x7363_6673;
    const BPF_FS_MAGIC: i64 = 0xcafe_4a11;
    const PSTOREFS_MAGIC: i64 = 0x6165_676c;
    matches!(
        fs.f_type as i64,
        PROC_SUPER_MAGIC
            | SYSFS_MAGIC
            | DEVPTS_SUPER_MAGIC
            | CGROUP_SUPER_MAGIC
            | CGROUP2_SUPER_MAGIC
            | DEBUGFS_MAGIC
            | TRACEFS_MAGIC
            | SECURITYFS_MAGIC
            | BPF_FS_MAGIC
            | PSTOREFS_MAGIC
    )
}

// The folders listed together: trash:/ is the files/ of every trash.
struct Folder {
    path: Vec<u8>,
    url: Url,
    // Set for the files/ of a trash, whose items have info files.
    trash: Option<TrashDirectory>,
    names: Vec<Vec<u8>>,
    url_base: Vec<u8>,
    path_base: Vec<u8>,
}

fn with_slash(path: &[u8]) -> Vec<u8> {
    if path.last() == Some(&b'/') { path.to_vec() } else { concat(path, b"/") }
}

/// Reading folders.
pub struct FileEnumerator;

impl FileEnumerator {
    /// The items of a folder, or of every trash for trash:/, not yet
    /// prepared, in the order the folders list them.
    pub fn list(url: &Url, hidden: bool, context: Option<&OperationContext>) -> Result<FileItemList> {
        if let Some(context) = context {
            context.checkpoint(b"")?;
        }
        let trash_root = url.scheme() == "trash" && url.path() == "/";
        let mut folders: Vec<Folder> = Vec::new();
        if trash_root {
            local_path_of(url)?;
            for trash in trash_directories() {
                let mut folder_url = url.clone();
                folder_url.set_path(format!("/{}", trash.id));
                folders.push(Folder {
                    path: concat(&trash.path, b"/files"),
                    url: folder_url,
                    trash: Some(trash),
                    names: Vec::new(),
                    url_base: Vec::new(),
                    path_base: Vec::new(),
                });
            }
        } else {
            let mut folder = Folder {
                path: local_path_of(url)?,
                url: url.clone(),
                trash: None,
                names: Vec::new(),
                url_base: Vec::new(),
                path_base: Vec::new(),
            };
            if url.scheme() == "trash" {
                let (trash, inside) = trash_directory(url)?;
                if inside.is_empty() {
                    folder.trash = Some(trash);
                }
            }
            folders.push(folder);
        }

        for folder in &mut folders {
            let path = folder.path.clone();
            // Nothing trashed yet is no error, and a volume's trash that cannot
            // be read leaves the rest of the trash.
            let skippable = trash_root && folder.trash.as_ref().is_some_and(|trash| !trash.topdir.is_empty());
            let c = native(&path)?;
            // SAFETY: a terminated path.
            let fd = Fd(unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) });
            if fd.value() < 0 && trash_root && (errno() == libc::ENOENT || skippable) {
                continue;
            }
            check(fd.value() as i64, &path)?;
            let mut names = Vec::new();
            let listed = children(fd.value(), &path, |name, _| {
                if let Some(context) = context {
                    context.checkpoint(&path)?;
                }
                if !hidden && is_hidden_name(os_str(&path), os_str(name.to_bytes())) {
                    return Ok(());
                }
                names.push(name.to_bytes().to_vec());
                Ok(())
            });
            match listed {
                Ok(()) => folder.names = names,
                Err(failure) => {
                    if !skippable || failure.code == libc::ECANCELED {
                        return Err(failure);
                    }
                    folder.names.clear();
                }
            }
        }

        // Where each folder's items start in the listing.
        let mut starts = Vec::new();
        let mut count = 0usize;
        for folder in &mut folders {
            starts.push(count);
            count += folder.names.len();
            folder.url_base = with_slash(folder.url.path().as_bytes());
            folder.path_base = with_slash(&folder.path);
        }

        // Building the items costs more than reading the names: a large
        // folder spreads it.
        const BLOCK_SIZE: usize = 256;
        let blocks = count.div_ceil(BLOCK_SIZE);
        let mut result: FileItemList = vec![FileItem::default(); count];
        let chunks = Mutex::new(result.chunks_mut(BLOCK_SIZE).enumerate());
        let cancellation = context.map(|context| context.cancellation());
        let folders = &folders;
        let starts = &starts;
        run_on_free_threads(if count >= LARGE_FOLDER { block_helpers(blocks) } else { 0 }, |stop| {
            loop {
                if stop.load(Ordering::SeqCst) {
                    return Ok(());
                }
                let next = chunks.lock().unwrap_or_else(|e| e.into_inner()).next();
                let Some((block, items)) = next else { return Ok(()) };
                if let Some(cancellation) = &cancellation {
                    cancellation.checkpoint()?;
                }
                for (offset, item) in items.iter_mut().enumerate() {
                    let index = block * BLOCK_SIZE + offset;
                    let at = starts.partition_point(|&start| start <= index) - 1;
                    let folder = &folders[at];
                    let name = &folder.names[index - starts[at]];
                    let mut child = folder.url.clone();
                    child.set_path(os(concat(&folder.url_base, name)));
                    *item = FileItem::child(child, concat(&folder.path_base, name), name.clone());
                    // A small file each; the trash is listed seldom.
                    if let Some(trash) = &folder.trash {
                        if let Some(info) = read_trash_info(trash, name) {
                            item.set_trash_info(info.path, info.deletion_time);
                        }
                    }
                }
            }
        })?;
        Ok(result)
    }

    /// The prepared files at any depth under `url`, nearest first, whose
    /// names contain every word, ignoring case. Folders that cannot be read
    /// are skipped; links and kernel file systems are not followed. `found`
    /// sees each file before it is added.
    pub fn search(
        url: &Url,
        words: &[String],
        hidden: bool,
        context: Option<&OperationContext>,
        mut found: Option<&mut dyn FnMut(&mut FileItem)>,
    ) -> Result<FileItemList> {
        let folded_words: Vec<Vec<u16>> = words.iter().map(|word| fold_case(&utf16(word.as_bytes()))).collect();
        let mut result = FileItemList::new();
        let mut details = TypeDetails::new();
        let mut folders: VecDeque<(Url, Vec<u8>)> = VecDeque::new();
        folders.push_back((url.clone(), local_path_of(url)?));
        let mut first = true;

        while let Some((folder_url, folder_path)) = folders.pop_front() {
            if let Some(context) = context {
                context.checkpoint(b"")?;
            }
            let c = native(&folder_path)?;
            // SAFETY: a terminated path.
            let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
            if fd < 0 && first {
                check(fd as i64, &folder_path)?;
            }
            first = false;
            if fd < 0 {
                continue;
            }
            if is_kernel_file_system(fd) {
                // SAFETY: ours.
                unsafe { libc::close(fd) };
                continue;
            }
            // SAFETY: the descriptor just opened, which the stream takes over.
            let dir = unsafe { libc::fdopendir(fd) };
            if dir.is_null() {
                // SAFETY: still ours.
                unsafe { libc::close(fd) };
                continue;
            }
            struct Dir(*mut libc::DIR);
            impl Drop for Dir {
                fn drop(&mut self) {
                    // SAFETY: the stream opened above.
                    unsafe { libc::closedir(self.0) };
                }
            }
            let dir = Dir(dir);

            let url_base = with_slash(folder_url.path().as_bytes());
            let path_base = with_slash(&folder_path);

            // A folder that fails halfway keeps what it listed.
            loop {
                // SAFETY: the open stream.
                let entry = unsafe { libc::readdir(dir.0) };
                if entry.is_null() {
                    break;
                }
                if let Some(context) = context {
                    context.checkpoint(b"")?;
                }
                // SAFETY: readdir's entry, valid until the next call.
                let (name, kind) = unsafe { (CStr::from_ptr((*entry).d_name.as_ptr()).to_owned(), (*entry).d_type) };
                let bytes = name.to_bytes();
                if bytes == b"." || bytes == b".." || (!hidden && is_hidden_name(os_str(&folder_path), os_str(bytes))) {
                    continue;
                }
                let mut is_folder = kind == libc::DT_DIR;
                if kind == libc::DT_UNKNOWN {
                    // SAFETY: the stream's descriptor.
                    let folder_fd = unsafe { libc::dirfd(dir.0) };
                    is_folder = fstatat(folder_fd, &name, libc::AT_SYMLINK_NOFOLLOW).is_some_and(|st| is_dir(&st));
                }
                let mut child = folder_url.clone();
                child.set_path(os(concat(&url_base, bytes)));
                if is_folder {
                    folders.push_back((child.clone(), concat(&path_base, bytes)));
                }
                let folded_name = fold_case(&utf16(bytes));
                let matches = folded_words.iter().all(|word| contains(&folded_name, word));
                if !matches {
                    continue;
                }
                let mut item = FileItem::child(child, concat(&path_base, bytes), bytes.to_vec());
                item.prepare_metadata_from(&FileItem::default(), Some(&mut details));
                if let Some(found) = found.as_mut() {
                    found(&mut item);
                }
                result.push(item);
            }
        }
        Ok(result)
    }

    /// The size of the tree at `path`, links not followed; counts bytes and
    /// files in `ctx` as it goes.
    pub fn size(path: impl AsRef<Path>, ctx: &mut OperationContext) -> Result<u64> {
        let path = path.as_ref().as_os_str().as_bytes();
        if path == b"/" {
            return size_at(libc::AT_FDCWD, c"/", path, ctx);
        }
        let parent = Parent::new(path)?;
        size_at(parent.fd.value(), &parent.name, path, ctx)
    }
}

fn contains(haystack: &[u16], needle: &[u16]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|window| window == needle)
}
