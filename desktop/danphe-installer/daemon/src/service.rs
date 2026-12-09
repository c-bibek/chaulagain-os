// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Installer: lists the disks the live system can go on and
//! installs it on one, for an active local session without a password.
//! Works only from a live medium.
//!
//! The interface is written out by hand, so that each answer and signal
//! goes out in the order the window has always seen them: Install's reply
//! before the signals of the installation it starts. A call of the wrong
//! signature, an unknown member and the read-only property are answered in
//! the words of the system's bus library, as before.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use danphe_base::idle::IdleTimer;
use danphe_base::polkit::{self, Interaction};
use danphe_installer_common::installer::{
    self, INTERFACE, MINIMUM_DISK_SIZE, Options, PATH, SERVICE, is_valid_host_name, is_valid_locale,
    is_valid_picture_name, is_valid_time_zone, is_valid_user_name,
};
use danphe_installer_common::partitioning::{DiskLayout, PartitionPlan};
use danphe_installer_common::text;
use danphe_installer_common::variant::VariantMap;
use zbus::message::{Flags, Header, Message};
use zbus::names::{InterfaceName, MemberName};
use zbus::object_server::{DispatchResult, Interface, SignalEmitter};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, ObjectServer, connection, fdo};

use crate::commands::{Runner, SystemRunner};
use crate::disks::{Disk, disk_of_mount, list_disks};
use crate::install_job::{InstallJob, Paths, Progress};
use crate::keep_awake::KeepAwake;
use crate::layout::{available_file_systems, read_layout};

/// How long the service stays without a call, when nothing is being
/// installed.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the person may take over polkit's question.
pub const POLKIT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const ACTION: &str = "org.danphe.installer.install";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const BUSY: &str = "org.danphe.Installer.Error.Busy";

/// What the command line sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub paths: Paths,
    /// Listed instead of the disks found, such as loop devices, for tests.
    pub test_disks: Vec<String>,
}

#[derive(Default)]
struct State {
    running: bool,
    authorizing: bool,
}

struct Shared {
    settings: Settings,
    runner: Arc<dyn Runner>,
    polkit_timeout: Duration,
    idle: IdleTimer,
    state: Mutex<State>,
    // Held through each step the service took at once before: deciding
    // whether an installation may start, starting it and ending it.
    steps: async_lock::Mutex<()>,
    keep_awake: KeepAwake,
}

/// The service: serve it on a bus, then run it until it has been idle.
pub struct InstallerService {
    shared: Arc<Shared>,
}

// A method's arguments, (name, type), in and out.
struct Method {
    name: &'static str,
    inputs: &'static [(&'static str, &'static str)],
    outputs: &'static [(&'static str, &'static str)],
}

// As introspection lists them: by name.
const METHODS: [Method; 4] = [
    Method { name: "GetDisks", inputs: &[], outputs: &[("disks", "aa{sv}")] },
    Method { name: "GetFileSystems", inputs: &[], outputs: &[("types", "as")] },
    Method { name: "GetLayout", inputs: &[("disk", "s")], outputs: &[("layout", "a{sv}")] },
    Method { name: "Install", inputs: &[("options", "a{sv}")], outputs: &[] },
];

const SIGNALS: [(&str, &[(&str, &str)]); 2] =
    [("Finished", &[("success", "b"), ("error", "s")]), ("Progress", &[("stage", "s"), ("fraction", "d")])];

