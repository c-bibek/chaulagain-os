// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Desktop entries: the freedesktop .desktop files that describe an
//! application to the launchpad, the dock and the file manager, read with
//! their names in one language.

use std::collections::HashMap;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::users;

/// The names of this desktop, as entries name it in OnlyShowIn and NotShowIn.
pub const CURRENT_DESKTOPS: &[&str] = &["Danphe"];

/// One of an application's actions, such as "New Window".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopAction {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub exec: String,
}

/// A .desktop file of type Application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEntry {
    pub id: String,
    pub path: String,
    /// The Type key: only "Application" entries parse.
    pub kind: String,
    pub name: String,
    pub generic_name: String,
    pub comment: String,
    pub icon: String,
    pub exec: String,
    pub try_exec: String,
    pub working_directory: String,
    pub startup_wm_class: String,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub mime_types: Vec<String>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub actions: Vec<DesktopAction>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub dbus_activatable: bool,
    /// Launches get feedback, such as the dock's bounce; only
    /// StartupNotify=false turns it off, as an entry without the key may
    /// still want it.
    pub startup_notify: bool,
    /// An application bundle rather than a .desktop file: path and id are
    /// the bundle's folder.
    pub bundle: bool,
}

impl Default for DesktopEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            path: String::new(),
            kind: String::new(),
            name: String::new(),
            generic_name: String::new(),
            comment: String::new(),
            icon: String::new(),
            exec: String::new(),
            try_exec: String::new(),
            working_directory: String::new(),
            startup_wm_class: String::new(),
            categories: Vec::new(),
            keywords: Vec::new(),
            mime_types: Vec::new(),
            only_show_in: Vec::new(),
            not_show_in: Vec::new(),
            actions: Vec::new(),
            terminal: false,
            no_display: false,
            hidden: false,
            dbus_activatable: false,
            startup_notify: true,
            bundle: false,
        }
    }
}

const MAIN_GROUP: &str = "Desktop Entry";
const ACTION_PREFIX: &str = "Desktop Action ";

impl DesktopEntry {
    /// Reads an entry with its names in `language`, a POSIX locale name
    /// such as "de_DE" or "sr_RS@latin"; an empty one reads the names
    /// without a language. Nothing for a file that is not an application,
    /// or has no name and is not hidden: a hidden entry is kept without one
    /// so it still masks the entry of the same id further down the data
    /// folders.
    pub fn parse(id: &str, path: &str, contents: &str, language: &str) -> Option<Self> {
        let mut reader = Reader {
            candidates: locale_candidates(language),
            entry: DesktopEntry { id: id.to_owned(), path: path.to_owned(), ..Default::default() },
            group: String::new(),
            values: HashMap::new(),
            localized: HashMap::new(),
            actions: HashMap::new(),
        };
        for line in contents.split('\n').map(trimmed) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.len() >= 2 && line.starts_with('[') && line.ends_with(']') {
                reader.finish_group();
                reader.group = line[1..line.len() - 1].to_owned();
                continue;
            }
            let Some(equals) = line.find('=').filter(|&at| at > 0) else { continue };
            reader.add(trimmed(&line[..equals]), unescape(trimmed(&line[equals + 1..])));
        }
        reader.finish_group();

        let entry = reader.entry;
        if entry.kind != "Application" || (entry.name.is_empty() && !entry.hidden) {
            return None;
        }
        Some(entry)
    }

    /// The display rules on this desktop: Hidden, NoDisplay, TryExec,
    /// OnlyShowIn and NotShowIn.
    pub fn should_show(&self) -> bool {
        self.should_show_on(CURRENT_DESKTOPS)
    }

    /// The display rules on a desktop with those names.
    pub fn should_show_on<S: AsRef<str>>(&self, desktops: &[S]) -> bool {
        // Hidden means the entry is deleted; it only masks a system one.
        if self.hidden || self.no_display {
            return false;
        }
        if self.exec.is_empty() && !self.dbus_activatable {
            return false;
        }
        if !self.try_exec.is_empty() && find_executable(&self.try_exec).is_none() {
            return false;
        }
        if !self.only_show_in.is_empty() && !names_any(&self.only_show_in, desktops) {
            return false;
        }
        !names_any(&self.not_show_in, desktops)
    }

    /// Exec split into a program and its arguments, the field codes
    /// expanded with the files or URLs given.
    pub fn command_for_arguments<S: AsRef<str>>(&self, arguments: &[S]) -> Vec<String> {
        let first = arguments.first().map(AsRef::as_ref);
        let mut command = Vec::new();
        for token in tokenize_exec(&self.exec) {
            match token.as_str() {
                "%F" | "%U" => command.extend(arguments.iter().map(|argument| argument.as_ref().to_owned())),
                "%f" | "%u" => command.extend(first.map(str::to_owned)),
                "%i" => {
                    if !self.icon.is_empty() {
                        command.push("--icon".to_owned());
                        command.push(self.icon.clone());
                    }
                }
                _ => {
                    let substituted = self.substitute(&token, first);
                    if !substituted.is_empty() || token.is_empty() {
                        command.push(substituted);
                    }
                }
            }
        }
        command
    }

    /// Exec split, the field codes expanded with nothing.
    pub fn command(&self) -> Vec<String> {
        self.command_for_arguments::<&str>(&[])
    }

    /// An Exec value split, without its field codes.
    pub fn parse_exec(exec: &str) -> Vec<String> {
        DesktopEntry { exec: exec.to_owned(), ..Default::default() }.command()
    }

    // The field codes inside a larger token; a list code there can take only
    // one argument, and %i is only a token of its own.
    fn substitute(&self, token: &str, first: Option<&str>) -> String {
        let mut result = String::new();
        let mut characters = token.chars().peekable();
        while let Some(c) = characters.next() {
            if c != '%' || characters.peek().is_none() {
                result.push(c);
                continue;
            }
            match characters.next() {
                Some('%') => result.push('%'),
                Some('c') => result.push_str(&self.name),
                Some('k') => result.push_str(&self.path),
                Some('f' | 'u' | 'F' | 'U') => result.push_str(first.unwrap_or_default()),
                _ => {}
            }
        }
        result
    }
}

