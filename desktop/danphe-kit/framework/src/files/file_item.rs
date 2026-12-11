// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A file or folder with what was read about it.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock};

use danphe_base::locale::{DataSizeFormat, Locale};

use super::applications_folder;
use super::file_system_url::local_path_of;
use super::local_file_system::LocalFileSystem;
use super::mime;
use super::mime_sniffer;
use super::path_utils::{absolute_path_of, c_path, clean_path, os};
use super::trash_directory::{read_trash_info, trash_directory};
use super::url::Url;
use super::user_paths::{UserDirectory, user_directory};

/// Which of a file's times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileTime {
    CreationTime,
    ModificationTime,
    AccessTime,
}

/// Descriptions and icon names by MIME type, shared by the items of one
/// listing.
pub type TypeDetails = HashMap<String, (String, String)>;

// What prepare_metadata() saw, so a later listing can compare without
// reading the item, which other threads may share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Stamp {
    size: i64,
    modified: i64,
    changed: i64,
    // Set only for a directory or regular file; links are followed.
    kind: u32,
}

#[derive(Clone, Debug, Default)]
struct Stat {
    read: bool,
    exists: bool,
    link: bool,
    file: bool,
    dir: bool,
    writable: bool,
    // The kind of special file, as st_mode has it; 0 for none.
    special: u32,
    size: u64,
    birth: Option<i64>,
    access: i64,
    modified: i64,
    changed: i64,
}

#[derive(Clone, Debug, Default)]
struct Data {
    url: Url,
    name: OsString,
    local_path: PathBuf,
    stat: OnceLock<Stat>,
    stamp: Stamp,
    mime_type: String,
    display_name: String,
    icon_name: String,
    type_description: String,
    // The language the description was read for.
    description_locale: Option<String>,
    target_url: Url,
    original_path: PathBuf,
    deletion_time: Option<i64>,
}

static EMPTY_URL: LazyLock<Url> = LazyLock::new(Url::default);
const STATX_ATTR_MOUNT_ROOT: u64 = 0x2000;

fn milliseconds(time: &libc::statx_timestamp) -> i64 {
    time.tv_sec * 1000 + i64::from(time.tv_nsec) / 1_000_000
}

pub(crate) fn statx(folder: i32, path: &std::ffi::CStr, flags: i32, mask: u32) -> Option<libc::statx> {
    // SAFETY: a terminated path and a buffer of our own.
    let mut st: libc::statx = unsafe { std::mem::zeroed() };
    (unsafe { libc::statx(folder, path.as_ptr(), flags, mask, &mut st) } == 0).then_some(st)
}

pub(crate) fn is_mount_root(st: &libc::statx) -> Option<bool> {
    (st.stx_attributes_mask & STATX_ATTR_MOUNT_ROOT != 0).then_some(st.stx_attributes & STATX_ATTR_MOUNT_ROOT != 0)
}

// The link and its target's stat, and write access; no accessor uses read
// or execute access.
fn read_stat(path: &[u8]) -> Stat {
    let mut result = Stat { read: true, ..Stat::default() };
    if path.is_empty() {
        return result;
    }
    let c = c_path(path);
    let mask = libc::STATX_BASIC_STATS | libc::STATX_BTIME;
    let Some(own) = statx(libc::AT_FDCWD, &c, libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT, mask) else {
        return result;
    };
    let kind = |st: &libc::statx| u32::from(st.stx_mode) & libc::S_IFMT;
    result.link = kind(&own) == libc::S_IFLNK;
    let used = if result.link { statx(libc::AT_FDCWD, &c, libc::AT_NO_AUTOMOUNT, mask) } else { Some(own) };
    let info = used.unwrap_or(own);
    result.exists = used.is_some();
    result.file = used.is_some() && kind(&info) == libc::S_IFREG;
    result.dir = used.is_some() && kind(&info) == libc::S_IFDIR;
    if used.is_some() && !result.file && !result.dir {
        result.special = kind(&info);
    }
    result.size = info.stx_size;
    if info.stx_mask & libc::STATX_BTIME != 0 {
        result.birth = Some(milliseconds(&info.stx_btime));
    }
    result.access = milliseconds(&info.stx_atime);
    result.modified = milliseconds(&info.stx_mtime);
    result.changed = milliseconds(&info.stx_ctime);
    result.writable = result.exists
        && (super::path_utils::access(path, libc::W_OK) || (result.dir && applications_folder::needs_helper(path)));
    result
}