// A name the live image's system accounts already take.
fn is_system_account(passwd: &std::path::Path, name: &str) -> bool {
    let Ok(passwd) = std::fs::read(passwd) else { return false };
    for line in text::split(&passwd, b'\n') {
        let fields = text::split(line, b':');
        if fields.len() < 3 || fields[0] != name.as_bytes() {
            continue;
        }
        let uid: Option<u32> = text::to_number(fields[2]);
        return uid.is_none_or(|uid| uid < 1000 || uid == 65534);
    }
    false
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn sysfs(&self) -> PathBuf {
        self.settings.paths.host("/sys")
    }

    fn uefi(&self) -> bool {
        self.settings.paths.host("/sys/firmware/efi").exists()
    }

    fn disks(&self) -> Vec<Disk> {
        let sysfs = self.sysfs();
        if self.settings.test_disks.is_empty() {
            return list_disks(&sysfs, &disk_of_mount(&self.settings.paths.medium, &sysfs));
        }
        self.settings
            .test_disks
            .iter()
            .map(|path| {
                let name = path.rsplit('/').next().unwrap_or(path);
                let size = std::fs::read(sysfs.join("block").join(name).join("size")).unwrap_or_default();
                let sectors: u64 = text::to_number(&size).unwrap_or(0);
                Disk { path: path.clone(), model: "Test disk".into(), size: sectors.wrapping_mul(512), removable: false }
            })
            .collect()
    }

    fn layout(&self, disk: &str) -> Option<DiskLayout> {
        read_layout(disk, &self.sysfs(), &*self.runner)
    }

    // The partitions to make when the options can be installed, what keeps
    // them from it otherwise.
    fn check_options(&self, options: &Options) -> Result<PartitionPlan, String> {
        let disks = self.disks();
        let Some(disk) = disks.iter().find(|disk| disk.path == options.disk) else {
            return Err(format!("Not a disk the system can be installed on: {}", options.disk));
        };
        let erase = options.partitioning.is_empty();
        if erase && disk.size < MINIMUM_DISK_SIZE && self.settings.test_disks.is_empty() {
            return Err("The disk is too small".into());
        }
        let Some(layout) = self.layout(&options.disk) else {
            return Err(format!("The disk cannot be read: {}", options.disk));
        };
        let uefi = self.uefi();
        let plan = if erase {
            Some(PartitionPlan::erase_disk(layout, uefi))
        } else {
            PartitionPlan::from_map(&options.partitioning, layout)
        };
        let Some(plan) = plan else {
            return Err("The partitions on the disk changed; look at them again".into());
        };
        let problem = plan.problem(uefi);
        if !problem.is_empty() {
            return Err(problem);
        }
        let host = |path: &str| self.settings.paths.host(path);
        if !is_valid_user_name(&options.user_name) || is_system_account(&host("/etc/passwd"), &options.user_name) {
            return Err(format!("Not a user name that can be used: {}", options.user_name));
        }
        if options.password.is_empty() || options.password.contains([':', '\n']) {
            return Err("Not a password that can be set".into());
        }
        // The full name came over the bus, which takes UTF-8 only.
        if !is_valid_host_name(&options.host_name) {
            return Err(format!("Not a valid computer name: {}", options.host_name));
        }
        if !is_valid_time_zone(&options.time_zone, host(installer::ZONEINFO)) {
            return Err(format!("Not a time zone: {}", options.time_zone));
        }
        if !options.language.is_empty() && !is_valid_locale(&options.language, host(installer::SUPPORTED_LOCALES)) {
            return Err(format!("Not a locale the system can use: {}", options.language));
        }
        if !options.picture.is_empty() && !is_valid_picture_name(&options.picture) {
            return Err(format!("Not an account picture: {}", options.picture));
        }
        Ok(plan)
    }

    async fn emit_running(&self, connection: &Connection, running: bool) {
        let changed: HashMap<&str, Value<'_>> = HashMap::from([("Running", Value::Bool(running))]);
        let invalidated: Vec<&str> = Vec::new();
        let _ = connection
            .emit_signal(
                None::<()>,
                PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(INTERFACE, changed, invalidated),
            )
            .await;
    }

    async fn emit_finished(&self, connection: &Connection, success: bool, error: &str) {
        let _ = connection.emit_signal(None::<()>, PATH, INTERFACE, "Finished", &(success, error)).await;
    }

    // Again now that it is authorized: the disk may have changed meanwhile.
    // Called with the steps held.
    async fn start(self: &Arc<Self>, connection: &Connection, options: Options) {
        let checked = {
            let this = self.clone();
            let options = options.clone();
            blocking::unblock(move || this.check_options(&options)).await
        };
        let plan = match checked {
            Ok(plan) => plan,
            Err(problem) => {
                self.state().authorizing = false;
                self.emit_finished(connection, false, &problem).await;
                return;
            }
        };
        {
            let mut state = self.state();
            state.running = true;
            state.authorizing = false;
        }
        self.keep_awake.hold(connection).await;
        self.emit_running(connection, true).await;

        let this = self.clone();
        let emitter = connection.clone();
        let progress: Progress = Arc::new(move |stage: &str, fraction: f64| {
            let body = (stage, fraction);
            let _ = async_io::block_on(emitter.emit_signal(None::<()>, PATH, INTERFACE, "Progress", &body));
        });
        let paths = self.settings.paths.clone();
        let runner = self.runner.clone();
        let finisher = connection.clone();
        let installing = async move {
            let error = blocking::unblock(move || {
                let mut job = InstallJob::new(paths, options, plan, runner);
                job.set_progress(progress);
                job.run()
            })
            .await;
            this.finished(&finisher, error).await;
        };
        connection.executor().spawn(installing, "install").detach();
    }

    async fn finished(&self, connection: &Connection, error: String) {
        let _steps = self.steps.lock().await;
        self.state().running = false;
        self.keep_awake.release();
        if !error.is_empty() {
            warning!("danphe-installer: installation failed: {error}");
        }
        self.emit_running(connection, false).await;
        self.emit_finished(connection, error.is_empty(), &error).await;
        self.idle.start();
    }
}

