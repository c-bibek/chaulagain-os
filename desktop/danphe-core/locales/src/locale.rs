// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Which locales can be generated here and which are, and the system's
//! list of locales to keep (locale.gen).
//!
//! Only UTF-8 locales the C library supports are made, each as a directory
//! of its own, which programs already running find as well.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use danphe_base::file::error_text;

/// Where the C library keeps what generating a locale takes, and where the
/// generated ones go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// The supported locales, one "<name> <codeset>" a line.
    pub supported: PathBuf,
    /// Their sources, by name without the codeset.
    pub sources: PathBuf,
    /// Locale aliases for localedef, when the file can be read.
    pub aliases: PathBuf,
    /// The system's list of locales to generate, when it keeps one.
    pub locale_gen: PathBuf,
    /// Generated locales, a directory each.
    pub output: PathBuf,
    pub localedef: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Paths {
            supported: "/usr/share/i18n/SUPPORTED".into(),
            sources: "/usr/share/i18n/locales".into(),
            aliases: "/usr/share/locale/locale.alias".into(),
            locale_gen: "/etc/locale.gen".into(),
            output: "/usr/lib/locale".into(),
            localedef: "/usr/bin/localedef".into(),
        }
    }
}

const CODESET: &str = ".UTF-8";

fn letters(text: &str, uppercase: bool) -> bool {
    !text.is_empty()
        && text.bytes().all(|c| if uppercase { c.is_ascii_uppercase() } else { c.is_ascii_lowercase() })
}

/// "ll_CC.UTF-8" or "lll_CC.UTF-8", maybe followed by "@modifier" in
/// lowercase letters.
pub fn is_well_formed(name: &str) -> bool {
    let (Some(underscore), Some(dot)) = (name.find('_'), name.find('.')) else {
        return false;
    };
    if dot != underscore + 3 {
        return false;
    }
    let language = &name[..underscore];
    let territory = &name[underscore + 1..dot];
    if !(2..=3).contains(&language.len()) || !letters(language, false) || !letters(territory, true) {
        return false;
    }
    match name[dot..].strip_prefix(CODESET) {
        Some("") => true,
        Some(modifier) => modifier.strip_prefix('@').is_some_and(|modifier| letters(modifier, false)),
        None => false,
    }
}

/// The name of the locale's source: "sr_RS@latin" for "sr_RS.UTF-8@latin".
pub fn source_name(name: &str) -> String {
    name.replace(CODESET, "")
}

/// Whether `name`, such as "ja_JP.UTF-8", can be generated here: the C
/// library supports it and its source is at hand.
pub fn is_supported(paths: &Paths, name: &str) -> bool {
    if !is_well_formed(name) {
        return false;
    }
    let Ok(supported) = fs::read(&paths.supported) else {
        return false;
    };
    let entry = format!("{name} UTF-8");
    let listed = supported.split(|&c| c == b'\n').any(|line| trimmed(line) == entry.as_bytes());
    listed && accessible(&child(&paths.sources, source_name(name)), libc::R_OK)
}

/// Whether programs find the locale: generated as a directory, or known to
/// the C library otherwise (its archive, for one).
pub fn is_generated(paths: &Paths, name: &str) -> bool {
    let directory = child(&paths.output, name.replace(CODESET, ".utf8"));
    if accessible(&child(&directory, "LC_CTYPE"), libc::F_OK) {
        return true;
    }
    let Ok(name) = CString::new(name) else {
        return false;
    };
    // SAFETY: `name` is a C string living through the call; a locale that
    // newlocale returns is freed once, right away.
    unsafe {
        let locale = libc::newlocale(libc::LC_ALL_MASK, name.as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return false;
        }
        libc::freelocale(locale);
    }
    true
}

