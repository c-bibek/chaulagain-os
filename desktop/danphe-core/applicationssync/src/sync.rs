// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Keeps the shared Applications folder showing every installed
//! application: a link to each system desktop entry the launchpad shows,
//! the system tools in its Utilities folder. Only the links it made itself
//! are ever changed or removed; what people put into the folder stays as it
//! is.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use danphe_base::desktop_entry::{CURRENT_DESKTOPS, DesktopEntry};
use danphe_base::file::error_text;
use danphe_base::users;
use danphe_base::uuid::Uuid;
use rustix::fs::{AtFlags, CWD, FileType, Gid, Mode, OFlags, RenameFlags, Uid};
use rustix::io::Errno;

/// The folder for the system tools, inside the Applications folder.
pub const UTILITIES: &str = "Utilities";
const UTILITIES_PREFIX: &[u8] = b"Utilities/";

// Links on their way in; one left behind by a run that stopped is removed by
// the next, as a link of the tool's own that nothing wants.
const TEMPORARY_PREFIX: &str = ".danphe-sync-";

// The longest link target read, as PATH_MAX.
const LONGEST_TARGET: usize = 4096;

pub struct Paths {
    pub folder: OsString,
    /// Read in this order, each with its subfolders; the first entry of an
    /// id wins, as it does for the launchpad. A user's own entries never
    /// count.
    pub entry_directories: Vec<PathBuf>,
    /// Owns Utilities when root makes it; the group owns the folder too.
    pub group: String,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            folder: "/Applications".into(),
            entry_directories: vec!["/usr/local/share/applications".into(), "/usr/share/applications".into()],
            group: "sudo".into(),
        }
    }
}

/// A link the folder should hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Inside the folder: "<id>.desktop", or "Utilities/<id>.desktop".
    pub name: OsString,
    /// The desktop entry.
    pub target: PathBuf,
}

/// What a sync did; names are inside the folder, as Link::name.
#[derive(Debug, Default)]
pub struct Changes {
    pub added: Vec<OsString>,
    pub removed: Vec<OsString>,
    pub errors: Vec<String>,
}

/// Whether the folder shows the entry in Utilities: a system tool, not one
/// of the applications people open every day.
pub fn is_utility<S: AsRef<str>>(categories: &[S], file_name: &str) -> bool {
    // The screenshot tool's entry only says Utility; it is a system tool all
    // the same.
    if file_name == "danphe-screenshot.desktop" {
        return true;
    }
    // Settings is opened every day; any other settings tool, such as the
    // input methods', sets up a part of the system.
    if file_name == "danphe-settings.desktop" {
        return false;
    }
    let has = |category: &str| categories.iter().any(|c| c.as_ref() == category);
    if has("Settings") {
        return true;
    }
    // The file manager, the App Store and the browser say System too, but
    // people open them every day.
    has("System") && !has("FileManager") && !has("PackageManager") && !has("WebBrowser")
}

/// The links for the entries installed now, sorted by name.
pub fn wanted_links(paths: &Paths) -> Vec<Link> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    for directory in &paths.entry_directories {
        let root = normalize(directory);
        if !root.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_entries(&root, &mut files);
        files.sort();

        for path in files {
            let Some(id) = entry_id(&root, &path) else { continue };
            if seen.contains(&id) {
                continue;
            }
            let Ok(contents) = fs::read(&path) else { continue };
            let id_text = id.to_string_lossy();
            // Root has no language of its own; the names are not used.
            let parsed = DesktopEntry::parse(&id_text, &path.to_string_lossy(), &String::from_utf8_lossy(&contents), "C");
            let Some(entry) = parsed else { continue };
            // A hidden entry still takes its id from the entries after it.
            seen.insert(id.clone());
            // What the launchpad shows: programs for a terminal stay out.
            if !entry.should_show_on(CURRENT_DESKTOPS) || entry.terminal {
                continue;
            }
            let file_name = format!("{id_text}.desktop");
            let mut name = OsString::new();
            if is_utility(&entry.categories, &file_name) {
                name.push(UTILITIES);
                name.push("/");
            }
            name.push(&id);
            name.push(".desktop");
            links.push(Link { name, target: path });
        }
    }
    links.sort_by(|a, b| a.name.cmp(&b.name));
    links
}