impl InstallerService {
    pub fn new(settings: Settings) -> InstallerService {
        InstallerService::with_runner(settings, Arc::new(SystemRunner), IDLE_TIMEOUT, POLKIT_TIMEOUT)
    }

    /// With the programs run by `runner`, for tests.
    pub fn with_runner(
        settings: Settings,
        runner: Arc<dyn Runner>,
        idle_timeout: Duration,
        polkit_timeout: Duration,
    ) -> InstallerService {
        let shared = Shared {
            settings,
            runner,
            polkit_timeout,
            idle: IdleTimer::new(idle_timeout),
            state: Mutex::default(),
            steps: async_lock::Mutex::new(()),
            keep_awake: KeepAwake::default(),
        };
        InstallerService { shared: Arc::new(shared) }
    }

    /// The disks offered.
    pub fn disks(&self) -> Vec<Disk> {
        self.shared.disks()
    }

    pub fn is_running(&self) -> bool {
        self.shared.state().running
    }

    pub fn keep_awake(&self) -> &KeepAwake {
        &self.shared.keep_awake
    }

    /// Adds org.danphe.Installer at /org/danphe/Installer to a connection
    /// being built, which then takes calls from the moment it is up.
    pub fn serve_at<'a>(&self, connection: connection::Builder<'a>) -> zbus::Result<connection::Builder<'a>> {
        connection.serve_at(PATH, InstallerInterface { shared: self.shared.clone() })
    }

    /// Runs until nothing has been called for a while and nothing is being
    /// installed or authorized.
    pub async fn run_until_idle(&self) {
        loop {
            self.shared.idle.expired().await;
            let state = self.shared.state();
            if !state.running && !state.authorizing {
                break;
            }
        }
    }
}

/// Registers the service on the system bus and runs it until idle; the
/// process's exit status.
pub async fn serve_on_system_bus(service: InstallerService) -> ExitCode {
    let connection = match register(&service).await {
        Ok(connection) => connection,
        Err(_) => {
            warning!("danphe-installer-service: cannot register on the system bus");
            return ExitCode::FAILURE;
        }
    };
    service.run_until_idle().await;
    drop(connection);
    ExitCode::SUCCESS
}

// The name is asked for once the object takes calls, without replacing an
// owner or queueing behind one.
async fn register(service: &InstallerService) -> zbus::Result<Connection> {
    let connection = service.serve_at(connection::Builder::system()?)?;
    connection.name(SERVICE)?.allow_name_replacements(false).replace_existing_names(false).build().await
}

// The signature of the call's body as it came: "s" and a single "(s)" are
// different calls, which the parsed signature does not tell apart.
fn raw_body_signature(message: &Message) -> Option<String> {
    let bytes: &[u8] = message.data().bytes();
    let little = match bytes.first()? {
        b'l' => true,
        b'B' => false,
        _ => return None,
    };
    let number = |at: usize| -> Option<u32> {
        let field: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(field) } else { u32::from_be_bytes(field) })
    };
    let align = |at: usize, to: usize| at.div_ceil(to) * to;
    let fields_end = 16 + number(12)? as usize;
    let mut at = 16;
    while at < fields_end {
        at = align(at, 8);
        let code = *bytes.get(at)?;
        let type_length = *bytes.get(at + 1)? as usize;
        let kind = bytes.get(at + 2..at + 2 + type_length)?;
        at += 2 + type_length + 1;
        match kind {
            b"g" => {
                let length = *bytes.get(at)? as usize;
                let value = bytes.get(at + 1..at + 1 + length)?;
                if code == 8 {
                    return String::from_utf8(value.to_vec()).ok();
                }
                at += 1 + length + 1;
            }
            b"s" | b"o" => {
                at = align(at, 4);
                at += 4 + number(at)? as usize + 1;
            }
            b"u" => at = align(at, 4) + 4,
            _ => return None,
        }
    }
    // No signature field: an empty body.
    Some(String::new())
}

fn body_signature(message: &Message) -> String {
    raw_body_signature(message).unwrap_or_else(|| message.body().signature().to_string_no_parens())
}

