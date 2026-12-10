// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! File operations, each on a thread of its own with its progress, conflicts
//! and questions brought to the loop that made it, and a controller that
//! keeps what undoes and redoes them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use danphe_base::locale::{DataSizeFormat, Locale};
use danphe_base::{EventLoop, LoopHandle, Signal, Subscription};

use super::error::{Error, Result};
use super::file_item::{can_move_standard_folder_to, is_standard_folder};
use super::file_system_url::local_path_of;
use super::local_file_system::{LocalFileSystem, copy, link, move_};
use super::operation_context::{ConflictPolicy, OperationContext};
use super::packaged_applications::application_name;
use super::path_utils::{joined, os};
use super::posix::native;
use super::trash as trash_ops;
use super::url::Url;
use crate::i18n::tr;

/// What a task does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum Operation {
    #[default]
    Copy = 0,
    Move = 1,
    Link = 2,
    Delete = 3,
    Mkdir = 4,
    Rename = 5,
    Trash = 6,
    Restore = 7,
    EmptyTrash = 8,
    Size = 9,
}

impl Operation {
    /// The operation of the number, as the operations service sends it.
    pub fn from_i32(value: i32) -> Option<Operation> {
        use Operation::*;
        [Copy, Move, Link, Delete, Mkdir, Rename, Trash, Restore, EmptyTrash, Size].get(usize::try_from(value).ok()?).copied()
    }
}

