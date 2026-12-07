// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Application bundles: folders named <name>.app that hold
//! Contents/Info.plist and run as one program. A desktop entry whose
//! MimeType lists [`BUNDLE_TYPE`] runs them.
//!
//! The document types a bundle opens are not read yet: an entry read here
//! has no MIME types.

use crate::desktop_entry::DesktopEntry;
use crate::paths;
use crate::property_list::{self, Kind, Value};

/// The MIME type of a bundle: the type other software declares for
/// bundles, so it is spelled as they spell it.
pub const BUNDLE_TYPE: &str = "application/x-apple-app";

const SUFFIX: &str = ".app";

/// Where installed bundles live: ~/Applications, then /Applications.
pub fn applications_directories() -> Vec<String> {
    vec![format!("{}/Applications", paths::home()), "/Applications".to_owned()]
}

/// The path absolute and without a trailing slash when its name ends in
/// .app; empty otherwise. Reads nothing.
pub fn bundle_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let mut result = paths::absolute_normal(path);
    while result.len() > 1 && result.ends_with('/') {
        result.pop();
    }
    let name = paths::file_name(&result);
    if name.len() <= SUFFIX.len() || !name.ends_with(SUFFIX) {
        return String::new();
    }
    result
}

// As Exec quotes it: one argument, and a '%' that is no field code.
fn exec_argument(argument: &str, literal: bool) -> String {
    let mut result = String::with_capacity(argument.len());
    for c in argument.chars() {
        if literal && c == '%' {
            result.push('%');
        } else if matches!(c, ' ' | '\t' | '\n' | '"' | '\'' | '\\') {
            result.push('\\');
        }
        result.push(c);
    }
    if result.is_empty() { "\"\"".to_owned() } else { result }
}

// The handler's Exec with the bundle in its file or URL argument, or after
// the others when it takes none, and the documents to open last.
fn exec_for(path: &str, handler: &DesktopEntry) -> String {
    if handler.exec.is_empty() {
        return String::new();
    }
    // Field codes have to survive, so the handler's arguments are split
    // with every '%' escaped.
    let raw = DesktopEntry::parse_exec(&handler.exec.replace('%', "%%"));
    let mut result = String::new();
    let mut placed = false;
    for token in raw {
        if !result.is_empty() {
            result.push(' ');
        }
        if !placed && matches!(token.as_str(), "%f" | "%F" | "%u" | "%U") {
            result.push_str(&exec_argument(path, true));
            placed = true;
            continue;
        }
        result.push_str(&exec_argument(&token, false));
    }
    if !placed && !result.is_empty() {
        result.push(' ');
        result.push_str(&exec_argument(path, true));
    }
    result + " %F"
}

// A terminal says so with the Shell role on a document type, whatever its
// rank: it runs what it is handed.
fn is_terminal(info: &Value) -> bool {
    info.find("CFBundleDocumentTypes")
        .is_some_and(|documents| documents.array.iter().any(|document| document.string("CFBundleTypeRole") == "Shell"))
}

// Whether a file name has an extension as the filesystem library sees one:
// a dot after its first character, and not the name "..".
fn has_extension(name: &str) -> bool {
    name != ".." && name.rfind('.').is_some_and(|dot| dot > 0)
}

