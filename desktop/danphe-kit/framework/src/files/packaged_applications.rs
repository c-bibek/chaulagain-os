// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The applications the Applications folder shows for installed packages:
//! a link the system keeps there, in the folder itself or in its Utilities
//! folder, to a desktop entry a package brought. Moving one to the Trash
//! removes its package, and the Trash keeps a record of it instead, a
//! desktop file Put Back installs the package again from.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use danphe_base::desktop_entry::DesktopEntry;

use super::applications_folder;
use super::error::{Error, Result};
use super::operation_context::OperationContext;
use super::path_utils::{absolute_file_path, absolute_path_of, c_path, canonical_path, clean_path, concat, file_name_of, lstat, make_path, os, stat};
use super::posix::{is_lnk, is_reg};
use super::trash_directory::home_trash_root;
use crate::i18n::tr;

const UTILITIES: &[u8] = b"Utilities";
const PACKAGE_KEY: &str = "X-Danphe-Package";
const VERSION_KEY: &str = "X-Danphe-Package-Version";
const SIZE_KEY: &str = "X-Danphe-Package-Installed-Size";
// No desktop entry or record comes near; anything larger is not one.
const MAXIMUM_RECORD: i64 = 1024 * 1024;
const MAXIMUM_ICON: i64 = 8 * 1024 * 1024;

/// Where the system keeps what these rely on; tests point them at folders
/// of their own.
#[derive(Clone, Debug)]
pub struct Locations {
    /// The desktop entries of the system, which the links point into.
    pub entry_directories: Vec<String>,
    /// Icon themes, and the plain icons beside them.
    pub icons: String,
    pub pixmaps: String,
    /// A trashed application's icon, kept while its record is in the Trash;
    /// empty for ~/.cache/danphe/trashed-applications.
    pub icon_cache: String,
}

impl Default for Locations {
    fn default() -> Self {
        Locations {
            entry_directories: vec!["/usr/local/share/applications".to_owned(), "/usr/share/applications".to_owned()],
            icons: "/usr/share/icons".to_owned(),
            pixmaps: "/usr/share/pixmaps".to_owned(),
            icon_cache: String::new(),
        }
    }
}

static LOCATIONS: Mutex<Option<Locations>> = Mutex::new(None);

pub fn locations() -> Locations {
    LOCATIONS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

pub fn set_locations(locations: Locations) {
    *LOCATIONS.lock().unwrap_or_else(|e| e.into_inner()) = Some(locations);
}

pub fn icon_cache_folder() -> String {
    let folder = locations().icon_cache;
    if folder.is_empty() { format!("{}/danphe/trashed-applications", super::user_paths::cache_home()) } else { folder }
}

/// What a removal or an installation came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The administrator did not agree, or the password prompt was closed.
    Cancelled,
    /// Other installed packages need the package; nothing was removed.
    NeededByOthers,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageDetails {
    pub version: String,
    /// dpkg's Installed-Size, in KiB; 0 when not known.
    pub installed_size: u64,
}

/// The package system and the session, as the decisions here use them.
/// Called on the operations' threads.
pub trait Backend: Send + Sync {
    /// The package the file came with; empty when none.
    fn owner(&self, path: &Path) -> String;
    /// Whether the system cannot do without the package: Danphe ships it, or
    /// the package system says it is essential or required.
    fn is_built_in(&self, package: &str) -> bool;
    /// Whether the application with this desktop id is open.
    fn is_running(&self, id: &str) -> bool;
    fn details(&self, package: &str) -> PackageDetails;
    /// Each may wait for an administrator's password.
    fn remove(&self, package: &str, ctx: &mut OperationContext) -> Outcome;
    fn install(&self, package: &str, ctx: &mut OperationContext) -> Outcome;
}

static BACKEND: Mutex<Option<Arc<dyn Backend>>> = Mutex::new(None);

/// dpkg, PackageKit and the session's AppRuntime, or the tests' own.
pub fn backend() -> Arc<dyn Backend> {
    let mut slot = BACKEND.lock().unwrap_or_else(|e| e.into_inner());
    slot.get_or_insert_with(super::package_backend::system_backend).clone()
}

/// Tests' own; None brings the system's back.
pub fn set_backend(backend: Option<Arc<dyn Backend>>) {
    *BACKEND.lock().unwrap_or_else(|e| e.into_inner()) = backend;
}

/// An application of the Applications folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    /// In the Applications folder or its Utilities folder.
    pub link: PathBuf,
    /// The desktop entry it points to, inside a system entry directory.
    pub entry: PathBuf,
    /// The desktop id without ".desktop", as AppRuntime knows the application.
    pub id: String,
}

fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(os(bytes.to_vec()))
}

// Whether path is a file inside one of the system's entry directories, as
// written or with its links resolved.
fn is_system_entry(path: &[u8]) -> bool {
    if !path.ends_with(b".desktop") {
        return false;
    }
    for directory in locations().entry_directories {
        for root in [clean_path(directory.as_bytes()), canonical_path(directory.as_bytes())] {
            if !root.is_empty() && path.starts_with(&concat(&root, b"/")) {
                return true;
            }
        }
    }
    false
}

// Whether the folder is the Applications folder or its Utilities folder.
fn is_applications_folder(folder: &[u8]) -> bool {
    let applications = applications_folder::folder();
    folder == applications || folder == concat(&concat(&applications, b"/"), UTILITIES)
}

/// The application at path, when it is one: a link of the system's in the
/// Applications folder.
pub fn find(path: impl AsRef<OsStr>) -> Option<Application> {
    let link = absolute_file_path(path.as_ref().as_bytes());
    let name = file_name_of(&link).to_vec();
    if !name.ends_with(b".desktop") || name.len() <= 8 || !lstat(&link).is_some_and(|st| is_lnk(&st)) {
        return None;
    }
    let folder = canonical_path(&absolute_path_of(&link));
    if !is_applications_folder(&folder) {
        return None;
    }
    // The link names the entry in its directory; an entry that is itself a
    // link leads elsewhere, so the link is only resolved when it has to be.
    let target = std::fs::read_link(path_of(&link)).ok()?;
    let target = target.as_os_str().as_bytes();
    if target.is_empty() || target.len() >= libc::PATH_MAX as usize {
        return None;
    }
    let mut entry = clean_path(&if target.first() == Some(&b'/') { target.to_vec() } else { concat(&concat(&folder, b"/"), target) });
    if !is_system_entry(&entry) {
        entry = canonical_path(&link);
    }
    if entry.is_empty() || !is_system_entry(&entry) || !stat(&entry).is_some_and(|st| is_reg(&st)) {
        return None;
    }
    // By the folder's own path, which Put Back recognises it by.
    let id = String::from_utf8_lossy(&name[..name.len() - 8]).into_owned();
    Some(Application { link: path_of(&concat(&concat(&folder, b"/"), &name)), entry: path_of(&entry), id })
}

// A regular file of a size a desktop file can have.
fn read_small_file(path: &[u8], limit: i64) -> Option<String> {
    let st = stat(path)?;
    if !is_reg(&st) || st.st_size > limit {
        return None;
    }
    std::fs::read(path_of(path)).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

// Each line of the [Desktop Entry] group, with its key.
fn entry_lines(contents: &str, mut visit: impl FnMut(&str, &str)) {
    let mut in_entry = false;
    for raw in contents.split('\n') {
        let line = raw.trim_end_matches(['\r', ' ', '\t']).trim_start_matches([' ', '\t']);
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(equals) = line.find('=') else { continue };
        let key = line[..equals].trim_end_matches([' ', '\t']);
        let value = line[equals + 1..].trim_start_matches([' ', '\t']);
        visit(key, value);
    }
}

fn entry_value(contents: &str, wanted: &str) -> String {
    let mut result = None;
    entry_lines(contents, |key, value| {
        if result.is_none() && key == wanted {
            result = Some(value.to_owned());
        }
    });
    result.unwrap_or_default()
}

// A name as dpkg allows it, so nothing else reaches PackageKit.
fn is_package_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 2 || !(bytes[0].is_ascii_digit() || bytes[0].is_ascii_lowercase()) {
        return false;
    }
    bytes.iter().all(|&c| c.is_ascii_digit() || c.is_ascii_lowercase() || matches!(c, b'+' | b'-' | b'.'))
}

// The application's name in the session language, for messages.
fn display_name(id: &str, path: &Path, contents: &str) -> String {
    let language = danphe_base::language::display_language();
    DesktopEntry::parse(id, &path.to_string_lossy(), contents, &language)
        .filter(|entry| !entry.name.is_empty())
        .map(|entry| entry.name)
        .unwrap_or_else(|| id.to_owned())
}

