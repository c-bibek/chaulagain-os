// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Puts applications into the shared Applications folder, and takes them
//! out, for users who may not write it. The user copies an application into
//! a staging folder of their own inside it, which is then published under
//! its name; an application taken out lands in such a folder, the user's to
//! move on and then discard.

use std::io;
use std::os::fd::{AsFd, OwnedFd};

use danphe_base::file::error_text;
use danphe_base::users;
use danphe_base::uuid::Uuid;
use rustix::fs::{AtFlags, FileType, Gid, Mode, OFlags, RenameFlags, Uid};
use rustix::io::Errno;

const STAGING_PREFIX: &str = ".danphe-staging-";
const PUBLISHING_PREFIX: &str = ".danphe-publishing-";

// What sharing refuses: a kind of file other than folders, files and links,
// or one that was swapped while it changed hands. No system call failed, so
// the reason reads "Success", as it always has.
fn refused() -> io::Error {
    io::Error::from_raw_os_error(0)
}

pub struct Paths {
    pub folder: String,
    /// Owns what is published; the group owns the folder too.
    pub owner: u32,
    pub group: String,
}

impl Default for Paths {
    fn default() -> Self {
        Self { folder: "/Applications".into(), owner: 0, group: "sudo".into() }
    }
}

/// The work itself, for the caller with that user id. Each answers the
/// path it made, or what went wrong.
pub struct Folder {
    paths: Paths,
}

impl Folder {
    pub fn new(paths: Paths) -> Self {
        Self { paths }
    }

    /// A new staging folder for the user, inside the Applications folder.
    pub fn prepare(&self, user: u32) -> Result<String, String> {
        let group = self.group().ok_or_else(|| format!("No group {}", self.paths.group))?;
        let folder = self.open().map_err(|error| failure("Cannot open", &self.paths.folder, error))?;
        let name = unique_name(STAGING_PREFIX);
        rustix::fs::mkdirat(&folder, &name, Mode::from_raw_mode(0o700))
            .map_err(|error| failure("Cannot make", &name, error))?;
        let handed_over = open_folder(&folder, &name).and_then(|staging| {
            rustix::fs::fchown(&staging, uid(user), gid(group))?;
            rustix::fs::fchmod(&staging, Mode::from_raw_mode(0o2775))
        });
        if let Err(error) = handed_over {
            let error = failure("Cannot hand over", &name, error);
            let _ = erase_at(&folder, &name);
            return Err(error);
        }
        Ok(format!("{}/{name}", self.paths.folder))
    }

    /// Publishes the application `name` the user staged, replacing one of
    /// that name only when asked to. The staging folder goes either way.
    pub fn publish(&self, user: u32, staging: &str, name: &str, replace: bool) -> Result<String, String> {
        let staging_folder = self.staging_name(user, staging);
        let (Some(staging_folder), true, Some(group)) = (staging_folder, is_plain_name(name), self.group()) else {
            return Err(format!("Not a staged application: {staging}/{name}"));
        };
        let opened = self.open().and_then(|folder| {
            let source = open_folder(&folder, &staging_folder)?;
            Ok((folder, source))
        });
        let (folder, source) = opened.map_err(|error| failure("Cannot open", staging, error))?;

        // Out of the user's reach before it changes hands.
        let publishing = unique_name(PUBLISHING_PREFIX);
        rustix::fs::mkdirat(&folder, &publishing, Mode::from_raw_mode(0o700))
            .map_err(|error| failure("Cannot make", &publishing, error))?;
        let published = self.publish_from(&folder, &source, &publishing, name, group, replace);
        let _ = erase_at(&folder, &publishing);
        let _ = erase_at(&folder, &staging_folder);
        published
    }

