// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Locales over a connection without a bus, with a polkit of the
//! test's own on the other end and a localedef that records its arguments
//! and writes what the real one would, in a scratch folder.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use danphe_locales::{BUS_NAME, LocalesService, OBJECT_PATH, Paths};
use futures_lite::{FutureExt, future};
use zbus::zvariant::OwnedValue;
use zbus::{Connection, interface};

const ACTION: &str = "org.danphe.locales.generate";
const POLKIT_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";

#[derive(Clone, Debug, PartialEq)]
struct Check {
    subject_kind: String,
    subject_name: Option<String>,
    action: String,
    details: HashMap<String, String>,
    flags: u32,
    cancellation: String,
}

// polkit, answering every check after `delay`: authorized unless refusing.
#[derive(Clone)]
struct Polkit {
    delay: Duration,
    refusing: bool,
    checks: Arc<Mutex<Vec<Check>>>,
}

impl Polkit {
    fn new(delay: Duration, refusing: bool) -> Self {
        Polkit { delay, refusing, checks: Arc::default() }
    }

    fn checks(&self) -> Vec<Check> {
        self.checks.lock().unwrap().clone()
    }
}

#[interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Polkit {
    async fn check_authorization(
        &self,
        subject: (String, HashMap<String, OwnedValue>),
        action_id: String,
        details: HashMap<String, String>,
        flags: u32,
        cancellation_id: String,
    ) -> (bool, bool, HashMap<String, String>) {
        let subject_name = subject.1.get("name").and_then(|name| <&str>::try_from(&**name).ok()).map(str::to_owned);
        self.checks.lock().unwrap().push(Check {
            subject_kind: subject.0,
            subject_name,
            action: action_id,
            details,
            flags,
            cancellation: cancellation_id,
        });
        async_io::Timer::after(self.delay).await;
        (!self.refusing, false, HashMap::new())
    }
}

// The service's end and the test's end of one connection; polkit is at the
// test's.
async fn connect(service: &LocalesService, polkit: &Polkit) -> (Connection, Connection) {
    let (service_end, test_end) = UnixStream::pair().unwrap();
    let service_end = zbus::connection::Builder::unix_stream(service_end).server(zbus::Guid::generate()).unwrap().p2p();
    let service_end = service.serve_at(service_end).unwrap().build();
    let test_end = zbus::connection::Builder::unix_stream(test_end).p2p().serve_at(POLKIT_PATH, polkit.clone()).unwrap().build();
    let (service_end, test_end) = future::zip(service_end, test_end).await;
    (service_end.unwrap(), test_end.unwrap())
}

// localedef's stand-in: logs "start <arguments>" and "end <name>", sleeps
// as long as the file "delay" says, and generates the locale named last
// unless the file "refuse" lists it. It always fails, as localedef does
// for warnings.
const LOCALEDEF: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
for name; do :; done
echo "start $*" >> "$dir/localedef.log"
if [ -f "$dir/delay" ]; then sleep "$(cat "$dir/delay")"; fi
if ! grep -qxF "$name" "$dir/refuse" 2>/dev/null; then
    out="$dir/output/$(echo "$name" | sed 's/\.UTF-8/.utf8/')"
    mkdir -p "$out" && : > "$out/LC_CTYPE"
fi
echo "end $name" >> "$dir/localedef.log"
exit 4
"#;

struct Scratch {
    root: tempfile::TempDir,
}

