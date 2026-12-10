// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The desktop's file dialog, through the org.freedesktop.portal.FileChooser
//! portal: xdg-desktop-portal-danphe shows it in a process of its own and
//! one callback answers.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::window::Window;

const PORTAL_SERVICE: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FILE_CHOOSER_INTERFACE: &str = "org.freedesktop.portal.FileChooser";
const REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";

/// (us): 0 a glob pattern, 1 a MIME type.
pub(crate) type PortalRule = (u32, String);
/// (sa(us)): a filter's name and rules.
pub(crate) type PortalFilter = (String, Vec<PortalRule>);
/// (ss): an option of a choice, or a choice and the option picked.
pub(crate) type PortalOption = (String, String);
/// (ssa(ss)s): id, label, options (none for a check box) and the initial
/// selection.
pub(crate) type PortalChoice = (String, String, Vec<PortalOption>, String);

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FileChooserMode {
    #[default]
    OpenFile,
    OpenFiles,
    OpenFolder,
    SaveFile,
}

/// Files the dialog lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileFilter {
    pub name: String,
    /// Glob patterns such as "*.png".
    pub patterns: Vec<String>,
    /// MIME types such as "image/png".
    pub mime_types: Vec<String>,
}

impl FileFilter {
    /// From a name filter: "Image files (*.jpg *.png)".
    pub fn from_name_filter(name_filter: &str) -> FileFilter {
        let mut filter = FileFilter::default();
        let mut patterns = name_filter;
        let trimmed_end = name_filter.trim_end_matches([' ', '\t']).len();
        if let (Some(open), Some(close)) = (name_filter.rfind('('), name_filter.rfind(')')) {
            if close > open && close + 1 == trimmed_end {
                patterns = &name_filter[open + 1..close];
                filter.name = name_filter[..open].trim_matches([' ', '\t']).to_owned();
            }
        }
        filter.patterns = patterns.split(' ').filter(|pattern| !pattern.is_empty()).map(str::to_owned).collect();
        // A filter without a name is named after its patterns.
        if filter.name.is_empty() {
            filter.name = filter.patterns.join(" ");
        }
        filter
    }

    pub(crate) fn portal(&self) -> PortalFilter {
        let mut rules: Vec<PortalRule> = self.mime_types.iter().map(|mime| (1, mime.clone())).collect();
        rules.extend(self.patterns.iter().map(|pattern| (0, pattern.clone())));
        (self.name.clone(), rules)
    }
}

/// A control of the program's in the dialog: a combo box of options, ids
/// and labels, or a check box when it has none, "true" or "false".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileChoice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub selected: String,
}

type Accepted = Rc<dyn Fn(&[String], &str)>;

struct Request {
    path: RefCell<String>,
    token: String,
    save: bool,
    title: String,
    options: HashMap<String, OwnedValue>,
}

struct Inner {
    parent: Option<Window>,
    mode: Cell<FileChooserMode>,
    title: RefCell<String>,
    accept_label: RefCell<String>,
    filters: RefCell<Vec<FileFilter>>,
    current_filter: RefCell<String>,
    choices: RefCell<Vec<FileChoice>>,
    chosen_options: RefCell<Vec<(String, String)>>,
    current_folder: RefCell<String>,
    current_file: RefCell<String>,
    modal: Cell<bool>,
    request: RefCell<Option<Rc<Request>>>,
    on_accepted: RefCell<Option<Accepted>>,
    on_rejected: RefCell<Option<Rc<dyn Fn()>>>,
}

/// The file dialog. With a parent the dialog is attached to it, modal
/// unless told otherwise.
pub struct FileChooser(Rc<Inner>);

thread_local! {
    // The session bus, shared by every chooser of the thread.
    static BUS: RefCell<Option<zbus::Connection>> = const { RefCell::new(None) };
}

async fn session_bus() -> Option<zbus::Connection> {
    if let Some(bus) = BUS.with(|bus| bus.borrow().clone()) {
        return Some(bus);
    }
    let bus = zbus::Connection::session().await.ok()?;
    BUS.with(|slot| *slot.borrow_mut() = Some(bus.clone()));
    Some(bus)
}