/// Makes the folder hold the wanted links: missing ones are added, links of
/// its own that point elsewhere replaced, and those no longer wanted
/// removed, each change atomic. Makes Utilities when it is missing.
pub fn sync(paths: &Paths) -> Changes {
    let mut changes = Changes::default();
    let entry_directories: Vec<PathBuf> = paths.entry_directories.iter().map(|d| normalize(d)).collect();

    let root = match open_folder(CWD, &paths.folder) {
        Ok(fd) => fd,
        Err(error) => {
            changes.errors.push(format!("{}: {}", paths.folder.to_string_lossy(), text(error)));
            return changes;
        }
    };
    let utilities_path = joined(&paths.folder, OsStr::new(UTILITIES));
    let utilities = open_utilities(&root, &utilities_path, &paths.group, &mut changes);

    // Without Utilities, its applications show with the others.
    let mut wanted = BTreeMap::new();
    for link in wanted_links(paths) {
        let name = match link.name.as_bytes().strip_prefix(UTILITIES_PREFIX) {
            Some(rest) if utilities.is_none() => OsStr::from_bytes(rest).to_owned(),
            _ => link.name,
        };
        wanted.entry(name).or_insert(link.target);
    }

    let mut folders = vec![Folder { path: paths.folder.clone(), prefix: "", fd: root }];
    if let Some(fd) = utilities {
        folders.push(Folder { path: utilities_path, prefix: "Utilities/", fd });
    }
    for folder in &folders {
        remove_unwanted(folder, &wanted, &entry_directories, &mut changes);
    }
    for (name, target) in &wanted {
        let (folder, name) = match name.as_bytes().strip_prefix(UTILITIES_PREFIX) {
            Some(rest) => (folders.last(), OsStr::from_bytes(rest)),
            None => (folders.first(), name.as_os_str()),
        };
        if let Some(folder) = folder {
            place(folder, name, target, &entry_directories, &mut changes);
        }
    }
    changes
}

// One folder of links, held open, so a link is never made through a folder
// that was swapped for something else.
struct Folder {
    path: OsString,
    // Inside the Applications folder: "" or "Utilities/".
    prefix: &'static str,
    fd: OwnedFd,
}

impl Folder {
    fn inside(&self, name: &OsStr) -> OsString {
        let mut inside = OsString::from(self.prefix);
        inside.push(name);
        inside
    }

    fn describe(&self, name: &OsStr) -> String {
        joined(&self.path, name).to_string_lossy().into_owned()
    }
}

fn remove_unwanted(
    folder: &Folder,
    wanted: &BTreeMap<OsString, PathBuf>,
    entry_directories: &[PathBuf],
    changes: &mut Changes,
) {
    let names = match children(&folder.fd) {
        Ok(names) => names,
        Err(error) => {
            changes.errors.push(format!("{}: {}", folder.path.to_string_lossy(), text(error)));
            return;
        }
    };
    for name in names {
        if own_link_target(&folder.fd, &name, &folder.path, entry_directories).is_none() {
            continue;
        }
        let temporary = name.as_bytes().starts_with(TEMPORARY_PREFIX.as_bytes());
        // A wanted name pointing elsewhere is replaced in place, without a
        // moment in which it is missing.
        if !temporary && wanted.contains_key(&folder.inside(&name)) {
            continue;
        }
        match rustix::fs::unlinkat(&folder.fd, &name, AtFlags::empty()) {
            Err(error) if error != Errno::NOENT => {
                changes.errors.push(format!("{}: {}", folder.describe(&name), text(error)));
                continue;
            }
            _ => {}
        }
        if !temporary {
            changes.removed.push(folder.inside(&name));
        }
    }
}

