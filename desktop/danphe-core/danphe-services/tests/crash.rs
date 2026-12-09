// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Core dumps as systemd-coredump writes them, the report made of them,
//! and the crash window, worked without a compositor.

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use danphe_base::EventLoop;
use danphe_services::coredump::{Coredump, Thread, demangle};
use danphe_services::crash::{CrashDialog, Kind};
use danphe_ui::View;
use danphe_ui::test_input::TestInput;

// As systemd-coredump 257 writes MESSAGE.
const LIBRARY_MESSAGE: &str = "Process 2112053 (svgrender) of user 1000 dumped core.\n\
\n\
Module libstdc++.so.6 from deb gcc-14-14.2.0-19.amd64\n\
Stack trace of thread 2112053:\n\
#0  0x00007fe7192a069c n/a (libc.so.6 + 0x9469c)\n\
#1  0x00007fe71924bc42 raise (libc.so.6 + 0x3fc42)\n\
#4  0x00007fe7198dcd32 _ZNK10TextLogger5fatalEPKcz (libtoolkit.so.6 + 0xdcd32)\n\
#10 0x00005650c8d33206 main (/usr/local/bin/svgrender + 0x1206)\n\
#11 0x0000000000000000 n/a (n/a + 0x0)\n\
\n\
Stack trace of thread 2112056:\n\
#0  0x00007fe7192a672e n/a (libc.so.6 + 0x9a72e)\n\
#1  0x00007fe71931c538 n/a (libc.so.6 + 0x110538)\n\
ELF object binary architecture: AMD x86-64";

const PROGRAM_MESSAGE: &str = "Process 4242 (Writer) of user 1000 dumped core.

Stack trace of thread 4242:
#0  0x00000001001f9014 n/a (n/a + 0x0)
#1  0x0000000112b7e904 n/a (n/a + 0x0)
#2  0x00005650dda92691 _ZN4host3runEv (/usr/bin/host + 0x3b691)
#3  0x0000000200000010 n/a (n/a + 0x0)

Stack trace of thread 4243:
#0  0x00007f6eaa69de98 pthread_cond_wait (libc.so.6 + 0x91e98)
#1  0x0000000112b7e4cd n/a (n/a + 0x0)
";

#[test]
fn parses_threads_and_frames() {
    let threads = Coredump::parse_stack_trace(LIBRARY_MESSAGE);
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0].id, "2112053");
    assert_eq!(threads[0].frames.len(), 5);
    assert_eq!(threads[0].frames[0].function, "");
    assert_eq!(threads[0].frames[0].module, "libc.so.6");
    assert_eq!(threads[0].frames[1].function, "raise");
    assert_eq!(threads[0].frames[2].function, "TextLogger::fatal(char const*, ...) const");
    assert_eq!(threads[0].frames[3].module, "/usr/local/bin/svgrender");
    assert_eq!(threads[0].frames[4].module, "");
    assert_eq!(threads[1].frames.len(), 2);
}

#[test]
fn ignores_a_message_without_stack() {
    assert!(Coredump::parse_stack_trace("Process 1 (x) of user 1000 dumped core.").is_empty());
}

#[test]
fn keeps_what_it_cannot_demangle() {
    assert_eq!(demangle("_Zbogus"), "_Zbogus");
    assert_eq!(demangle("main"), "main");
}

#[test]
fn reads_the_application_from_its_scope() {
    let mut dump = Coredump { user_unit: "app-danphe-danphe\\x2dsystem\\x2dmonitor-2127671.scope".into(), ..Coredump::default() };
    assert_eq!(dump.application_id(), "danphe-system-monitor");
    assert_eq!(dump.application_pid(), 2127671);

    dump.user_unit = "app-danphe-org.example.\\xe6\\x96\\x87-12.scope".into();
    assert_eq!(dump.application_id(), "org.example.\u{6587}");

    dump.user_unit = "session-662.scope".into();
    assert_eq!(dump.application_id(), "");
    assert_eq!(dump.application_pid(), 0);
}

#[test]
fn writes_a_report() {
    let dump = Coredump {
        signal: libc::SIGSEGV,
        signal_name: "SIGSEGV".into(),
        executable: "/usr/bin/x".into(),
        threads: Coredump::parse_stack_trace(LIBRARY_MESSAGE),
        ..Coredump::default()
    };
    let report = dump.report("X");
    assert!(report.starts_with("X quit unexpectedly\nExecutable: /usr/bin/x\n"));
    assert!(report.contains("(SIGSEGV)"));
    assert!(report.contains(
        "\nThread 2112053:\n#0 0x00007fe7192a069c ?? (libc.so.6 + 0x9469c)\n#1 0x00007fe71924bc42 raise (libc.so.6 + 0x3fc42)\n"
    ));
}