// The state of one read through a file: its keys are kept per group until
// the group ends.
struct Reader {
    candidates: Vec<String>,
    entry: DesktopEntry,
    group: String,
    values: HashMap<String, String>,
    localized: HashMap<String, String>,
    // By action id, over the whole file.
    actions: HashMap<String, HashMap<String, String>>,
}

impl Reader {
    fn add(&mut self, key: &str, value: String) {
        if let Some(action) = self.group.strip_prefix(ACTION_PREFIX) {
            self.actions.entry(action.to_owned()).or_default().insert(key.to_owned(), value);
        } else if self.group == MAIN_GROUP {
            let localized = key.find('[').is_some_and(|at| at > 0) && key.ends_with(']');
            let map = if localized { &mut self.localized } else { &mut self.values };
            map.insert(key.to_owned(), value);
        }
    }

    fn finish_group(&mut self) {
        if self.group == MAIN_GROUP {
            let value = |key: &str| self.values.get(key).cloned().unwrap_or_default();
            let flag = |key: &str| value(key).eq_ignore_ascii_case("true");
            let list = |key: &str| split_list(&value(key));
            let entry = &mut self.entry;
            entry.kind = value("Type");
            entry.name = localized_value(&self.values, &self.localized, "Name", &self.candidates);
            entry.generic_name = localized_value(&self.values, &self.localized, "GenericName", &self.candidates);
            entry.comment = localized_value(&self.values, &self.localized, "Comment", &self.candidates);
            entry.icon = value("Icon");
            entry.exec = value("Exec");
            entry.try_exec = value("TryExec");
            entry.working_directory = value("Path");
            entry.startup_wm_class = value("StartupWMClass");
            entry.categories = list("Categories");
            entry.keywords = list("Keywords");
            entry.mime_types = list("MimeType");
            entry.only_show_in = list("OnlyShowIn");
            entry.not_show_in = list("NotShowIn");
            entry.terminal = flag("Terminal");
            entry.no_display = flag("NoDisplay");
            entry.hidden = flag("Hidden");
            entry.dbus_activatable = flag("DBusActivatable");
            entry.startup_notify = !value("StartupNotify").eq_ignore_ascii_case("false");
        } else if let Some(id) = self.group.strip_prefix(ACTION_PREFIX) {
            if let Some(action) = self.actions.get(id).filter(|action| !action.is_empty()) {
                let value = |key: &str| action.get(key).cloned().unwrap_or_default();
                self.entry.actions.push(DesktopAction {
                    id: id.to_owned(),
                    name: localized_value(action, action, "Name", &self.candidates),
                    icon: value("Icon"),
                    exec: value("Exec"),
                });
            }
        }
        self.values.clear();
        self.localized.clear();
    }
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

fn split_list(value: &str) -> Vec<String> {
    value.split(';').filter(|part| !part.is_empty()).map(|part| trimmed(part).to_owned()).collect()
}

// One pass, so an escaped backslash cannot start another escape.
fn unescape(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(c) = characters.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match characters.next() {
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some('r') => result.push('\r'),
            Some('s') => result.push(' '),
            Some(';') => result.push(';'),
            Some('\\') => result.push('\\'),
            Some(other) => {
                result.push('\\');
                result.push(other);
            }
            None => result.push('\\'),
        }
    }
    result
}