// Adds the link, or points the tool's own link of that name at the target.
fn place(folder: &Folder, name: &OsStr, target: &Path, entry_directories: &[PathBuf], changes: &mut Changes) {
    let exists = rustix::fs::statat(&folder.fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok();
    if exists {
        match own_link_target(&folder.fd, name, &folder.path, entry_directories) {
            Some(current) if current.as_os_str() != target.as_os_str() => {}
            // Someone's own item of that name stays.
            _ => return,
        }
    }

    let temporary = format!("{TEMPORARY_PREFIX}{}", Uuid::generate().simple());
    if let Err(error) = rustix::fs::symlinkat(target, &folder.fd, temporary.as_str()) {
        changes.errors.push(format!("{}: {}", folder.describe(name), text(error)));
        return;
    }
    // A new name never takes the place of an item that appeared meanwhile.
    let moved = match exists {
        true => rustix::fs::renameat(&folder.fd, temporary.as_str(), &folder.fd, name),
        false => rustix::fs::renameat_with(&folder.fd, temporary.as_str(), &folder.fd, name, RenameFlags::NOREPLACE),
    };
    if let Err(error) = moved {
        let _ = rustix::fs::unlinkat(&folder.fd, temporary.as_str(), AtFlags::empty());
        if error != Errno::EXIST {
            changes.errors.push(format!("{}: {}", folder.describe(name), text(error)));
        }
        return;
    }
    changes.added.push(folder.inside(name));
}

// Opens Utilities, making it when it is missing: the group's to change, as
// the Applications folder is, whose default access list it takes on. None
// when something else has the name.
fn open_utilities(root: &OwnedFd, path: &OsStr, group: &str, changes: &mut Changes) -> Option<OwnedFd> {
    let path_text = path.to_string_lossy();
    let shared = Mode::from_raw_mode(0o2775);
    match rustix::fs::mkdirat(root, UTILITIES, shared) {
        Ok(()) => {
            let made = match open_folder(root, OsStr::new(UTILITIES)) {
                Ok(fd) => fd,
                Err(error) => {
                    changes.errors.push(format!("{path_text}: {}", text(error)));
                    return None;
                }
            };
            if users::effective_uid() == 0 {
                let gid = users::group_id(group);
                let given = gid.is_some_and(|gid| {
                    rustix::fs::fchown(&made, Some(Uid::ROOT), Some(Gid::from_raw(gid))).is_ok()
                });
                if !given {
                    changes.errors.push(format!("{path_text}: cannot give it to the group {group}"));
                }
            }
            // After the owner, whose change may clear the set-group-ID bit;
            // the mode given to mkdir went through the umask.
            if let Err(error) = rustix::fs::fchmod(&made, shared) {
                changes.errors.push(format!("{path_text}: {}", text(error)));
            }
            Some(made)
        }
        Err(Errno::EXIST) => match open_folder(root, OsStr::new(UTILITIES)) {
            Ok(fd) => Some(fd),
            Err(error) => {
                let error = if error == Errno::LOOP { Errno::NOTDIR } else { error };
                changes.errors.push(format!("{path_text}: {}", text(error)));
                None
            }
        },
        Err(error) => {
            changes.errors.push(format!("{path_text}: {}", text(error)));
            None
        }
    }
}

// What a link at `name` in the folder `directory` points to, made absolute,
// when it is a link to a desktop entry of the system: one of the tool's own.
fn own_link_target(
    directory: &OwnedFd,
    name: &OsStr,
    directory_path: &OsStr,
    entry_directories: &[PathBuf],
) -> Option<PathBuf> {
    let stat = rustix::fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Symlink {
        return None;
    }
    let target = rustix::fs::readlinkat(directory, name, Vec::new()).ok()?.into_bytes();
    // A target naming a folder (ending in /, /. or /..) is no entry.
    let last = target.rsplit(|&b| b == b'/').next().unwrap_or_default();
    if target.is_empty() || target.len() >= LONGEST_TARGET || matches!(last, b"" | b"." | b"..") {
        return None;
    }
    let target = PathBuf::from(OsString::from_vec(target));
    let target = match target.is_relative() {
        true => normalize(&Path::new(directory_path).join(target)),
        false => normalize(&target),
    };
    if target.extension() != Some(OsStr::new("desktop")) {
        return None;
    }
    let text = target.as_os_str().as_bytes();
    let inside = |root: &PathBuf| {
        let root = root.as_os_str().as_bytes();
        text.len() > root.len() && text.starts_with(root) && text[root.len()] == b'/'
    };
    entry_directories.iter().any(inside).then_some(target)
}

// The .desktop files under `root` and its subfolders, without following
// links to folders. A folder that may not be read is passed over; any other
// error ends the walk with what it found so far.
fn collect_entries(root: &Path, files: &mut Vec<PathBuf>) {
    fn walk(folder: &Path, files: &mut Vec<PathBuf>) -> Result<(), ()> {
        let listing = match fs::read_dir(folder) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
            Err(_) => return Err(()),
        };
        for item in listing {
            let item = item.map_err(|_| ())?;
            let path = item.path();
            if path.extension() == Some(OsStr::new("desktop")) && path.is_file() {
                files.push(path.clone());
            }
            if item.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&path, files)?;
            }
        }
        Ok(())
    }
    let _ = walk(root, files);
}

