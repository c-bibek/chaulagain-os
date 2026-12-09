// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! The runtime's client against a stand-in runtime on a bus of its own. The
//! stand-in takes exactly the types danphe-appruntime declares in its
//! interface file, which a test here reads; without dbus-daemon the bus
//! tests say so and pass.

use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use danphe_core_common::runtime_client::{
    self, INTERFACE, PATH, SERVICE, application_environment, launch_application, launch_command, quit_all,
    quit_application, running_applications,
};
use zbus::{Connection, connection, interface};

// A private bus; gone with the value.
struct Bus {
    daemon: Child,
    address: String,
    _folder: tempfile::TempDir,
}

impl Bus {
    fn start() -> Option<Bus> {
        let folder = tempfile::tempdir().unwrap();
        let config = folder.path().join("bus.conf");
        fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n<type>session</type>\n\
                 <listen>unix:path={}</listen>\n<auth>EXTERNAL</auth>\n<policy context=\"default\">\n\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\n<allow eavesdrop=\"true\"/>\n<allow own=\"*\"/>\n\
                 </policy>\n</busconfig>\n",
                folder.path().join("bus").display()
            ),
        )
        .unwrap();
        let Ok(mut daemon) = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
        else {
            eprintln!("dbus-daemon is not installed: the client is not tested on a bus");
            return None;
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Some(Bus { daemon, address: address.trim().to_owned(), _folder: folder })
    }

    async fn connect(&self) -> Connection {
        connection::Builder::address(self.address.as_str()).unwrap().build().await.unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

// The runtime's methods the client calls, with the types the runtime takes.
struct StandIn {
    calls: Arc<Mutex<Vec<String>>>,
    pid: u32,
    answers: bool,
}

impl StandIn {
    async fn wait(&self) {
        if !self.answers {
            futures_lite::future::pending::<()>().await;
        }
    }
}

#[interface(name = "org.danphe.AppRuntime")]
impl StandIn {
    #[zbus(name = "launchCommand")]
    async fn launch_command(
        &self,
        app_id: String,
        command: Vec<String>,
        working_directory: String,
        activation_token: String,
    ) -> u32 {
        self.wait().await;
        self.calls.lock().unwrap().push(format!(
            "launchCommand {app_id}|{}|{working_directory}|{activation_token}",
            command.join(",")
        ));
        self.pid
    }

    #[zbus(name = "launchApplication")]
    async fn launch_application(&self, app_id: String, arguments: Vec<String>, activation_token: String) -> u32 {
        self.wait().await;
        self.calls.lock().unwrap().push(format!("launchApplication {app_id}|{}|{activation_token}", arguments.join(",")));
        self.pid
    }

    #[zbus(name = "quitApplication")]
    async fn quit_application(&self, app_id: String) -> bool {
        self.wait().await;
        self.calls.lock().unwrap().push(format!("quitApplication {app_id}"));
        true
    }

    #[zbus(name = "quitAll")]
    async fn quit_all(&self) -> bool {
        self.wait().await;
        self.calls.lock().unwrap().push("quitAll".to_owned());
        true
    }

    #[zbus(name = "runningApplications")]
    async fn running_applications(&self) -> Vec<String> {
        self.wait().await;
        self.calls.lock().unwrap().push("runningApplications".to_owned());
        vec!["a.desktop".to_owned(), "b".to_owned()]
    }
}

async fn serve(bus: &Bus, pid: u32, answers: bool) -> (Connection, Arc<Mutex<Vec<String>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let connection = connection::Builder::address(bus.address.as_str())
        .unwrap()
        .serve_at(PATH, StandIn { calls: calls.clone(), pid, answers })
        .unwrap()
        .name(SERVICE)
        .unwrap()
        .build()
        .await
        .unwrap();
    (connection, calls)
}

fn wait_for(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn calls_reach_the_runtime_with_the_types_it_takes() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let (_runtime, calls) = serve(&bus, 4242, true).await;
        let client = bus.connect().await;
        assert!(launch_command(Some(&client), &strings(&["program", "an argument"]), "/tmp", "app.id").await);
        assert!(launch_application(&client, "editor.desktop", &strings(&["/a file"])).await);
        assert!(quit_application(&client, "editor.desktop").await);
        assert!(quit_all(&client).await);
        assert_eq!(running_applications(&client).await, ["a.desktop", "b"]);
        // Nothing to ask for: nothing is sent.
        assert!(!launch_command(Some(&client), &[], "", "").await);
        assert!(!launch_command(Some(&client), &strings(&["", "x"]), "", "").await);
        assert!(!launch_application(&client, "", &[]).await);
        assert!(!quit_application(&client, "").await);
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "launchCommand app.id|program,an argument|/tmp|",
                "launchApplication editor.desktop|/a file|",
                "quitApplication editor.desktop",
                "quitAll",
                "runningApplications",
            ]
        );
    });
}