fn names_any<S: AsRef<str>>(list: &[String], desktops: &[S]) -> bool {
    list.iter().any(|wanted| desktops.iter().any(|current| wanted.eq_ignore_ascii_case(current.as_ref())))
}

// The order the freedesktop rules look a translation up in: lang_COUNTRY
// @MODIFIER, lang_COUNTRY, lang@MODIFIER, lang. A script ("zh_Hant_TW") is
// dropped first, and the languages translated for one territory only then
// reach those, as the session's message languages do.
fn locale_candidates(language: &str) -> Vec<String> {
    let (name, modifier) = match language.find('@') {
        Some(at) => language.split_at(at),
        None => (language, ""),
    };
    let bcp47 = name.replace('_', "-");
    let base = name.split('_').next().unwrap_or_default();
    let mut script = "";
    let mut territory = "";
    for part in name[base.len()..].split('_') {
        if part.len() == 4 {
            script = part;
        } else if !part.is_empty() {
            territory = part;
        }
    }
    let name = if territory.is_empty() { base.to_owned() } else { format!("{base}_{territory}") };

    let mut candidates = vec![format!("{name}{modifier}"), name, format!("{base}{modifier}"), base.to_owned()];
    if base == "zh" {
        if territory == "MO" {
            candidates.push("zh_HK".to_owned());
        }
        let traditional = script == "Hant" || matches!(territory, "TW" | "HK" | "MO");
        candidates.push(if traditional && script != "Hans" { "zh_TW" } else { "zh_CN" }.to_owned());
    } else if base == "pt" {
        candidates.push("pt_BR".to_owned());
    }
    candidates.push(bcp47);

    let mut unique: Vec<String> = Vec::new();
    for candidate in candidates {
        if !candidate.is_empty() && !unique.contains(&candidate) {
            unique.push(candidate);
        }
    }
    unique
}

fn localized_value(
    values: &HashMap<String, String>,
    localized: &HashMap<String, String>,
    key: &str,
    candidates: &[String],
) -> String {
    candidates
        .iter()
        .find_map(|candidate| localized.get(&format!("{key}[{candidate}]")))
        .or_else(|| values.get(key))
        .cloned()
        .unwrap_or_default()
}

fn tokenize_exec(exec: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote: Option<char> = None;
    // A quoted empty argument is an argument too.
    let mut started = false;
    let mut characters = exec.chars().peekable();
    while let Some(c) = characters.next() {
        if c == '\\' && characters.peek().is_some() {
            token.extend(characters.next());
            continue;
        }
        if c == '"' || c == '\'' {
            match quote {
                None => {
                    quote = Some(c);
                    started = true;
                }
                Some(open) if open == c => quote = None,
                Some(_) => token.push(c),
            }
            continue;
        }
        // The C locale's white space.
        if quote.is_none() && matches!(c, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r') {
            if !token.is_empty() || started {
                tokens.push(std::mem::take(&mut token));
                started = false;
            }
            continue;
        }
        token.push(c);
    }
    if !token.is_empty() || started {
        tokens.push(token);
    }
    tokens
}

// Where TryExec's program would run from: the path given, or the first of
// the standard program folders holding it.
fn find_executable(program: &str) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        return executable(Path::new(program)).then(|| PathBuf::from(program));
    }
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    let home = HOME.get_or_init(|| {
        users::user_by_id(users::current_uid()).map(|user| user.home).unwrap_or_else(|| PathBuf::from("/"))
    });
    let folders = [
        home.join(".local/bin"),
        PathBuf::from("/usr/local/sbin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/sbin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/sbin"),
        PathBuf::from("/bin"),
        PathBuf::from("/snap/bin"),
    ];
    folders.into_iter().map(|folder| folder.join(program)).find(|path| executable(path))
}

fn executable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: `path` is NUL-terminated and outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = r#"# A comment
[Desktop Entry]
Type=Application
Name=Text Editor
Name[de]=Texteditor
Name[sr@latin]=Uređivač
Comment=Edit text\sfiles
Icon=accessories-text-editor
Exec=editor --new-window %F --icon=%i --name "%c" 'quoted arg'
Categories=Utility;TextEditor;
Keywords=text;editor;
NotShowIn=Other;
Actions=new;