// The desktop file id: the path below its data folder with '/' made '-',
// without ".desktop".
fn entry_id(root: &Path, path: &Path) -> Option<OsString> {
    let relative = path.strip_prefix(root).ok()?.as_os_str().as_bytes();
    let stem = relative.strip_suffix(b".desktop")?;
    Some(OsString::from_vec(stem.iter().map(|&b| if b == b'/' { b'-' } else { b }).collect()))
}

// The names in a folder, but for . and ..
fn children(folder: &OwnedFd) -> Result<Vec<OsString>, Errno> {
    let listing = rustix::fs::Dir::read_from(folder)?;
    let mut names = Vec::new();
    for item in listing {
        let Ok(item) = item else { break };
        let name = item.file_name().to_bytes();
        if name != b"." && name != b".." {
            names.push(OsString::from_vec(name.to_vec()));
        }
    }
    Ok(names)
}

fn open_folder(at: impl AsFd, path: &OsStr) -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(at, path, flags, Mode::empty())
}

// "<folder>/<name>", as the folder was given.
fn joined(folder: &OsStr, name: &OsStr) -> OsString {
    let mut path = folder.to_owned();
    path.push("/");
    path.push(name);
    path
}

// The path with "." and ".." worked out and repeated slashes dropped,
// without asking the file system.
fn normalize(path: &Path) -> PathBuf {
    let mut parts: Vec<Component> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir) => {}
                _ => parts.push(component),
            },
            other => parts.push(other),
        }
    }
    parts.iter().collect()
}