// What a failed call's error says, as its error reply put it.
fn error_message(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, message, _) => message.clone().unwrap_or_default(),
        zbus::Error::Failure(message) => message.clone(),
        other => other.to_string(),
    }
}

/// The interface the object server dispatches to.
struct InstallerInterface {
    shared: Arc<Shared>,
}

// How a call is answered: not at all when the caller asked for no reply.
struct Call<'a> {
    connection: &'a Connection,
    header: Header<'a>,
    no_reply: bool,
}

impl Call<'_> {
    async fn reply<B>(&self, body: &B) -> zbus::Result<()>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    {
        if self.no_reply {
            return Ok(());
        }
        self.connection.reply(&self.header, body).await.map(|_| ())
    }

    async fn error(&self, name: &str, text: &str) -> zbus::Result<()> {
        if self.no_reply {
            return Ok(());
        }
        self.connection.reply_error(&self.header, name, &text).await.map(|_| ())
    }
}

impl InstallerInterface {
    async fn dispatch(&self, connection: &Connection, message: &Message, member: &str) -> zbus::Result<()> {
        let call = Call {
            connection,
            header: message.header(),
            no_reply: message.primary_header().flags().contains(Flags::NoReplyExpected),
        };
        let signature = body_signature(message);
        let shared = &self.shared;
        match (member, signature.as_str()) {
            ("GetDisks", "") => {
                shared.idle.start();
                let this = shared.clone();
                let disks = blocking::unblock(move || this.disks()).await;
                let list: Vec<BTreeMap<&str, Value<'_>>> = disks
                    .iter()
                    .map(|disk| {
                        BTreeMap::from([
                            ("path", Value::from(disk.path.as_str())),
                            ("model", Value::from(disk.model.as_str())),
                            ("size", Value::U64(disk.size)),
                            ("removable", Value::Bool(disk.removable)),
                        ])
                    })
                    .collect();
                call.reply(&list).await
            }
            ("GetFileSystems", "") => {
                shared.idle.start();
                call.reply(&available_file_systems()).await
            }
            ("GetLayout", "s") => {
                shared.idle.start();
                let disk: String = message.body().deserialize()?;
                let this = shared.clone();
                let looked_up = disk.clone();
                let layout = blocking::unblock(move || {
                    let offered = this.disks().iter().any(|entry| entry.path == looked_up);
                    if offered { this.layout(&looked_up) } else { None }
                })
                .await;
                match layout {
                    Some(layout) => call.reply(&layout.to_map()).await,
                    None => call.error(INVALID_ARGS, &format!("Not a disk the system can be installed on: {disk}")).await,
                }
            }
            ("Install", "a{sv}") => {
                shared.idle.start();
                let map: VariantMap = message.body().deserialize()?;
                self.install(&call, &map).await
            }
            _ if METHODS.iter().any(|method| method.name == member) => {
                let expected = METHODS.iter().find(|method| method.name == member).map_or(String::new(), |method| {
                    method.inputs.iter().map(|(_, kind)| *kind).collect()
                });
                let text = format!("Invalid arguments '{signature}' to call {INTERFACE}.{member}(), expecting '{expected}'.");
                call.error(INVALID_ARGS, &text).await
            }
            _ => call.error(UNKNOWN_METHOD, &format!("Unknown method {member} or interface {INTERFACE}.")).await,
        }
    }

    async fn install(&self, call: &Call<'_>, map: &VariantMap) -> zbus::Result<()> {
        let shared = &self.shared;
        let Some(options) = Options::from_map(map) else {
            return call.error(INVALID_ARGS, "Incomplete options").await;
        };
        {
            let _steps = shared.steps.lock().await;
            let busy = {
                let state = shared.state();
                state.running || state.authorizing
            };
            if busy {
                return call.error(BUSY, "An installation is running").await;
            }
            let this = shared.clone();
            let checked = options.clone();
            let problem = blocking::unblock(move || this.check_options(&checked).err()).await;
            if let Some(problem) = problem {
                return call.error(INVALID_ARGS, &problem).await;
            }
            shared.state().authorizing = true;
        }

        let sender = call.header.sender().map(|sender| sender.to_string()).unwrap_or_default();
        // The person may be asked, where the policy wants a password.
        let answer =
            polkit::check_with_timeout(call.connection, &sender, ACTION, Interaction::Allowed, shared.polkit_timeout)
                .await;

        let _steps = shared.steps.lock().await;
        shared.idle.start();
        let authorized = match answer {
            Ok(answer) => answer.authorized,
            Err(error) => {
                warning!("danphe-installer: polkit check failed: {}", error_message(&error));
                false
            }
        };
        if !authorized {
            shared.state().authorizing = false;
            return call.error(ACCESS_DENIED, "Not authorized to install").await;
        }
        let replied = call.reply(&()).await;
        shared.start(call.connection, options).await;
        replied
    }
}

