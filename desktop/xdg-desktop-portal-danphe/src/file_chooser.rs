// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.freedesktop.impl.portal.FileChooser: file dialogs, shown by the
//! file manager's org.danphe.FileChooser, which takes the request as JSON
//! and answers with JSON.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use zbus::message::Flags;
use zbus::zvariant::{ObjectPath, Value};

use crate::bus::{Bus, Interface, Method, MethodCall, NameWatch, ObjectHandle, PendingCall};
use crate::json;
use crate::options::{Options, option_bool, option_string, signature, to_bytes};
use crate::request::{ACCESS_DENIED, export_request, watch_requester};

pub const INTERFACE: &str = "org.freedesktop.impl.portal.FileChooser";
pub const PATH: &str = "/org/freedesktop/portal/desktop";

const CHOOSER_SERVICE: &str = "org.danphe.FileChooser";
const CHOOSER_PATH: &str = "/org/danphe/FileChooser";

const ARGUMENTS: &[(&str, &str)] =
    &[("handle", "o"), ("appId", "s"), ("parentWindow", "s"), ("title", "s"), ("options", "a{sv}")];
const RESULTS: &[(&str, &str)] = &[("response", "u"), ("results", "a{sv}")];
const METHODS: &[Method] = &[
    Method { name: "OpenFile", inputs: ARGUMENTS, outputs: RESULTS },
    Method { name: "SaveFile", inputs: ARGUMENTS, outputs: RESULTS },
    Method { name: "SaveFiles", inputs: ARGUMENTS, outputs: RESULTS },
];

/// (us): a glob (0) or MIME type (1) rule.
pub type FilterRule = (u32, String);
/// (sa(us)): a named filter.
pub type FileFilter = (String, Vec<FilterRule>);
/// (ss): an option of a choice, or a choice and the option picked.
pub type ChoiceOption = (String, String);
/// (ssa(ss)s): id, label, options (none for a check box) and the initial selection.
pub type FileChoice = (String, String, Vec<ChoiceOption>, String);

fn text(value: &Value) -> Option<String> {
    match value {
        Value::Str(text) => Some(text.to_string()),
        _ => None,
    }
}

fn fields<'a>(value: &'a Value<'a>) -> &'a [Value<'a>] {
    match value {
        Value::Structure(structure) => structure.fields(),
        _ => &[],
    }
}

fn elements<'a>(value: &'a Value<'a>) -> &'a [Value<'a>] {
    match value {
        Value::Array(array) => array.inner(),
        _ => &[],
    }
}

fn pair(value: &Value) -> Option<(String, String)> {
    match fields(value) {
        [first, second] => Some((text(first)?, text(second)?)),
        _ => None,
    }
}