#[test]
fn the_blocking_calls_give_the_same_answers() {
    let Some(bus) = Bus::start() else { return };
    let (_runtime, client) = async_io::block_on(async { (serve(&bus, 7, true).await, bus.connect().await) });
    assert!(runtime_client::blocking::quit_all(&client));
    assert_eq!(runtime_client::blocking::running_applications(&client), ["a.desktop", "b"]);
    assert!(runtime_client::blocking::launch_application(&client, "x", &[]));
}

#[test]
fn without_the_runtime_a_command_starts_here() {
    let Some(bus) = Bus::start() else { return };
    let folder = tempfile::tempdir().unwrap();
    let written = folder.path().join("written");
    let client = async_io::block_on(bus.connect());
    let command = strings(&["sh", "-c", &format!("printf '%s' \"$LANGUAGE\" > {}", written.display())]);
    assert!(runtime_client::blocking::launch_command(Some(&client), &command, folder.path().to_str().unwrap(), ""));
    assert!(wait_for(|| fs::read(&written).is_ok_and(|text| !text.is_empty())));
    // So without a bus.
    let again = folder.path().join("again");
    let command = strings(&["sh", "-c", &format!("touch {}", again.display())]);
    assert!(runtime_client::blocking::launch_command(None, &command, "", ""));
    assert!(wait_for(|| again.exists()));
    // The other calls fail.
    assert!(!runtime_client::blocking::quit_all(&client));
    assert!(runtime_client::blocking::running_applications(&client).is_empty());
    assert!(!runtime_client::blocking::launch_application(&client, "x", &[]));
    assert!(!runtime_client::blocking::launch_command(Some(&client), &strings(&["/nonexistent/program"]), "", ""));
}

#[test]
fn a_command_the_runtime_did_not_start_starts_here() {
    let Some(bus) = Bus::start() else { return };
    let folder = tempfile::tempdir().unwrap();
    let written = folder.path().join("written");
    async_io::block_on(async {
        let (_runtime, calls) = serve(&bus, 0, true).await;
        let client = bus.connect().await;
        let command = strings(&["touch", written.to_str().unwrap()]);
        assert!(launch_command(Some(&client), &command, "", "").await);
        assert_eq!(calls.lock().unwrap().len(), 1);
    });
    assert!(wait_for(|| written.exists()));
}

#[test]
fn a_runtime_that_does_not_answer_holds_a_call_five_seconds() {
    let Some(bus) = Bus::start() else { return };
    async_io::block_on(async {
        let (_runtime, _calls) = serve(&bus, 1, false).await;
        let client = bus.connect().await;
        let start = Instant::now();
        assert!(!quit_all(&client).await);
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(4900) && waited < Duration::from_secs(8), "{waited:?}");
    });
}

// The forms of a method in the runtime's interface file, as
// "in-signature -> out-signature".
fn declared_forms(xml: &str, method: &str) -> Vec<String> {
    let mut forms = Vec::new();
    let opening = format!("<method name=\"{method}\">");
    let mut rest = xml;
    while let Some(start) = rest.find(&opening) {
        let body = &rest[start + opening.len()..];
        let end = body.find("</method>").unwrap();
        let (mut inputs, mut outputs) = (String::new(), String::new());
        for argument in body[..end].split("<arg ").skip(1) {
            let attribute = |name: &str| {
                let start = argument.find(&format!("{name}=\"")).unwrap() + name.len() + 2;
                argument[start..start + argument[start..].find('"').unwrap()].to_owned()
            };
            if attribute("direction") == "in" {
                inputs.push_str(&attribute("type"));
            } else {
                outputs.push_str(&attribute("type"));
            }
        }
        forms.push(format!("{inputs} -> {outputs}"));
        rest = &body[end..];
    }
    forms
}

#[test]
fn the_calls_have_the_types_the_runtime_declares() {
    let xml = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../appruntime/org.danphe.AppRuntime.xml")).unwrap();
    assert!(xml.contains(&format!("<interface name=\"{INTERFACE}\">")));
    assert!(declared_forms(&xml, "launchCommand").contains(&"sasss -> u".to_owned()));
    assert!(declared_forms(&xml, "launchApplication").contains(&"sass -> u".to_owned()));
    assert_eq!(declared_forms(&xml, "quitApplication"), ["s -> b"]);
    assert_eq!(declared_forms(&xml, "quitAll"), [" -> b"]);
    assert_eq!(declared_forms(&xml, "runningApplications"), [" -> as"]);
}

#[test]
fn applications_get_the_languages_and_the_token() {
    let environment = application_environment("token-1");
    assert_eq!(environment.get(OsStr::new("XDG_ACTIVATION_TOKEN")).unwrap(), "token-1");
    assert!(!environment.contains_key(OsStr::new("WAYLAND_SOCKET")));
    assert!(!environment.contains_key(OsStr::new("LC_ALL")));
    assert!(environment.contains_key(OsStr::new("LANG")));
    assert!(environment.contains_key(OsStr::new("LANGUAGE")));
    assert!(!application_environment("").contains_key(OsStr::new("XDG_ACTIVATION_TOKEN")));
}
