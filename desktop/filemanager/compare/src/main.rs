// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The Rust side of the comparison with the C++ file manager models: reads a
//! script of commands and prints what the models and operations do, in the
//! same words as the C++ driver, so the two outputs can be compared line for
//! line. The commands are listed in notes/018-filemanager-core/SCRIPT.md.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use danphe_base::EventLoop;
use danphe_base::signal::Subscription;
use danphe_filemanager_core::config::set_settings_file;
use danphe_filemanager_core::dates;
use danphe_filemanager_core::dsstore::{self, FolderLayout};
use danphe_filemanager_core::file_item::{FileItem, FileItemList};
use danphe_filemanager_core::folder_contents::{ContentsChange, Filter};
use danphe_filemanager_core::folder_model::{FolderModel, FolderModelHost, Status};
use danphe_filemanager_core::launcher;
use danphe_filemanager_core::mounts::MountsClient;
use danphe_filemanager_core::operations::{ConflictPolicy, Operation, OperationTask, OperationTaskPtr, OperationsClient};
use danphe_filemanager_core::path_bar_model::{PathCompletion, path_crumbs};
use danphe_filemanager_core::path_history::PathHistory;
use danphe_filemanager_core::places::PlacesModel;
use danphe_filemanager_core::positioner::{Direction, Positioner};
use danphe_filemanager_core::preferences::Preferences;
use danphe_filemanager_core::standard_folders as sf;
use danphe_filemanager_core::{preview_keys, thumbnails};
use danphe_framework::bus::{self, Bus, BusKind, Proxy};
use danphe_ui::clipboard::{Clipboard, ClipboardMode, MimeData};
use danphe_ui::drag::{ASK_ACTION, COPY_ACTION, MOVE_ACTION, NO_ACTION};

thread_local! {
    static NORM: RefCell<(String, String)> = const { RefCell::new((String::new(), String::new())) };
}

// ---------------------------------------------------------------- output

fn norm(text: &str) -> String {
    NORM.with(|norm| {
        let (root, home) = &*norm.borrow();
        let mut text = text.to_owned();
        if !root.is_empty() {
            text = text.replace(root.as_str(), "<ROOT>");
        }
        if !home.is_empty() {
            text = text.replace(home.as_str(), "<HOME>");
        }
        text
    })
}

fn out(line: &str) {
    println!("{}", norm(line));
}

