// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Locales: generates locales once polkit allows the caller, one
//! localedef at a time, for every user; an active local session asks
//! without a password.

use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use danphe_base::polkit::{self, Interaction};
use futures_lite::FutureExt;
use zbus::message::Header;
use zbus::names::ErrorName;
use zbus::{Connection, DBusError, connection, interface};

use danphe_base::idle::IdleTimer;
use crate::locale::{self, Paths};

pub const BUS_NAME: &str = "org.danphe.Locales";
pub const OBJECT_PATH: &str = "/org/danphe/Locales";
/// How long the service stays without a call and with nothing to do.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

const ACTION: &str = "org.danphe.locales.generate";

/// A call's error answer: a D-Bus error name and its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallError {
    name: &'static str,
    message: String,
}

impl CallError {
    fn invalid_args(message: String) -> Self {
        CallError { name: "org.freedesktop.DBus.Error.InvalidArgs", message }
    }

    fn access_denied() -> Self {
        CallError { name: "org.freedesktop.DBus.Error.AccessDenied", message: "Not authorized to generate locales".into() }
    }

    fn failed() -> Self {
        CallError { name: "org.danphe.Locales.Error.Failed", message: "The locales could not be generated".into() }
    }
}

impl DBusError for CallError {
    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<zbus::Message> {
        zbus::Message::error(call, self.name())?.build(&(self.message.as_str(),))
    }

    fn name(&self) -> ErrorName<'_> {
        ErrorName::from_static_str_unchecked(self.name)
    }

    fn description(&self) -> Option<&str> {
        Some(&self.message)
    }
}

// Locales to generate for one call, last first, and where its answer goes.
struct Job {
    names: Vec<String>,
    done: async_channel::Sender<bool>,
}

struct Shared {
    paths: Paths,
    idle: IdleTimer,
    pending_authorizations: AtomicUsize,
    // Queued or being generated.
    jobs: AtomicUsize,
    queue: async_channel::Sender<Job>,
}

/// The service: export it on a bus, then run it until it has been idle.
pub struct LocalesService {
    shared: Arc<Shared>,
    queue: async_channel::Receiver<Job>,
}

impl LocalesService {
    pub fn new(paths: Paths, idle_timeout: Duration) -> Self {
        let (sender, queue) = async_channel::unbounded();
        let shared = Shared {
            paths,
            idle: IdleTimer::new(idle_timeout),
            pending_authorizations: AtomicUsize::new(0),
            jobs: AtomicUsize::new(0),
            queue: sender,
        };
        LocalesService { shared: Arc::new(shared), queue }
    }

    /// Adds org.danphe.Locales at /org/danphe/Locales to a connection being
    /// built, which then takes calls from the moment it is up.
    pub fn serve_at<'a>(&self, connection: connection::Builder<'a>) -> zbus::Result<connection::Builder<'a>> {
        connection.serve_at(OBJECT_PATH, Locales { shared: self.shared.clone() })
    }

    /// Generates what calls ask for, one job after another, until nothing
    /// has been called for a while and nothing is left to do.
    pub async fn run_until_idle(&self) {
        let idle = async {
            loop {
                self.shared.idle.expired().await;
                if self.shared.is_idle() {
                    break;
                }
            }
        };
        self.shared.work(&self.queue).or(idle).await
    }
}

/// Registers the service on the system bus and runs it until idle; the
/// process's exit status.
pub async fn serve_on_system_bus(service: LocalesService) -> ExitCode {
    let connection = match register(&service).await {
        Ok(connection) => connection,
        Err(_) => {
            warning!("danphe-locales: cannot register on the system bus");
            return ExitCode::FAILURE;
        }
    };
    service.run_until_idle().await;
    drop(connection);
    ExitCode::SUCCESS
}

// The name is asked for once the object takes calls, without replacing an
// owner or queueing behind one.
async fn register(service: &LocalesService) -> zbus::Result<Connection> {
    let connection = service.serve_at(connection::Builder::system()?)?;
    connection.name(BUS_NAME)?.allow_name_replacements(false).replace_existing_names(false).build().await
}