    /// Takes the application `name` out into a new staging folder of the
    /// user's, the user's own from then on.
    pub fn release(&self, user: u32, name: &str) -> Result<String, String> {
        if !is_plain_name(name) {
            return Err(format!("Not in the Applications folder: {name}"));
        }
        let staging = self.prepare(user)?;
        let staging_folder = &staging[self.paths.folder.len() + 1..];
        let folder = self.open().map_err(|error| failure("Cannot take out", name, error))?;
        let target = open_folder(&folder, staging_folder).and_then(|target| {
            rustix::fs::renameat(&folder, name, &target, name)?;
            Ok(target)
        });
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                let error = failure("Cannot take out", name, error);
                let _ = erase_at(&folder, staging_folder);
                return Err(error);
            }
        };
        // The user's now, to move or delete as they like.
        let group = users::user_by_id(user).and_then(|account| gid(account.gid));
        if own_tree(&target, name, uid(user), group, false).is_err() {
            crate::warn(&format!("danphe-applications-folder: not all of {name} changed hands"));
        }
        Ok(staging)
    }

    /// Removes a staging folder of the user's with all in it.
    pub fn discard(&self, user: u32, staging: &str) -> Result<(), String> {
        let staging_folder =
            self.staging_name(user, staging).ok_or_else(|| format!("Not a staging folder: {staging}"))?;
        self.open()
            .and_then(|folder| erase_at(&folder, &staging_folder))
            .map_err(|error| failure("Cannot discard", staging, error))
    }

    fn publish_from(
        &self,
        folder: &OwnedFd,
        source: &OwnedFd,
        publishing: &str,
        name: &str,
        group: u32,
        replace: bool,
    ) -> Result<String, String> {
        let held = open_folder(folder, publishing)
            .and_then(|held| rustix::fs::renameat(source, name, &held, name).map(|()| held))
            .map_err(|error| failure("Cannot take", name, error))?;
        own_tree(&held, name, uid(self.paths.owner), gid(group), true)
            .map_err(|error| failure("Cannot share", name, error))?;

        let path = format!("{}/{name}", self.paths.folder);
        match rustix::fs::renameat_with(&held, name, folder, name, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(path),
            Err(error) if error != Errno::EXIST || !replace => return Err(failure("Cannot publish", name, error)),
            Err(_) => {}
        }
        // Replaced whole: none of the old one's files belong to the new one.
        rustix::fs::renameat_with(&held, name, folder, name, RenameFlags::EXCHANGE)
            .map_err(|error| failure("Cannot replace", name, error))?;
        Ok(path)
    }

    // The staging folder's name when `path` is one the user owns.
    fn staging_name(&self, user: u32, path: &str) -> Option<String> {
        let name = path.strip_prefix(&self.paths.folder)?.strip_prefix('/')?;
        if !name.starts_with(STAGING_PREFIX) || name.contains('/') {
            return None;
        }
        let stat = rustix::fs::lstat(path).ok()?;
        let owned = FileType::from_raw_mode(stat.st_mode) == FileType::Directory && stat.st_uid == user;
        owned.then(|| name.to_owned())
    }

    fn group(&self) -> Option<u32> {
        users::group_id(&self.paths.group)
    }

    fn open(&self) -> Result<OwnedFd, Errno> {
        rustix::fs::open(&self.paths.folder, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
    }
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.starts_with(STAGING_PREFIX)
        && !name.starts_with(PUBLISHING_PREFIX)
}

fn unique_name(prefix: &str) -> String {
    format!("{prefix}{}", Uuid::generate().simple())
}

fn failure(what: &str, name: &str, error: impl Into<io::Error>) -> String {
    format!("{what} {name}: {}", error_text(&error.into()))
}

// Ids as chown(2) takes them: -1 leaves that one as it is.
fn uid(raw: u32) -> Option<Uid> {
    (raw != u32::MAX).then(|| Uid::from_raw(raw))
}

fn gid(raw: u32) -> Option<Gid> {
    (raw != u32::MAX).then(|| Gid::from_raw(raw))
}

fn open_folder(parent: impl AsFd, name: &str) -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(parent, name, flags, Mode::empty())
}

// The names in a folder but for . and ..; none when it cannot be read.
fn children(directory: &OwnedFd) -> Vec<String> {
    let Ok(listing) = rustix::fs::Dir::read_from(directory) else { return Vec::new() };
    let mut names = Vec::new();
    for item in listing {
        let Ok(item) = item else { break };
        let name = item.file_name().to_string_lossy();
        if name != "." && name != ".." {
            names.push(name.into_owned());
        }
    }
    names
}

// Never follows a link, so nothing outside the tree goes. Goes on past what
// it cannot remove, and fails with the last such error.
fn erase_at(parent: &OwnedFd, name: &str) -> Result<(), Errno> {
    let stat = match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(()),
        Err(error) => return Err(error),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return rustix::fs::unlinkat(parent, name, AtFlags::empty());
    }
    let directory = open_folder(parent, name)?;
    let mut erased = Ok(());
    for child in children(&directory) {
        if let Err(error) = erase_at(&directory, &child) {
            erased = Err(error);
        }
    }
    erased?;
    rustix::fs::unlinkat(parent, name, AtFlags::REMOVEDIR)
}