fn text(error: Errno) -> String {
    error_text(&std::io::Error::from(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use danphe_base::file::{TemporaryDirectory, write_atomically};
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Fixture {
        root: TemporaryDirectory,
        folder: PathBuf,
        local: PathBuf,
        system: PathBuf,
        paths: Paths,
    }

    fn fixture() -> Fixture {
        let root = TemporaryDirectory::new(std::env::temp_dir(), "danphe-test-").unwrap();
        let folder = root.path().join("Applications");
        let local = root.path().join("local/applications");
        let system = root.path().join("share/applications");
        for path in [&folder, &local, &system] {
            fs::create_dir_all(path).unwrap();
        }
        let group = own_group();
        let paths = Paths { folder: folder.clone().into(), entry_directories: vec![local.clone(), system.clone()], group };
        Fixture { root, folder, local, system, paths }
    }

    fn own_group() -> String {
        let gid = users::current_gid();
        let groups = fs::read_to_string("/etc/group").unwrap();
        let line = groups.lines().find(|line| line.split(':').nth(2) == Some(&gid.to_string())).unwrap();
        line.split(':').next().unwrap().to_owned()
    }

    // An application's desktop entry in `directory`, at `name` below it.
    fn entry(directory: &Path, name: &str, categories: &str, extra: &str) {
        let contents =
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\nCategories={categories}\n{extra}");
        write_atomically(directory.join(name), contents).unwrap();
    }

    impl Fixture {
        fn target(&self, name: &str) -> String {
            fs::read_link(self.folder.join(name)).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default()
        }

        fn path(&self, path: &Path, name: &str) -> String {
            path.join(name).to_string_lossy().into_owned()
        }
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0)
    }

    fn is_link(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    }

    fn texts(names: &[OsString]) -> Vec<String> {
        names.iter().map(|name| name.to_string_lossy().into_owned()).collect()
    }

    fn sorted(names: &[OsString]) -> Vec<String> {
        let mut names = texts(names);
        names.sort();
        names
    }

    #[test]
    fn system_tools_go_to_utilities() {
        assert!(is_utility(&["System", "TerminalEmulator"], "danphe-terminal.desktop"));
        assert!(is_utility(&["System", "Monitor"], "danphe-system-monitor.desktop"));
        assert!(is_utility(&["System", "Utility", "Filesystem"], "danphe-disk-utility.desktop"));
        assert!(is_utility(&["Utility"], "danphe-screenshot.desktop"));
        assert!(is_utility(&["System", "Utility"], "input-methods.desktop"));
        assert!(is_utility(&["Settings"], "input-method-settings.desktop"));
        assert!(is_utility(&["Toolkit", "Settings", "HardwareSettings"], "printer-settings.desktop"));
        assert!(!is_utility(&["System", "FileTools", "FileManager"], "danphe-filemanager.desktop"));
        assert!(!is_utility(&["System", "PackageManager"], "danphe-store.desktop"));
        assert!(!is_utility(&["Network", "WebBrowser", "System"], "danphe-browser.desktop"));
        assert!(!is_utility(&["Settings"], "danphe-settings.desktop"));
        assert!(!is_utility(&["Settings", "System"], "danphe-settings.desktop"));
        assert!(!is_utility(&["Utility", "Calculator"], "danphe-calculator.desktop"));
        assert!(!is_utility(&["AudioVideo", "Video", "Recorder"], "danphe-camera.desktop"));
    }

    #[test]
    fn links_every_application_the_launchpad_shows() {
        let f = fixture();
        entry(&f.system, "camera.desktop", "AudioVideo;Video;", "");
        entry(&f.system, "terminal.desktop", "System;TerminalEmulator;", "");
        entry(&f.system, "files.desktop", "System;FileTools;FileManager;", "");
        entry(&f.system, "danphe-screenshot.desktop", "Utility;", "OnlyShowIn=Danphe;\n");
        entry(&f.system, "vim.desktop", "Utility;TextEditor;", "Terminal=true\n");
        entry(&f.system, "helper.desktop", "System;", "NoDisplay=true\n");
        entry(&f.system, "elsewhere.desktop", "Utility;", "OnlyShowIn=Other;\n");
        entry(&f.system, "missing.desktop", "Utility;", "TryExec=danphe-no-such-program\n");
        write_atomically(f.system.join("link.desktop"), "[Desktop Entry]\nType=Link\nName=Web\nURL=x\n").unwrap();
        fs::create_dir_all(f.system.join("vendor")).unwrap();
        entry(&f.system.join("vendor"), "tool.desktop", "Graphics;", "");
        // The first entry of an id wins, a hidden one too.
        entry(&f.local, "masked.desktop", "Utility;", "NoDisplay=true\n");
        entry(&f.system, "masked.desktop", "Utility;", "");
        entry(&f.local, "override.desktop", "Utility;", "");
        entry(&f.system, "override.desktop", "Utility;", "");

        let wanted = wanted_links(&f.paths);
        let names: Vec<String> = wanted.iter().map(|link| link.name.to_string_lossy().into_owned()).collect();
        assert_eq!(
            names,
            [
                "Utilities/danphe-screenshot.desktop",
                "Utilities/terminal.desktop",
                "camera.desktop",
                "files.desktop",
                "override.desktop",
                "vendor-tool.desktop"
            ]
        );

        let changes = sync(&f.paths);
        assert_eq!(changes.errors, Vec::<String>::new());
        assert!(changes.removed.is_empty());
        assert_eq!(sorted(&changes.added), names);

        let utilities = f.folder.join("Utilities");
        assert!(utilities.is_dir());
        assert!(!is_link(&utilities));
        assert_eq!(mode_of(&utilities), 0o2775);
        assert_eq!(f.target("camera.desktop"), f.path(&f.system, "camera.desktop"));
        assert_eq!(f.target("files.desktop"), f.path(&f.system, "files.desktop"));
        assert_eq!(f.target("override.desktop"), f.path(&f.local, "override.desktop"));
        assert_eq!(f.target("vendor-tool.desktop"), f.path(&f.system, "vendor/tool.desktop"));
        assert_eq!(f.target("Utilities/terminal.desktop"), f.path(&f.system, "terminal.desktop"));
        assert_eq!(f.target("Utilities/danphe-screenshot.desktop"), f.path(&f.system, "danphe-screenshot.desktop"));
        assert!(!f.folder.join("vim.desktop").exists());
        assert!(!f.folder.join("masked.desktop").exists());
    }

    #[test]
    fn leaves_everything_else_alone() {
        let f = fixture();
        entry(&f.system, "camera.desktop", "AudioVideo;", "");
        entry(&f.system, "notes.desktop", "Office;", "");
        write_atomically(f.folder.join("notes.txt"), "mine").unwrap();
        fs::create_dir_all(f.folder.join("Editor.app/Contents")).unwrap();
        fs::create_dir_all(f.folder.join(".danphe-staging-0123")).unwrap();
        symlink("/opt/elsewhere/tool.desktop", f.folder.join("Tool.desktop")).unwrap();
        symlink(f.root.path(), f.folder.join("Shortcut")).unwrap();
        // Someone's own item under a name the folder wants.
        write_atomically(f.folder.join("notes.desktop"), "my own launcher").unwrap();

        let changes = sync(&f.paths);
        assert!(changes.errors.is_empty());
        assert!(changes.removed.is_empty());
        assert_eq!(texts(&changes.added), ["camera.desktop"]);

        assert_eq!(fs::read_to_string(f.folder.join("notes.txt")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(f.folder.join("notes.desktop")).unwrap(), "my own launcher");
        assert!(f.folder.join("Editor.app/Contents").is_dir());
        assert!(f.folder.join(".danphe-staging-0123").is_dir());
        assert_eq!(f.target("Tool.desktop"), "/opt/elsewhere/tool.desktop");
        assert_eq!(f.target("Shortcut"), f.root.path().to_string_lossy());
    }

    #[test]
    fn moves_replaces_and_removes_its_own_links() {
        let f = fixture();
        entry(&f.system, "camera.desktop", "AudioVideo;", "");
        entry(&f.system, "terminal.desktop", "System;TerminalEmulator;", "");
        entry(&f.system, "files.desktop", "System;FileManager;", "");
        fs::create_dir_all(f.folder.join("Utilities")).unwrap();
        // In the wrong folder.
        symlink(f.system.join("camera.desktop"), f.folder.join("Utilities/camera.desktop")).unwrap();
        symlink(f.system.join("terminal.desktop"), f.folder.join("terminal.desktop")).unwrap();
        // Pointing at another entry.
        symlink(f.system.join("camera.desktop"), f.folder.join("files.desktop")).unwrap();
        // For an application no longer installed, one of them relative.
        symlink(f.system.join("gone.desktop"), f.folder.join("gone.desktop")).unwrap();
        symlink("../share/applications/old.desktop", f.folder.join("old.desktop")).unwrap();
        // Left by a run that stopped.
        symlink(f.system.join("camera.desktop"), f.folder.join(".danphe-sync-0123")).unwrap();
        // Links to folders and to what only looks like an entry stay.
        symlink(format!("{}/", f.path(&f.system, "camera.desktop")), f.folder.join("slash.desktop")).unwrap();
        symlink(f.system.join("camera.desktop/."), f.folder.join("dot.desktop")).unwrap();
        symlink(format!("{}-extra/x.desktop", f.system.display()), f.folder.join("beside.desktop")).unwrap();

        let changes = sync(&f.paths);
        assert!(changes.errors.is_empty());
        assert_eq!(
            sorted(&changes.removed),
            ["Utilities/camera.desktop", "gone.desktop", "old.desktop", "terminal.desktop"]
        );
        assert_eq!(sorted(&changes.added), ["Utilities/terminal.desktop", "camera.desktop", "files.desktop"]);

        assert_eq!(f.target("camera.desktop"), f.path(&f.system, "camera.desktop"));
        assert_eq!(f.target("files.desktop"), f.path(&f.system, "files.desktop"));
        assert_eq!(f.target("Utilities/terminal.desktop"), f.path(&f.system, "terminal.desktop"));
        for gone in ["Utilities/camera.desktop", "terminal.desktop", "gone.desktop", "old.desktop", ".danphe-sync-0123"] {
            assert!(!is_link(&f.folder.join(gone)), "{gone}");
        }
        for kept in ["slash.desktop", "dot.desktop", "beside.desktop"] {
            assert!(is_link(&f.folder.join(kept)), "{kept}");
        }
    }

    #[test]
    fn follows_installs_and_removals() {
        let f = fixture();
        entry(&f.system, "camera.desktop", "AudioVideo;", "");
        assert!(sync(&f.paths).errors.is_empty());

        let again = sync(&f.paths);
        assert!(again.added.is_empty());
        assert!(again.removed.is_empty());
        assert!(again.errors.is_empty());

        entry(&f.system, "monitor.desktop", "System;Monitor;", "");
        fs::remove_file(f.system.join("camera.desktop")).unwrap();
        let changes = sync(&f.paths);
        assert!(changes.errors.is_empty());
        assert_eq!(texts(&changes.added), ["Utilities/monitor.desktop"]);
        assert_eq!(texts(&changes.removed), ["camera.desktop"]);
        assert!(!is_link(&f.folder.join("camera.desktop")));
    }

    #[test]
    fn without_utilities_everything_shows_at_the_top() {
        let f = fixture();
        entry(&f.system, "terminal.desktop", "System;TerminalEmulator;", "");
        write_atomically(f.folder.join("Utilities"), "a file of someone's").unwrap();

        let changes = sync(&f.paths);
        let utilities = f.folder.join("Utilities").to_string_lossy().into_owned();
        assert_eq!(changes.errors, [format!("{utilities}: Not a directory")]);
        assert_eq!(texts(&changes.added), ["terminal.desktop"]);
        assert_eq!(f.target("terminal.desktop"), f.path(&f.system, "terminal.desktop"));
        assert_eq!(fs::read_to_string(f.folder.join("Utilities")).unwrap(), "a file of someone's");
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let mut f = fixture();
        let nowhere = f.root.path().join("Nowhere");
        f.paths.folder = nowhere.clone().into();
        entry(&f.system, "camera.desktop", "AudioVideo;", "");
        let changes = sync(&f.paths);
        assert_eq!(changes.errors, [format!("{}: No such file or directory", nowhere.display())]);
        assert!(changes.added.is_empty());
        assert!(!nowhere.exists());
    }

    #[test]
    fn works_paths_out_as_text() {
        assert_eq!(normalize(Path::new("/a//b/./c/../d")), Path::new("/a/b/d"));
        assert_eq!(normalize(Path::new("/../a")), Path::new("/a"));
        assert_eq!(normalize(Path::new("/usr/share/applications/")), Path::new("/usr/share/applications"));
        let root = Path::new("/usr/share/applications");
        assert_eq!(entry_id(root, &root.join("vendor/x.desktop")), Some("vendor-x".into()));
        assert_eq!(entry_id(root, &root.join("x.txt")), None);
    }
}