fn b(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

fn g(value: f64) -> String {
    let mut buffer = [0u8; 64];
    // SAFETY: a valid format and a buffer of the size given.
    unsafe {
        let length = libc::snprintf(buffer.as_mut_ptr().cast(), buffer.len(), c"%.10g".as_ptr(), value);
        String::from_utf8_lossy(&buffer[..length.max(0) as usize]).into_owned()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn join(items: &[String], separator: &str) -> String {
    items.join(separator)
}

// Printable bytes: anything outside ASCII graphics is escaped, so no line breaks or controls reach the output.
fn show(text: &str) -> String {
    let mut result: Vec<u8> = Vec::new();
    for &c in text.as_bytes() {
        if c == b'\\' {
            result.extend_from_slice(b"\\\\");
        } else if c < 0x20 || c == 0x7f {
            result.extend_from_slice(format!("\\x{c:02x}").as_bytes());
        } else {
            result.push(c);
        }
    }
    String::from_utf8_lossy(&result).into_owned()
}

fn show_all(items: &[String]) -> Vec<String> {
    items.iter().map(|item| show(item)).collect()
}

// ---------------------------------------------------------------- host

struct RecordingHost;

impl FolderModelHost for RecordingHost {
    fn open_folders(&self, paths: &[String]) {
        out(&format!("  host open_folders {}", join(&show_all(paths), "|")));
    }
    fn show_properties(&self, items: &FileItemList) {
        let names: Vec<String> =
            items.iter().map(|item| if item.name.is_empty() { "(root)".to_owned() } else { item.name.clone() }).collect();
        out(&format!("  host show_properties {}", join(&show_all(&names), "|")));
    }
    fn show_open_with(&self, url: &str) {
        out(&format!("  host show_open_with {url}"));
    }
    fn confirm_delete(&self, urls: &[String]) {
        out(&format!("  host confirm_delete {}", join(&show_all(urls), "|")));
    }
    fn confirm_empty_trash(&self) {
        out("  host confirm_empty_trash");
    }
    fn confirm_launch(&self, path: &str) {
        out(&format!("  host confirm_launch {path}"));
    }
    fn notify(&self, message: &str) {
        out(&format!("  host notify {}", show(message)));
    }
    fn open_disk_image_window(&self, path: &str) {
        out(&format!("  host open_disk_image_window {path}"));
    }
}

// ---------------------------------------------------------------- state

struct ModelEntry {
    model: Rc<FolderModel>,
    _subscriptions: Vec<Subscription>,
}

struct Ctx {
    event_loop: EventLoop,
    host: Rc<dyn FolderModelHost>,
    models: BTreeMap<String, ModelEntry>,
    current: Option<Rc<FolderModel>>,
    places: Option<Rc<PlacesModel>>,
    positioner: Option<Rc<Positioner>>,
    prefs: Option<Preferences>,
    completion: PathCompletion,
    events: Rc<RefCell<Vec<String>>>,
    last_task: Option<OperationTaskPtr>,
    daemon_bus: Option<Bus>,
    added: Rc<RefCell<Vec<OperationTaskPtr>>>,
    _added_subscription: Option<Subscription>,
}

impl Ctx {
    fn model(&self) -> Rc<FolderModel> {
        self.current.clone().expect("a model")
    }

    fn run_until(&self, mut condition: impl FnMut() -> bool, milliseconds: u64) -> bool {
        let deadline = Instant::now() + Duration::from_millis(milliseconds);
        while !condition() {
            if Instant::now() >= deadline {
                return condition();
            }
            self.event_loop.turn(Some(Duration::from_millis(10)));
        }
        true
    }

    fn run_for(&self, milliseconds: u64) {
        self.run_until(|| false, milliseconds);
    }

    fn create_model(&mut self, name: &str, desktop: bool) {
        if !self.models.contains_key(name) {
            let model = FolderModel::new(Some(&self.host), desktop);
            let prefix = format!("  event[{name}] ");
            let mut subscriptions = Vec::new();
            let push = {
                let (events, prefix) = (self.events.clone(), prefix);
                move |text: String| events.borrow_mut().push(format!("{prefix}{text}"))
            };
            let p = push.clone();
            subscriptions.push(model.rows_changed.connect(move |change: &ContentsChange| p(format!("rows_changed {}", describe_change(change)))));
            let p = push.clone();
            subscriptions.push(model.renaming.connect(move |(from, to): &(String, String)| p(format!("renaming {} {}", show(from), show(to)))));
            let p = push.clone();
            subscriptions.push(model.rename_failed.connect(move |(from, to): &(String, String)| p(format!("rename_failed {} {}", show(from), show(to)))));
            let p = push.clone();
            subscriptions.push(model.notification.connect(move |message: &String| p(format!("notification {}", show(message)))));
            let p = push.clone();
            subscriptions.push(model.scroll_to_item.connect(move |row: &i32| p(format!("scroll_to_item {row}"))));
            let p = push.clone();
            subscriptions.push(model.request_rename.connect(move |_| p("request_rename".to_owned())));
            let p = push.clone();
            subscriptions.push(model.open_tab_requested.connect(move |url: &String| p(format!("open_tab_requested {}", show(url)))));
            let p = push.clone();
            subscriptions.push(model.items_moved.connect(move |(x, y, urls): &(i32, i32, Vec<String>)| {
                p(format!("move {x},{y} {}", join(&show_all(urls), ",")))
            }));
            let p = push.clone();
            subscriptions.push(model.url_changed.connect(move |_| p("url_changed".to_owned())));
            let p = push.clone();
            subscriptions.push(model.sort_changed.connect(move |_| p("sort_changed".to_owned())));
            let p = push.clone();
            subscriptions.push(model.search_changed.connect(move |_| p("search_changed".to_owned())));
            let p = push.clone();
            subscriptions.push(model.listing_completed.connect(move |_| p("listing_completed".to_owned())));
            let p = push;
            subscriptions.push(model.count_changed.connect(move |_| p("count_changed".to_owned())));
            self.models.insert(name.to_owned(), ModelEntry { model, _subscriptions: subscriptions });
        }
        self.current = Some(self.models[name].model.clone());
    }
}

fn describe_change(change: &ContentsChange) -> String {
    let changed: Vec<String> = change.changed_rows.iter().map(|row| row.to_string()).collect();
    let renamed: Vec<String> = change.renamed.iter().map(|(from, to)| format!("{}>{}", show(from), show(to))).collect();
    format!(
        "removed={} added={} changed={} reordered={} renamed={}",
        join(&show_all(&change.removed), ","),
        join(&show_all(&change.added), ","),
        changed.join(","),
        b(change.reordered),
        renamed.join(",")
    )
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::None => "none",
        Status::Ready => "ready",
        Status::Listing => "listing",
        Status::Canceled => "canceled",
    }
}

fn flags(item: &FileItem) -> String {
    let mut text: Vec<&str> = Vec::new();
    for (on, name) in [
        (item.is_dir, "dir"),
        (item.is_bundle, "bundle"),
        (item.is_file, "file"),
        (item.is_link, "link"),
        (item.is_application, "application"),
        (item.is_hidden, "hidden"),
        (item.is_writable, "writable"),
    ] {
        if on {
            text.push(name);
        }
    }
    text.join(",")
}

fn print_row(model: &FolderModel, row: i32) {
    let Some(item) = model.item(row) else {
        out(&format!("  row {row} (none)"));
        return;
    };
    out(&format!(
        "  row {row} name={} url={} path={} disp={} mime={} icon={} desc={} target={} orig={} del={} size={} mod={} flags={} key={}",
        show(&item.name),
        show(&item.url),
        show(&item.path),
        show(&item.display_name),
        item.mime_type,
        item.icon_name,
        show(&item.type_description),
        show(&item.target_url),
        show(&item.original_path),
        if item.deletion_time > 0 { "set" } else { "0" },
        item.size,
        item.modified,
        flags(&item),
        hex(&item.sort_key)
    ));
    let mut line = format!(
        "    shown name={} type={} orig={} thumb={}",
        show(&model.display_name(row)),
        show(&model.file_type_text(row)),
        show(&model.original_path_text(row)),
        b(model.shows_thumbnail(row))
    );
    if !item.is_dir {
        line += &format!(" sizeText={}", model.file_size_text(row));
    }
    if item.deletion_time > 0 || item.modified < 1_500_000_000_000 {
        line += &format!(" date={}", show(&model.modified_date_text(row)));
    }
    out(&line);
}

fn walk(root: &str, directory: &str, lines: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries {
        let Ok(entry) = entry else { break };
        let path = entry.path().to_string_lossy().into_owned();
        let Ok(metadata) = std::fs::symlink_metadata(&path) else { continue };
        let relative = &path[root.len()..];
        let mode = format!("{:04o}", metadata.mode() & 0o7777);
        let mut line = format!("{relative} ");
        let kind = metadata.file_type();
        if kind.is_dir() {
            line += &format!("d {mode}");
        } else if kind.is_symlink() {
            let target = std::fs::read_link(&path).map(|target| target.to_string_lossy().into_owned()).unwrap_or_default();
            line += &format!("l -> {target}");
        } else if kind.is_file() {
            let mut contents = std::fs::read(&path).unwrap_or_default();
            // A trash info file carries the time it was made.
            if path.contains(".trashinfo") {
                let text = String::from_utf8_lossy(&contents).into_owned();
                if let Some(at) = text.find("DeletionDate=") {
                    let end = text[at..].find('\n').map(|end| at + end).unwrap_or(text.len());
                    contents = format!("{}DeletionDate=<time>{}", &text[..at], &text[end..]).into_bytes();
                }
            }
            line += &format!("f {mode} size={}", metadata.size());
            if metadata.size() <= 256 {
                line += &format!(" data={}", hex(&contents));
            }
        } else {
            line += &format!("other {mode}");
        }
        lines.push(line);
        if kind.is_dir() {
            walk(root, &path, lines);
        }
    }
}

fn print_tree(root: &str, label: &str) {
    let mut lines: Vec<String> = Vec::new();
    if std::fs::symlink_metadata(root).is_err() {
        out(&format!("tree {label} (missing)"));
        return;
    }
    walk(root, root, &mut lines);
    lines.sort();
    out(&format!("tree {label} {}", lines.len()));
    for line in lines {
        out(&format!("  {line}"));
    }
}

fn ds_summary(layout: &Option<FolderLayout>) -> String {
    let Some(layout) = layout else { return "none".to_owned() };
    let mut text = format!(
        "layout win={}x{} icon={} text={} bottom={} bg={} color={},{},{},{} picture={} positions=",
        g(layout.window_size.width),
        g(layout.window_size.height),
        g(layout.icon_size),
        g(layout.text_size),
        b(layout.label_on_bottom),
        layout.background as i32,
        layout.color.r,
        layout.color.g,
        layout.color.b,
        layout.color.a,
        show(&layout.picture)
    );
    for (name, point) in &layout.positions {
        text += &format!("{}:{},{};", hex(name.as_bytes()), g(point.x), g(point.y));
    }
    text
}

fn print_task(task: &OperationTask) {
    let progress = task.progress();
    out(&format!(
        "  task op={} sources={} source={} dest={} finished={} canceled={} error={} errorString={} outputs={} items={}/{} bytes={}/{} preparing={} totals={}",
        task.operation_name(),
        task.source_count(),
        show(&task.source_name()),
        show(&task.destination_name()),
        b(task.is_finished()),
        b(task.was_canceled()),
        task.error(),
        show(&task.error_string()),
        join(&show_all(&task.outputs()), ","),
        progress.processed_items,
        progress.total_items,
        progress.processed_bytes,
        progress.total_bytes,
        b(progress.preparing),
        b(progress.totals_known)
    ));
}

fn policy_of(name: &str) -> ConflictPolicy {
    match name {
        "skip" => ConflictPolicy::Skip,
        "keepboth" => ConflictPolicy::KeepBoth,
        "replace" => ConflictPolicy::Replace,
        "ask" => ConflictPolicy::Ask,
        _ => ConflictPolicy::Fail,
    }
}

fn operation_of(name: &str) -> Operation {
    match name {
        "copy" => Operation::Copy,
        "move" => Operation::Move,
        "link" => Operation::Link,
        "delete" => Operation::Delete,
        "mkdir" => Operation::Mkdir,
        "rename" => Operation::Rename,
        "trash" => Operation::Trash,
        "restore" => Operation::Restore,
        "emptytrash" => Operation::EmptyTrash,
        _ => Operation::Size,
    }
}

fn action_of(name: &str) -> u32 {
    match name {
        "copy" => COPY_ACTION,
        "move" => MOVE_ACTION,
        "ask" => ASK_ACTION,
        _ => NO_ACTION,
    }
}

fn actions_of(list: &str) -> u32 {
    list.split(',').fold(0, |result, part| result | action_of(part))
}

fn action_name(actions: u32) -> String {
    let mut names = Vec::new();
    for (bit, name) in [(COPY_ACTION, "copy"), (MOVE_ACTION, "move"), (ASK_ACTION, "ask")] {
        if actions & bit != 0 {
            names.push(name);
        }
    }
    if names.is_empty() { "none".to_owned() } else { names.join(",") }
}

// As atoi reads: leading digits, with a sign.
fn to_int(text: &str) -> i32 {
    let trimmed = text.trim_start();
    let mut end = 0;
    for (i, c) in trimmed.char_indices() {
        if c.is_ascii_digit() || (i == 0 && (c == '-' || c == '+')) {
            end = i + 1;
        } else {
            break;
        }
    }
    trimmed[..end].parse().unwrap_or(0)
}

fn to_float(text: &str) -> f64 {
    let c = CString::new(text).unwrap_or_default();
    // SAFETY: a valid C string.
    unsafe { libc::atof(c.as_ptr()) }
}

fn rows_from(args: &[String], from: usize) -> Vec<i32> {
    args.iter().skip(from).map(|arg| to_int(arg)).collect()
}

fn tail(args: &[String], from: usize) -> Vec<String> {
    args.iter().skip(from.min(args.len())).cloned().collect()
}

fn print_status(model: &FolderModel) {
    out(&format!(
        "  status url={} resolved={} status={} count={} back={} forward={} name={} trash={} searching={} hidden={} sort={}/{} search={}",
        show(&model.url()),
        show(&model.resolved_url()),
        status_name(model.status()),
        model.count(),
        b(model.can_go_back()),
        b(model.can_go_forward()),
        show(&model.folder_name()),
        b(model.is_trash()),
        b(model.is_searching()),
        b(model.show_hidden_files()),
        model.sort_mode(),
        b(model.sort_desc()),
        show(&model.search_text())
    ));
}

fn make_filter(args: &[String]) -> Option<Filter> {
    let kind = args.get(1).map_or("none", String::as_str);
    match kind {
        "contains" => {
            let text = args.get(2).cloned().unwrap_or_default();
            Some(Arc::new(move |item: &FileItem| item.name.contains(&text)))
        }
        "minsize" => {
            let size = args.get(2).map_or(0, |size| size.parse::<u64>().unwrap_or(0));
            Some(Arc::new(move |item: &FileItem| item.size >= size))
        }
        "dirs" => Some(Arc::new(|item: &FileItem| item.is_dir)),
        "files" => Some(Arc::new(|item: &FileItem| !item.is_dir)),
        _ => None,
    }
}

fn read_file(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_default()
}

// SRC... [-- DEST]
fn split_sources(args: &[String], from: usize) -> (Vec<String>, String) {
    let mut sources = Vec::new();
    let mut destination = String::new();
    let mut after_dash = false;
    for arg in args.iter().skip(from) {
        if arg == "--" {
            after_dash = true;
        } else if after_dash {
            destination = arg.clone();
        } else {
            sources.push(arg.clone());
        }
    }
    (sources, destination)
}

fn nan_or(value: f64) -> String {
    if value.is_nan() { "nan".to_owned() } else { g(value) }
}

fn run_command(ctx: &mut Ctx, a: &[String]) {
    match a[0].as_str() {
        "model" => {
            ctx.create_model(&a[1], a.get(2).is_some_and(|kind| kind == "desktop"));
            out(&format!("  model {}", a[1]));
        }
        "open" => ctx.model().set_url(&a[1]),
        "ready" => {
            let count = a.get(1).map_or(-1, |count| to_int(count));
            let model = ctx.model();
            let ok = ctx.run_until(
                || model.status() == Status::Ready && !model.contents().is_preparing() && (count < 0 || model.count() == count),
                8000,
            );
            out(&format!("  ready {} count={}", if ok { "ok" } else { "timeout" }, model.count()));
        }
        "idle" => ctx.run_for(to_int(&a[1]) as u64),
        "sort" => {
            let model = ctx.model();
            model.set_sort_mode(to_int(&a[1]));
            model.set_sort_desc(a[2] == "desc");
            model.set_sort_dirs_first(a[3] == "dirs");
        }
        "filter" => ctx.model().contents().set_filter(make_filter(a)),
        "hidden" => ctx.model().set_show_hidden_files(a[1] == "on"),
        "names" => {
            let model = ctx.model();
            let names: Vec<String> = (0..model.count()).map(|row| show(&model.item(row).expect("a row").name)).collect();
            out(&format!("  names {}: {}", names.len(), join(&names, "|")));
        }
        "rows" => {
            let model = ctx.model();
            out(&format!("  rows {}", model.count()));
            for row in 0..model.count() {
                print_row(&model, row);
            }
        }
        "row" => print_row(&ctx.model(), to_int(&a[1])),
        "status" => print_status(&ctx.model()),
        "sizetext" => {
            let model = ctx.model();
            let row = to_int(&a[1]);
            model.file_size_text(row);
            ctx.run_for(300);
            out(&format!("  sizetext {} {}", a[1], show(&model.file_size_text(row))));
        }
        "selected" => {
            let model = ctx.model();
            let rows: Vec<String> = model.selected_rows().iter().map(|row| row.to_string()).collect();
            out(&format!(
                "  selected has={} count={} rows={} current={} path={} urls={}",
                b(model.has_selection()),
                model.selection_count(),
                rows.join(","),
                model.current_index(),
                show(&model.selected_path()),
                join(&show_all(&model.selected_urls()), ",")
            ));
        }
        "sel" => {
            let model = ctx.model();
            for row in rows_from(a, 1) {
                model.set_selected(row);
            }
        }
        "isel" => out(&format!("  isselected {} {}", a[1], b(ctx.model().is_selected(to_int(&a[1]))))),
        "toggle" => ctx.model().toggle_selected(to_int(&a[1])),
        "range" => ctx.model().set_range_selected(to_int(&a[1]), to_int(&a[2])),
        "usel" => ctx.model().update_selection(&rows_from(a, 2), a[1] == "toggle", a[1] == "extend"),
        "selall" => ctx.model().select_all(),
        "selclear" => ctx.model().clear_selection(),
        "pin" => ctx.model().pin_selection(),
        "unpin" => ctx.model().unpin_selection(),
        "kb" => ctx.model().keyboard_search(&a[1]),
        "selwhen" => ctx.model().select_urls_when_listed(&tail(a, 1)),
        "actions" => {
            let model = ctx.model();
            model.prepare_context_menu();
            for name in [
                "open", "openWith", "showInFolder", "compress", "cut", "copy", "paste", "pasteInto", "newFolder", "newTextFile", "trash",
                "emptyTrash", "del", "rename", "terminal", "wallpaper", "properties", "changeBackground", "restore", "showHidden",
                "openInNewWindow", "openInNewTab", "undo", "redo", "nothing",
            ] {
                let action = model.action(name);
                out(&format!("  action {name} visible={} enabled={} text={}", b(action.visible), b(action.enabled), show(&action.text)));
            }
        }
        "newfolder" => ctx.model().new_folder(),
        "newtext" => ctx.model().new_text_file(),
        "rename" => ctx.model().rename(to_int(&a[1]), &a[2]),
        "copy" => ctx.model().copy(),
        "cut" => ctx.model().cut(),
        "paste" => ctx.model().paste(),
        "pasteinto" => ctx.model().paste_into_selection(),
        "del" => ctx.model().delete_selected(),
        "trash" => ctx.model().move_selected_to_trash(),
        "keydel" => ctx.model().key_delete_press(),
        "restore" => ctx.model().restore_from_trash(),
        "emptytrash" => ctx.model().empty_trash(),
        "undo" => ctx.model().undo(),
        "redo" => ctx.model().redo(),
        "compress" => ctx.model().compress_selected(),
        "extract" => ctx.model().extract_selected_archive(),
        "extractpath" => ctx.model().extract_archive(&a[1]),
        "isarchive" => out(&format!("  isarchive {} {}", a[1], b(FolderModel::is_archive_file(&a[1])))),
        "archive" => {
            let model = ctx.model();
            out(&format!(
                "  archive busy={} cancelling={} source={} pwid={} retry={}",
                b(model.archive_busy()),
                b(model.archive_cancelling()),
                show(&model.archive_source_name()),
                i32::from(model.archive_password_id() != 0),
                b(model.archive_password_retry())
            ));
        }
        "archive-wait" => {
            let model = ctx.model();
            let ok = ctx.run_until(|| !model.archive_busy(), 15000);
            out(&format!("  archive-wait {}", if ok { "ok" } else { "timeout" }));
        }
        "archive-answer" => {
            let model = ctx.model();
            ctx.run_until(|| model.archive_password_id() != 0, 8000);
            model.answer_archive_password(model.archive_password_id(), &a[1]);
            ctx.run_for(500);
        }
        "opensel" => ctx.model().open_selected(),
        "showinfolder" => ctx.model().show_in_folder(),
        "up" => ctx.model().up(),
        "back" => ctx.model().go_back(),
        "forward" => ctx.model().go_forward(),
        "refresh" => ctx.model().refresh(),
        "search" => ctx.model().set_search_text(a.get(1).map_or("", String::as_str)),
        "searchhome" => ctx.model().set_search_home(a[1] == "on"),
        "newdocpos" => ctx.model().set_new_document_position(to_int(&a[1]), to_int(&a[2]), a.get(3).map_or(-1, |cell| to_int(cell))),
        "drag" => ctx.model().set_dragging(a[1] == "on"),
        "blank" => out(&format!("  blank {} {}", a[1], b(ctx.model().is_blank(to_int(&a[1]))))),
        "ext" => out(&format!("  ext {} {}", a[1], ctx.model().file_extension_boundary(to_int(&a[1])))),
        "viewpos" => {
            let model = ctx.model();
            if a.len() > 1 {
                model.set_view_position(to_float(&a[1]));
            }
            out(&format!("  viewpos {}", nan_or(model.view_position())));
        }
        "tabstate" => {
            let state = ctx.model().tab_state();
            out(&format!(
                "  tabstate back={} forward={} selection={}",
                join(&show_all(&state.back), ","),
                join(&show_all(&state.forward), ","),
                join(&show_all(&state.selection), ",")
            ));
        }
        "restorehistory" => {
            let (mut back, mut forward) = (Vec::new(), Vec::new());
            let mut second = false;
            for arg in a.iter().skip(1) {
                if arg == "--" {
                    second = true;
                } else if second {
                    forward.push(arg.clone());
                } else {
                    back.push(arg.clone());
                }
            }
            ctx.model().restore_history(&back, &forward);
        }
        "resolve" => out(&format!("  resolve {} -> {}", show(&a[1]), show(&FolderModel::resolve(&a[1])))),
        "candrop" => out(&format!(
            "  candrop row={} {} -> {}",
            a[1],
            a[2],
            b(ctx.model().can_drop_urls(&tail(a, 3), to_int(&a[1]), action_of(&a[2])))
        )),
        "dropactions" => out(&format!(
            "  dropactions row={} {} -> {}",
            a[1],
            a[2],
            action_name(ctx.model().drop_actions(&tail(a, 3), to_int(&a[1]), actions_of(&a[2])))
        )),
        "droptarget" => out(&format!("  droptarget {} {}", a[1], show(&ctx.model().drop_target_url(to_int(&a[1]))))),
        "drop" => ctx.model().drop_urls(&tail(a, 5), to_int(&a[1]), action_of(&a[2]), to_int(&a[3]), to_int(&a[4])),
        "events" => {
            ctx.run_for(a.get(1).map_or(0, |time| to_int(time)) as u64);
            let events: Vec<String> = std::mem::take(&mut *ctx.events.borrow_mut());
            for line in events {
                out(&line);
            }
        }
        "clip" => {
            let types = Clipboard::mime_types(ClipboardMode::Clipboard);
            let urls = Rc::new(RefCell::new(String::new()));
            let target = urls.clone();
            Clipboard::request_data("text/uri-list", ClipboardMode::Clipboard, move |data| {
                *target.borrow_mut() = match data {
                    Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    None => "<none>".to_owned(),
                };
            });
            out(&format!("  clip types={} uris={}", join(&types, ","), show(&urls.borrow())));
        }
        "clipclear" => Clipboard::clear(ClipboardMode::Clipboard),
        "cliputls" => {
            let mut data = MimeData::new();
            data.set_urls(&tail(a, 1));
            Clipboard::set_mime_data(&data, ClipboardMode::Clipboard);
        }

        // The operations client.
        "wait-daemon" => {
            OperationsClient::instance();
            ctx.daemon_bus = Bus::open(BusKind::Session);
            let manager = Proxy::new(
                ctx.daemon_bus.as_ref(),
                "org.danphe.FileOperations",
                "/org/danphe/FileOperations",
                "org.danphe.FileOperations.Manager1",
            );
            let ok = ctx.run_until(|| bus::value::<bool>(&manager.call("CanUndo", &()), 0).is_some(), 15000);
            out(&format!("  daemon {}", if ok { "up" } else { "missing" }));
        }
        "op" => {
            let (sources, destination) = split_sources(a, 3);
            let task = OperationsClient::instance().submit(operation_of(&a[1]), &sources, &destination, policy_of(&a[2]));
            let ok = ctx.run_until(|| task.is_finished(), 20000);
            out(&format!("  op {} {}", a[1], if ok { "finished" } else { "timeout" }));
            print_task(&task);
            ctx.last_task = Some(task);
        }
        "opmany" => {
            let (sources, destination) = split_sources(a, 3);
            ctx.last_task = Some(OperationsClient::instance().submit(operation_of(&a[1]), &sources, &destination, policy_of(&a[2])));
        }
        "opwait" => {
            let task = ctx.last_task.clone().expect("a task");
            let ok = ctx.run_until(|| task.is_finished(), 20000);
            out(&format!("  opwait {}", if ok { "finished" } else { "timeout" }));
            print_task(&task);
        }
        "archiveop" => {
            let task = OperationsClient::instance().archive(to_int(&a[1]), &tail(a, 3), &a[2]);
            let ok = ctx.run_until(|| task.is_finished(), 20000);
            out(&format!("  archiveop {}", if ok { "finished" } else { "timeout" }));
            print_task(&task);
        }
        "history" => {
            ctx.run_for(300);
            let client = OperationsClient::instance();
            out(&format!(
                "  history undo={} redo={} active={}",
                b(client.undo_available()),
                b(client.redo_available()),
                client.active_task_count()
            ));
        }
        "undoop" | "redoop" => {
            let client = OperationsClient::instance();
            let task: Rc<RefCell<Option<OperationTaskPtr>>> = Rc::new(RefCell::new(None));
            let target = task.clone();
            let _subscription = client.task_added.connect(move |added: &OperationTaskPtr| *target.borrow_mut() = Some(added.clone()));
            if a[0] == "undoop" {
                client.undo();
            } else {
                client.redo();
            }
            ctx.run_until(|| task.borrow().as_ref().is_some_and(|task| task.is_finished()), 5000);
            let found = task.borrow().clone();
            out(&format!("  {} {}", a[0], if found.is_some() { "task" } else { "none" }));
            if let Some(found) = found {
                print_task(&found);
            }
        }

        "selname" => {
            let model = ctx.model();
            for name in a.iter().skip(1) {
                let mut found = -1;
                for row in 0..model.count() {
                    if model.item(row).is_some_and(|item| item.name == *name) {
                        found = row;
                    }
                }
                out(&format!("  selname {} {found}", show(name)));
                if found >= 0 {
                    model.set_selected(found);
                }
            }
        }
        "task-wait-conflict" => {
            let added = ctx.added.clone();
            let ok = ctx.run_until(|| added.borrow().last().is_some_and(|task| task.waiting_for_conflict()), 8000);
            out(&format!("  task-wait-conflict {} added={}", if ok { "waiting" } else { "timeout" }, ctx.added.borrow().len()));
            if ok {
                let task = ctx.added.borrow().last().cloned().expect("a task");
                out(&format!("  conflict source={} path={}", show(&task.conflict_source()), show(&task.conflict_path())));
            }
        }
        "task-resolve" => {
            let task = ctx.added.borrow().last().cloned().expect("a task");
            task.resolve_conflict(task.conflict_id(), policy_of(&a[1]), a.len() > 2);
        }
        "task-cancel" => ctx.added.borrow().last().expect("a task").cancel(),
        "task-wait" => {
            let added = ctx.added.clone();
            let ok = ctx.run_until(|| added.borrow().last().is_some_and(|task| task.is_finished()), 20000);
            out(&format!("  task-wait {}", if ok { "finished" } else { "timeout" }));
            if let Some(task) = ctx.added.borrow().last() {
                print_task(task);
            }
        }
        "task-print" => {
            out(&format!("  tasks added={}", ctx.added.borrow().len()));
            if let Some(task) = ctx.added.borrow().last() {
                print_task(task);
            }
        }

        "tree" => print_tree(&a[1], a.get(2).unwrap_or(&a[1])),
        "write" => {
            let _ = std::fs::write(&a[1], a.get(2).map_or("text\n", String::as_str).replace("\\n", "\n"));
        }
        "say" => out(&join(&tail(a, 1), " ")),

        // Places.
        "places" => {
            let places = PlacesModel::new(false, &a[1], None);
            out(&format!("  places favorites={} count={}", places.favorite_count(), places.count()));
            ctx.places = Some(places);
        }
        "places-print" => {
            let places = ctx.places.clone().expect("places");
            out(&format!("  places count={} favorites={}", places.count(), places.favorite_count()));
            for row in 0..places.count() {
                let place = places.at(row);
                out(&format!(
                    "  place {row} name={} icon={} url={} cat={} udi={} device={} path={} display={} setup={}",
                    show(&place.name),
                    place.icon_name,
                    show(&place.url),
                    place.category,
                    place.udi,
                    b(place.is_device()),
                    show(&place.path()),
                    show(&place.display_name()),
                    b(place.setup_needed())
                ));
            }
        }
        "fav-canadd" => out(&format!("  canadd {}", b(ctx.places.as_ref().expect("places").can_add_favorites(&tail(a, 1))))),
        "fav-add" => out(&format!("  fav-add {}", b(ctx.places.as_ref().expect("places").add_favorites(&tail(a, 2), to_int(&a[1]))))),
        "fav-move" => out(&format!("  fav-move {}", b(ctx.places.as_ref().expect("places").move_favorite(to_int(&a[1]), to_int(&a[2]))))),
        "fav-remove" => ctx.places.as_ref().expect("places").remove_favorite(to_int(&a[1])),
        "place-candrop" => out(&format!(
            "  place-candrop row={} {} -> {}",
            a[1],
            a[2],
            b(ctx.places.as_ref().expect("places").can_drop_into(&tail(a, 3), to_int(&a[1]), action_of(&a[2])))
        )),
        "place-dropactions" => out(&format!(
            "  place-dropactions row={} {} -> {}",
            a[1],
            a[2],
            action_name(ctx.places.as_ref().expect("places").drop_actions(&tail(a, 3), to_int(&a[1]), actions_of(&a[2])))
        )),
        "place-drop" => out(&format!(
            "  place-drop {}",
            b(ctx.places.as_ref().expect("places").drop_into(&tail(a, 3), to_int(&a[1]), action_of(&a[2])))
        )),
        "place-retranslate" => ctx.places.as_ref().expect("places").retranslate(),
        "crumbs" => {
            let (crumbs, resolved) = path_crumbs(&a[1]);
            let mut line = format!("  crumbs resolved={} ", show(&resolved));
            for crumb in crumbs {
                line += &format!("[{}={}]", show(&crumb.name), show(&crumb.path));
            }
            out(&line);
        }
        "complete" => {
            ctx.completion.set_text(a.get(1).map_or("", String::as_str));
            let names: Vec<String> = (0..ctx.completion.count()).map(|row| show(ctx.completion.name(row))).collect();
            out(&format!(
                "  complete count={} names={} common={} c0={} p0={} cbad={}",
                ctx.completion.count(),
                join(&names, ","),
                show(&ctx.completion.common_completion()),
                show(&ctx.completion.completion(0)),
                show(&ctx.completion.path(0)),
                show(&ctx.completion.completion(99))
            ));
        }
        "history-path" => {
            let mut history = PathHistory::new();
            for url in a.iter().skip(1) {
                history.append(url);
            }
            let mut line = format!("  history last={} back={} fwd={}", history.last(), b(history.can_go_back()), b(history.can_go_forward()));
            let first = history.previous_path();
            let second = history.previous_path();
            let post = history.posterior_path();
            line += &format!(" prev={first} prev={second} post={post}");
            line += &format!(" backward={} forward={}", join(&history.backward(), ","), join(&history.forward(), ","));
            history.replace_current(a.get(1).map_or("x", String::as_str));
            line += &format!(" after_replace={}/{}", join(&history.backward(), ","), history.last());
            history.set_current_position(12.5);
            history.set_current_selection(vec!["s1".to_owned(), "s2".to_owned()]);
            line += &format!(" pos={} sel={}", g(history.current_position()), join(&history.current_selection(), ","));
            history.restore(&["r1".to_owned(), "r2".to_owned()], &["f1".to_owned()]);
            line += &format!(" restored={}/{}/{}", join(&history.backward(), ","), history.last(), join(&history.forward(), ","));
            out(&line);
        }

        // Positioner.
        "positioner" => {
            ctx.positioner = Some(Positioner::new(&ctx.model()));
            out("  positioner");
        }
        "grid" => ctx.positioner.as_ref().expect("positioner").set_grid(to_int(&a[1]), to_int(&a[2])),
        "pos-print" => {
            let positioner = ctx.positioner.clone().expect("positioner");
            let model = ctx.model();
            let mut line = format!("  cells count={} grid={}x{}:", positioner.cell_count(), positioner.stripes(), positioner.per_stripe());
            for cell in 0..positioner.cell_count() {
                let row = positioner.row_at(cell);
                if row >= 0 {
                    line += &format!(" {cell}={}#{row}", show(&model.item(row).expect("a row").name));
                } else if !positioner.is_blank(cell) {
                    line += &format!(" {cell}=?");
                }
            }
            out(&line);
        }
        "pos-saved" => {
            ctx.run_for(100);
            out(&format!("  positions {}", join(&show_all(&ctx.positioner.as_ref().expect("positioner").positions()), " ")));
        }
        "pos-move" => {
            let moves: Vec<(i32, i32)> = a
                .iter()
                .skip(1)
                .map(|arg| {
                    let colon = arg.find(':').unwrap_or(arg.len());
                    (to_int(&arg[..colon]), to_int(arg.get(colon + 1..).unwrap_or("")))
                })
                .collect();
            ctx.positioner.as_ref().expect("positioner").move_cells(&moves);
        }
        "pos-set" => ctx.positioner.as_ref().expect("positioner").set_positions(tail(a, 1)),
        "pos-reset" => ctx.positioner.as_ref().expect("positioner").reset(),
        "pos-nearest" => {
            let direction = match a[2].as_str() {
                "left" => Direction::Left,
                "right" => Direction::Right,
                "up" => Direction::Up,
                _ => Direction::Down,
            };
            out(&format!(
                "  nearest {} {} -> {}",
                a[1],
                a[2],
                ctx.positioner.as_ref().expect("positioner").nearest_item(to_int(&a[1]), direction)
            ));
        }
        "pos-cellof" => out(&format!("  cellofrow {} {}", a[1], ctx.positioner.as_ref().expect("positioner").cell_of_row(to_int(&a[1])))),

        // Standalone pieces.
        "dsparse" => out(&format!("  dsparse {}", ds_summary(&dsstore::parse_folder_layout(&read_file(&a[1]), &a[2])))),
        "dsread" => out(&format!("  dsread {}", ds_summary(&dsstore::read_folder_layout(&a[1])))),
        "dsfuzz" => {
            // Deterministic damage to a store: every variant's outcome in one line each.
            let original = read_file(&a[1]);
            let mut state: u64 = (i64::from(to_int(&a[3])) as u64).wrapping_mul(2654435761).wrapping_add(88172645463325252);
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state
            };
            let count = to_int(&a[4]);
            let mut parsed = 0;
            for i in 0..count {
                let mut data = original.clone();
                let kind = (next() % 4) as i32;
                if kind == 0 {
                    data.truncate((next() % (data.len() as u64 + 1)) as usize);
                } else {
                    let flips = 1 + (next() % 6) as i32;
                    for _ in 0..flips {
                        if data.is_empty() {
                            break;
                        }
                        // As C++ evaluates an assignment: the value, then the place.
                        let value = (next() & 0xff) as u8;
                        let at = (next() % data.len() as u64) as usize;
                        data[at] = value;
                    }
                }
                let layout = dsstore::parse_folder_layout(&data, &a[2]);
                if layout.is_some() {
                    parsed += 1;
                }
                out(&format!("  dsfuzz {i} {}", ds_summary(&layout)));
            }
            out(&format!("  dsfuzz parsed {parsed}/{count}"));
        }
        "keys" => {
            use danphe_ui::keys;
            let mut line = "  wirekeys".to_owned();
            for key in [
                keys::ESCAPE, keys::LEFT, keys::UP, keys::RIGHT, keys::DOWN, keys::SPACE, 'a' as u32, 'z' as u32, 'A' as u32, '0' as u32,
                0x7f, 0x80, keys::RETURN, keys::F1,
            ] {
                line += &format!(" {key}>{}", preview_keys::to_wire_key(key));
            }
            for key in [0x01000000, 0x01000012, 0x01000013, 0x01000014, 0x01000015, 0x20, 0x41, 0x5a, 0x61, 0x30, 0x7f, 0x80, 0] {
                line += &format!(" w{key}>{}", preview_keys::from_wire_key(key));
            }
            for mods in [0u32, 1, 2, 4, 8, 15, 3] {
                line += &format!(" m{mods}>{}", preview_keys::to_wire_modifiers(mods));
            }
            for mods in [0, 0x02000000, 0x04000000, 0x08000000, 0x10000000, 0x1e000000, 0x06000000] {
                line += &format!(" wm{mods}>{}", preview_keys::from_wire_modifiers(mods));
            }
            out(&line);
        }
        "dates" => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            // Offsets are well inside one unit's rounding, so the clock moving on does not matter.
            for seconds in [5i64, 20, 90, 330, 3000, 7230, 40000, 100000, 400000, 800000, 900000] {
                out(&format!("  friendly {seconds} {}", show(&dates::friendly_time(now - seconds * 1000))));
            }
            out(&format!("  friendly future {}", show(&dates::friendly_time(now + 600000))));
            for seconds in [1i64, 86400 + 3600, 5 * 86400] {
                out(&format!("  column {seconds} {}", show(&dates::column_time(now - seconds * 1000))));
            }
            out(&format!("  column zero {}", show(&dates::column_time(0))));
            out(&format!("  column fixed {}", show(&dates::column_time(1577880000000))));
            out(&format!("  friendly fixed {}", show(&dates::friendly_time(1577880000000))));
        }
        "addr" => {
            for text in a.iter().skip(1) {
                out(&format!("  addr {} -> {}", show(text), show(&MountsClient::normalized_address(text))));
            }
        }
        "paths" => {
            for path in a.iter().skip(1) {
                out(&format!(
                    "  path {} clean={} name={} parent={} std={} icon={} is={} moveto_home={} moveto_x={}",
                    show(path),
                    show(&sf::clean_path(path)),
                    show(&sf::file_name(path)),
                    show(&sf::parent_path(path)),
                    show(&sf::standard_folder_name(path)),
                    show(&sf::standard_folder_icon_name(path)),
                    b(sf::is_standard_folder(path)),
                    b(sf::can_move_standard_folder_to(path, &sf::home_path())),
                    b(sf::can_move_standard_folder_to(path, "/tmp"))
                ));
            }
            out(&format!("  home {}", sf::home_path()));
            for (path, name) in sf::standard_folder_names().iter() {
                out(&format!("  stdname {path} {name}"));
            }
        }
        "samevol" => {
            let (paths, folder) = split_sources(a, 1);
            out(&format!("  samevol {}", b(sf::is_on_same_volume(&paths, &folder))));
        }
        "prefs" => {
            let p = Preferences::new(&a[1]);
            out(&format!(
                "  prefs view={} sort={}/{} trash={}/{} widths={},{},{},{} icons={},{},{} sidebar={} hidden={} servers={}",
                p.view_method(),
                p.sort_mode(),
                b(p.sort_desc()),
                p.trash_sort_mode(),
                b(p.trash_sort_desc()),
                g(p.list_origin_column_width()),
                g(p.list_date_column_width()),
                g(p.list_size_column_width()),
                g(p.list_type_column_width()),
                p.maximum_icon_size(),
                p.minimum_icon_size(),
                g(p.grid_icon_size()),
                g(p.sidebar_width()),
                b(p.show_hidden_files()),
                join(&p.recent_servers(), ",")
            ));
            ctx.prefs = Some(p);
        }
        "prefs-set" => {
            let p = ctx.prefs.as_ref().expect("prefs");
            let changes = Rc::new(RefCell::new(0));
            let counter = changes.clone();
            let _subscription = p.changed.connect(move |_| *counter.borrow_mut() += 1);
            match a[1].as_str() {
                "view" => p.set_view_method(to_int(&a[2])),
                "sort" => p.set_sort(to_int(&a[2]), a[3] == "desc"),
                "trashsort" => p.set_trash_sort(to_int(&a[2]), a[3] == "desc"),
                "widths" => p.set_list_column_widths(to_float(&a[2]), to_float(&a[3]), to_float(&a[4]), to_float(&a[5])),
                "grid" => p.set_grid_icon_size(to_float(&a[2])),
                "sidebar" => p.set_sidebar_width(to_float(&a[2])),
                "hidden" => p.set_show_hidden_files(a[2] == "on"),
                "server" => p.add_recent_server(&a[2]),
                "readonly" => p.set_read_only(a[2] == "on"),
                _ => {}
            }
            out(&format!("  prefs-set {} changes={}", a[1], changes.borrow()));
        }
        "thumb" => {
            for kind in a.iter().skip(1) {
                out(&format!("  canthumb {kind} {}", b(thumbnails::can_thumbnail(kind))));
            }
            out(&format!("  onmount {}{}", b(thumbnails::is_on_mount("/run/user/1/mounts/x")), b(thumbnails::is_on_mount("/tmp/x"))));
        }

        // Launching.
        "app-default" => out(&format!("  app-default {} {}", a[1], show(&launcher::default_application(&a[1])))),
        "app-recommended" => {
            out(&format!("  app-recommended {} {}", a[1], join(&show_all(&launcher::recommended_applications(&a[1])), ",")))
        }
        "app-for" => {
            let mut line = format!("  app-for {}", a[1]);
            for app in launcher::applications_for("", &a[1]) {
                line += &format!(" [{}|{}|{}]", app.desktop_file, app.name, app.icon);
            }
            out(&line);
        }
        "app-setdefault" => out(&format!("  app-setdefault {}", b(launcher::set_default_application(&a[1], &a[2])))),
        "trusted" => {
            for path in a.iter().skip(1) {
                out(&format!("  trusted {path} {}", b(launcher::is_trusted(path))));
            }
        }
        "launch-app" => out(&format!("  launch-app {}", b(launcher::launch_application(&a[1], a.get(2).map_or("", String::as_str))))),
        "launch-file" => out(&format!("  launch-file {}", b(launcher::launch_file(&a[1])))),
        "start-command" => out(&format!("  start-command {}", b(launcher::start_command(&tail(a, 2), &a[1], "")))),
        "trust-launch" => out(&format!("  trust-launch {}", b(launcher::trust_and_launch(&a[1])))),
        "keep-fd" => out(&format!("  keep-fd {} {}", a[1], b(launcher::keep_from_children(to_int(&a[1]))))),
        "wait-file" => {
            let path = a[1].clone();
            let ok = ctx.run_until(|| std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 0), 8000);
            out(&format!(
                "  wait-file {}",
                if ok { format!("ok {}", show(&String::from_utf8_lossy(&read_file(&a[1])))) } else { "timeout".to_owned() }
            ));
        }
        _ => out("  unknown command"),
    }
}