// Gives the tree to the owner and the group. Shared, it is the group's to
// change: folders 2775, programs 775, other files 664. Links keep their own
// target and only change hands; other kinds of file are refused.
fn own_tree(parent: &OwnedFd, name: &str, owner: Option<Uid>, group: Option<Gid>, shared: bool) -> io::Result<()> {
    let stat = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let kind = FileType::from_raw_mode(stat.st_mode);
    if kind == FileType::Symlink {
        return Ok(rustix::fs::chownat(parent, name, owner, group, AtFlags::SYMLINK_NOFOLLOW)?);
    }
    let flags = match kind {
        FileType::Directory => OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        FileType::RegularFile => OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        _ => return Err(refused()),
    };
    let file = rustix::fs::openat(parent, name, flags, Mode::empty())?;
    let opened = rustix::fs::fstat(&file)?;
    if opened.st_ino != stat.st_ino || opened.st_dev != stat.st_dev {
        return Err(refused());
    }
    rustix::fs::fchown(&file, owner, group)?;
    let folder = FileType::from_raw_mode(opened.st_mode) == FileType::Directory;
    let mode = match (shared, folder) {
        (false, _) => opened.st_mode & 0o777,
        (true, true) => 0o2775,
        (true, false) if opened.st_mode & 0o111 != 0 => 0o775,
        (true, false) => 0o664,
    };
    rustix::fs::fchmod(&file, Mode::from_raw_mode(mode))?;
    if folder {
        for child in children(&file) {
            own_tree(&file, &child, owner, group, shared)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::{TemporaryDirectory, write_atomically};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    struct Fixture {
        root: TemporaryDirectory,
        folder: PathBuf,
        service: Folder,
    }

    fn fixture() -> Fixture {
        let root = TemporaryDirectory::new(std::env::temp_dir(), "danphe-test-").unwrap();
        let folder = root.path().join("Applications");
        fs::create_dir(&folder).unwrap();
        let group = fs::read_to_string("/etc/group")
            .unwrap()
            .lines()
            .find(|line| line.split(':').nth(2) == Some(&users::current_gid().to_string()))
            .map(|line| line.split(':').next().unwrap().to_owned())
            .unwrap();
        let paths = Paths { folder: folder.to_str().unwrap().to_owned(), owner: me(), group };
        Fixture { root, folder, service: Folder::new(paths) }
    }

    fn me() -> u32 {
        users::current_uid()
    }

    fn mode_of(path: impl AsRef<Path>) -> u32 {
        fs::symlink_metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0)
    }

    fn entries(path: &Path) -> usize {
        fs::read_dir(path).unwrap().count()
    }

    impl Fixture {
        // An application copied into a staging folder.
        fn stage(&self, name: &str, version: &str) -> String {
            let staging = self.service.prepare(me()).unwrap();
            assert_eq!(mode_of(&staging), 0o2775);
            let app = Path::new(&staging).join(name);
            fs::create_dir_all(app.join("Contents/bin")).unwrap();
            write_atomically(app.join("Contents/Info"), version).unwrap();
            write_atomically(app.join("Contents/bin/Program"), "program").unwrap();
            fs::set_permissions(app.join("Contents/bin/Program"), fs::Permissions::from_mode(0o700)).unwrap();
            fs::set_permissions(app.join("Contents/Info"), fs::Permissions::from_mode(0o400)).unwrap();
            symlink("Contents/bin/Program", app.join("Link")).unwrap();
            staging
        }
    }

    #[test]
    fn publishes_a_staged_application_for_the_group() {
        let f = fixture();
        let staging = f.stage("Editor.app", "1");
        let published = f.service.publish(me(), &staging, "Editor.app", false);
        assert_eq!(published.unwrap(), f.folder.join("Editor.app").to_str().unwrap());
        assert!(!Path::new(&staging).exists());
        assert_eq!(mode_of(f.folder.join("Editor.app")), 0o2775);
        assert_eq!(mode_of(f.folder.join("Editor.app/Contents/bin/Program")), 0o775);
        assert_eq!(mode_of(f.folder.join("Editor.app/Contents/Info")), 0o664);
        assert!(fs::symlink_metadata(f.folder.join("Editor.app/Link")).unwrap().file_type().is_symlink());
        assert_eq!(entries(&f.folder), 1);
    }

    #[test]
    fn replaces_only_when_asked() {
        let f = fixture();
        f.service.publish(me(), &f.stage("Editor.app", "1"), "Editor.app", false).unwrap();
        write_atomically(f.folder.join("Editor.app/Contents/Old"), "old").unwrap();

        let refused = f.service.publish(me(), &f.stage("Editor.app", "2"), "Editor.app", false);
        assert_eq!(refused, Err("Cannot publish Editor.app: File exists".to_owned()));
        assert_eq!(fs::read_to_string(f.folder.join("Editor.app/Contents/Info")).unwrap(), "1");

        f.service.publish(me(), &f.stage("Editor.app", "2"), "Editor.app", true).unwrap();
        assert_eq!(fs::read_to_string(f.folder.join("Editor.app/Contents/Info")).unwrap(), "2");
        assert!(!f.folder.join("Editor.app/Contents/Old").exists());
        assert_eq!(entries(&f.folder), 1);
    }

    #[test]
    fn releases_an_application_to_the_user() {
        let f = fixture();
        f.service.publish(me(), &f.stage("Editor.app", "1"), "Editor.app", false).unwrap();

        let staging = f.service.release(me(), "Editor.app").unwrap();
        assert!(!f.folder.join("Editor.app").exists());
        let info = Path::new(&staging).join("Editor.app/Contents/Info");
        assert_eq!(fs::read_to_string(&info).unwrap(), "1");
        let metadata = fs::symlink_metadata(&info).unwrap();
        assert_eq!(metadata.uid(), me());
        assert_eq!(metadata.gid(), users::current_gid());
        assert_eq!(f.service.discard(me(), &staging), Ok(()));
        assert!(!Path::new(&staging).exists());
    }

    #[test]
    fn refuses_what_is_not_staged_by_the_caller() {
        let f = fixture();
        let staging = f.stage("Editor.app", "1");
        let other = f.service.publish(me() + 1, &staging, "Editor.app", false);
        assert_eq!(other, Err(format!("Not a staged application: {staging}/Editor.app")));
        assert!(f.service.publish(me(), &staging, "../Editor.app", false).is_err());
        assert!(f.service.publish(me(), f.root.path().to_str().unwrap(), "Editor.app", false).is_err());
        let name = Path::new(&staging).file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(f.service.release(me(), &name), Err(format!("Not in the Applications folder: {name}")));
        let folder = f.folder.to_str().unwrap();
        assert_eq!(f.service.discard(me(), folder), Err(format!("Not a staging folder: {folder}")));
        assert!(Path::new(&staging).join("Editor.app").exists());
    }

    #[test]
    fn says_what_went_wrong() {
        let f = fixture();
        assert_eq!(
            f.service.release(me(), "Missing.app").map_err(|e| e.split(": ").nth(1).map(str::to_owned)),
            Err(Some("No such file or directory".to_owned()))
        );
        // The staging folder made for it is gone again.
        assert_eq!(entries(&f.folder), 0);

        let staging = f.stage("Editor.app", "1");
        let missing = f.service.publish(me(), &staging, "Other.app", false);
        assert_eq!(missing, Err("Cannot take Other.app: No such file or directory".to_owned()));
        assert_eq!(entries(&f.folder), 0);

        let nowhere = Folder::new(Paths { folder: "/nonexistent/Applications".into(), ..fixture().service.paths });
        assert_eq!(nowhere.prepare(me()), Err("Cannot open /nonexistent/Applications: No such file or directory".into()));
        let no_group = Folder::new(Paths { group: "danphe-no-such-group".into(), ..fixture().service.paths });
        assert_eq!(no_group.prepare(me()), Err("No group danphe-no-such-group".into()));
    }

    #[test]
    fn shares_only_folders_files_and_links() {
        let f = fixture();
        let staging = f.stage("Pipe.app", "1");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            Path::new(&staging).join("Pipe.app/Contents/pipe").as_path(),
            FileType::Fifo,
            Mode::from_raw_mode(0o644),
            0,
        )
        .unwrap();
        let refused = f.service.publish(me(), &staging, "Pipe.app", false);
        assert_eq!(refused, Err("Cannot share Pipe.app: Success".to_owned()));
        assert_eq!(entries(&f.folder), 0);
    }

    #[test]
    fn erases_without_following_links() {
        let f = fixture();
        let outside = f.root.path().join("outside");
        write_atomically(outside.join("keep"), "keep").unwrap();
        let staging = f.service.prepare(me()).unwrap();
        symlink(&outside, Path::new(&staging).join("link")).unwrap();
        fs::create_dir_all(Path::new(&staging).join("a/b/c")).unwrap();
        assert_eq!(f.service.discard(me(), &staging), Ok(()));
        assert!(!Path::new(&staging).exists());
        assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "keep");
    }
}