/// A record's contents: the entry's own text with the package's name and
/// details added, and the icon it names swapped for the kept copy.
pub fn record_contents(entry: &str, package: &str, details: &PackageDetails, icon: &str) -> String {
    let mut result = String::new();
    let mut in_entry = false;
    let mut added = false;
    let add_keys = |result: &mut String, added: &mut bool| {
        result.push_str(&format!("{PACKAGE_KEY}={package}\n"));
        if !details.version.is_empty() {
            result.push_str(&format!("{VERSION_KEY}={}\n", details.version));
        }
        if details.installed_size != 0 {
            result.push_str(&format!("{SIZE_KEY}={}\n", details.installed_size));
        }
        *added = true;
    };

    let mut lines: Vec<&str> = entry.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for line in lines {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.starts_with('[') {
            if in_entry && !added {
                add_keys(&mut result, &mut added);
            }
            in_entry = trimmed.starts_with("[Desktop Entry]");
        } else if in_entry {
            let key = trimmed[..trimmed.find('=').unwrap_or(trimmed.len())].trim_end_matches([' ', '\t']);
            // The record's keys are its own, whatever the entry said.
            if key.starts_with(PACKAGE_KEY) {
                continue;
            }
            if key == "Icon" && !icon.is_empty() {
                result.push_str(&format!("Icon={icon}\n"));
                continue;
            }
        }
        result.push_str(line);
        result.push('\n');
    }
    if in_entry && !added {
        add_keys(&mut result, &mut added);
    }
    result
}

// The size an icon file is drawn at without scaling: a PNG's width, its
// sized folder's number in the theme for other files; 0 when not known.
fn icon_size(path: &Path, theme: &Path) -> i64 {
    if path.extension().is_some_and(|extension| extension == "png") {
        if let Ok(mut file) = std::fs::File::open(path) {
            use std::io::Read;
            let mut header = [0u8; 24];
            if file.read_exact(&mut header).is_ok() && &header[1..4] == b"PNG" {
                return i64::from(u32::from_be_bytes([header[16], header[17], header[18], header[19]]) as i32);
            }
        }
    }
    let relative = path.parent().and_then(|parent| parent.strip_prefix(theme).ok()).map(Path::to_path_buf).unwrap_or_default();
    for part in relative.components() {
        let text = part.as_os_str().as_bytes();
        let digits = text.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && (digits == text.len() || text[digits] == b'x' || text[digits] == b'@') {
            let mut size: i64 = 0;
            for &c in &text[..digits] {
                size = size.wrapping_mul(10).wrapping_add(i64::from(c - b'0'));
            }
            return size as i32 as i64;
        }
    }
    0
}

#[derive(Clone)]
struct Candidate {
    scalable: bool,
    size: i64,
    vector: bool,
    // Not in a folder for screens of more pixels.
    plain: bool,
    path: PathBuf,
}

fn find_theme_icon(theme: &Path, name: &str) -> Option<PathBuf> {
    let key = |c: &Candidate| (c.scalable, c.size, c.vector, c.plain);
    let better = |a: &Candidate, b: &Candidate| {
        if key(a) != key(b) { key(a) > key(b) } else { a.path.as_os_str().as_bytes() < b.path.as_os_str().as_bytes() }
    };
    let mut best: Option<Candidate> = None;
    // Depth first in the order the folders list their entries, as a
    // recursive directory walk goes.
    let mut stack: Vec<std::fs::ReadDir> = Vec::new();
    if let Ok(dir) = std::fs::read_dir(theme) {
        stack.push(dir);
    }
    while let Some(top) = stack.last_mut() {
        let Some(entry) = top.next() else {
            stack.pop();
            continue;
        };
        let Ok(entry) = entry else { break };
        let path = entry.path();
        let file_type = std::fs::metadata(&path);
        if file_type.as_ref().is_ok_and(|meta| meta.is_dir()) {
            // Folders the walk enters: not links to one, nor symbolic icons.
            let real = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if real && !path.file_name().is_some_and(|name| name.as_bytes().starts_with(b"symbolic")) {
                if let Ok(dir) = std::fs::read_dir(&path) {
                    stack.push(dir);
                }
            }
            continue;
        }
        let extension = path.extension().map(|e| e.as_bytes().to_vec()).unwrap_or_default();
        if path.file_stem().map(OsStr::as_bytes) != Some(name.as_bytes())
            || (extension != b"svg" && extension != b"png")
            || !file_type.is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        let relative = path.strip_prefix(theme).map(Path::to_path_buf).unwrap_or_default();
        let vector = extension == b"svg";
        let parent_relative = path.parent().and_then(|parent| parent.strip_prefix(theme).ok()).map(Path::to_path_buf).unwrap_or_default();
        let candidate = Candidate {
            scalable: vector && parent_relative.components().any(|part| part.as_os_str().as_bytes().starts_with(b"scalable")),
            size: icon_size(&path, theme),
            vector,
            plain: !relative.as_os_str().as_bytes().contains(&b'@'),
            path,
        };
        if best.as_ref().is_none_or(|best| better(&candidate, best)) {
            best = Some(candidate);
        }
    }
    best.map(|best| best.path)
}