// Each of these takes exactly its type, and nothing else.
fn file_filter(value: &Value) -> Option<FileFilter> {
    if signature(value) != "(sa(us))" {
        return None;
    }
    let [name, rules] = fields(value) else { return None };
    let rules = elements(rules)
        .iter()
        .map(|rule| match fields(rule) {
            [Value::U32(kind), pattern] => Some((*kind, text(pattern)?)),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some((text(name)?, rules))
}

fn file_filters(value: &Value) -> Option<Vec<FileFilter>> {
    if signature(value) != "a(sa(us))" {
        return None;
    }
    elements(value).iter().map(file_filter).collect()
}

fn file_choices(value: &Value) -> Option<Vec<FileChoice>> {
    if signature(value) != "a(ssa(ss)s)" {
        return None;
    }
    elements(value)
        .iter()
        .map(|choice| match fields(choice) {
            [id, label, options, selected] => Some((
                text(id)?,
                text(label)?,
                elements(options).iter().map(pair).collect::<Option<Vec<_>>>()?,
                text(selected)?,
            )),
            _ => None,
        })
        .collect()
}

fn byte_arrays(value: &Value) -> Option<Vec<Vec<u8>>> {
    if signature(value) != "aay" {
        return None;
    }
    Some(elements(value).iter().map(|bytes| crate::options::byte_array(bytes).unwrap_or_default()).collect())
}

fn filter_value(filter: &FileFilter) -> Value<'static> {
    Value::from(filter.clone())
}

fn filter_json(filter: &FileFilter) -> json::Value {
    let rules: Vec<json::Value> = filter
        .1
        .iter()
        .map(|(kind, value)| {
            let mut rule = json::Value::object();
            rule.insert("type", (*kind as i64).into());
            rule.insert("value", value.as_str().into());
            rule
        })
        .collect();
    let mut json = json::Value::object();
    json.insert("name", filter.0.as_str().into());
    json.insert("rules", rules.into());
    json
}

// Bytes with one trailing NUL dropped, as UTF-8 with U+FFFD for what is not.
fn without_nul(mut bytes: Vec<u8>) -> String {
    if bytes.last() == Some(&0) {
        bytes.pop();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn local_path(options: &Options, key: &str) -> String {
    options.get(key).map_or_else(String::new, |value| without_nul(to_bytes(value)))
}

// A whole number that fits an int; the fallback for anything else.
fn json_int(value: &json::Value, fallback: i32) -> i32 {
    if !value.is_number() {
        return fallback;
    }
    let number = value.to_double(0.0);
    if number != number.trunc() || number < i32::MIN as f64 || number > i32::MAX as f64 {
        return fallback;
    }
    number as i32
}

fn is_unreserved(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~')
}

fn append_escaped(out: &mut String, c: u8) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(DIGITS[(c >> 4) as usize] as char);
    out.push(DIGITS[(c & 15) as usize] as char);
}

// Escapes of unreserved characters decoded, other escapes upper-cased, and
// spaces, controls, non-ASCII bytes and the characters URLs never hold raw
// escaped.
fn recoded(text: &[u8]) -> String {
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        if c == b'%' {
            match (text.get(i + 1).copied().and_then(hex), text.get(i + 2).copied().and_then(hex)) {
                (Some(high), Some(low)) if i + 2 < text.len() => {
                    let decoded = (high * 16 + low) as u8;
                    if is_unreserved(decoded) {
                        out.push(decoded as char);
                    } else {
                        append_escaped(&mut out, decoded);
                    }
                    i += 2;
                }
                _ => append_escaped(&mut out, c),
            }
        } else if c <= 0x20 || c >= 0x7f || b"<>\"\\^`{|}".contains(&c) {
            append_escaped(&mut out, c);
        } else {
            out.push(c as char);
        }
        i += 1;
    }
    out
}

/// A local file: URL as the chooser's answer may hold it, written the way
/// the portal hands URLs on: a lower-case scheme, an empty authority,
/// unreserved characters unescaped and everything outside the URL syntax
/// escaped. None for another scheme, a host, or a relative path.
pub fn normalized_file_url(url: &str) -> Option<String> {
    let url = url.as_bytes();
    let colon = url.iter().position(|&c| c == b':')?;
    if !url[..colon].eq_ignore_ascii_case(b"file") {
        return None;
    }
    let mut rest = &url[colon + 1..];
    if rest.starts_with(b"//") {
        rest = &rest[2..];
        let end = rest.iter().position(|c| b"/?#".contains(c));
        if !rest.is_empty() && end != Some(0) {
            return None;
        }
    }
    let path_end = rest.iter().position(|c| b"?#".contains(c));
    let path = &rest[..path_end.unwrap_or(rest.len())];
    if !path.starts_with(b"/") {
        return None;
    }
    let mut result = format!("file://{}", recoded(path));
    if let Some(path_end) = path_end {
        let tail = &rest[path_end..];
        let hash = tail.iter().position(|&c| c == b'#');
        if tail[0] == b'?' {
            result.push('?');
            result.push_str(&recoded(&tail[1..hash.unwrap_or(tail.len())]));
        }
        if let Some(hash) = hash {
            result.push('#');
            result.push_str(&recoded(&tail[hash + 1..]));
        }
    }
    Some(result)
}

struct PortalInner {
    bus: Bus,
    object: RefCell<Option<ObjectHandle>>,
    requests: RefCell<Vec<Rc<FileChooserRequest>>>,
}

pub struct FileChooserPortal {
    inner: Rc<PortalInner>,
}

struct FileChooserRequest {
    portal: Weak<PortalInner>,
    bus: Bus,
    call: MethodCall,
    requester: String,
    path: String,
    object: RefCell<Option<ObjectHandle>>,
    requester_watch: RefCell<NameWatch>,
    pending: RefCell<PendingCall>,
    filters: RefCell<Vec<FileFilter>>,
    choices: RefCell<Vec<FileChoice>>,
    single: Cell<bool>,
    is_open: Cell<bool>,
    finished: Cell<bool>,
}

impl FileChooserPortal {
    pub fn new(bus: &Bus) -> FileChooserPortal {
        FileChooserPortal {
            inner: Rc::new(PortalInner {
                bus: bus.clone(),
                object: RefCell::new(None),
                requests: RefCell::new(Vec::new()),
            }),
        }
    }

    pub fn version(&self) -> u32 {
        4
    }

    pub fn publish(&self) -> bool {
        let interface = Interface {
            name: INTERFACE,
            methods: METHODS,
            properties: vec![("version", self.version())],
            signals: &[],
        };
        let weak = Rc::downgrade(&self.inner);
        let object = self.inner.bus.export(PATH, interface, move |member, call| {
            if let Some(portal) = weak.upgrade() {
                choose(&portal, member, call);
            }
        });
        let published = object.is_some();
        *self.inner.object.borrow_mut() = object;
        published
    }
}

fn choose(portal: &Rc<PortalInner>, mode: &str, call: MethodCall) {
    let body = call.message().body();
    let Ok((handle, app_id, parent_window, title, options)) =
        body.deserialize::<(ObjectPath, String, String, String, Options)>()
    else {
        return;
    };
    let request = Rc::new(FileChooserRequest {
        portal: Rc::downgrade(portal),
        bus: portal.bus.clone(),
        requester: call.sender(),
        call: call.clone(),
        path: handle.to_string(),
        object: RefCell::new(None),
        requester_watch: RefCell::new(NameWatch::default()),
        pending: RefCell::new(PendingCall::default()),
        filters: RefCell::new(Vec::new()),
        choices: RefCell::new(Vec::new()),
        single: Cell::new(true),
        is_open: Cell::new(false),
        finished: Cell::new(false),
    });
    if !request.export_object() {
        call.reply(&(2u32, BTreeMap::<String, Value>::new()));
        return;
    }
    portal.requests.borrow_mut().push(request.clone());

    let option = |key: &str| options.get(key).map(|value| &**value);
    let preferred_filter = option("current_filter").and_then(file_filter).unwrap_or_default();
    let mut filters = option("filters").and_then(file_filters).unwrap_or_default();
    if filters.is_empty() && options.contains_key("current_filter") {
        filters.push(preferred_filter.clone());
    }
    let choices = option("choices").and_then(file_choices).unwrap_or_default();
    request.single.set(mode == "SaveFile" || (mode == "OpenFile" && !option_bool(&options, "multiple", false)));

    let mut filters_json = Vec::new();
    let mut current_filter = 0i64;
    let preferred = filter_json(&preferred_filter);
    for filter in &filters {
        let json = filter_json(filter);
        if json == preferred {
            current_filter = filters_json.len() as i64;
        }
        filters_json.push(json);
    }
    let choices_json: Vec<json::Value> = choices
        .iter()
        .map(|(id, label, options, selected)| {
            let values: Vec<json::Value> = options
                .iter()
                .map(|(id, label)| {
                    let mut value = json::Value::object();
                    value.insert("id", id.as_str().into());
                    value.insert("label", label.as_str().into());
                    value
                })
                .collect();
            let mut json = json::Value::object();
            json.insert("id", id.as_str().into());
            json.insert("label", label.as_str().into());
            json.insert("options", values.into());
            json.insert("selected", selected.as_str().into());
            json
        })
        .collect();
    let files: Vec<json::Value> = option("files")
        .and_then(byte_arrays)
        .unwrap_or_default()
        .into_iter()
        .map(|name| without_nul(name).into())
        .collect();

    // Keys in alphabetical order, as the chooser has always received them.
    let mut payload = json::Value::object();
    payload.insert("accept_label", option_string(&options, "accept_label").into());
    payload.insert("app_id", app_id.into());
    payload.insert("choices", choices_json.into());
    payload.insert("current_file", local_path(&options, "current_file").into());
    payload.insert("current_folder", local_path(&options, "current_folder").into());
    payload.insert("current_name", option_string(&options, "current_name").into());
    payload.insert("directory", option_bool(&options, "directory", false).into());
    payload.insert("files", files.into());
    payload.insert("filter_index", current_filter.into());
    payload.insert("filters", filters_json.into());
    payload.insert("modal", option_bool(&options, "modal", true).into());
    payload.insert("mode", mode.into());
    payload.insert("multiple", option_bool(&options, "multiple", false).into());
    payload.insert("parent_window", parent_window.into());
    payload.insert("title", title.into());
    *request.filters.borrow_mut() = filters;
    *request.choices.borrow_mut() = choices;
    request.start(&payload.serialize());
}

impl FileChooserRequest {
    fn export_object(self: &Rc<Self>) -> bool {
        let weak = Rc::downgrade(self);
        let object = export_request(&self.bus, &self.path, move |close| {
            if let Some(request) = weak.upgrade() {
                request.close_call(close);
            }
        });
        let Some(object) = object else { return false };
        *self.object.borrow_mut() = Some(object);
        let weak = Rc::downgrade(self);
        *self.requester_watch.borrow_mut() = watch_requester(&self.bus, &self.requester, move || {
            if let Some(request) = weak.upgrade() {
                request.finish(1, BTreeMap::new());
            }
        });
        true
    }

    fn start(self: &Rc<Self>, payload: &str) {
        // The session's file manager daemon shows the dialog; the session
        // restarts it when it dies, so nothing else is started for it.
        let message = self.bus.method_call(
            CHOOSER_SERVICE,
            CHOOSER_PATH,
            CHOOSER_SERVICE,
            "Open",
            &[Flags::NoAutoStart],
            &(self.path.as_str(), payload),
        );
        let Some(message) = message else { return };
        self.is_open.set(true);
        let weak = Rc::downgrade(self);
        // The dialog stays open as long as the user leaves it.
        let pending = self.bus.call(message, Some(Duration::from_millis(i32::MAX as u64)), move |reply| {
            let Some(request) = weak.upgrade() else { return };
            request.is_open.set(false);
            match reply.arguments().first().map(|value| &**value) {
                Some(Value::Str(result)) if !reply.is_error() => request.read_result(result.as_str()),
                _ => {
                    warning!("File Manager chooser failed: {}", reply.error_message());
                    request.finish(2, BTreeMap::new());
                }
            }
        });
        *self.pending.borrow_mut() = pending;
    }

    fn finish(&self, response: u32, results: BTreeMap<String, Value<'static>>) {
        if self.finished.replace(true) {
            return;
        }
        if self.is_open.get() {
            if let Some(close) = self.bus.method_call(
                CHOOSER_SERVICE,
                CHOOSER_PATH,
                CHOOSER_SERVICE,
                "Close",
                &[Flags::NoAutoStart],
                &(self.path.as_str(),),
            ) {
                self.bus.send(close);
            }
        }
        drop(self.object.borrow_mut().take());
        self.call.reply(&(response, results));
        self.delete_later();
    }

    fn close_call(&self, close: &MethodCall) {
        if close.sender() != self.requester {
            close.reply_error(ACCESS_DENIED, "Only the requesting service may close this dialog");
            return;
        }
        self.finish(1, BTreeMap::new());
    }

    fn read_result(&self, result: &str) {
        if self.finished.get() {
            return;
        }
        let document = if result.len() > 1024 * 1024 { None } else { json::Value::parse(result) };
        let Some(reply) = document.filter(json::Value::is_object) else {
            return self.finish(2, BTreeMap::new());
        };
        let response = json_int(reply.get("response"), 2);
        if response != 0 {
            return self.finish(if response == 1 { 1 } else { 2 }, BTreeMap::new());
        }
        let mut uris = Vec::new();
        for entry in reply.get("uris").to_array() {
            let Some(url) = normalized_file_url(&entry.to_string_value()) else {
                return self.finish(2, BTreeMap::new());
            };
            uris.push(url);
        }
        if uris.is_empty() || (self.single.get() && uris.len() != 1) {
            return self.finish(2, BTreeMap::new());
        }
        let mut results: BTreeMap<String, Value<'static>> = BTreeMap::new();
        results.insert("uris".into(), Value::from(uris));
        let filter_index = json_int(reply.get("filter_index"), -1);
        let filters = self.filters.borrow();
        if filter_index >= 0 && (filter_index as usize) < filters.len() {
            results.insert("current_filter".into(), filter_value(&filters[filter_index as usize]));
        }
        let mut selected: Vec<ChoiceOption> = Vec::new();
        let values = reply.get("choices");
        let choices = self.choices.borrow().clone();
        for (id, _, options, _) in &choices {
            let value = if values.is_object() { values.get(id).to_string_value() } else { String::new() };
            let mut valid = options.is_empty() && (value == "true" || value == "false");
            for (option, _) in options {
                valid |= *option == value;
            }
            if !valid {
                drop(filters);
                return self.finish(2, BTreeMap::new());
            }
            selected.push((id.clone(), value));
        }
        if !choices.is_empty() {
            results.insert("choices".into(), Value::from(selected));
        }
        drop(filters);
        self.finish(0, results);
    }

    // Destroys the request on the next loop turn.
    fn delete_later(&self) {
        let portal = self.portal.clone();
        let this = self as *const FileChooserRequest;
        danphe_base::event_loop::post(move || {
            if let Some(portal) = portal.upgrade() {
                let removed = {
                    let mut requests = portal.requests.borrow_mut();
                    requests.iter().position(|request| Rc::as_ptr(request) == this).map(|index| requests.remove(index))
                };
                drop(removed);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_normalize_as_the_chooser_always_has() {
        let cases: &[(&str, Option<&str>)] = &[
            ("file:///tmp/Hello%20world.txt", Some("file:///tmp/Hello%20world.txt")),
            ("file:///tmp/Hello world.txt", Some("file:///tmp/Hello%20world.txt")),
            ("FILE:///tmp/a", Some("file:///tmp/a")),
            ("file://localhost/tmp/a", None),
            ("file:///tmp/%41%7e%2F%25x", Some("file:///tmp/A~%2F%25x")),
            ("file:///tmp/a?b c#d e", Some("file:///tmp/a?b%20c#d%20e")),
            ("file:///tmp/\u{4f60}.txt", Some("file:///tmp/%E4%BD%A0.txt")),
            ("file:///tmp/%e4%bd%a0.txt", Some("file:///tmp/%E4%BD%A0.txt")),
            ("file:///tmp/a<b>\"c\\d^e`f{g|h}i[j]k", Some("file:///tmp/a%3Cb%3E%22c%5Cd%5Ee%60f%7Bg%7Ch%7Di[j]k")),
            ("file:///tmp/!$&'()*+,;=:@~", Some("file:///tmp/!$&'()*+,;=:@~")),
            ("file:///tmp/%zz", Some("file:///tmp/%25zz")),
            ("file:/tmp/x", Some("file:///tmp/x")),
            ("file:tmp/x", None),
            ("file:///tmp/a%", Some("file:///tmp/a%25")),
            ("file:///tmp/a\tb", Some("file:///tmp/a%09b")),
            ("file:///tmp//double/./dot/../x", Some("file:///tmp//double/./dot/../x")),
            ("file://", None),
            ("file:///", Some("file:///")),
            ("https://example.com/file", None),
            ("", None),
            // An escape cut short at the end, and whole ones at and before it.
            ("file:///a%4", Some("file:///a%254")),
            ("file:///a%41", Some("file:///aA")),
            ("file:///a%41b", Some("file:///aAb")),
            ("file:///a#", Some("file:///a#")),
            ("file:///a?", Some("file:///a?")),
            ("file:///a#b?c", Some("file:///a#b?c")),
        ];
        for (input, expected) in cases {
            assert_eq!(normalized_file_url(input).as_deref(), *expected, "{input:?}");
        }
    }

    #[test]
    fn filters_and_choices_take_exactly_their_types() {
        let filter: FileFilter = ("Text".into(), vec![(0, "*.txt".into()), (1, "text/plain".into())]);
        let value = filter_value(&filter);
        assert_eq!(signature(&value), "(sa(us))");
        assert_eq!(file_filter(&value), Some(filter.clone()));
        let empty: FileFilter = (String::new(), Vec::new());
        assert_eq!(signature(&filter_value(&empty)), "(sa(us))");
        assert_eq!(file_filter(&Value::from("x")), None);
        assert_eq!(file_filters(&Value::from(vec![filter.clone()])), Some(vec![filter.clone()]));
        let choice: FileChoice =
            ("encoding".into(), "Encoding".into(), vec![("utf8".into(), "UTF-8".into())], "utf8".into());
        assert_eq!(file_choices(&Value::from(vec![choice.clone()])), Some(vec![choice]));
        assert_eq!(signature(&Value::from(Vec::<ChoiceOption>::new())), "a(ss)");
        assert_eq!(signature(&Value::from(vec!["a".to_owned()])), "as");
        assert_eq!(byte_arrays(&Value::from(vec![vec![b'a', 0]])), Some(vec![vec![b'a', 0]]));
    }

    #[test]
    fn json_numbers_that_fit_an_int() {
        let number = |text: &str| json_int(&json::Value::parse(text).unwrap(), -7);
        assert_eq!(number("0"), 0);
        assert_eq!(number("1.0"), 1);
        assert_eq!(number("1.5"), -7);
        assert_eq!(number("2147483647"), i32::MAX);
        assert_eq!(number("2147483648"), -7);
        assert_eq!(number("-2147483648"), i32::MIN);
        assert_eq!(number("\"1\""), -7);
        assert_eq!(number("1e400"), -7);
    }
}