/// Lists "<name> UTF-8" in the system's list of locales, or enables it
/// there, so that regenerating the list keeps it. True when the list has
/// it now, or when there is no list.
pub fn enable_in_locale_gen(path: &Path, name: &str) -> bool {
    let contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(_) => return !accessible(path, libc::F_OK),
    };

    let entry = format!("{name} UTF-8");
    let mut lines: Vec<&[u8]> = contents.split(|&c| c == b'\n').collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let mut enabled = false;
    for line in &mut lines {
        let text = trimmed(line);
        if text == entry.as_bytes() {
            return true;
        }
        if !enabled && text.first() == Some(&b'#') && trimmed(&text[1..]) == entry.as_bytes() {
            *line = entry.as_bytes();
            enabled = true;
        }
    }
    if !enabled {
        lines.push(entry.as_bytes());
    }
    let mut text = lines.join(&b'\n');
    text.push(b'\n');

    // Written beside it and moved over it, so no reader sees half a list.
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".danphe-new");
    let temporary = PathBuf::from(temporary);
    let mut file = match OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&temporary) {
        Ok(file) => file,
        Err(error) => {
            warning!("danphe-locales: cannot write {} {}", temporary.display(), error_text(&error));
            return false;
        }
    };
    let written = match file.write(&text) {
        Ok(length) if length == text.len() => file.sync_all(),
        Ok(_) => Err(io::Error::last_os_error()),
        Err(error) => Err(error),
    };
    drop(file);
    if let Err(error) = written.and_then(|()| fs::rename(&temporary, path)) {
        warning!("danphe-locales: cannot replace {} {}", path.display(), error_text(&error));
        let _ = fs::remove_file(&temporary);
        return false;
    }
    true
}

/// `directory` + "/" + `name`, as text: a directory given with a slash at
/// its end keeps it.
pub(crate) fn child(directory: &Path, name: impl AsRef<OsStr>) -> PathBuf {
    let mut path = OsString::from(directory.as_os_str());
    path.push("/");
    path.push(name);
    path.into()
}

/// access(2): whether this process may use the file in `mode`, or whether
/// it exists for F_OK.
pub(crate) fn accessible(path: &Path, mode: libc::c_int) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a C string living through the call.
    unsafe { libc::access(path.as_ptr(), mode) == 0 }
}