impl Default for ConflictPolicy {
    fn default() -> Self {
        ConflictPolicy::Fail
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskRequest {
    pub operation: Operation,
    pub sources: Vec<Url>,
    pub destination: Url,
    pub conflict: ConflictPolicy,
    /// When set, Copy, Move and Link put each source at its own path instead
    /// of into destination.
    pub targets: Vec<Url>,
}

impl TaskRequest {
    pub fn new(operation: Operation, sources: Vec<Url>, destination: Url, conflict: ConflictPolicy) -> TaskRequest {
        TaskRequest { operation, sources, destination, conflict, targets: Vec::new() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskResult {
    pub error: Error,
    pub outputs: Vec<Url>,
    /// The source each output came from; empty for Mkdir.
    pub output_sources: Vec<Url>,
    pub completed_sources: Vec<Url>,
    /// An output is a folder merged with what was already there, so it cannot
    /// be taken back.
    pub merged: bool,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskProgress {
    pub preparing: bool,
    pub totals_known: bool,
    pub processed_bytes: u64,
    pub total_bytes: u64,
    pub processed_items: u64,
    pub total_items: u64,
    pub elapsed_ms: i64,
    pub current_path: PathBuf,
}

impl Default for TaskProgress {
    fn default() -> Self {
        TaskProgress {
            preparing: true,
            totals_known: false,
            processed_bytes: 0,
            total_bytes: 0,
            processed_items: 0,
            total_items: 0,
            elapsed_ms: 0,
            current_path: PathBuf::new(),
        }
    }
}

// A copy within a filesystem that shares extents may take no space at all,
// so it is not counted.
fn takes_space(source: &[u8], directory: &[u8], moving: bool) -> Result<bool> {
    let source = native(source)?;
    let directory = native(directory)?;
    // SAFETY: terminated paths and buffers of our own.
    unsafe {
        let mut from: libc::stat = std::mem::zeroed();
        let mut to: libc::stat = std::mem::zeroed();
        let mut from_fs: libc::statfs = std::mem::zeroed();
        let mut to_fs: libc::statfs = std::mem::zeroed();
        if libc::lstat(source.as_ptr(), &mut from) < 0
            || libc::stat(directory.as_ptr(), &mut to) < 0
            || libc::statfs(source.as_ptr(), &mut from_fs) < 0
            || libc::statfs(directory.as_ptr(), &mut to_fs) < 0
        {
            return Ok(false);
        }
        if moving && from.st_dev == to.st_dev {
            return Ok(false);
        }
        const BTRFS_SUPER_MAGIC: i64 = 0x9123_683e;
        const XFS_SUPER_MAGIC: i64 = 0x5846_5342;
        const BCACHEFS_SUPER_MAGIC: i64 = 0xca45_1a4e;
        let kind = to_fs.f_type as i64;
        Ok(from_fs.f_type as i64 != kind || !matches!(kind, BTRFS_SUPER_MAGIC | XFS_SUPER_MAGIC | BCACHEFS_SUPER_MAGIC))
    }
}

fn milliseconds_since(start: Option<Instant>) -> i64 {
    start.map_or(0, |start| start.elapsed().as_millis() as i64)
}

// The progress an operation reports, which its callbacks share.
struct Report {
    info: TaskProgress,
    elapsed: Option<Instant>,
    paused_ms: i64,
    credited_bytes: u64,
    credited_items: u64,
    source_bytes: u64,
    source_items: u64,
    report: Box<dyn FnMut(&TaskProgress, bool)>,
}

impl Report {
    fn update(&mut self, force: bool) {
        self.info.elapsed_ms = if self.elapsed.is_some() { milliseconds_since(self.elapsed) - self.paused_ms } else { 0 };
        (self.report)(&self.info, force);
    }
}

fn current_item(report: &Rc<RefCell<Report>>) -> Box<dyn Fn(&OsStr)> {
    let report = report.clone();
    Box::new(move |path: &OsStr| {
        let mut report = report.borrow_mut();
        report.info.current_path = PathBuf::from(path);
        report.update(false);
    })
}

/// Runs a request on the calling thread; `report` hears the progress, with
/// whether it must be shown at once.
pub(crate) fn execute(
    request: &TaskRequest,
    ctx: &mut OperationContext,
    report: Box<dyn FnMut(&TaskProgress, bool)>,
) -> TaskResult {
    let mut result = TaskResult::default();
    let state = Rc::new(RefCell::new(Report {
        info: TaskProgress::default(),
        elapsed: None,
        paused_ms: 0,
        credited_bytes: 0,
        credited_items: 0,
        source_bytes: 0,
        source_items: 0,
        report,
    }));
    let legacy_progress: Option<Rc<dyn Fn(u64, u64)>> = ctx.progress.take().map(Rc::from);
    let conflict_resolver: Option<Rc<dyn Fn(&OsStr, &OsStr) -> ConflictPolicy>> = ctx.conflict.take().map(Rc::from);
    let authorizer: Option<Rc<dyn Fn(&OsStr) -> bool>> = ctx.authorize.take().map(Rc::from);

    // The folder a source goes into; Rename keeps its full destination path here.
    let destination_of = |index: usize| -> Url {
        if request.targets.is_empty() {
            return request.destination.clone();
        }
        request.targets.get(index).map(Url::folder).unwrap_or_default()
    };

    {
        let (state, resolver) = (state.clone(), conflict_resolver.clone());
        ctx.conflict = Some(Box::new(move |source: &OsStr, destination: &OsStr| {
            let before = state.borrow().elapsed.map(|_| milliseconds_since(state.borrow().elapsed));
            let policy = match &resolver {
                Some(resolver) => resolver(source, destination),
                None => ConflictPolicy::Fail,
            };
            let mut state = state.borrow_mut();
            if let Some(before) = before {
                state.paused_ms += milliseconds_since(state.elapsed) - before;
            }
            policy
        }));
    }
    if let Some(authorizer) = authorizer.clone() {
        let state = state.clone();
        ctx.authorize = Some(Box::new(move |folder: &OsStr| {
            let before = state.borrow().elapsed.map(|_| milliseconds_since(state.borrow().elapsed));
            let allowed = authorizer(folder);
            let mut state = state.borrow_mut();
            if let Some(before) = before {
                state.paused_ms += milliseconds_since(state.elapsed) - before;
            }
            allowed
        }));
    }
    ctx.current_item = Some(current_item(&state));
    {
        let (state, legacy) = (state.clone(), legacy_progress.clone());
        ctx.progress = Some(Box::new(move |bytes, files| {
            {
                let mut state = state.borrow_mut();
                let known = state.info.totals_known;
                state.info.processed_bytes =
                    if known { state.credited_bytes.wrapping_add(bytes).wrapping_sub(state.source_bytes) } else { bytes };
                state.info.processed_items =
                    if known { state.credited_items.wrapping_add(files).wrapping_sub(state.source_items) } else { files };
                state.update(false);
            }
            if let Some(legacy) = &legacy {
                legacy(bytes, files);
            }
        }));
    }

    let outcome = (|| -> Result<()> {
        ctx.checkpoint(b"")?;
        let operation = request.operation;
        if matches!(operation, Operation::Move | Operation::Rename | Operation::Trash | Operation::Delete) {
            for (i, url) in request.sources.iter().enumerate() {
                let allowed_home_move = operation == Operation::Move && can_move_standard_folder_to(url, &destination_of(i));
                if is_standard_folder(url) && !allowed_home_move {
                    return Err(Error::new(libc::EPERM, url.to_local_file()));
                }
            }
        }

        let mut sources = request.sources.clone();
        if operation == Operation::EmptyTrash {
            for item in LocalFileSystem::enumerate(&Url::new("trash:/"), true)? {
                sources.push(item.url().clone());
            }
        }

        state.borrow_mut().info.totals_known = operation != Operation::Size;
        let mut weights: Vec<(u64, u64)> = Vec::new();
        let mut required: u64 = 0;
        if operation != Operation::Size {
            for url in &sources {
                let mut scan = OperationContext::new();
                scan.cancel_flag = Some(ctx.canceled.clone());
                scan.current_item = Some(current_item(&state));
                if operation == Operation::Rename || operation == Operation::Link {
                    scan.files = 1;
                } else {
                    let scanned = (|| -> Result<()> {
                        let source = local_path_of(url)?;
                        LocalFileSystem::directory_size(os(source.clone()), &mut scan)?;
                        // Items going to their own folders are not checked up front.
                        if matches!(operation, Operation::Copy | Operation::Move)
                            && request.targets.is_empty()
                            && takes_space(&source, &local_path_of(&request.destination)?, operation == Operation::Move)?
                        {
                            required += scan.allocated;
                        }
                        Ok(())
                    })();
                    if let Err(failure) = scanned {
                        if failure.code == libc::ECANCELED {
                            return Err(failure);
                        }
                        state.borrow_mut().info.totals_known = false;
                    }
                }
                weights.push((scan.bytes, scan.files));
                let mut state = state.borrow_mut();
                state.info.total_bytes += scan.bytes;
                state.info.total_items += scan.files;
            }
        }

        if state.borrow().info.totals_known && required != 0 {
            // A lower bound: block rounding and metadata are not counted, so a
            // copy can still run out, but one that cannot fit fails before it
            // writes anything.
            let destination = local_path_of(&request.destination)?;
            let c = native(&destination)?;
            // SAFETY: a terminated path and a buffer of our own.
            let mut fs: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c.as_ptr(), &mut fs) } == 0 && required > fs.f_bavail * fs.f_frsize {
                return Err(Error::new(libc::ENOSPC, os(destination)));
            }
        }

        {
            let mut state = state.borrow_mut();
            if operation == Operation::Mkdir {
                state.info.total_items = 1;
            }
            state.info.preparing = false;
            state.elapsed = Some(Instant::now());
            state.update(true);
        }

        if operation == Operation::Mkdir {
            LocalFileSystem::mkdir(os(local_path_of(&request.destination)?))?;
            result.outputs.push(request.destination.clone());
        } else if operation == Operation::EmptyTrash {
            trash_ops::empty_trash(ctx)?;
        } else {
            for (index, url) in request.sources.iter().enumerate() {
                {
                    let mut state = state.borrow_mut();
                    state.source_bytes = ctx.bytes;
                    state.source_items = ctx.files;
                }
                ctx.checkpoint(&local_path_of(url)?)?;
                let source = local_path_of(url)?;
                let mut output = Url::default();
                match operation {
                    Operation::Copy | Operation::Move | Operation::Link | Operation::Rename => {
                        let target = if !request.targets.is_empty() {
                            local_path_of(&request.targets.get(index).cloned().unwrap_or_default())?
                        } else {
                            let destination = local_path_of(&request.destination)?;
                            if operation == Operation::Rename {
                                destination
                            } else {
                                joined(&destination, url.file_name().as_bytes())
                            }
                        };
                        let path = match operation {
                            Operation::Link => link(&source, &target, request.conflict, ctx)?,
                            Operation::Copy => copy(&source, &target, request.conflict, ctx)?,
                            _ => move_(&source, &target, request.conflict, ctx)?,
                        };
                        if !path.is_empty() {
                            output = Url::from_local_file(os(path));
                        }
                    }
                    Operation::Delete => trash_ops::remove_url(url, ctx)?,
                    Operation::Trash => output = trash_ops::trash(url, ctx)?,
                    Operation::Restore => output = trash_ops::restore(url, request.conflict, ctx)?,
                    Operation::Size => {
                        LocalFileSystem::directory_size(os(source), ctx)?;
                    }
                    _ => {}
                }
                result.completed_sources.push(url.clone());
                if !output.is_empty() {
                    result.outputs.push(output);
                    result.output_sources.push(url.clone());
                }
                let mut state = state.borrow_mut();
                if state.info.totals_known && index < weights.len() {
                    state.credited_bytes += weights[index].0;
                    state.credited_items += weights[index].1;
                    state.info.processed_bytes = state.credited_bytes;
                    state.info.processed_items = state.credited_items;
                }
                state.update(true);
            }
        }
        Ok(())
    })();
    if let Err(failure) = outcome {
        result.error = failure;
    }

    result.bytes = ctx.bytes;
    result.files = ctx.files;
    result.merged = ctx.merged;
    {
        let mut state = state.borrow_mut();
        if !result.error.is_set() && state.info.totals_known {
            state.info.processed_bytes = state.info.total_bytes;
            state.info.processed_items = state.info.total_items;
        }
        state.update(true);
    }
    ctx.current_item = None;
    ctx.progress = legacy_progress.map(|legacy| Box::new(move |a, b| legacy(a, b)) as Box<dyn Fn(u64, u64)>);
    ctx.conflict = conflict_resolver
        .map(|resolver| Box::new(move |a: &OsStr, b: &OsStr| resolver(a, b)) as Box<dyn Fn(&OsStr, &OsStr) -> ConflictPolicy>);
    ctx.authorize = authorizer.map(|authorizer| Box::new(move |a: &OsStr| authorizer(a)) as Box<dyn Fn(&OsStr) -> bool>);
    result
}

/// Where a task is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Canceled,
}

// What the task's thread and its loop share about the question at hand.
struct Questions {
    resolution: ConflictPolicy,
    resolution_for_all: Option<ConflictPolicy>,
    resolved: bool,
    last_conflict: u32,
    pending_conflict: u32,
    pending_authorization: u32,
    allowed: bool,
}

struct Shared {
    questions: Mutex<Questions>,
    answered: Condvar,
    canceled: Arc<AtomicBool>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Questions> {
        self.questions.lock().unwrap_or_else(|e| e.into_inner())
    }
}

thread_local! {
    // The tasks of this thread by id, for what their threads hand back.
    static TASKS: RefCell<HashMap<u64, Weak<Task>>> = RefCell::new(HashMap::new());
    static NEXT_TASK: Cell<u64> = const { Cell::new(1) };
}

fn task(id: u64) -> Option<Rc<Task>> {
    TASKS.with(|tasks| tasks.borrow().get(&id).and_then(Weak::upgrade))
}

/// One operation on a thread of its own. Its signals arrive on the loop of
/// the thread that made it; dropping it cancels it and waits for its thread.
pub struct Task {
    this: Weak<Task>,
    id: u64,
    request: TaskRequest,
    outcome: RefCell<TaskResult>,
    progress_info: RefCell<TaskProgress>,
    state: Cell<TaskState>,
    shared: Arc<Shared>,
    handle: LoopHandle,
    thread: RefCell<Option<JoinHandle<()>>>,
    finished_callbacks: RefCell<Vec<Subscription>>,

    /// Bytes and files done, at most every 40 ms.
    pub progress: Signal<(u64, u64)>,
    pub progress_info_changed: Signal<()>,
    /// The conflict's id, source and destination. Answer with
    /// resolve_conflict(); without a listener every conflict fails.
    pub conflict_requested: Signal<(u32, PathBuf, PathBuf)>,
    /// The question's id and the folder, before the task first changes a
    /// folder only an administrator may change. Answer with
    /// answer_authorization(); without a listener the task goes on.
    pub authorization_requested: Signal<(u32, PathBuf)>,
    pub state_changed: Signal<TaskState>,
    /// The task finished.
    pub result: Signal<Rc<Task>>,
}

impl Task {
    /// On the calling thread's loop.
    ///
    /// # Panics
    /// Without a loop on this thread.
    pub fn new(request: TaskRequest) -> Rc<Task> {
        let handle = EventLoop::current().expect("a task needs an event loop on its thread").handle();
        let id = NEXT_TASK.with(|next| next.replace(next.get() + 1));
        let task = Rc::new_cyclic(|this: &Weak<Task>| Task {
            this: this.clone(),
            id,
            request,
            outcome: RefCell::new(TaskResult::default()),
            progress_info: RefCell::new(TaskProgress::default()),
            state: Cell::new(TaskState::Queued),
            shared: Arc::new(Shared {
                questions: Mutex::new(Questions {
                    resolution: ConflictPolicy::Fail,
                    resolution_for_all: None,
                    resolved: false,
                    last_conflict: 0,
                    pending_conflict: 0,
                    pending_authorization: 0,
                    allowed: false,
                }),
                answered: Condvar::new(),
                canceled: Arc::new(AtomicBool::new(false)),
            }),
            handle,
            thread: RefCell::new(None),
            finished_callbacks: RefCell::new(Vec::new()),
            progress: Signal::new(),
            progress_info_changed: Signal::new(),
            conflict_requested: Signal::new(),
            authorization_requested: Signal::new(),
            state_changed: Signal::new(),
            result: Signal::new(),
        });
        TASKS.with(|tasks| tasks.borrow_mut().insert(id, Rc::downgrade(&task)));
        task
    }

    pub fn cancel(&self) {
        {
            let _questions = self.shared.lock();
            self.shared.canceled.store(true, Ordering::SeqCst);
        }
        self.shared.answered.notify_all();
    }

    /// Answers the conflict conflict_requested announced with this id, with a
    /// ConflictPolicy other than Ask; `apply_to_all` answers every later
    /// conflict of this task the same way. False, and nothing changes, when
    /// that conflict is not the one waiting: already answered, or never asked.
    pub fn resolve_conflict(&self, conflict: u32, policy: i32, apply_to_all: bool) -> bool {
        let Some(policy) = ConflictPolicy::from_i32(policy).filter(|policy| *policy != ConflictPolicy::Ask) else {
            return false;
        };
        {
            let mut questions = self.shared.lock();
            if conflict == 0 || conflict != questions.pending_conflict {
                return false;
            }
            questions.pending_conflict = 0;
            questions.resolution = policy;
            questions.resolved = true;
            if apply_to_all {
                questions.resolution_for_all = Some(policy);
            }
        }
        self.shared.answered.notify_all();
        true
    }

    /// Answers the question authorization_requested asked with this id: true
    /// goes on to the administrator's password, false cancels the task.
    /// False, and nothing changes, when that question is not the one waiting.
    pub fn answer_authorization(&self, request: u32, allowed: bool) -> bool {
        {
            let mut questions = self.shared.lock();
            if request == 0 || request != questions.pending_authorization {
                return false;
            }
            questions.pending_authorization = 0;
            questions.allowed = allowed;
            questions.resolved = true;
        }
        self.shared.answered.notify_all();
        true
    }

    pub fn state(&self) -> TaskState {
        self.state.get()
    }

    pub fn progress_info(&self) -> TaskProgress {
        self.progress_info.borrow().clone()
    }

    /// "copy", "move", "link", "delete", "mkdir", "rename", "trash",
    /// "restore", "emptyTrash" or "size".
    pub fn operation_name(&self) -> String {
        match self.request.operation {
            Operation::Copy => "copy",
            Operation::Move => "move",
            Operation::Link => "link",
            Operation::Delete => "delete",
            Operation::Mkdir => "mkdir",
            Operation::Rename => "rename",
            Operation::Trash => "trash",
            Operation::Restore => "restore",
            Operation::EmptyTrash => "emptyTrash",
            Operation::Size => "size",
        }
        .to_owned()
    }

    pub fn source_count(&self) -> i32 {
        self.request.sources.len() as i32
    }

    pub fn source_name(&self) -> String {
        let Some(source) = self.request.sources.first() else { return String::new() };
        // An application goes by its own name, as its folder shows it.
        if source.file_name().as_bytes().ends_with(b".desktop") {
            if let Ok(path) = local_path_of(source) {
                let name = application_name(os(path));
                if !name.is_empty() {
                    return name;
                }
            }
        }
        source.file_name().to_string_lossy().into_owned()
    }

    pub fn destination_name(&self) -> String {
        let url = self.request.destination.stripped_trailing_slash();
        if url.file_name().is_empty() {
            url.path().to_string_lossy().into_owned()
        } else {
            url.file_name().to_string_lossy().into_owned()
        }
    }

    /// In powers of 1000 with one decimal, e.g. "1.5 MB".
    pub fn formatted_size(&self, bytes: u64) -> String {
        Locale::system().formatted_data_size(bytes as i64, 1, DataSizeFormat::Si)
    }

    pub fn was_canceled(&self) -> bool {
        self.state.get() == TaskState::Canceled
    }

    pub fn outcome(&self) -> TaskResult {
        self.outcome.borrow().clone()
    }

    pub fn request(&self) -> &TaskRequest {
        &self.request
    }

    pub fn error(&self) -> i32 {
        self.outcome.borrow().error.code
    }

    pub fn error_string(&self) -> String {
        let outcome = self.outcome.borrow();
        if outcome.error.path.is_empty() {
            return outcome.error.message.clone();
        }
        // TRANSLATORS: the file an operation failed on, then why, such as "/tmp/a.txt: Permission denied".
        danphe_base::i18n::format(
            &tr("{path}: {error}"),
            &[("path", &outcome.error.path.to_string_lossy()), ("error", &outcome.error.message)],
        )
    }

    /// Calls back once with the finished task, for as long as the task lives.
    pub fn when_finished(&self, callback: impl Fn(&Rc<Task>) + 'static) {
        let subscription = self.result.connect(callback);
        self.finished_callbacks.borrow_mut().push(subscription);
    }

    fn finish(&self, outcome: TaskResult) {
        if let Some(thread) = self.thread.borrow_mut().take() {
            let _ = thread.join();
        }
        let state = if outcome.error.code == libc::ECANCELED {
            TaskState::Canceled
        } else if outcome.error.is_set() {
            TaskState::Failed
        } else {
            TaskState::Succeeded
        };
        let (bytes, files) = (outcome.bytes, outcome.files);
        *self.outcome.borrow_mut() = outcome;
        self.state.set(state);
        self.progress.emit(&(bytes, files));
        self.state_changed.emit(&state);
        if let Some(this) = self.this.upgrade() {
            self.result.emit(&this);
        }
    }

    /// Starts the operation on its thread, once.
    pub fn start(&self) {
        if self.state.get() != TaskState::Queued {
            return;
        }
        self.state.set(TaskState::Running);
        self.state_changed.emit(&TaskState::Running);

        let (id, handle, request, shared) = (self.id, self.handle.clone(), self.request.clone(), self.shared.clone());
        let thread = std::thread::Builder::new().name("danphe-task".into()).spawn(move || {
            let mut ctx = OperationContext::new();
            ctx.canceled = shared.canceled.clone();
            {
                let handle = handle.clone();
                let last = Cell::new(None::<Instant>);
                ctx.progress = Some(Box::new(move |bytes, files| {
                    if last.get().is_some_and(|last| last.elapsed().as_millis() < 40) {
                        return;
                    }
                    last.set(Some(Instant::now()));
                    handle.post(move || {
                        if let Some(task) = task(id) {
                            task.progress.emit(&(bytes, files));
                        }
                    });
                }));
            }
            {
                let (handle, shared) = (handle.clone(), shared.clone());
                ctx.conflict = Some(Box::new(move |source: &OsStr, destination: &OsStr| {
                    let mut questions = shared.lock();
                    if let Some(policy) = questions.resolution_for_all {
                        return policy;
                    }
                    questions.resolved = false;
                    // A new id, so a late answer to an earlier conflict cannot
                    // resolve this one.
                    questions.last_conflict += 1;
                    let conflict = questions.last_conflict;
                    questions.pending_conflict = conflict;
                    let (source, destination) = (PathBuf::from(source), PathBuf::from(destination));
                    handle.post(move || {
                        let Some(task) = task(id) else { return };
                        if !task.conflict_requested.is_empty() {
                            task.conflict_requested.emit(&(conflict, source, destination));
                        } else {
                            task.resolve_conflict(conflict, ConflictPolicy::Fail as i32, false);
                        }
                    });
                    while !questions.resolved && !shared.canceled.load(Ordering::SeqCst) {
                        questions = shared.answered.wait(questions).unwrap_or_else(|e| e.into_inner());
                    }
                    questions.pending_conflict = 0;
                    questions.resolution
                }));
            }
            {
                let (handle, shared) = (handle.clone(), shared.clone());
                ctx.authorize = Some(Box::new(move |folder: &OsStr| {
                    let mut questions = shared.lock();
                    questions.resolved = false;
                    questions.last_conflict += 1;
                    let request = questions.last_conflict;
                    questions.pending_authorization = request;
                    let folder = PathBuf::from(folder);
                    handle.post(move || {
                        let Some(task) = task(id) else { return };
                        if !task.authorization_requested.is_empty() {
                            task.authorization_requested.emit(&(request, folder));
                        } else {
                            task.answer_authorization(request, true);
                        }
                    });
                    while !questions.resolved && !shared.canceled.load(Ordering::SeqCst) {
                        questions = shared.answered.wait(questions).unwrap_or_else(|e| e.into_inner());
                    }
                    questions.pending_authorization = 0;
                    // A cancelled task answers no; the operation stops at its
                    // next checkpoint.
                    questions.allowed && !shared.canceled.load(Ordering::SeqCst)
                }));
            }

            let report_handle = handle.clone();
            let mut last: Option<Instant> = None;
            let report = Box::new(move |info: &TaskProgress, force: bool| {
                if !force && last.is_some_and(|last| last.elapsed().as_millis() < 80) {
                    return;
                }
                last = Some(Instant::now());
                let info = info.clone();
                report_handle.post(move || {
                    if let Some(task) = task(id) {
                        *task.progress_info.borrow_mut() = info;
                        task.progress_info_changed.fire();
                    }
                });
            });

            let outcome = execute(&request, &mut ctx, report);
            handle.post(move || {
                if let Some(task) = task(id) {
                    task.finish(outcome);
                }
            });
        });
        *self.thread.borrow_mut() = thread.ok();
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.cancel();
        if let Some(thread) = self.thread.borrow_mut().take() {
            let _ = thread.join();
        }
        TASKS.with(|tasks| tasks.borrow_mut().remove(&self.id));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum History {
    Fresh,
    Undo,
    Redo,
}

// Each undoable operation adds an entry; a long session must not keep them all.
const MAX_HISTORY: usize = 50;

// What puts back the part of an operation that was done, if anything can.
fn inverse(request: &TaskRequest, result: &TaskResult) -> Option<TaskRequest> {
    if result.outputs.is_empty() || result.merged {
        return None;
    }
    match request.operation {
        Operation::Copy | Operation::Link | Operation::Mkdir | Operation::Restore => {
            Some(TaskRequest::new(Operation::Trash, result.outputs.clone(), Url::default(), ConflictPolicy::Fail))
        }
        Operation::Trash => Some(TaskRequest::new(Operation::Restore, result.outputs.clone(), Url::default(), ConflictPolicy::Ask)),
        Operation::Move | Operation::Rename => {
            // Out of a trash, the item would go back without its info file.
            if result.output_sources.iter().any(|source| !source.is_local_file()) {
                return None;
            }
            if result.output_sources.len() != result.outputs.len() {
                return None;
            }
            let mut back = TaskRequest::new(Operation::Move, result.outputs.clone(), Url::default(), ConflictPolicy::Ask);
            back.targets = result.output_sources.clone();
            Some(back)
        }
        _ => None,
    }
}

/// Runs tasks and keeps what undoes and redoes each one that changed
/// something.
pub struct TaskController {
    this: Weak<TaskController>,
    undo: RefCell<Vec<TaskRequest>>,
    redo: RefCell<Vec<TaskRequest>>,
    tasks: RefCell<Vec<Rc<Task>>>,

    pub task_added: Signal<Rc<Task>>,
    /// The task finished; it is dropped once the signals of its end have
    /// returned.
    pub task_finished: Signal<Rc<Task>>,
    /// is_undo_available() or is_redo_available() may have changed.
    pub history_changed: Signal<()>,
}

thread_local! {
    static INSTANCE: RefCell<Option<Rc<TaskController>>> = const { RefCell::new(None) };
}

impl TaskController {
    pub fn new() -> Rc<TaskController> {
        Rc::new_cyclic(|this: &Weak<TaskController>| TaskController {
            this: this.clone(),
            undo: RefCell::new(Vec::new()),
            redo: RefCell::new(Vec::new()),
            tasks: RefCell::new(Vec::new()),
            task_added: Signal::new(),
            task_finished: Signal::new(),
            history_changed: Signal::new(),
        })
    }

    /// The thread's controller, made on the first call.
    pub fn instance() -> Rc<TaskController> {
        INSTANCE.with(|instance| instance.borrow_mut().get_or_insert_with(TaskController::new).clone())
    }

    /// Started on the next loop iteration.
    pub fn submit(&self, request: &TaskRequest) -> Rc<Task> {
        self.submit_as(request, History::Fresh)
    }

    pub fn is_undo_available(&self) -> bool {
        !self.undo.borrow().is_empty()
    }

    pub fn is_redo_available(&self) -> bool {
        !self.redo.borrow().is_empty()
    }

    /// Nothing when there is nothing to undo.
    pub fn undo(&self) -> Option<Rc<Task>> {
        let request = self.undo.borrow_mut().pop()?;
        self.history_changed.fire();
        Some(self.submit_as(&request, History::Undo))
    }

    pub fn redo(&self) -> Option<Rc<Task>> {
        let request = self.redo.borrow_mut().pop()?;
        self.history_changed.fire();
        Some(self.submit_as(&request, History::Redo))
    }

    // A fresh operation forks the history: what was undone before it can no
    // longer be redone. Undo and redo themselves keep the other stack.
    fn submit_as(&self, request: &TaskRequest, history: History) -> Rc<Task> {
        if history == History::Fresh && !self.redo.borrow().is_empty() {
            self.redo.borrow_mut().clear();
            self.history_changed.fire();
        }
        let task = Task::new(request.clone());
        self.tasks.borrow_mut().push(task.clone());

        let weak = self.this.clone();
        let kept = request.clone();
        task.when_finished(move |done| {
            let Some(controller) = weak.upgrade() else { return };
            controller.record(&kept, &done.outcome(), history);
            controller.task_finished.emit(done);
            // Dropped once the signals of its end have returned.
            let (weak, done) = (weak.clone(), Rc::downgrade(done));
            danphe_base::event_loop::post(move || {
                let (Some(controller), Some(done)) = (weak.upgrade(), done.upgrade()) else { return };
                controller.tasks.borrow_mut().retain(|owned| !Rc::ptr_eq(owned, &done));
            });
        });

        self.task_added.emit(&task);
        let pending = Rc::downgrade(&task);
        danphe_base::event_loop::post(move || {
            if let Some(task) = pending.upgrade() {
                task.start();
            }
        });
        task
    }

    fn record(&self, request: &TaskRequest, result: &TaskResult, history: History) {
        let mut changed = false;
        if let Some(back) = inverse(request, result) {
            let mut stack = if history == History::Undo { self.redo.borrow_mut() } else { self.undo.borrow_mut() };
            stack.push(back);
            while stack.len() > MAX_HISTORY {
                stack.remove(0);
            }
            changed = true;
        }

        // A cancelled undo or redo keeps what it did not reach; a failed one
        // is dropped, as retrying would fail the same way.
        if history != History::Fresh && result.error.code == libc::ECANCELED {
            let mut remaining = request.clone();
            for source in &result.completed_sources {
                let Some(index) = remaining.sources.iter().position(|known| known == source) else { continue };
                remaining.sources.remove(index);
                if index < remaining.targets.len() {
                    remaining.targets.remove(index);
                }
            }
            if !remaining.sources.is_empty() {
                if history == History::Undo { self.undo.borrow_mut() } else { self.redo.borrow_mut() }.push(remaining);
                changed = true;
            }
        }

        // Emptied trash items cannot come back.
        if request.operation == Operation::EmptyTrash && !result.error.is_set() {
            for stack in [&self.undo, &self.redo] {
                let mut stack = stack.borrow_mut();
                let before = stack.len();
                stack.retain(|entry| entry.operation != Operation::Restore);
                changed |= stack.len() != before;
            }
        }

        if changed {
            self.history_changed.fire();
        }
    }
}

impl Drop for TaskController {
    fn drop(&mut self) {
        for task in self.tasks.borrow().iter() {
            task.cancel();
        }
    }
}

/// How dropped items arrive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAction {
    Copy,
    Move,
    Link,
}

fn submit(operation: Operation, sources: Vec<Url>, destination: Url, conflict: ConflictPolicy) -> Rc<Task> {
    TaskController::instance().submit(&TaskRequest::new(operation, sources, destination, conflict))
}

pub fn copy_to(sources: &[Url], destination: &Url) -> Rc<Task> {
    submit(Operation::Copy, sources.to_vec(), destination.clone(), ConflictPolicy::Ask)
}

pub fn move_to(sources: &[Url], destination: &Url) -> Rc<Task> {
    submit(Operation::Move, sources.to_vec(), destination.clone(), ConflictPolicy::Ask)
}

pub fn del(sources: &[Url]) -> Rc<Task> {
    submit(Operation::Delete, sources.to_vec(), Url::default(), ConflictPolicy::Fail)
}

pub fn mkdir(destination: &Url) -> Rc<Task> {
    submit(Operation::Mkdir, Vec::new(), destination.clone(), ConflictPolicy::Fail)
}

pub fn trash(sources: &[Url]) -> Rc<Task> {
    submit(Operation::Trash, sources.to_vec(), Url::default(), ConflictPolicy::Fail)
}

pub fn restore_from_trash(sources: &[Url]) -> Rc<Task> {
    submit(Operation::Restore, sources.to_vec(), Url::default(), ConflictPolicy::Ask)
}

pub fn empty_trash() -> Rc<Task> {
    submit(Operation::EmptyTrash, Vec::new(), Url::default(), ConflictPolicy::Fail)
}

/// A paste of the clipboard's URLs: a move when they were cut, else a copy.
pub fn paste(urls: &[Url], cut: bool, destination: &Url) -> Rc<Task> {
    submit(if cut { Operation::Move } else { Operation::Copy }, urls.to_vec(), destination.clone(), ConflictPolicy::Ask)
}

pub fn drop_urls(urls: &[Url], destination: &Url, action: DropAction) -> Rc<Task> {
    let operation = match action {
        DropAction::Link => Operation::Link,
        DropAction::Move => Operation::Move,
        DropAction::Copy => Operation::Copy,
    };
    submit(operation, urls.to_vec(), destination.clone(), ConflictPolicy::Ask)
}