impl Scratch {
    fn new() -> Self {
        let scratch = Scratch { root: tempfile::tempdir().unwrap() };
        let root = scratch.root.path();
        fs::write(
            root.join("SUPPORTED"),
            "de_DE.UTF-8 UTF-8\nfr_FR ISO-8859-1\nja_JP.UTF-8 UTF-8\nsr_RS.UTF-8@latin UTF-8\n",
        )
        .unwrap();
        fs::create_dir(root.join("locales")).unwrap();
        for source in ["de_DE", "fr_FR", "ja_JP", "sr_RS@latin"] {
            fs::write(root.join("locales").join(source), "").unwrap();
        }
        fs::write(root.join("locale.alias"), "").unwrap();
        fs::write(root.join("locale.gen"), "# de_DE.UTF-8 UTF-8\n# ja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n").unwrap();
        fs::create_dir(root.join("output")).unwrap();
        fs::write(root.join("localedef"), LOCALEDEF).unwrap();
        fs::set_permissions(root.join("localedef"), fs::Permissions::from_mode(0o755)).unwrap();
        scratch
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn paths(&self) -> Paths {
        Paths {
            supported: self.path("SUPPORTED"),
            sources: self.path("locales"),
            aliases: self.path("locale.alias"),
            locale_gen: self.path("locale.gen"),
            output: self.path("output"),
            localedef: self.path("localedef"),
        }
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.path("localedef.log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn locale_gen(&self) -> String {
        fs::read_to_string(self.path("locale.gen")).unwrap()
    }

    fn start_line(&self, source: &str, name: &str) -> String {
        format!("start --no-archive -i {source} -c -f UTF-8 -A {} {name}", self.path("locale.alias").display())
    }
}

async fn within<T>(limit: Duration, work: impl Future<Output = T>) -> T {
    let late = async {
        async_io::Timer::after(limit).await;
        None
    };
    async { Some(work.await) }.or(late).await.expect("timed out")
}

// Ok for a reply, the error's name and message otherwise.
async fn generate(connection: &Connection, names: &[&str]) -> Result<(), (String, String)> {
    match connection.call_method(Some(BUS_NAME), OBJECT_PATH, Some("org.danphe.Locales"), "generate", &(names,)).await {
        Ok(_) => Ok(()),
        Err(zbus::Error::MethodError(name, message, _)) => Err((name.to_string(), message.unwrap_or_default())),
        Err(error) => panic!("generate: {error}"),
    }
}

// A service with polkit, run until `test` is done.
async fn with_service<T>(paths: Paths, polkit: &Polkit, test: impl AsyncFnOnce(&Connection) -> T) -> T {
    let service = LocalesService::new(paths, Duration::from_secs(10));
    let (_service_end, test_end) = connect(&service, polkit).await;
    let test = async { Some(test(&test_end).await) };
    let running = async {
        service.run_until_idle().await;
        None
    };
    within(Duration::from_secs(10), test.or(running)).await.expect("the service went idle during the test")
}

fn failed() -> Result<(), (String, String)> {
    Err(("org.danphe.Locales.Error.Failed".into(), "The locales could not be generated".into()))
}

#[test]
fn refuses_names_it_cannot_generate_before_asking_polkit() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        for name in ["xx_YY.UTF-8", "fr_FR.UTF-8", "ja_JP", "POSIX", "../ja_JP.UTF-8"] {
            assert_eq!(
                generate(connection, &["ja_JP.UTF-8", name]).await,
                Err((
                    "org.freedesktop.DBus.Error.InvalidArgs".to_owned(),
                    format!("Not a locale that can be generated: {name}")
                ))
            );
        }
    }));
    assert!(polkit.checks().is_empty());
    assert!(scratch.log().is_empty());
}

#[test]
fn locales_there_already_need_no_polkit() {
    let scratch = Scratch::new();
    fs::create_dir(scratch.path("output/ja_JP.utf8")).unwrap();
    fs::write(scratch.path("output/ja_JP.utf8/LC_CTYPE"), "").unwrap();
    let polkit = Polkit::new(Duration::ZERO, true);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &[]).await, Ok(()));
        assert_eq!(generate(connection, &["ja_JP.UTF-8", "ja_JP.UTF-8"]).await, Ok(()));
    }));
    assert!(polkit.checks().is_empty());
    assert!(scratch.log().is_empty());
}

#[test]
fn polkit_decides_without_asking_anyone() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::ZERO, true);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(
            generate(connection, &["ja_JP.UTF-8"]).await,
            Err(("org.freedesktop.DBus.Error.AccessDenied".to_owned(), "Not authorized to generate locales".to_owned()))
        );
    }));
    assert_eq!(
        polkit.checks(),
        [Check {
            subject_kind: "system-bus-name".into(),
            // A connection without a bus has no sender names.
            subject_name: Some(String::new()),
            action: ACTION.into(),
            details: HashMap::new(),
            flags: 0,
            cancellation: String::new(),
        }]
    );
    assert!(scratch.log().is_empty());
    assert_eq!(scratch.locale_gen(), "# de_DE.UTF-8 UTF-8\n# ja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n");
}

#[test]
fn generates_the_last_first_and_lists_each() {
    let scratch = Scratch::new();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &["ja_JP.UTF-8", "sr_RS.UTF-8@latin", "de_DE.UTF-8"]).await, Ok(()));
    }));
    assert_eq!(
        scratch.log(),
        [
            scratch.start_line("de_DE", "de_DE.UTF-8"),
            "end de_DE.UTF-8".into(),
            scratch.start_line("sr_RS@latin", "sr_RS.UTF-8@latin"),
            "end sr_RS.UTF-8@latin".into(),
            scratch.start_line("ja_JP", "ja_JP.UTF-8"),
            "end ja_JP.UTF-8".into(),
        ]
    );
    assert_eq!(scratch.locale_gen(), "de_DE.UTF-8 UTF-8\nja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\nsr_RS.UTF-8@latin UTF-8\n");
    assert!(scratch.path("output/sr_RS.utf8@latin/LC_CTYPE").exists());
    assert_eq!(polkit.checks().len(), 1);
}

#[test]
fn only_missing_locales_are_generated() {
    let scratch = Scratch::new();
    fs::create_dir(scratch.path("output/de_DE.utf8")).unwrap();
    fs::write(scratch.path("output/de_DE.utf8/LC_CTYPE"), "").unwrap();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &["de_DE.UTF-8", "ja_JP.UTF-8"]).await, Ok(()));
    }));
    assert_eq!(scratch.log(), [scratch.start_line("ja_JP", "ja_JP.UTF-8"), "end ja_JP.UTF-8".into()]);
    assert_eq!(scratch.locale_gen(), "# de_DE.UTF-8 UTF-8\nja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n");
}