// The portal takes paths as NUL-terminated bytes.
pub(crate) fn portal_path(path: &str) -> Vec<u8> {
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    bytes
}

/// "file:///a%20b" to "/a b"; none for anything not local.
pub(crate) fn local_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    // An authority of "localhost" or none.
    let rest = rest.strip_prefix("localhost").filter(|rest| rest.starts_with('/')).unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|digit| digit as u8);
    let mut path = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                path.push(high * 16 + low);
                i += 3;
                continue;
            }
        }
        path.push(bytes[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&path).into_owned())
}

fn owned(value: Value<'_>) -> OwnedValue {
    value.try_into_owned().expect("a value without descriptors")
}

impl FileChooser {
    pub fn new(parent: Option<&Window>) -> FileChooser {
        FileChooser(Rc::new(Inner {
            parent: parent.cloned(),
            mode: Cell::new(FileChooserMode::OpenFile),
            title: RefCell::new(String::new()),
            accept_label: RefCell::new(String::new()),
            filters: RefCell::new(Vec::new()),
            current_filter: RefCell::new(String::new()),
            choices: RefCell::new(Vec::new()),
            chosen_options: RefCell::new(Vec::new()),
            current_folder: RefCell::new(String::new()),
            current_file: RefCell::new(String::new()),
            modal: Cell::new(true),
            request: RefCell::new(None),
            on_accepted: RefCell::new(None),
            on_rejected: RefCell::new(None),
        }))
    }

    pub fn set_mode(&self, mode: FileChooserMode) {
        self.0.mode.set(mode);
    }

    /// "Open File", "Open Folder" or "Save File" unless set.
    pub fn set_title(&self, title: &str) {
        *self.0.title.borrow_mut() = title.to_owned();
    }

    pub fn set_accept_label(&self, label: &str) {
        *self.0.accept_label.borrow_mut() = label.to_owned();
    }

    pub fn set_filters(&self, filters: Vec<FileFilter>) {
        *self.0.filters.borrow_mut() = filters;
    }

    /// One of the filters' names.
    pub fn set_current_filter(&self, name: &str) {
        *self.0.current_filter.borrow_mut() = name.to_owned();
    }

    pub fn set_choices(&self, choices: Vec<FileChoice>) {
        *self.0.choices.borrow_mut() = choices;
    }

    pub fn set_current_folder(&self, path: &str) {
        *self.0.current_folder.borrow_mut() = path.to_owned();
    }

    /// Saving: the name suggested, and the file it replaces when it exists.
    pub fn set_current_file(&self, path: &str) {
        *self.0.current_file.borrow_mut() = path.to_owned();
    }

    pub fn set_modal(&self, modal: bool) {
        self.0.modal.set(modal);
    }

    /// Local paths, and the name of the filter chosen, if any.
    pub fn set_on_accepted(&self, accepted: impl Fn(&[String], &str) + 'static) {
        *self.0.on_accepted.borrow_mut() = Some(Rc::new(accepted));
    }

    pub fn set_on_rejected(&self, rejected: impl Fn() + 'static) {
        *self.0.on_rejected.borrow_mut() = Some(Rc::new(rejected));
    }

    /// While the accepted handler runs: each choice's id and the option
    /// picked.
    pub fn chosen_options(&self) -> Vec<(String, String)> {
        self.0.chosen_options.borrow().clone()
    }

    pub fn is_open(&self) -> bool {
        self.0.request.borrow().is_some()
    }

    /// Closes a dialog still open.
    pub fn close(&self) {
        let Some(request) = self.0.request.borrow_mut().take() else { return };
        let path = request.path.borrow().clone();
        if path.is_empty() {
            return;
        }
        danphe_base::event_loop::spawn_local(async move {
            let Some(bus) = session_bus().await else { return };
            let _ = bus.call_method(Some(PORTAL_SERVICE), path.as_str(), Some(REQUEST_INTERFACE), "Close", &()).await;
        });
    }