/// An icon by its name: the Danphe theme's, then hicolor's, a scalable one
/// before the largest of the others, then a plain icon; empty when none.
pub fn find_icon(name: &str) -> String {
    if name.is_empty() || name.contains('/') {
        return String::new();
    }
    let places = locations();
    for theme in ["Danphe", "hicolor"] {
        if let Some(found) = find_theme_icon(&Path::new(&places.icons).join(theme), name) {
            return found.to_string_lossy().into_owned();
        }
    }
    for extension in [".svg", ".png", ".xpm"] {
        let path = format!("{}/{name}{extension}", places.pixmaps);
        if stat(path.as_bytes()).is_some_and(|st| is_reg(&st)) {
            return path;
        }
    }
    String::new()
}

// A copy of the application's icon that outlasts the package; empty when it
// has none to keep.
fn keep_icon(icon: &str, id: &str) -> String {
    let source = if icon.starts_with('/') { icon.to_owned() } else { find_icon(icon) };
    if source.is_empty() {
        return String::new();
    }
    let st = stat(source.as_bytes());
    let Some(contents) = st.filter(|st| is_reg(st) && st.st_size <= MAXIMUM_ICON).and_then(|_| std::fs::read(&source).ok())
    else {
        return String::new();
    };
    let folder = icon_cache_folder();
    if !make_path(folder.as_bytes()) {
        return String::new();
    }
    let extension = Path::new(&source).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let kept = format!("{folder}/{id}{extension}");
    if danphe_base::file::write_atomically(&kept, &contents).is_err() {
        return String::new();
    }
    kept
}

fn unlink(path: &str) {
    let c = c_path(path.as_bytes());
    // SAFETY: a terminated path.
    unsafe { libc::unlink(c.as_ptr()) };
}

/// Removes the application's package, unless Danphe needs it, the
/// application is open or other packages need it; fails saying which,
/// ECANCELED when the administrator did not agree. The contents of its
/// record for the Trash otherwise.
pub fn remove(application: &Application, ctx: &mut OperationContext) -> Result<String> {
    // No path for the progress: the task shows the application by its own
    // name, not its link's file name.
    ctx.checkpoint(b"")?;
    let entry_path = application.entry.as_os_str().as_bytes();
    let Some(contents) = read_small_file(entry_path, MAXIMUM_RECORD) else {
        return Err(Error::new(libc::ENOENT, application.link.as_os_str()));
    };
    let name = display_name(&application.id, &application.entry, &contents);

    let packages = backend();
    let package = packages.owner(&application.entry);
    let because = |text: &str| danphe_base::i18n::format(&tr(text), &[("name", &name)]);
    if package.is_empty() || !is_package_name(&package) {
        return Err(Error::with_message(
            libc::EPERM,
            "",
            because("“{name}” can’t be moved to the Trash because it wasn’t installed as a package."),
        ));
    }
    if packages.is_built_in(&package) {
        return Err(Error::with_message(
            libc::EPERM,
            "",
            because("“{name}” can’t be moved to the Trash because it’s required by Danphe."),
        ));
    }
    if packages.is_running(&application.id) {
        return Err(Error::with_message(
            libc::EBUSY,
            "",
            because("“{name}” can’t be moved to the Trash because it’s open. Quit it, then try again."),
        ));
    }

    // What the record keeps has to be read while the package is there.
    let details = packages.details(&package);
    let icon = keep_icon(&entry_value(&contents, "Icon"), &application.id);
    let discard_icon = || {
        if !icon.is_empty() {
            unlink(&icon);
        }
    };
    if let Err(error) = ctx.checkpoint(b"") {
        discard_icon();
        return Err(error);
    }

    let outcome = packages.remove(&package, ctx);
    if outcome != Outcome::Done {
        discard_icon();
    }
    match outcome {
        Outcome::Done => {}
        Outcome::Cancelled => return Err(Error::new(libc::ECANCELED, application.link.as_os_str())),
        Outcome::NeededByOthers => {
            return Err(Error::with_message(
                libc::EBUSY,
                "",
                because("“{name}” can’t be moved to the Trash because other apps need it."),
            ));
        }
        Outcome::Failed => {
            return Err(Error::with_message(libc::EIO, "", because("“{name}” couldn’t be moved to the Trash.")));
        }
    }

    danphe_base::log::write("danphe.files.applications", false, format_args!("Removed {package} for {}", application.link.display()));
    // Until the system removes the link, it leads nowhere; taking it out at
    // once is the folder's administrators' privilege.
    let link = application.link.as_os_str().as_bytes();
    if stat(link).is_none() && super::error::errno() == libc::ENOENT {
        unlink(&String::from_utf8_lossy(link));
    }
    Ok(record_contents(&contents, &package, &details, &icon))
}