// Counts the call as waiting for polkit until dropped, and starts the idle
// timer again then.
struct Authorizing<'a>(&'a Shared);

impl<'a> Authorizing<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.pending_authorizations.fetch_add(1, Ordering::SeqCst);
        Authorizing(shared)
    }
}

impl Drop for Authorizing<'_> {
    fn drop(&mut self) {
        self.0.pending_authorizations.fetch_sub(1, Ordering::SeqCst);
        self.0.idle.start();
    }
}

impl Shared {
    fn is_idle(&self) -> bool {
        self.jobs.load(Ordering::SeqCst) == 0 && self.pending_authorizations.load(Ordering::SeqCst) == 0
    }

    async fn generate(&self, connection: &Connection, sender: &str, names: Vec<String>) -> Result<(), CallError> {
        self.idle.start();

        let mut missing = Vec::new();
        for name in names {
            if !locale::is_supported(&self.paths, &name) {
                return Err(CallError::invalid_args(format!("Not a locale that can be generated: {name}")));
            }
            if !locale::is_generated(&self.paths, &name) {
                missing.push(name);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }

        let authorizing = Authorizing::new(self);
        let authorized = match polkit::check(connection, sender, ACTION, Interaction::None).await {
            Ok(answer) => answer.authorized,
            Err(error) => {
                warning!("danphe-locales: polkit check failed: {}", error_message(&error));
                false
            }
        };
        self.idle.start();
        if !authorized {
            return Err(CallError::access_denied());
        }

        // Counted as a job before it stops counting as waiting for polkit,
        // so the service never looks idle in between.
        let (done, finished) = async_channel::bounded(1);
        self.jobs.fetch_add(1, Ordering::SeqCst);
        drop(authorizing);
        if self.queue.send(Job { names: missing, done }).await.is_err() {
            self.jobs.fetch_sub(1, Ordering::SeqCst);
            return Err(CallError::failed());
        }
        match finished.recv().await {
            Ok(true) => Ok(()),
            _ => Err(CallError::failed()),
        }
    }

    async fn work(&self, queue: &async_channel::Receiver<Job>) {
        while let Ok(job) = queue.recv().await {
            let generated = self.generate_all(job.names).await;
            self.jobs.fetch_sub(1, Ordering::SeqCst);
            let _ = job.done.try_send(generated);
            self.idle.start();
        }
    }

    async fn generate_all(&self, mut names: Vec<String>) -> bool {
        while let Some(name) = names.pop() {
            if !locale::enable_in_locale_gen(&self.paths.locale_gen, &name) || !self.localedef(&name).await {
                return false;
            }
            if !locale::is_generated(&self.paths, &name) {
                warning!("danphe-locales: localedef did not generate {name}");
                return false;
            }
        }
        true
    }

    // False when localedef cannot be started. Its exit status is no
    // verdict: it fails for the warnings -c lets it go past; what it wrote
    // decides.
    async fn localedef(&self, name: &str) -> bool {
        let mut command = async_process::Command::new(&self.paths.localedef);
        command.args(["--no-archive", "-i", &locale::source_name(name), "-c", "-f", "UTF-8"]);
        if locale::accessible(&self.paths.aliases, libc::R_OK) {
            command.arg("-A").arg(&self.paths.aliases);
        }
        command.arg(name).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        command.output().await.is_ok()
    }
}

// What a failed call's error says, as polkit's error reply put it.
fn error_message(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, message, _) => message.clone().unwrap_or_default(),
        other => other.to_string(),
    }
}

struct Locales {
    shared: Arc<Shared>,
}

#[interface(name = "org.danphe.Locales", introspection_docs = false)]
impl Locales {
    #[zbus(name = "generate")]
    async fn generate(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        names: Vec<String>,
    ) -> Result<(), CallError> {
        let sender = header.sender().map(|sender| sender.to_string()).unwrap_or_default();
        self.shared.generate(connection, &sender, names).await
    }
}