    /// The options a request sends, as the portal takes them.
    pub(crate) fn options(&self, token: &str) -> HashMap<String, OwnedValue> {
        let inner = &self.0;
        let mode = inner.mode.get();
        let save = mode == FileChooserMode::SaveFile;
        let folder = mode == FileChooserMode::OpenFolder;
        let mut options: HashMap<String, OwnedValue> = HashMap::new();
        options.insert("handle_token".into(), owned(Value::from(token.to_owned())));
        options.insert("modal".into(), owned(Value::from(inner.modal.get())));
        if !save {
            options.insert("multiple".into(), owned(Value::from(mode == FileChooserMode::OpenFiles)));
            options.insert("directory".into(), owned(Value::from(folder)));
        }
        let accept_label = inner.accept_label.borrow().clone();
        if !accept_label.is_empty() {
            options.insert("accept_label".into(), owned(Value::from(accept_label)));
        }
        let filters = inner.filters.borrow();
        if !filters.is_empty() {
            let current = inner.current_filter.borrow();
            let mut portal: Vec<PortalFilter> = Vec::new();
            for filter in filters.iter() {
                portal.push(filter.portal());
                if filter.name == *current {
                    options.insert("current_filter".into(), owned(Value::from(filter.portal())));
                }
            }
            options.insert("filters".into(), owned(Value::from(portal)));
        }
        let choices = inner.choices.borrow();
        if !choices.is_empty() {
            let portal: Vec<PortalChoice> = choices
                .iter()
                .map(|choice| (choice.id.clone(), choice.label.clone(), choice.options.clone(), choice.selected.clone()))
                .collect();
            options.insert("choices".into(), owned(Value::from(portal)));
        }
        let folder_path = inner.current_folder.borrow().clone();
        if !folder_path.is_empty() {
            options.insert("current_folder".into(), owned(Value::from(portal_path(&folder_path))));
        }
        let file = inner.current_file.borrow().clone();
        if save && !file.is_empty() {
            if std::path::Path::new(&file).exists() {
                options.insert("current_file".into(), owned(Value::from(portal_path(&file))));
            }
            let name = file.rsplit('/').next().unwrap_or(&file).to_owned();
            options.insert("current_name".into(), owned(Value::from(name)));
        }
        options
    }

    pub fn open(&self) {
        self.close();
        let inner = &self.0;
        let mode = inner.mode.get();
        let save = mode == FileChooserMode::SaveFile;
        let folder = mode == FileChooserMode::OpenFolder;
        let token = format!("danphe{}", random());
        let options = self.options(&token);
        let mut title = inner.title.borrow().clone();
        if title.is_empty() {
            let tr = |text: &str| danphe_base::i18n::dtr(Some(crate::TRANSLATION_DOMAIN), text);
            title = if save {
                tr("Save File")
            } else if folder {
                tr("Open Folder")
            } else {
                tr("Open File")
            };
        }
        let request = Rc::new(Request { path: RefCell::new(String::new()), token, save, title, options });
        *inner.request.borrow_mut() = Some(request.clone());
        let weak = Rc::downgrade(&self.0);
        let Some(parent) = inner.parent.clone() else {
            call(weak, request, String::new());
            return;
        };
        // The dialog runs in another process, so it is parented onto the
        // window's exported handle, which comes back later.
        parent.export_handle(move |handle| {
            let current = weak.upgrade().is_some_and(|inner| {
                inner.request.borrow().as_ref().is_some_and(|open| Rc::ptr_eq(open, &request))
            });
            if current {
                call(weak, request, handle);
            }
        });
    }
}

impl Drop for FileChooser {
    fn drop(&mut self) {
        self.close();
    }
}

fn random() -> u32 {
    let mut value = 0u32;
    // SAFETY: fills our own four bytes.
    unsafe { libc::getrandom((&raw mut value).cast(), 4, 0) };
    value
}

fn is_current(inner: &Inner, request: &Rc<Request>) -> bool {
    inner.request.borrow().as_ref().is_some_and(|open| Rc::ptr_eq(open, request))
}

fn reject(weak: &Weak<Inner>, request: &Rc<Request>) {
    let Some(inner) = weak.upgrade() else { return };
    if !is_current(&inner, request) {
        return;
    }
    inner.request.borrow_mut().take();
    let rejected = inner.on_rejected.borrow().clone();
    if let Some(rejected) = rejected {
        rejected();
    }
}