[Desktop Action new]
Name=New Window
Exec=editor --new
"#;

    fn name(contents: &str, language: &str) -> String {
        DesktopEntry::parse("a", "a", contents, language).unwrap().name
    }

    #[test]
    fn parses_localized_entries() {
        let entry = DesktopEntry::parse("org.example.editor", "/x/org.example.editor.desktop", ENTRY, "de_DE").unwrap();
        assert_eq!(entry.name, "Texteditor");
        assert_eq!(entry.comment, "Edit text files");
        assert_eq!(entry.categories, ["Utility", "TextEditor"]);
        assert_eq!(entry.actions.len(), 1);
        assert_eq!(entry.actions[0].name, "New Window");
        assert_eq!(name(ENTRY, "sr_RS@latin"), "Uređivač");
        assert_eq!(name(ENTRY, "en_US"), "Text Editor");
        assert!(entry.should_show());
        assert!(!entry.should_show_on(&["Other"]));
        assert!(entry.startup_notify);
        let quiet = "[Desktop Entry]\nType=Application\nName=x\nStartupNotify=false\n";
        assert!(!DesktopEntry::parse("a", "a", quiet, "en_US").unwrap().startup_notify);

        assert!(DesktopEntry::parse("a", "a", "[Desktop Entry]\nType=Link\nName=x\n", "en_US").is_none());
        assert!(DesktopEntry::parse("a", "a", "[Desktop Entry]\nType=Application\nHidden=true\n", "en_US").is_some());
        assert!(DesktopEntry::parse("a", "a", "[Desktop Entry]\nType=Application\n", "en_US").is_none());
    }

    #[test]
    fn reaches_the_catalog_of_the_languages_script_and_territory() {
        let entry = "[Desktop Entry]\nType=Application\nName=Clock\nName[zh_CN]=Simplified\n\
                     Name[zh_TW]=Taiwan\nName[zh_HK]=Hong Kong\nName[pt_BR]=Brazil\n";
        assert_eq!(name(entry, "zh_Hant_TW"), "Taiwan");
        assert_eq!(name(entry, "zh_Hant_HK"), "Hong Kong");
        assert_eq!(name(entry, "zh_MO"), "Hong Kong");
        assert_eq!(name(entry, "zh_Hant_SG"), "Taiwan");
        assert_eq!(name(entry, "zh_Hans_SG"), "Simplified");
        assert_eq!(name(entry, "zh_Hans"), "Simplified");
        assert_eq!(name(entry, "zh_CN"), "Simplified");
        assert_eq!(name(entry, "pt_PT"), "Brazil");
        assert_eq!(name(entry, "C"), "Clock");
        assert_eq!(name(entry, ""), "Clock");
    }

    #[test]
    fn expands_field_codes() {
        let entry = DesktopEntry::parse("e", "/x/e.desktop", ENTRY, "en_US").unwrap();
        assert_eq!(entry.command(), ["editor", "--new-window", "--icon=", "--name", "Text Editor", "quoted arg"]);
        assert_eq!(
            entry.command_for_arguments(&["/a", "/b"]),
            ["editor", "--new-window", "/a", "/b", "--icon=", "--name", "Text Editor", "quoted arg"]
        );
        assert_eq!(DesktopEntry::parse_exec("app %u %i"), ["app"]);
        assert_eq!(DesktopEntry::parse_exec("app --file=%f %k 100%%"), ["app", "--file=", "100%"]);
    }

    #[test]
    fn keeps_empty_quoted_arguments() {
        assert_eq!(DesktopEntry::parse_exec(r#"app --title "" '' --next %f"#), ["app", "--title", "", "", "--next"]);
    }

    #[test]
    fn follows_the_display_rules() {
        let shown = |extra: &str| {
            let contents = format!("[Desktop Entry]\nType=Application\nName=x\nExec=x\n{extra}");
            DesktopEntry::parse("x", "/x.desktop", &contents, "C").unwrap().should_show()
        };
        assert!(shown(""));
        assert!(!shown("NoDisplay=true\n"));
        assert!(!shown("Hidden=True\n"));
        assert!(shown("OnlyShowIn=Elsewhere;danphe;\n"));
        assert!(!shown("OnlyShowIn=Other;\n"));
        assert!(!shown("NotShowIn=DANPHE;\n"));
        assert!(shown("TryExec=sh\n"));
        assert!(shown("TryExec=/bin/sh\n"));
        assert!(!shown("TryExec=danphe-no-such-program\n"));
        assert!(!shown("TryExec=/nonexistent/sh\n"));
        let no_exec = "[Desktop Entry]\nType=Application\nName=x\n";
        assert!(!DesktopEntry::parse("x", "x", no_exec, "C").unwrap().should_show());
        let activatable = "[Desktop Entry]\nType=Application\nName=x\nDBusActivatable=true\n";
        assert!(DesktopEntry::parse("x", "x", activatable, "C").unwrap().should_show());
    }

    #[test]
    fn reads_values_as_the_specification_writes_them() {
        let contents = "Name=outside\n[Desktop Entry]\n  Type = Application  \nName=a\\\\sb\\;c\\qd\\\n\
                        Categories=One; Two ;;Three\\;Four\n[Other Group]\nName=elsewhere\n";
        let entry = DesktopEntry::parse("x", "x", contents, "C").unwrap();
        assert_eq!(entry.name, "a\\sb;c\\qd\\");
        assert_eq!(entry.categories, ["One", "Two", "Three", "Four"]);
    }
}