/// Without ASCII white space, vertical tab included, at either end.
fn trimmed(mut text: &[u8]) -> &[u8] {
    let space = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r');
    while text.first().is_some_and(space) {
        text = &text[1..];
    }
    while text.last().is_some_and(space) {
        text = &text[..text.len() - 1];
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_formed_names() {
        for name in ["ja_JP.UTF-8", "ast_ES.UTF-8", "sr_RS.UTF-8@latin", "be_BY.UTF-8@tarask"] {
            assert!(is_well_formed(name), "{name}");
        }
        for name in [
            "",
            "C.UTF-8",
            "POSIX",
            "ja_JP",
            "ja_JP.utf8",
            "ja_JP.UTF-8x",
            "ja_JP.ISO-8859-1",
            "j_JP.UTF-8",
            "japn_JP.UTF-8",
            "JA_JP.UTF-8",
            "ja_jp.UTF-8",
            "ja_JPN.UTF-8",
            "ja_J.UTF-8",
            "ja.JP_UTF-8",
            "sr_RS.UTF-8@",
            "sr_RS.UTF-8@Latin",
            "sr_RS.UTF-8@latin1",
            "sr_RS@latin.UTF-8",
            "../_JP.UTF-8",
            "ja_ÄÖ.UTF-8",
        ] {
            assert!(!is_well_formed(name), "{name}");
        }
    }

    #[test]
    fn sources_are_named_without_the_codeset() {
        assert_eq!(source_name("ja_JP.UTF-8"), "ja_JP");
        assert_eq!(source_name("sr_RS.UTF-8@latin"), "sr_RS@latin");
    }

    fn paths(root: &Path) -> Paths {
        Paths {
            supported: root.join("SUPPORTED"),
            sources: root.join("locales"),
            aliases: root.join("locale.alias"),
            locale_gen: root.join("locale.gen"),
            output: root.join("output"),
            localedef: root.join("localedef"),
        }
    }

    #[test]
    fn supported_needs_the_list_and_a_source() {
        let root = tempfile::tempdir().unwrap();
        let paths = paths(root.path());
        assert!(!is_supported(&paths, "ja_JP.UTF-8"));

        fs::write(&paths.supported, "ja_JP.UTF-8 UTF-8\n  de_DE.UTF-8 UTF-8\t\nfr_FR ISO-8859-1\nsr_RS.UTF-8@latin UTF-8\n")
            .unwrap();
        fs::create_dir(&paths.sources).unwrap();
        for source in ["ja_JP", "de_DE", "fr_FR", "sr_RS@latin", "it_IT"] {
            fs::write(paths.sources.join(source), "").unwrap();
        }
        assert!(is_supported(&paths, "ja_JP.UTF-8"));
        assert!(is_supported(&paths, "de_DE.UTF-8"));
        assert!(is_supported(&paths, "sr_RS.UTF-8@latin"));
        // Listed with another codeset, or not at all.
        assert!(!is_supported(&paths, "fr_FR.UTF-8"));
        assert!(!is_supported(&paths, "it_IT.UTF-8"));

        fs::remove_file(paths.sources.join("ja_JP")).unwrap();
        assert!(!is_supported(&paths, "ja_JP.UTF-8"));
    }

    #[test]
    fn generated_as_a_directory_or_known_to_the_c_library() {
        let root = tempfile::tempdir().unwrap();
        let paths = paths(root.path());
        assert!(!is_generated(&paths, "xx_YY.UTF-8"));
        fs::create_dir_all(paths.output.join("xx_YY.utf8@latin")).unwrap();
        assert!(!is_generated(&paths, "xx_YY.UTF-8@latin"));
        fs::write(paths.output.join("xx_YY.utf8@latin/LC_CTYPE"), "").unwrap();
        assert!(is_generated(&paths, "xx_YY.UTF-8@latin"));
        assert!(is_generated(&paths, "POSIX"));
    }

    #[test]
    fn without_a_list_there_is_nothing_to_enable() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("locale.gen");
        assert!(enable_in_locale_gen(&path, "ja_JP.UTF-8"));
        assert!(!path.exists());

        // There, but not readable as a file.
        fs::create_dir(&path).unwrap();
        assert!(!enable_in_locale_gen(&path, "ja_JP.UTF-8"));
    }

    #[test]
    fn enables_a_commented_entry_in_place() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("locale.gen");
        fs::write(&path, "# A list\n# de_DE.UTF-8 UTF-8\n  #  ja_JP.UTF-8 UTF-8  \n#ja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n")
            .unwrap();
        assert!(enable_in_locale_gen(&path, "ja_JP.UTF-8"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# A list\n# de_DE.UTF-8 UTF-8\nja_JP.UTF-8 UTF-8\n#ja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n"
        );
        assert!(!root.path().join("locale.gen.danphe-new").exists());
    }

    #[test]
    fn appends_a_missing_entry() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("locale.gen");
        fs::write(&path, "en_US.UTF-8 UTF-8\r\n\n## ja_JP.UTF-8 UTF-8").unwrap();
        assert!(enable_in_locale_gen(&path, "ja_JP.UTF-8"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "en_US.UTF-8 UTF-8\r\n\n## ja_JP.UTF-8 UTF-8\nja_JP.UTF-8 UTF-8\n");

        fs::write(&path, "").unwrap();
        assert!(enable_in_locale_gen(&path, "sr_RS.UTF-8@latin"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "sr_RS.UTF-8@latin UTF-8\n");
    }

    #[test]
    fn leaves_an_enabled_entry_alone() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("locale.gen");
        // A list as written by hand, which an enabled entry keeps as it is,
        // even after a commented one.
        let text = "# ja_JP.UTF-8 UTF-8\n\t ja_JP.UTF-8 UTF-8 \nno newline at the end";
        fs::write(&path, text).unwrap();
        assert!(enable_in_locale_gen(&path, "ja_JP.UTF-8"));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn a_list_that_cannot_be_replaced_fails() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("locale.gen");
        fs::write(&path, "# ja_JP.UTF-8 UTF-8\n").unwrap();
        fs::create_dir(root.path().join("locale.gen.danphe-new")).unwrap();
        assert!(!enable_in_locale_gen(&path, "ja_JP.UTF-8"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "# ja_JP.UTF-8 UTF-8\n");
    }

    #[test]
    fn paths_keep_their_text() {
        assert_eq!(child(Path::new("/usr/lib/locale/"), "x"), Path::new("/usr/lib/locale//x"));
        assert_eq!(trimmed(b"\x0b\t a b \r\n"), b"a b");
    }
}