fn call(weak: Weak<Inner>, request: Rc<Request>, parent_window: String) {
    danphe_base::event_loop::spawn_local(async move {
        let Some(bus) = session_bus().await else {
            reject(&weak, &request);
            return;
        };
        // The request's path follows from the token, so its answer is
        // listened for before the call: a portal that answers at once is
        // not missed.
        let sender = bus.unique_name().map(|name| name.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
        let expected = format!("{PORTAL_PATH}/request/{sender}/{}", request.token);
        *request.path.borrow_mut() = expected.clone();
        let Ok(mut responses) = listen(&bus, &expected).await else {
            reject(&weak, &request);
            return;
        };
        let method = if request.save { "SaveFile" } else { "OpenFile" };
        let reply = bus
            .call_method(
                Some(PORTAL_SERVICE),
                PORTAL_PATH,
                Some(FILE_CHOOSER_INTERFACE),
                method,
                &(parent_window.as_str(), request.title.as_str(), &request.options),
            )
            .await;
        let Ok(reply) = reply else {
            reject(&weak, &request);
            return;
        };
        // An older portal ignores the token and picks the path itself.
        if let Ok(path) = reply.body().deserialize::<OwnedObjectPath>() {
            if path.as_str() != expected {
                *request.path.borrow_mut() = path.as_str().to_owned();
                match listen(&bus, path.as_str()).await {
                    Ok(stream) => responses = stream,
                    Err(_) => {
                        reject(&weak, &request);
                        return;
                    }
                }
            }
        }
        while let Some(message) = next_message(&mut responses).await {
            let Ok(message) = message else { continue };
            let Ok((response, results)) = message.body().deserialize::<(u32, HashMap<String, OwnedValue>)>() else {
                continue;
            };
            answered(&weak, &request, response, &results);
            return;
        }
    });
}

async fn next_message(stream: &mut std::pin::Pin<Box<zbus::MessageStream>>) -> Option<zbus::Result<zbus::Message>> {
    use zbus::export::futures_core::Stream;
    std::future::poll_fn(|context| stream.as_mut().poll_next(context)).await
}

async fn listen(bus: &zbus::Connection, path: &str) -> zbus::Result<std::pin::Pin<Box<zbus::MessageStream>>> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(PORTAL_SERVICE)?
        .path(path.to_owned())?
        .interface(REQUEST_INTERFACE)?
        .member("Response")?
        .build();
    Ok(Box::pin(zbus::MessageStream::for_match_rule(rule, bus, None).await?))
}

/// What the portal answered: the local paths and the filter's name, and
/// the choices' picks; none when it was not accepted.
pub(crate) fn read_results(response: u32, results: &HashMap<String, OwnedValue>) -> Option<(Vec<String>, String, Vec<(String, String)>)> {
    if response != 0 {
        return None;
    }
    let uris: Vec<String> = results.get("uris").and_then(|value| Vec::<String>::try_from(value.try_clone().ok()?).ok()).unwrap_or_default();
    let paths = uris.iter().filter_map(|uri| local_path(uri)).filter(|path| !path.is_empty()).collect();
    let filter = results
        .get("current_filter")
        .and_then(|value| PortalFilter::try_from(value.try_clone().ok()?).ok())
        .map(|(name, _)| name)
        .unwrap_or_default();
    let choices = results
        .get("choices")
        .and_then(|value| Vec::<PortalOption>::try_from(value.try_clone().ok()?).ok())
        .unwrap_or_default();
    Some((paths, filter, choices))
}

