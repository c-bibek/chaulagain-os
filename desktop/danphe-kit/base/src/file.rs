// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Files: writing one so a reader never sees half of it, folders that clean
//! up after themselves, and the system's words for what went wrong.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::uuid::Uuid;

/// What strerror(3) says about an error from the system, without the
/// "(os error N)" Rust adds; other errors as they are.
pub fn error_text(error: &io::Error) -> String {
    let text = error.to_string();
    match error.raw_os_error() {
        Some(code) => match text.strip_suffix(&format!(" (os error {code})")) {
            Some(plain) => plain.to_owned(),
            None => text,
        },
        None => text,
    }
}

/// Writes a temporary file next to the target and renames it over the
/// target, so a reader sees the old or the new contents, never a part.
/// Missing folders are made; an existing file keeps its mode. A symbolic
/// link stays, and the file it leads to is written.
pub fn write_atomically(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let file = link_target(path.as_ref());
    if let Some(parent) = file.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        let _ = fs::create_dir_all(parent);
    }

    let (temporary, mut output) = create_beside(&file)?;
    let mode = match fs::metadata(&file) {
        Ok(existing) => existing.permissions().mode() & 0o7777,
        Err(_) => 0o666 & !current_umask(),
    };
    let written = output
        .set_permissions(Permissions::from_mode(mode))
        .and_then(|()| output.write_all(contents.as_ref()))
        .and_then(|()| output.sync_data());
    drop(output);
    match written.and_then(|()| fs::rename(&temporary, &file)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Writes to `fd` with SIGPIPE blocked on this thread, and takes back one
/// a reader that went raised, so that the caller only sees EPIPE.
pub fn write_without_sigpipe(fd: std::os::fd::RawFd, data: &[u8]) -> io::Result<usize> {
    // SAFETY: signal masks of this thread and a write from a live buffer.
    unsafe {
        let mut sigpipe: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut sigpipe);
        libc::sigaddset(&mut sigpipe, libc::SIGPIPE);
        let mut previous: libc::sigset_t = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_BLOCK, &sigpipe, &mut previous);
        let n = libc::write(fd, data.as_ptr().cast(), data.len());
        let error = io::Error::last_os_error();
        if n < 0 && error.raw_os_error() == Some(libc::EPIPE) {
            let zero = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            while libc::sigtimedwait(&sigpipe, std::ptr::null_mut(), &zero) == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
            {}
        }
        libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        if n < 0 { Err(error) } else { Ok(n as usize) }
    }
}

/// A new folder, removed with everything in it when the value goes.
#[derive(Debug)]
pub struct TemporaryDirectory {
    path: PathBuf,
    auto_remove: bool,
}

impl TemporaryDirectory {
    /// Under `parent`, named `prefix` and six random characters; only its
    /// owner may enter it.
    pub fn new(parent: impl AsRef<Path>, prefix: &str) -> io::Result<Self> {
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        for _ in 0..100 {
            let path = parent.as_ref().join(format!("{prefix}{}", random_suffix()));
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path, auto_remove: true }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Keeps the folder when the value goes.
    pub fn set_auto_remove(&mut self, auto_remove: bool) {
        self.auto_remove = auto_remove;
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        if self.auto_remove {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

// The file a chain of links ends at: a rename over the link itself would
// replace the link. At most 40 links, as the kernel follows in one lookup.
fn link_target(path: &Path) -> PathBuf {
    let mut resolved = path.to_path_buf();
    for _ in 0..40 {
        if !fs::symlink_metadata(&resolved).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            break;
        }
        let Ok(target) = fs::read_link(&resolved) else { break };
        resolved = match target.is_absolute() {
            true => target,
            false => resolved.parent().unwrap_or(Path::new("")).join(target),
        };
    }
    resolved
}

// A new file beside `file`, named after it, open for writing, close-on-exec
// and private until its mode is set.
fn create_beside(file: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    for _ in 0..100 {
        let mut name = OsString::from(file.as_os_str());
        name.push(format!(".{}", random_suffix()));
        let temporary = PathBuf::from(name);
        match options.open(&temporary) {
            Ok(output) => return Ok((temporary, output)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

// Six letters and digits, as mkstemp(3) puts in place of its XXXXXX.
fn random_suffix() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let random = Uuid::generate();
    let bytes = random.bytes().iter().take(6).map(|b| LETTERS[usize::from(*b) % LETTERS.len()]);
    String::from_utf8(bytes.collect()).expect("ASCII")
}

// umask(2) can only be read by changing it, which races with other threads.
fn current_umask() -> u32 {
    let status = fs::read("/proc/self/status").unwrap_or_default();
    let status = String::from_utf8(status).unwrap_or_default();
    status
        .find("Umask:\t")
        .and_then(|start| status.get(start + 7..start + 11))
        .and_then(|digits| u32::from_str_radix(digits, 8).ok())
        .unwrap_or(0o022)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temporary() -> TemporaryDirectory {
        TemporaryDirectory::new(std::env::temp_dir(), "file-test-").unwrap()
    }

    #[test]
    fn writes_atomically_and_keeps_the_mode() {
        let directory = temporary();
        let path = directory.path().join("sub/dir/file.txt");
        write_atomically(&path, "first").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        write_atomically(&path, "second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_dir(directory.path().join("sub/dir")).unwrap().count(), 1);
        assert!(fs::read(directory.path().join("missing")).is_err());
    }

    // As a configuration file kept in another folder under a link.
    #[test]
    fn writes_atomically_through_symbolic_links() {
        let directory = temporary();
        let root = directory.path();
        fs::create_dir(root.join("real")).unwrap();
        let target = root.join("real/file.txt");
        let link = root.join("link.txt");
        write_atomically(&target, "first").unwrap();
        symlink("real/file.txt", &link).unwrap();
        symlink("link.txt", root.join("chain.txt")).unwrap();

        write_atomically(root.join("chain.txt"), "second").unwrap();
        assert!(fs::symlink_metadata(root.join("chain.txt")).unwrap().file_type().is_symlink());
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), "second");

        // A dangling link gets its target made.
        symlink("real/new.txt", root.join("dangling.txt")).unwrap();
        write_atomically(root.join("dangling.txt"), "third").unwrap();
        assert!(fs::symlink_metadata(root.join("dangling.txt")).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(root.join("real/new.txt")).unwrap(), "third");
    }

    #[test]
    fn a_temporary_directory_goes_with_its_contents() {
        let path;
        {
            let directory = TemporaryDirectory::new(std::env::temp_dir(), "danphe-test-").unwrap();
            path = directory.path().to_path_buf();
            assert!(path.is_dir());
            assert!(path.file_name().unwrap().to_str().unwrap().starts_with("danphe-test-"));
            assert_eq!(path.file_name().unwrap().len(), "danphe-test-".len() + 6);
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
            write_atomically(path.join("inside/file"), "contents").unwrap();
        }
        assert!(!path.exists());
        assert!(TemporaryDirectory::new("/nonexistent/place", "tmp").is_err());
    }

    #[test]
    fn error_text_is_the_systems() {
        assert_eq!(error_text(&io::Error::from_raw_os_error(libc::ENOENT)), "No such file or directory");
        assert_eq!(error_text(&io::Error::from_raw_os_error(libc::EEXIST)), "File exists");
        assert_eq!(error_text(&io::Error::other("plain")), "plain");
    }
}