#[test]
fn writes_the_local_time() {
    let dump = Coredump { time: 1_760_000_000_000, ..Coredump::default() };
    let report = dump.report("X");
    let at = report.find("Time: ").unwrap();
    // 2025-10-09T08:53:20 in UTC; the zone is the machine's, and not written.
    let value = &report[at + 6..report[at..].find('\n').unwrap() + at];
    assert_eq!(value.len(), 19, "{value}");
    assert_eq!(value.as_bytes()[10], b'T');
}

#[test]
fn parses_addresses_and_offsets() {
    let threads = Coredump::parse_stack_trace(PROGRAM_MESSAGE);
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0].frames.len(), 4);
    let unknown = &threads[0].frames[0];
    assert_eq!(unknown.address, 0x1001f9014);
    assert!(unknown.function.is_empty());
    assert!(unknown.module.is_empty());
    let known = &threads[0].frames[2];
    assert_eq!(known.address, 0x5650dda92691);
    assert_eq!(known.function, "host::run()");
    assert_eq!(known.module, "/usr/bin/host");
    assert_eq!(known.offset, 0x3b691);
}

#[test]
fn program_symbols_name_frames_systemd_could_not() {
    let mut dump = Coredump { threads: Coredump::parse_stack_trace(PROGRAM_MESSAGE), ..Coredump::default() };
    dump.add_program_symbols(
        "112b7e904 __RunLoopDoTimer\n5650dda92691 shadowed\nbad line\n",
        "100000000 100400000 /Apps/Writer.app/Contents/Programs/Writer\n\
         112b00000 112c00000 /Library/Foundation.bundle/Versions/A/Foundation\n\
         300000000 200000000 /backwards\n",
    );
    let crashed = &dump.threads[0].frames;
    assert_eq!(crashed[0].module, "Writer");
    assert_eq!(crashed[0].offset, 0x1f9014);
    assert!(crashed[0].function.is_empty());
    assert_eq!(crashed[1].module, "Foundation");
    assert_eq!(crashed[1].offset, 0x7e904);
    assert_eq!(crashed[1].function, "__RunLoopDoTimer");
    assert_eq!(crashed[2].function, "host::run()");
    assert_eq!(crashed[2].module, "/usr/bin/host");
    assert!(crashed[3].module.is_empty());

    // Other threads get their modules, though only the crashed one's symbols.
    let other = &dump.threads[1].frames;
    assert_eq!(other[0].module, "libc.so.6");
    assert_eq!(other[1].module, "Foundation");
    assert_eq!(other[1].offset, 0x7e4cd);
    assert!(other[1].function.is_empty());
}

#[test]
fn the_report_shows_addresses_and_module_offsets() {
    let mut dump =
        Coredump { executable: "/usr/bin/host".into(), threads: Coredump::parse_stack_trace(PROGRAM_MESSAGE), ..Coredump::default() };
    dump.add_program_symbols(
        "112b7e904 __RunLoopDoTimer\n",
        "112b00000 112c00000 /Library/Foundation.bundle/Versions/A/Foundation\n",
    );
    let report = dump.report("Writer");
    assert!(report.contains("#1 0x0000000112b7e904 __RunLoopDoTimer (Foundation + 0x7e904)\n"));
    assert!(report.contains("#3 0x0000000200000010 ??\n"));
}

fn shown(view: &Rc<dyn View>) -> bool {
    let mut current = Some(view.clone());
    while let Some(view) = current {
        if !view.core().is_visible() {
            return false;
        }
        current = view.core().parent();
    }
    true
}

#[test]
fn a_language_change_keeps_the_report_shown() {
    let _event_loop = EventLoop::new().unwrap();
    let lookups = Rc::new(Cell::new(0));
    let counter = lookups.clone();
    let dialog = CrashDialog::new(
        Kind::Application,
        "org.example.Editor",
        move || {
            counter.set(counter.get() + 1);
            "Editor".to_owned()
        },
        "",
        "monospace",
    );
    let finished = Rc::new(Cell::new(false));
    let flag = finished.clone();
    dialog.set_on_finished(move || flag.set(true));
    let dump = Coredump {
        signal: libc::SIGSEGV,
        signal_name: "SIGSEGV".into(),
        executable: "/usr/bin/editor".into(),
        threads: vec![Thread {
            id: "1".into(),
            frames: vec![danphe_services::coredump::Frame { function: "main".into(), module: "/usr/bin/editor".into(), ..Default::default() }],
        }],
        ..Coredump::default()
    };
    dialog.set_dump(&dump);
    dialog.show();
    let window = dialog.window().unwrap();
    TestInput::layout(&window);

    let before = window.content_view().unwrap();
    let report: Rc<dyn View> = dialog.shown_report().unwrap();
    assert!(shown(&report));

    // What the language change does.
    dialog.retranslate();
    TestInput::layout(&window);
    let after = window.content_view().unwrap();
    assert!(!Rc::ptr_eq(&before, &after));
    assert_eq!(lookups.get(), 2);
    let report = dialog.shown_report().unwrap();
    assert!(shown(&(report.clone() as Rc<dyn View>)));
    assert_eq!(report.text(), dump.report("Editor"));
    assert!(!window.is_hidden());
    assert!(!finished.get());
}