/// The package a file of the Trash records, when it is an application's
/// record trashed from the Applications folder or its Utilities folder.
pub fn recorded_package(record: &[u8], original_path: &[u8]) -> Option<String> {
    if original_path.is_empty() || !is_applications_folder(&absolute_path_of(original_path)) || !record.ends_with(b".desktop") {
        return None;
    }
    if !lstat(record).is_some_and(|st| is_reg(&st)) {
        return None;
    }
    let contents = read_small_file(record, MAXIMUM_RECORD)?;
    let package = entry_value(&contents, PACKAGE_KEY);
    is_package_name(&package).then_some(package)
}

/// Installs the recorded package again; fails when it cannot, ECANCELED
/// when the administrator did not agree.
pub fn reinstall(package: &str, record: &[u8], ctx: &mut OperationContext) -> Result<()> {
    ctx.checkpoint(b"")?;
    let contents = read_small_file(record, MAXIMUM_RECORD);
    let file = file_name_of(record);
    let id = String::from_utf8_lossy(&file[..file.len() - file.len().min(8)]).into_owned();
    let name = match &contents {
        Some(contents) => display_name(&id, &path_of(record), contents),
        None => id.clone(),
    };
    match backend().install(package, ctx) {
        Outcome::Done => {
            danphe_base::log::write("danphe.files.applications", false, format_args!("Installed {package} again"));
            return Ok(());
        }
        Outcome::Cancelled => return Err(Error::new(libc::ECANCELED, os(record.to_vec()))),
        Outcome::NeededByOthers | Outcome::Failed => {}
    }
    Err(Error::with_message(
        libc::EIO,
        "",
        danphe_base::i18n::format(
            &tr("“{name}” couldn’t be put back. Check your internet connection and try again."),
            &[("name", &name)],
        ),
    ))
}

/// The icon file kept for a record of the Trash, which goes with the
/// record; empty for any other file.
pub fn cached_icon(record: &[u8]) -> String {
    if !record.ends_with(b".desktop") || !lstat(record).is_some_and(|st| is_reg(&st)) {
        return String::new();
    }
    let Some(contents) = read_small_file(record, MAXIMUM_RECORD) else { return String::new() };
    if entry_value(&contents, PACKAGE_KEY).is_empty() {
        return String::new();
    }
    // Only a file of the cache: a record is a file anyone could have trashed.
    let icon = entry_value(&contents, "Icon");
    let bytes = icon.as_bytes();
    if !icon.starts_with('/') || clean_path(bytes) != bytes || absolute_path_of(bytes) != clean_path(icon_cache_folder().as_bytes()) {
        return String::new();
    }
    icon
}

/// The details a record keeps of its package, which is no longer
/// installed, and the package's name.
pub fn recorded_details(record: &[u8]) -> Option<(PackageDetails, String)> {
    let contents = read_small_file(record, MAXIMUM_RECORD);
    let name = contents.as_deref().map(|contents| entry_value(contents, PACKAGE_KEY)).unwrap_or_default();
    if !is_package_name(&name) {
        return None;
    }
    let contents = contents.unwrap_or_default();
    let mut details = PackageDetails { version: entry_value(&contents, VERSION_KEY), installed_size: 0 };
    let size = entry_value(&contents, SIZE_KEY);
    if !size.is_empty() && size.len() < 16 && size.bytes().all(|c| c.is_ascii_digit()) {
        details.installed_size = size.parse().unwrap_or(0);
    }
    Some((details, name))
}