// As the system's bus library answers for a property the interface lacks.
fn unknown_property(property: &str) -> fdo::Error {
    fdo::Error::UnknownProperty(format!("Unknown interface {INTERFACE} or property {property}."))
}

#[async_trait]
impl Interface for InstallerInterface {
    fn name() -> InterfaceName<'static> {
        InterfaceName::from_static_str_unchecked(INTERFACE)
    }

    async fn get(
        &self,
        property: &str,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<fdo::Result<OwnedValue>> {
        Some(match property {
            "Running" => Ok(OwnedValue::from(self.shared.state().running)),
            _ => Err(unknown_property(property)),
        })
    }

    async fn get_all(
        &self,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> fdo::Result<HashMap<String, OwnedValue>> {
        Ok(HashMap::from([("Running".to_owned(), OwnedValue::from(self.shared.state().running))]))
    }

    async fn set_mut(
        &mut self,
        property: &str,
        _value: &Value<'_>,
        _server: &ObjectServer,
        _connection: &Connection,
        _header: Option<&Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<fdo::Result<()>> {
        Some(Err(match property {
            "Running" => fdo::Error::PropertyReadOnly(format!("Property '{property}' is not writable.")),
            _ => unknown_property(property),
        }))
    }

    fn call<'call>(
        &'call self,
        _server: &'call ObjectServer,
        connection: &'call Connection,
        message: &'call Message,
        name: MemberName<'call>,
    ) -> DispatchResult<'call> {
        DispatchResult::Async(Box::pin(async move { self.dispatch(connection, message, name.as_str()).await }))
    }

    fn call_mut<'call>(
        &'call mut self,
        _server: &'call ObjectServer,
        _connection: &'call Connection,
        _message: &'call Message,
        _name: MemberName<'call>,
    ) -> DispatchResult<'call> {
        DispatchResult::NotFound
    }

    fn introspect_to_writer(&self, writer: &mut dyn Write, level: usize) {
        let _ = writeln!(writer, "{:level$}<interface name=\"{INTERFACE}\">", "");
        let inner = level + 2;
        let argument = level + 4;
        for method in &METHODS {
            let _ = writeln!(writer, "{:inner$}<method name=\"{}\">", "", method.name);
            for (name, kind) in method.inputs {
                let _ = writeln!(writer, "{:argument$}<arg name=\"{name}\" type=\"{kind}\" direction=\"in\"/>", "");
            }
            for (name, kind) in method.outputs {
                let _ = writeln!(writer, "{:argument$}<arg name=\"{name}\" type=\"{kind}\" direction=\"out\"/>", "");
            }
            let _ = writeln!(writer, "{:inner$}</method>", "");
        }
        let _ = writeln!(writer, "{:inner$}<property name=\"Running\" type=\"b\" access=\"read\"/>", "");
        for (name, arguments) in SIGNALS {
            let _ = writeln!(writer, "{:inner$}<signal name=\"{name}\">", "");
            for (argument_name, kind) in arguments {
                let _ = writeln!(writer, "{:argument$}<arg name=\"{argument_name}\" type=\"{kind}\"/>", "");
            }
            let _ = writeln!(writer, "{:inner$}</signal>", "");
        }
        let _ = writeln!(writer, "{:level$}</interface>", "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_accounts_are_those_below_1000_and_nobody() {
        let directory = danphe_base::file::TemporaryDirectory::new(std::env::temp_dir(), "installer-passwd-").unwrap();
        let passwd = directory.path().join("passwd");
        std::fs::write(
            &passwd,
            "root:x:0:0::/root:/bin/bash\nnobody:x:65534:65534::/:/usr/sbin/nologin\nuser:x:1000:1000::/home/user:/bin/bash\n\
             odd:x:abc:1::/:/bin/sh\nshort:x\n",
        )
        .unwrap();
        assert!(is_system_account(&passwd, "root"));
        assert!(is_system_account(&passwd, "nobody"));
        assert!(!is_system_account(&passwd, "user"));
        assert!(is_system_account(&passwd, "odd"));
        assert!(!is_system_account(&passwd, "short"));
        assert!(!is_system_account(&passwd, "sita"));
        assert!(!is_system_account(&directory.path().join("missing"), "root"));
    }
}
