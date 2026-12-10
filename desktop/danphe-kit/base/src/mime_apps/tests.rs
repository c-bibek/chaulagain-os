// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

use super::*;
use crate::file::TemporaryDirectory;
use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

struct Fixture {
    directory: TemporaryDirectory,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture { directory: TemporaryDirectory::new(std::env::temp_dir(), "mimeapps-").unwrap() }
    }

    fn path(&self, name: &str) -> String {
        self.directory.path().join(name).to_str().unwrap().to_owned()
    }
}

#[test]
fn lists_live_in_the_config_home() {
    assert_eq!(user_list_path(), format!("{}/mimeapps.list", paths::config_home()));
    let lists = list_paths();
    assert!(lists[0].starts_with(&paths::config_home()));
    assert!(lists[0].ends_with("-mimeapps.list"));
    assert_eq!(lists[1], format!("{}/mimeapps.list", paths::config_home()));
    assert!(lists.contains(&"/etc/xdg/danphe-mimeapps.list".to_owned()));
    assert!(lists.contains(&"/usr/share/applications/mimeapps.list".to_owned()));
}

#[test]
fn sets_default_and_updates_associations() {
    let fixture = Fixture::new();
    let list = fixture.path("mimeapps.list");
    std::fs::write(
        &list,
        "# kept\n[Default Applications]\ntext/plain=old.desktop;\n[Added Associations]\ntext/plain=old.desktop;new.desktop;\n\
         [Removed Associations]\ntext/plain=new.desktop;other.desktop;\n",
    )
    .unwrap();
    assert!(set_default(&list, "text/plain", "new.desktop"));
    // What the C++ toolkit writes, byte for byte: the file's last line
    // break makes an empty line, which the group keeps.
    assert_eq!(
        std::fs::read_to_string(&list).unwrap(),
        "# kept\n[Default Applications]\ntext/plain=new.desktop;\n[Added Associations]\ntext/plain=new.desktop;old.desktop;\n\
         [Removed Associations]\n\ntext/plain=other.desktop;\n"
    );
    assert_eq!(associations(&list, "Added Associations", "text/plain"), ["new.desktop", "old.desktop"]);
    assert!(!set_default(&list, "text/plain", "bad;id"));
    assert!(!std::path::Path::new(&format!("{list}.lock")).exists());
}

#[test]
fn names_bundles_by_path() {
    let fixture = Fixture::new();
    let mut entry = DesktopEntry {
        id: "org.example.editor".to_owned(),
        path: "/usr/share/applications/org.example.editor.desktop".to_owned(),
        ..Default::default()
    };
    assert_eq!(listed_id(&entry), "org.example.editor.desktop");
    entry.id = "/home/user/Applications/Editor.app".to_owned();
    entry.path = entry.id.clone();
    entry.bundle = true;
    assert_eq!(listed_id(&entry), "/home/user/Applications/Editor.app");

    let list = fixture.path("mimeapps.list");
    assert!(set_default(&list, "text/plain", &listed_id(&entry)));
    assert_eq!(associations(&list, "Default Applications", "text/plain"), ["/home/user/Applications/Editor.app"]);
}

#[test]
fn keeps_the_terminal_list() {
    let fixture = Fixture::new();
    let list = fixture.path("xdg-terminals.list");
    std::fs::write(&list, "# preferred\n-excluded.desktop\nfirst.desktop:new-window\nsecond.desktop\n").unwrap();
    assert_eq!(default_terminal(&list), "first.desktop");
    assert!(set_default_terminal(&list, "second.desktop"));
    assert_eq!(
        std::fs::read_to_string(&list).unwrap(),
        "second.desktop\n# preferred\n-excluded.desktop\nfirst.desktop:new-window\n"
    );
    assert_eq!(default_terminal(&list), "second.desktop");
}

#[test]
fn a_stale_lock_is_taken_over() {
    let fixture = Fixture::new();
    let list = fixture.path("mimeapps.list");
    // A lock left by a process that is gone.
    std::fs::write(format!("{list}.lock"), "2147483646\nprogram\nhost\n").unwrap();
    assert!(set_default(&list, "text/plain", "a.desktop"));
    // One held by a process that runs, recent: the list is not written.
    std::fs::write(format!("{list}.lock"), format!("{}\nprogram\nhost\n", std::process::id())).unwrap();
    assert!(!set_default(&list, "text/plain", "b.desktop"));
    assert_eq!(associations(&list, "Default Applications", "text/plain"), ["a.desktop"]);
}