#[test]
fn aliases_are_passed_only_when_readable() {
    let scratch = Scratch::new();
    fs::remove_file(scratch.path("locale.alias")).unwrap();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &["ja_JP.UTF-8"]).await, Ok(()));
    }));
    assert_eq!(scratch.log()[0], "start --no-archive -i ja_JP -c -f UTF-8 ja_JP.UTF-8");
}

#[test]
fn fails_when_localedef_does_not_generate() {
    let scratch = Scratch::new();
    fs::write(scratch.path("refuse"), "sr_RS.UTF-8@latin\n").unwrap();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &["ja_JP.UTF-8", "sr_RS.UTF-8@latin"]).await, failed());
        // The next job runs all the same.
        assert_eq!(generate(connection, &["de_DE.UTF-8"]).await, Ok(()));
    }));
    assert_eq!(
        scratch.log(),
        [
            scratch.start_line("sr_RS@latin", "sr_RS.UTF-8@latin"),
            "end sr_RS.UTF-8@latin".into(),
            scratch.start_line("de_DE", "de_DE.UTF-8"),
            "end de_DE.UTF-8".into(),
        ]
    );
    // Listed before localedef ran.
    assert_eq!(scratch.locale_gen(), "de_DE.UTF-8 UTF-8\n# ja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\nsr_RS.UTF-8@latin UTF-8\n");
}

#[test]
fn fails_when_localedef_cannot_start() {
    let scratch = Scratch::new();
    let mut paths = scratch.paths();
    paths.localedef = scratch.path("missing/localedef");
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(paths, &polkit, async |connection| {
        assert_eq!(generate(connection, &["ja_JP.UTF-8"]).await, failed());
    }));
    assert_eq!(scratch.locale_gen(), "# de_DE.UTF-8 UTF-8\nja_JP.UTF-8 UTF-8\nen_US.UTF-8 UTF-8\n");
}

#[test]
fn fails_when_the_list_cannot_be_replaced() {
    let scratch = Scratch::new();
    fs::create_dir(scratch.path("locale.gen.danphe-new")).unwrap();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &["ja_JP.UTF-8"]).await, failed());
    }));
    assert!(scratch.log().is_empty());
}

#[test]
fn a_system_without_a_list_generates_all_the_same() {
    let scratch = Scratch::new();
    fs::remove_file(scratch.path("locale.gen")).unwrap();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        assert_eq!(generate(connection, &["ja_JP.UTF-8"]).await, Ok(()));
    }));
    assert_eq!(scratch.log().len(), 2);
    assert!(!scratch.path("locale.gen").exists());
}

#[test]
fn generates_one_job_at_a_time() {
    let scratch = Scratch::new();
    fs::write(scratch.path("delay"), "0.3").unwrap();
    let polkit = Polkit::new(Duration::ZERO, false);
    async_io::block_on(with_service(scratch.paths(), &polkit, async |connection| {
        let (first, second) =
            future::zip(generate(connection, &["ja_JP.UTF-8"]), generate(connection, &["de_DE.UTF-8"])).await;
        assert_eq!((first, second), (Ok(()), Ok(())));
    }));
    let log = scratch.log();
    assert_eq!(log.len(), 4);
    for pair in log.chunks(2) {
        let name = pair[1].strip_prefix("end ").unwrap();
        assert!(pair[0].starts_with("start ") && pair[0].ends_with(name), "{log:?}");
    }
}

// Runs `call` and the service together; whether the call was answered
// before the service went idle.
fn answered_before_idle(scratch: &Scratch, polkit: &Polkit) -> bool {
    async_io::block_on(async {
        let service = LocalesService::new(scratch.paths(), Duration::from_millis(200));
        let (_service_end, test_end) = connect(&service, polkit).await;

        let replied = AtomicBool::new(false);
        let answer = async {
            let answer = generate(&test_end, &["ja_JP.UTF-8"]).await;
            replied.store(true, Ordering::SeqCst);
            answer
        };
        let idle = async {
            service.run_until_idle().await;
            replied.load(Ordering::SeqCst)
        };
        let (answer, replied) = within(Duration::from_secs(10), future::zip(answer, idle)).await;
        assert_eq!(answer, Ok(()));
        replied
    })
}

#[test]
fn stays_up_until_a_pending_authorization_is_answered() {
    let scratch = Scratch::new();
    assert!(answered_before_idle(&scratch, &Polkit::new(Duration::from_millis(1000), false)));
}

#[test]
fn stays_up_while_generating() {
    let scratch = Scratch::new();
    fs::write(scratch.path("delay"), "1").unwrap();
    assert!(answered_before_idle(&scratch, &Polkit::new(Duration::ZERO, false)));
}

#[test]
fn leaves_when_idle() {
    let scratch = Scratch::new();
    let service = LocalesService::new(scratch.paths(), Duration::from_millis(50));
    async_io::block_on(within(Duration::from_secs(5), service.run_until_idle()));
}