/// The bundle at `path` as an application that `handler` starts with the
/// path, the documents to open after it: named by CFBundleDisplayName,
/// CFBundleName or the folder's own name, its icon
/// Contents/Resources/<CFBundleIconFile>. Nothing when the folder holds no
/// Info.plist that can be read.
pub fn read(path: &str, handler: &DesktopEntry) -> Option<DesktopEntry> {
    let bundle = bundle_path(path);
    if bundle.is_empty() {
        return None;
    }
    let contents = std::fs::read(format!("{bundle}/Contents/Info.plist")).ok()?;
    let info = property_list::read(&contents).filter(|info| info.kind == Kind::Dictionary)?;

    let mut entry = DesktopEntry {
        id: bundle.clone(),
        path: bundle.clone(),
        kind: "Application".to_owned(),
        bundle: true,
        ..Default::default()
    };
    entry.name = info.string("CFBundleDisplayName");
    if entry.name.is_empty() {
        entry.name = info.string("CFBundleName");
    }
    if entry.name.is_empty() {
        let folder = paths::file_name(&bundle);
        entry.name = folder[..folder.len() - SUFFIX.len()].to_owned();
    }

    let mut icon = info.string("CFBundleIconFile");
    if !icon.is_empty() && !icon.contains('/') {
        if !has_extension(&icon) {
            icon.push_str(".icns");
        }
        let icon = format!("{bundle}/Contents/Resources/{icon}");
        if std::fs::metadata(&icon).is_ok_and(|metadata| metadata.is_file()) {
            entry.icon = icon;
        }
    }

    // An agent or background application has no dock icon of its own to
    // show the launch on.
    entry.startup_notify = !info.flag("LSUIElement") && !info.flag("LSBackgroundOnly");
    if is_terminal(&info) {
        entry.categories.push("TerminalEmulator".to_owned());
    }
    entry.exec = exec_for(&bundle, handler);
    entry.try_exec = handler.try_exec.clone();
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::TemporaryDirectory;

    fn info(name: &str, icon: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>CFBundleName</key>\n\
             \t<string>{name}</string>\n\t<key>CFBundleIconFile</key>\n\t<string>{icon}</string>\n</dict>\n</plist>\n"
        )
    }

    fn make_bundle(path: &str, name: &str, icon: &str) {
        std::fs::create_dir_all(format!("{path}/Contents/Resources")).unwrap();
        std::fs::write(format!("{path}/Contents/Info.plist"), info(name, icon)).unwrap();
        std::fs::write(format!("{path}/Contents/Resources/AppIcon.icns"), "icon").unwrap();
    }

    #[test]
    fn finds_the_bundle_of_a_path() {
        assert_eq!(bundle_path("/a/Editor.app/"), "/a/Editor.app");
        assert_eq!(bundle_path("/a/b/../Editor.app"), "/a/Editor.app");
        assert_eq!(bundle_path("/a/.app"), "");
        assert_eq!(bundle_path("/a/Editor.apps"), "");
        assert_eq!(bundle_path(""), "");
    }

    #[test]
    fn reads_a_bundle_as_an_entry() {
        let folder = TemporaryDirectory::new(std::env::temp_dir(), "danphe-test-").unwrap();
        let bundle = format!("{}/Text Editor.app", folder.path().display());
        make_bundle(&bundle, "Editor", "AppIcon");
        let handler = DesktopEntry { exec: "runner --open %f --name %c".to_owned(), ..Default::default() };

        let entry = read(&format!("{bundle}/"), &handler).unwrap();
        assert!(entry.bundle);
        assert_eq!(entry.id, bundle);
        assert_eq!(entry.path, bundle);
        assert_eq!(entry.name, "Editor");
        assert_eq!(entry.icon, format!("{bundle}/Contents/Resources/AppIcon.icns"));
        assert!(entry.startup_notify);
        let escaped = bundle.replace(' ', "\\ ");
        assert_eq!(entry.exec, format!("runner --open {escaped} --name %c %F"));
        assert_eq!(entry.command_for_arguments(&["/doc"]), ["runner", "--open", &bundle, "--name", "Editor", "/doc"]);

        // Without a handler there is no command; without an icon file no icon.
        make_bundle(&bundle, "Editor", "Missing");
        let entry = read(&bundle, &DesktopEntry::default()).unwrap();
        assert_eq!(entry.exec, "");
        assert_eq!(entry.icon, "");

        // A handler that takes no file gets the bundle after its arguments.
        let plain = DesktopEntry { exec: "runner 100%".to_owned(), ..Default::default() };
        assert_eq!(read(&bundle, &plain).unwrap().exec, format!("runner 100% {} %F", bundle.replace(' ', "\\ ")));

        std::fs::write(format!("{bundle}/Contents/Info.plist"), "<plist><array/></plist>").unwrap();
        assert!(read(&bundle, &handler).is_none());
        std::fs::remove_file(format!("{bundle}/Contents/Info.plist")).unwrap();
        assert!(read(&bundle, &handler).is_none());
    }

    #[test]
    fn a_bundle_without_names_takes_its_folders() {
        let folder = TemporaryDirectory::new(std::env::temp_dir(), "danphe-test-").unwrap();
        let bundle = format!("{}/Viewer.app", folder.path().display());
        std::fs::create_dir_all(format!("{bundle}/Contents")).unwrap();
        std::fs::write(format!("{bundle}/Contents/Info.plist"), "<plist><dict/></plist>").unwrap();
        assert_eq!(read(&bundle, &DesktopEntry::default()).unwrap().name, "Viewer");
    }
}