// A registry of the fixture's applications folder, loaded on the loop.
fn registry(fixture: &Fixture, event_loop: &EventLoop) -> ApplicationRegistry {
    let registry = ApplicationRegistry::new(vec![fixture.path("applications")], Vec::new());
    event_loop.spawn_local(registry.run(None));
    let me = event_loop.clone();
    let timeout = event_loop.start_timer(Duration::from_secs(5), false, move || me.quit(0));
    let (check, me) = (registry.clone(), event_loop.clone());
    let poll = event_loop.start_timer(Duration::from_millis(5), true, move || {
        if !check.is_loading() {
            me.quit(0);
        }
    });
    event_loop.run();
    event_loop.stop_timer(timeout);
    event_loop.stop_timer(poll);
    registry
}

fn wait_for_file(path: &str) -> Option<String> {
    for _ in 0..500 {
        if let Ok(contents) = std::fs::read_to_string(path) {
            return Some(contents);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

// A link opens in what the lists choose for its scheme, which the MIME
// database does not know as a type; a scheme nothing takes opens nothing.
// Without the application runtime the command starts here.
#[test]
fn opens_a_uri_with_what_takes_its_scheme() {
    let fixture = Fixture::new();
    let event_loop = EventLoop::new().unwrap();
    std::fs::create_dir(fixture.path("applications")).unwrap();
    let out = fixture.path("opened");
    let script = fixture.path("handler.sh");
    std::fs::write(&script, format!("#!/bin/sh\nprintf '%s' \"$1\" > {out}.part && mv {out}.part {out}\n")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        fixture.path("applications/handler.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=Handler\nExec={script} %u\n"),
    )
    .unwrap();
    std::fs::write(fixture.path("mimeapps.list"), "[Default Applications]\nx-scheme-handler/https=handler.desktop\n")
        .unwrap();
    let registry = registry(&fixture, &event_loop);
    let lists = [fixture.path("mimeapps.list")];

    let results = Rc::new(RefCell::new(Vec::new()));
    for uri in ["HTTPS://github.com/c-bibek/chaulagain-os/a b", "gopher://github.com/c-bibek/chaulagain-os", "not a uri"] {
        let r = results.clone();
        open_uri(&registry, None, uri, "", move |started| r.borrow_mut().push(started), &lists);
    }
    // Without a reply to wait for, each is answered at once.
    assert_eq!(*results.borrow(), [true, false, false]);
    assert_eq!(wait_for_file(&out).as_deref(), Some("HTTPS://github.com/c-bibek/chaulagain-os/a b"));
}

// A private bus; gone with the value.
struct Bus {
    daemon: Child,
    address: String,
    _directory: TemporaryDirectory,
}

impl Bus {
    fn start() -> Option<Bus> {
        let directory = TemporaryDirectory::new(std::env::temp_dir(), "bus-").unwrap();
        let config = directory.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig>\n<type>session</type>\n\
                 <listen>unix:path={}</listen>\n<auth>EXTERNAL</auth>\n<policy context=\"default\">\n\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/>\n<allow eavesdrop=\"true\"/>\n<allow own=\"*\"/>\n\
                 </policy>\n</busconfig>\n",
                directory.path().join("bus").display()
            ),
        )
        .unwrap();
        let mut daemon = match Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(daemon) => daemon,
            Err(_) => {
                eprintln!("skipped: dbus-daemon is not installed");
                return None;
            }
        };
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Some(Bus { daemon, address: address.trim().to_owned(), _directory: directory })
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

// The application runtime's launchApplication, with the types the real
// service has: (s appId, as arguments, s activationToken) -> u pid.
struct Runtime {
    calls: std::sync::mpsc::Sender<(String, Vec<String>, String)>,
}

#[zbus::interface(name = "org.danphe.AppRuntime")]
impl Runtime {
    #[zbus(name = "launchApplication")]
    fn launch_application(&self, app_id: String, arguments: Vec<String>, activation_token: String) -> u32 {
        let _ = self.calls.send((app_id, arguments, activation_token));
        4242
    }
}

// With the application runtime on the bus, it starts the handler, given
// the entry, the URI and the activation token.
#[test]
fn opens_a_uri_through_the_application_runtime() {
    let Some(bus) = Bus::start() else { return };
    let (sender, calls) = std::sync::mpsc::channel();
    let _runtime = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .serve_at("/AppRuntime", Runtime { calls: sender })
        .unwrap()
        .name("org.danphe.AppRuntime")
        .unwrap()
        .build()
        .unwrap();
    let client = async_io::block_on(zbus::connection::Builder::address(bus.address.as_str()).unwrap().build()).unwrap();

    let fixture = Fixture::new();
    let event_loop = EventLoop::new().unwrap();
    std::fs::create_dir(fixture.path("applications")).unwrap();
    std::fs::write(
        fixture.path("applications/handler.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=Handler\nExec={} %u\n", fixture.path("never-run")),
    )
    .unwrap();
    std::fs::write(fixture.path("mimeapps.list"), "[Default Applications]\nx-scheme-handler/https=handler.desktop\n")
        .unwrap();
    let registry = registry(&fixture, &event_loop);

    let started = Rc::new(std::cell::Cell::new(None));
    let (s, me) = (started.clone(), event_loop.clone());
    open_uri(
        &registry,
        Some(client),
        "https://github.com/c-bibek/chaulagain-os",
        "token-1",
        move |ok| {
            s.set(Some(ok));
            me.quit(0);
        },
        &[fixture.path("mimeapps.list")],
    );
    let me = event_loop.clone();
    let timeout = event_loop.start_timer(Duration::from_secs(5), false, move || me.quit(0));
    event_loop.run();
    event_loop.stop_timer(timeout);
    assert_eq!(started.get(), Some(true));
    let (app_id, arguments, token) = calls.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(app_id, fixture.path("applications/handler.desktop"));
    assert_eq!(arguments, ["https://github.com/c-bibek/chaulagain-os"]);
    assert_eq!(token, "token-1");
}

#[test]
fn offers_what_lists_the_type_and_its_parents() {
    let fixture = Fixture::new();
    let event_loop = EventLoop::new().unwrap();
    std::fs::create_dir(fixture.path("applications")).unwrap();
    let write = |name: &str, contents: &str| std::fs::write(fixture.path(&format!("applications/{name}")), contents).unwrap();
    write("editor.desktop", "[Desktop Entry]\nType=Application\nName=Editor\nExec=editor %f\nMimeType=text/plain;\n");
    write("viewer.desktop", "[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer %f\nMimeType=text/x-csrc;\n");
    write("console.desktop", "[Desktop Entry]\nType=Application\nName=Console\nExec=console\nTerminal=true\nMimeType=text/plain;\n");
    let registry = registry(&fixture, &event_loop);
    let path = |name: &str| fixture.path(&format!("applications/{name}"));
    let lists: [String; 0] = [];
    if !std::path::Path::new("/usr/share/mime/types").exists() {
        eprintln!("skipped: shared-mime-info is not installed");
        return;
    }
    // Its own first; the parent's only when nothing lists the type.
    assert_eq!(applications(&registry, "text/x-csrc", &lists), [path("viewer.desktop")]);
    assert_eq!(applications(&registry, "text/x-chdr", &lists), [path("viewer.desktop")]);
    assert_eq!(applications(&registry, "text/x-readme", &lists), [path("editor.desktop")]);
    assert_eq!(default_application(&registry, &lists, "text/x-csrc"), path("viewer.desktop"));
    // A list's choice wins; one it removes is left out.
    let list = fixture.path("mimeapps.list");
    std::fs::write(&list, "[Default Applications]\ntext/x-csrc=editor.desktop;\n[Removed Associations]\ntext/x-csrc=viewer.desktop;\n")
        .unwrap();
    let lists = [list];
    assert_eq!(chosen_application(&registry, &lists, "text/x-csrc"), path("editor.desktop"));
    assert_eq!(applications(&registry, "text/x-csrc", &lists), [path("editor.desktop")]);
}

// launchApplication as the runtime serves it (danphe-core's appruntime):
// appId s, arguments as, activationToken s, and the pid u back.
#[test]
fn launch_application_types_are_the_runtimes() {
    use zbus::zvariant::Type;
    assert_eq!(<(&str, &[String], &str)>::SIGNATURE.to_string(), "(sass)");
    assert_eq!(u32::SIGNATURE.to_string(), "u");
}