/// A file or folder with what was read about it. Clones share their data
/// until one of them changes, so lists of thousands of items clone cheaply.
///
/// Times are milliseconds since the epoch: nothing here converts to local
/// time.
#[derive(Clone, Debug, Default)]
pub struct FileItem {
    d: Option<Arc<Data>>,
}

impl FileItem {
    /// Reads the file's metadata, and for an item at the top of a trash its
    /// info file; a null item for a URL the local file system does not serve.
    pub fn new(url: &Url) -> FileItem {
        let Ok(path) = local_path_of(url) else { return FileItem::default() };
        let mut data = Data {
            url: url.clone(),
            name: url.file_name().to_owned(),
            local_path: PathBuf::from(os(path.clone())),
            ..Data::default()
        };
        let _ = data.stat.set(read_stat(&path));
        if url.scheme() == "trash" && url.path() != "/" {
            let Ok((trash, name)) = trash_directory(url) else { return FileItem::default() };
            if !name.is_empty() && !name.contains(&b'/') {
                if let Some(info) = read_trash_info(&trash, &name) {
                    data.original_path = PathBuf::from(os(info.path));
                    data.deletion_time = info.deletion_time;
                }
            }
        }
        FileItem { d: Some(Arc::new(data)) }
    }

    // For a child a listing found in a folder it already resolved; name is
    // the URL's file name.
    pub(crate) fn child(url: Url, local_path: Vec<u8>, name: Vec<u8>) -> FileItem {
        FileItem {
            d: Some(Arc::new(Data {
                url,
                name: os(name),
                local_path: PathBuf::from(os(local_path)),
                ..Data::default()
            })),
        }
    }

    pub(crate) fn set_trash_info(&mut self, original_path: Vec<u8>, deletion_time: Option<i64>) {
        let data = self.detach();
        data.original_path = PathBuf::from(os(original_path));
        data.deletion_time = deletion_time;
    }

    fn detach(&mut self) -> &mut Data {
        Arc::make_mut(self.d.get_or_insert_with(|| Arc::new(Data::default())))
    }

    pub fn url(&self) -> &Url {
        self.d.as_ref().map_or(&EMPTY_URL, |d| &d.url)
    }

    pub fn most_local_url(&self) -> Url {
        Url::from_local_file(self.local_path())
    }

    pub fn local_path(&self) -> &Path {
        self.d.as_ref().map_or(Path::new(""), |d| &d.local_path)
    }

    fn path_bytes(&self) -> &[u8] {
        self.local_path().as_os_str().as_bytes()
    }

    /// The URL's file name, as the listing decoded it.
    pub fn name(&self) -> &OsStr {
        self.d.as_ref().map_or(OsStr::new(""), |d| &d.name)
    }

    /// The display name, else the name.
    pub fn text(&self) -> OsString {
        match &self.d {
            Some(d) if !d.display_name.is_empty() => OsString::from(&d.display_name),
            _ => self.name().to_owned(),
        }
    }

    pub fn set_display_name(&mut self, name: &str) {
        self.detach().display_name = name.to_owned();
    }

    pub fn set_icon_name(&mut self, icon: &str) {
        self.detach().icon_name = icon.to_owned();
    }

    /// A type known from more than the name and contents, such as a folder
    /// that is an application bundle; its description comes with it.
    pub fn set_mime_type(&mut self, kind: &str) {
        let description = mime::description(kind);
        let data = self.detach();
        data.mime_type = kind.to_owned();
        data.type_description = description;
        data.description_locale = Some(Locale::system().name());
    }