// ---------------------------------------------------------------- script

fn tokens(line: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in line.chars() {
        if c == '"' {
            quoted = !quoted;
            any = true;
        } else if !quoted && (c == ' ' || c == '\t') {
            if any {
                result.push(std::mem::take(&mut current));
            }
            any = false;
        } else {
            current.push(c);
            any = true;
        }
    }
    if any {
        result.push(current);
    }
    result
}

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    if arguments.len() < 3 {
        eprintln!("usage: driver SCRIPT ROOT [SETTINGS]");
        std::process::exit(2);
    }
    let root = arguments[2].clone();
    let home = std::env::var("HOME").unwrap_or_default();
    NORM.with(|norm| *norm.borrow_mut() = (root.clone(), home.clone()));
    let settings = arguments.get(3).cloned().unwrap_or_else(|| format!("{root}/../filemanager.conf"));
    set_settings_file(&settings);

    let event_loop = EventLoop::new().expect("an event loop");
    let host: Rc<dyn FolderModelHost> = Rc::new(RecordingHost);
    let mut ctx = Ctx {
        event_loop,
        host,
        models: BTreeMap::new(),
        current: None,
        places: None,
        positioner: None,
        prefs: None,
        completion: PathCompletion::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        last_task: None,
        daemon_bus: None,
        added: Rc::new(RefCell::new(Vec::new())),
        _added_subscription: None,
    };
    let added = ctx.added.clone();
    ctx._added_subscription = Some(OperationsClient::instance().task_added.connect(move |task: &OperationTaskPtr| added.borrow_mut().push(task.clone())));
    ctx.create_model("main", false);

    let script = std::fs::read_to_string(&arguments[1]).expect("the script");
    for line in script.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let expanded = line.replace("$ROOT", &root).replace("$HOME", &home);
        let args = tokens(&expanded);
        if args.is_empty() {
            continue;
        }
        out(&format!("> {}", join(&show_all(&args), " ")));
        run_command(&mut ctx, &args);
    }
    // Whatever the models were still doing finishes before the end.
    ctx.models.clear();
    ctx.current = None;
    ctx.positioner = None;
    ctx.places = None;
}