fn answered(weak: &Weak<Inner>, request: &Rc<Request>, response: u32, results: &HashMap<String, OwnedValue>) {
    let Some(inner) = weak.upgrade() else { return };
    if !is_current(&inner, request) {
        return;
    }
    inner.request.borrow_mut().take();
    match read_results(response, results) {
        Some((paths, filter, choices)) => {
            *inner.chosen_options.borrow_mut() = choices;
            let accepted = inner.on_accepted.borrow().clone();
            if let Some(accepted) = accepted {
                accepted(&paths, &filter);
            }
        }
        None => {
            let rejected = inner.on_rejected.borrow().clone();
            if let Some(rejected) = rejected {
                rejected();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Type;

    #[test]
    fn name_filters_become_filters() {
        let filter = FileFilter::from_name_filter("Image files (*.jpg *.png)");
        assert_eq!(filter.name, "Image files");
        assert_eq!(filter.patterns, ["*.jpg", "*.png"]);
        let bare = FileFilter::from_name_filter("*.ics *.ical");
        assert_eq!(bare.name, "*.ics *.ical");
        assert_eq!(bare.patterns, ["*.ics", "*.ical"]);
        let spaced = FileFilter::from_name_filter("  Text  (*.txt)  ");
        assert_eq!((spaced.name.as_str(), spaced.patterns.clone()), ("Text", vec!["*.txt".to_owned()]));
    }

    #[test]
    fn uris_become_local_paths() {
        assert_eq!(local_path("file:///a%20b/c").as_deref(), Some("/a b/c"));
        assert_eq!(local_path("file://localhost/x").as_deref(), Some("/x"));
        assert_eq!(local_path("https://example.org/x"), None);
        assert_eq!(local_path("file://host/x"), None);
        assert_eq!(portal_path("/tmp"), b"/tmp\0");
    }

    // The types the portal takes, as its documentation gives them.
    #[test]
    fn options_carry_the_portals_types() {
        let chooser = FileChooser::new(None);
        chooser.set_mode(FileChooserMode::SaveFile);
        chooser.set_accept_label("Export");
        chooser.set_filters(vec![FileFilter::from_name_filter("Calendars (*.ics)")]);
        chooser.set_current_filter("Calendars");
        chooser.set_choices(vec![FileChoice { id: "a".into(), label: "A".into(), options: vec![], selected: "true".into() }]);
        chooser.set_current_folder("/tmp");
        chooser.set_current_file("/tmp/missing-file-for-the-test.ics");
        let options = chooser.options("danphe1");
        let signature = |key: &str| options.get(key).map(|value| value.value_signature().to_string());
        assert_eq!(signature("handle_token").as_deref(), Some("s"));
        assert_eq!(signature("modal").as_deref(), Some("b"));
        assert_eq!(signature("accept_label").as_deref(), Some("s"));
        assert_eq!(signature("filters").as_deref(), Some("a(sa(us))"));
        assert_eq!(signature("current_filter").as_deref(), Some("(sa(us))"));
        assert_eq!(signature("choices").as_deref(), Some("a(ssa(ss)s)"));
        assert_eq!(signature("current_folder").as_deref(), Some("ay"));
        assert_eq!(signature("current_name").as_deref(), Some("s"));
        // Saving: no multiple or directory; a file that does not exist is
        // only named.
        assert!(!options.contains_key("multiple") && !options.contains_key("directory"));
        assert!(!options.contains_key("current_file"));
        chooser.set_mode(FileChooserMode::OpenFiles);
        let options = chooser.options("danphe2");
        assert_eq!(options.get("multiple").map(|v| bool::try_from(v).unwrap()), Some(true));
        assert_eq!(options.get("directory").map(|v| bool::try_from(v).unwrap()), Some(false));
        // The call itself: (ssa{sv}).
        assert_eq!(<(&str, &str, HashMap<String, OwnedValue>)>::SIGNATURE.to_string(), "(ssa{sv})");
    }

    #[test]
    fn results_give_paths_the_filter_and_the_choices() {
        let mut results: HashMap<String, OwnedValue> = HashMap::new();
        results.insert("uris".into(), owned(Value::from(vec!["file:///home/a%20b.ics".to_owned(), "sftp://x/y".to_owned()])));
        results.insert("current_filter".into(), owned(Value::from(("Calendars".to_owned(), vec![(0u32, "*.ics".to_owned())]))));
        results.insert("choices".into(), owned(Value::from(vec![("a".to_owned(), "true".to_owned())])));
        let (paths, filter, choices) = read_results(0, &results).unwrap();
        assert_eq!(paths, ["/home/a b.ics"]);
        assert_eq!(filter, "Calendars");
        assert_eq!(choices, [("a".to_owned(), "true".to_owned())]);
        assert!(read_results(1, &results).is_none());
    }
}