    pub fn target_url(&self) -> Url {
        self.d.as_ref().map(|d| d.target_url.clone()).unwrap_or_default()
    }

    pub fn set_target_url(&mut self, url: Url) {
        self.detach().target_url = url;
    }

    pub fn is_null(&self) -> bool {
        self.d.is_none()
    }

    pub fn is_local_file(&self) -> bool {
        self.d.as_ref().is_some_and(|d| d.url.is_local_file())
    }

    // Read on first use for an item a listing has not prepared.
    fn stat(&self) -> Stat {
        match &self.d {
            None => Stat::default(),
            Some(d) => d.stat.get_or_init(|| read_stat(d.local_path.as_os_str().as_bytes())).clone(),
        }
    }

    /// Links followed, so a broken link is neither file nor folder.
    pub fn exists(&self) -> bool {
        self.stat().exists
    }

    pub fn is_file(&self) -> bool {
        self.stat().file
    }

    pub fn is_dir(&self) -> bool {
        self.stat().dir
    }

    pub fn is_link(&self) -> bool {
        self.stat().link
    }

    pub fn is_hidden(&self) -> bool {
        if self.d.is_none() {
            return false;
        }
        let path = self.path_bytes();
        match path.iter().rposition(|&c| c == b'/') {
            None => path.first() == Some(&b'.'),
            Some(slash) => is_hidden_name(os_str_of(if slash == 0 { b"/" } else { &path[..slash] }), os_str_of(&path[slash + 1..])),
        }
    }

    pub fn is_writable(&self) -> bool {
        self.stat().writable
    }

    pub fn is_desktop_file(&self) -> bool {
        self.name().as_bytes().ends_with(b".desktop")
    }

    pub fn size(&self) -> u64 {
        self.stat().size
    }

    /// For an item at the top of a trash, where it was trashed from, as its
    /// info file says; empty otherwise.
    pub fn original_path(&self) -> PathBuf {
        self.d.as_ref().map(|d| d.original_path.clone()).unwrap_or_default()
    }

    /// And when.
    pub fn deletion_time(&self) -> Option<i64> {
        self.d.as_ref().and_then(|d| d.deletion_time)
    }

    /// Nothing when the file system keeps no such time.
    pub fn time(&self, which: FileTime) -> Option<i64> {
        let info = self.stat();
        if !info.read || (!info.exists && !info.link) {
            return None;
        }
        match which {
            FileTime::CreationTime => info.birth,
            FileTime::AccessTime => Some(info.access),
            FileTime::ModificationTime => Some(info.modified),
        }
    }

    /// Reads the metadata the accessors use and detects the type.
    pub fn prepare_metadata(&mut self) {
        self.prepare_metadata_from(&FileItem::default(), None);
    }

    /// The same, but when `previous` is this file, unchanged, its type, icon
    /// and names are kept instead; returns whether they were.
    pub fn prepare_metadata_from(&mut self, previous: &FileItem, details: Option<&mut TypeDetails>) -> bool {
        if self.is_null() {
            return false;
        }
        let path = self.path_bytes().to_vec();
        let data = self.detach();
        let stat = read_stat(&path);
        data.stamp = Stamp::default();
        if stat.dir || stat.file {
            data.stamp = Stamp {
                size: stat.size as i64,
                modified: stat.modified,
                changed: stat.changed,
                kind: (if stat.dir { 1 } else { 2 }) | (if stat.link { 4 } else { 0 }),
            };
        }
        data.stat = OnceLock::from(stat);

        // Content sniffing reads the file; the same entry with the same size
        // and times has the same contents.
        if let Some(old) = &previous.d {
            if data.stamp.kind != 0 && data.stamp == old.stamp && data.url == old.url {
                data.mime_type = old.mime_type.clone();
                data.type_description = old.type_description.clone();
                data.description_locale = old.description_locale.clone();
                data.icon_name = old.icon_name.clone();
                data.display_name = old.display_name.clone();
                data.target_url = old.target_url.clone();
                return true;
            }
        }
        self.detect_type(details);
        false
    }