/// What dpkg-query -S printed for path: the first package listed for it.
pub fn owner_from_search(output: &str, path: &str) -> String {
    let suffix = format!(": {path}");
    // A package that diverts the path and ships a file there owns the file
    // the path holds; the diverted package's goes elsewhere.
    let diverted_from = format!(" from{suffix}");
    const PREFIX: &str = "diversion by ";
    let mut diverter = "";
    for line in output.split('\n') {
        if line.starts_with(PREFIX) && line.ends_with(&diverted_from) && line.len() >= PREFIX.len() + diverted_from.len() {
            diverter = &line[PREFIX.len()..line.len() - diverted_from.len()];
        }
    }
    for line in output.split('\n') {
        if line.starts_with(PREFIX) || !line.ends_with(&suffix) {
            continue;
        }
        let mut first = String::new();
        for package in line[..line.len() - suffix.len()].split(',') {
            // "name:architecture" for packages of more than one architecture.
            let package = danphe_base::strings::trimmed(&package[..package.find(':').unwrap_or(package.len())]);
            if package.is_empty() {
                continue;
            }
            if !diverter.is_empty() && package == diverter {
                return package.to_owned();
            }
            if first.is_empty() {
                first = package.to_owned();
            }
        }
        // Several packages may share a file; the first one is taken.
        if !first.is_empty() {
            return first;
        }
    }
    String::new()
}

/// The package names of dpkg relation fields, without versions, alternatives
/// joined in, or architectures.
pub fn package_names(relations: &str) -> Vec<String> {
    // Versions, architectures and build profiles are in brackets; the
    // alternatives of a relation count as much as the relations do.
    let mut plain = String::new();
    let mut depth = 0i32;
    for c in relations.chars() {
        if matches!(c, '(' | '[' | '<') {
            depth += 1;
        } else if matches!(c, ')' | ']' | '>') {
            depth = (depth - 1).max(0);
        } else if depth == 0 {
            plain.push(if c == '|' || c == '\n' { ',' } else { c });
        }
    }
    let mut names: Vec<String> = Vec::new();
    for part in plain.split(',') {
        // ":any" or an architecture may follow the name.
        let name = danphe_base::strings::trimmed(part);
        let name = &name[..name.find([' ', '\t', ':']).unwrap_or(name.len())];
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

// A file of the home trash that records an application, its package named.
fn is_record(path: &[u8]) -> bool {
    path.ends_with(b".desktop")
        && absolute_path_of(path) == clean_path(&concat(&home_trash_root(), b"/files"))
        && recorded_details(path).is_some()
}

/// An application the Applications folder shows for an installed package,
/// or its record in the Trash once moved there: the package it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplicationPackage {
    pub package: String,
    pub version: String,
    /// What the package takes installed; 0 when not known.
    pub size: u64,
}

/// Whether the item is an application of the Applications folder, whose
/// move to the Trash removes its package, or the record of one in the
/// Trash, which Put Back installs again. Reads no package database.
pub fn is_packaged_application(path: impl AsRef<OsStr>) -> bool {
    let path = path.as_ref();
    find(path).is_some() || is_record(path.as_bytes())
}

/// The name such an application, or its record in the Trash, goes by in
/// the session language; empty for any other item. Reads no package
/// database.
pub fn application_name(path: impl AsRef<OsStr>) -> String {
    let path = path.as_ref();
    let (id, entry) = if let Some(application) = find(path) {
        (application.id, application.entry)
    } else if is_record(path.as_bytes()) {
        let file = file_name_of(path.as_bytes());
        (String::from_utf8_lossy(&file[..file.len() - 8]).into_owned(), PathBuf::from(path))
    } else {
        return String::new();
    };
    match read_small_file(entry.as_os_str().as_bytes(), MAXIMUM_RECORD) {
        Some(contents) => display_name(&id, &entry, &contents),
        None => String::new(),
    }
}

/// The package of such an application, or of its record in the Trash;
/// reads the package database, so it may take a moment.
pub fn application_package(path: impl AsRef<OsStr>) -> Option<ApplicationPackage> {
    let path = path.as_ref();
    if let Some(application) = find(path) {
        let packages = backend();
        let package = packages.owner(&application.entry);
        if package.is_empty() {
            return None;
        }
        let details = packages.details(&package);
        return Some(ApplicationPackage { package, version: details.version, size: details.installed_size * 1024 });
    }
    // A record of the Trash names its package itself, and keeps its
    // details: the package system has forgotten them.
    if !is_record(path.as_bytes()) {
        return None;
    }
    let (details, package) = recorded_details(path.as_bytes())?;
    Some(ApplicationPackage { package, version: details.version, size: details.installed_size * 1024 })
}