fn editor_dump() -> Coredump {
    Coredump {
        signal: libc::SIGSEGV,
        signal_name: "SIGSEGV".into(),
        executable: "/usr/bin/editor".into(),
        threads: vec![Thread {
            id: "1".into(),
            frames: vec![danphe_services::coredump::Frame { function: "main".into(), module: "/usr/bin/editor".into(), ..Default::default() }],
        }],
        ..Coredump::default()
    }
}

#[test]
fn the_report_can_be_selected_and_copied() {
    let _event_loop = EventLoop::new().unwrap();
    let dialog = CrashDialog::new(Kind::Application, "org.example.Editor", || "Editor".to_owned(), "", "monospace");
    dialog.set_dump(&editor_dump());
    dialog.show();
    let window = dialog.window().unwrap();
    TestInput::configure(&window, 0, 0, TestInput::active_states());
    TestInput::set_keyboard_focus(&window, true);
    TestInput::layout(&window);
    let report = dialog.shown_report().unwrap();
    assert!(report.is_read_only());
    // A click in the report takes the focus from Reopen; Control+A and
    // Control+C copy it all, and Return still reopens.
    let inside = report.core().map_to_window(danphe_ui::geometry::PointF::new(20.0, 12.0));
    TestInput::click(&window, inside, danphe_ui::event::MouseButton::Left);
    assert!(report.core().has_focus());
    TestInput::type_key(&window, danphe_ui::keys::letter('a'), danphe_ui::event::CONTROL, "");
    assert_eq!(report.selected_text(), report.text());
    TestInput::type_text(&window, "x");
    assert_eq!(report.text(), editor_dump().report("Editor"));
    let finished = Rc::new(Cell::new(false));
    let flag = finished.clone();
    dialog.set_on_finished(move || flag.set(true));
    TestInput::type_key(&window, danphe_ui::keys::RETURN, danphe_ui::event::NO_MODIFIER, "");
    // Without a compositor the token comes at once, empty, and the window
    // closes once it has.
    assert!(finished.get());
    assert!(window.is_hidden());
}

#[test]
fn the_window_is_as_tall_as_its_content_and_520_wide() {
    let _event_loop = EventLoop::new().unwrap();
    let dialog = CrashDialog::new(Kind::Application, "org.example.Editor", || "Editor".to_owned(), "", "monospace");
    dialog.show();
    let window = dialog.window().unwrap();
    TestInput::layout(&window);
    // Without a report: the header and the buttons, in 16 of padding.
    assert_eq!(window.size().width, 520.0);
    assert!(dialog.shown_report().is_some_and(|report| !shown(&(report as Rc<dyn View>))));
    let short = window.size().height;
    dialog.set_dump(&editor_dump());
    TestInput::layout(&window);
    // The report's plate, 220 high, and the spacing before it.
    assert_eq!(window.size().height, short + 220.0 + 12.0);
}

// The runtime's launchApplication with a token, as
// appruntime/org.danphe.AppRuntime.xml declares it: (sass) -> u.
struct Runtime {
    calls: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.danphe.AppRuntime")]
impl Runtime {
    #[zbus(name = "launchApplication")]
    fn launch_application(&self, app_id: String, arguments: Vec<String>, activation_token: String) -> u32 {
        self.calls.lock().unwrap().push(format!("{app_id}|{}|{activation_token}", arguments.join(",")));
        42
    }
}

#[test]
fn reopen_hands_the_application_and_a_token_to_the_runtime() {
    let _guard = support::serial();
    let directory = tempfile::tempdir().unwrap();
    let Some(bus) = support::TestBus::start(directory.path()) else {
        eprintln!("skipped: no dbus-daemon to run a bus");
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let runtime = bus.connect();
    runtime.object_server().at("/AppRuntime", Runtime { calls: calls.clone() }).unwrap();
    runtime.request_name("org.danphe.AppRuntime").unwrap();
    danphe_services::bus::Bus::set_session(Some(bus.services(&event_loop)));

    let dialog = CrashDialog::new(Kind::Application, "org.example.Editor", || "Editor".to_owned(), "", "monospace");
    dialog.set_dump(&editor_dump());
    dialog.show();
    let window = dialog.window().unwrap();
    TestInput::configure(&window, 0, 0, TestInput::active_states());
    TestInput::type_key(&window, danphe_ui::keys::RETURN, danphe_ui::event::NO_MODIFIER, "");
    // Without a compositor the token is empty, as C++ gave the runtime then.
    assert!(support::wait_for(&event_loop, || !calls.lock().unwrap().is_empty()));
    assert_eq!(*calls.lock().unwrap(), ["org.example.Editor||"]);
    assert!(window.is_hidden());
    danphe_services::bus::Bus::set_session(None);
}