    fn detect_type(&mut self, details: Option<&mut TypeDetails>) {
        let stat = self.stat();
        let path = self.path_bytes().to_vec();
        let mime_type = if stat.dir {
            "inode/directory".to_owned()
        } else if stat.file {
            // mime::type_for_file() would stat the file again to rule out devices.
            mime_sniffer::mime_type_for_file(&path)
        } else {
            match stat.special {
                libc::S_IFCHR => "inode/chardevice".to_owned(),
                libc::S_IFBLK => "inode/blockdevice".to_owned(),
                libc::S_IFIFO => "inode/fifo".to_owned(),
                libc::S_IFSOCK => "inode/socket".to_owned(),
                _ => mime_sniffer::mime_type_for_file(&path),
            }
        };

        // A type's description and icon cost a database lookup each, and the
        // description a walk over the languages.
        let (description, type_icon) = match details {
            Some(details) => match details.get(&mime_type) {
                Some(known) => known.clone(),
                None => {
                    let found = (mime::description(&mime_type), mime::icon_name(&mime_type));
                    details.insert(mime_type.clone(), found.clone());
                    found
                }
            },
            None => (mime::description(&mime_type), mime::icon_name(&mime_type)),
        };

        // A folder's own icon: the standard folder's, else "folder".
        let folder_icon = if stat.dir {
            let standard = standard_folder_icon_name(self.local_path());
            if standard.is_empty() { "folder".to_owned() } else { standard }
        } else {
            String::new()
        };
        let locale = Locale::system().name();
        let data = self.detach();
        data.mime_type = mime_type;
        data.description_locale = Some(locale);
        data.type_description = description;
        if data.icon_name.is_empty() {
            data.icon_name = if stat.dir { folder_icon } else { type_icon };
        }
    }

    /// The canonical MIME type; detected now for an item not prepared.
    pub fn mimetype(&self) -> String {
        let Some(d) = &self.d else { return String::new() };
        if !d.mime_type.is_empty() {
            return d.mime_type.clone();
        }
        mime::type_for_file(&d.local_path)
    }

    pub fn type_description(&self) -> String {
        let Some(d) = &self.d else { return String::new() };
        // Read again in the new language after the session's changed.
        if d.description_locale.as_deref() != Some(Locale::system().name().as_str()) {
            return mime::description(&d.mime_type);
        }
        d.type_description.clone()
    }

    pub fn icon_name(&self) -> String {
        if let Some(d) = &self.d {
            if !d.icon_name.is_empty() {
                return d.icon_name.clone();
            }
        }
        if !self.is_dir() {
            return if self.is_null() { String::new() } else { mime::icon_name(&self.mimetype()) };
        }
        let standard = standard_folder_icon_name(self.local_path());
        if standard.is_empty() { "folder".to_owned() } else { standard }
    }

    /// Whether both were prepared from a file or directory of the same kind,
    /// size and times, which answers for size(), is_dir(), is_link() and the
    /// modification time.
    pub fn same_stat(&self, other: &FileItem) -> bool {
        match (&self.d, &other.d) {
            (Some(a), Some(b)) => a.stamp.kind != 0 && a.stamp == b.stamp,
            _ => false,
        }
    }
}

/// The same data, not merely equal.
impl PartialEq for FileItem {
    fn eq(&self, other: &Self) -> bool {
        match (&self.d, &other.d) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

pub type FileItemList = Vec<FileItem>;

fn os_str_of(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// In powers of 1000 in the session's locale, as file sizes are read
/// everywhere else: "999 bytes", "450 kB", "1.5 MB", "2.25 GB".
pub fn convert_size(size: u64) -> String {
    // Whole kilobytes, then one decimal for megabytes and two above.
    let decimals = if size < 1000 * 1000 {
        0
    } else if size < 1000 * 1000 * 1000 {
        1
    } else {
        2
    };
    Locale::system().formatted_data_size(size as i64, decimals, DataSizeFormat::Si)
}

/// Whether an item called `name`, in the folder at the local path `folder`,
/// is left out of listings unless hidden files are shown: a name that starts
/// with a dot, or one of the system's own folders and files at the top of
/// the disk, which hold programs and settings rather than people's files.
pub fn is_hidden_name(folder: impl AsRef<OsStr>, name: impl AsRef<OsStr>) -> bool {
    let (folder, name) = (folder.as_ref().as_bytes(), name.as_ref().as_bytes());
    if name.first() == Some(&b'.') {
        return true;
    }
    if folder.is_empty() || folder.iter().any(|&c| c != b'/') {
        return false;
    }
    // The top of the disk shows the Applications folder and the homes; what
    // else the system keeps there stays out of sight, folders anyone makes
    // there do not.
    const SYSTEM: &[&[u8]] = &[
        b"Volumes", b"bin", b"boot", b"cdrom", b"dev", b"etc", b"initrd.img", b"initrd.img.old", b"lib", b"lib32",
        b"lib64", b"libx32", b"lost+found", b"media", b"mnt", b"opt", b"proc", b"root", b"run", b"sbin", b"snap",
        b"srv", b"swapfile", b"sys", b"tmp", b"usr", b"var", b"vmlinuz", b"vmlinuz.old",
    ];
    SYSTEM.contains(&name)
}

/// Empty unless `path` is the home folder or an XDG user folder, as they
/// were on the first call.
pub fn standard_folder_icon_name(path: impl AsRef<Path>) -> String {
    let path = path.as_ref().as_os_str().as_bytes();
    if path.is_empty() {
        return String::new();
    }
    // user-dirs.dirs is read once per process: the session writes it before
    // it starts anything that shows files.
    static ICONS: LazyLock<HashMap<Vec<u8>, &'static str>> = LazyLock::new(|| {
        let folders = [
            (UserDirectory::Desktop, "folder-desktop"),
            (UserDirectory::Documents, "folder-documents"),
            (UserDirectory::Downloads, "folder-download"),
            (UserDirectory::Music, "folder-music"),
            (UserDirectory::Pictures, "folder-picture"),
            (UserDirectory::Videos, "folder-video"),
            (UserDirectory::Templates, "folder-templates"),
            (UserDirectory::PublicShare, "folder-publicshare"),
        ];
        let mut result = HashMap::new();
        // Home first: disabled XDG folders resolve to the home folder itself.
        result.insert(clean_path(danphe_base::paths::home().as_bytes()), "folder-home");
        for (location, icon) in folders {
            let standard = user_directory(location);
            if !standard.is_empty() {
                result.entry(clean_path(standard.as_bytes())).or_insert(icon);
            }
        }
        result
    });
    ICONS.get(&clean_path(path)).map(|icon| (*icon).to_owned()).unwrap_or_default()
}

pub fn is_standard_folder(url: &Url) -> bool {
    url.is_local_file() && !standard_folder_icon_name(url.to_local_file()).is_empty()
}

/// Whether a standard folder may be moved there: only one that is not the
/// home folder, into the home folder.
pub fn can_move_standard_folder_to(source: &Url, destination: &Url) -> bool {
    if !is_standard_folder(source) {
        return true;
    }
    let home = danphe_base::paths::home();
    if home.is_empty() || !source.is_local_file() || !destination.is_local_file() {
        return false;
    }
    let home = clean_path(home.as_bytes());
    clean_path(source.to_local_file().as_os_str().as_bytes()) != home
        && clean_path(destination.to_local_file().as_os_str().as_bytes()) == home
}

/// Whether every item's folder lets items be moved out of it.
#[allow(dead_code)]
pub(crate) fn supports_moving(items: &[FileItem]) -> bool {
    !items.is_empty()
        && items.iter().all(|item| {
            !item.is_null() && LocalFileSystem::can_change(os_str_of(&absolute_path_of(item.path_bytes())))
        })
}
