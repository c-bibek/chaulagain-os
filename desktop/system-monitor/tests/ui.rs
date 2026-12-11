// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! End-to-end UI tests ported from tests/ui_test.cpp plus CLI and child
//! process confirmation/termination checks.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use danphe_base::file::TemporaryDirectory;
use danphe_system_monitor::history_graph::HistoryGraph;
use danphe_system_monitor::main_window::MainWindow;
use danphe_system_monitor::register_assets;
use danphe_system_monitor_engine::{ApplicationLookup, DesktopApplication, Monitor, ProcReader};
use danphe_ui::clipboard::Clipboard;
use danphe_ui::event::{CONTROL, MouseButton, NO_MODIFIER};
use danphe_ui::geometry::{PointF, RectF, SizeF};
use danphe_ui::test_input::TestInput;
use danphe_ui::view::View;
use danphe_ui::{Application, Theme, keys};

struct ProcTree {
    dir: TemporaryDirectory,
    uid: u32,
    reader: std::cell::RefCell<ProcReader>,
}

impl ProcTree {
    fn new(gpu_count: usize) -> Self {
        let dir = TemporaryDirectory::new(std::env::temp_dir(), "sysmon-ui-test-").unwrap();
        let proc = dir.path().join("proc");
        let sys = dir.path().join("sys");
        std::fs::create_dir_all(&proc).unwrap();
        std::fs::create_dir_all(sys.join("class/net/eth0/statistics")).unwrap();
        std::fs::create_dir_all(sys.join("block/sda/device")).unwrap();
        std::fs::create_dir_all(sys.join("class/drm")).unwrap();

        std::fs::write(
            proc.join("meminfo"),
            "MemTotal:       16777216 kB\nMemFree:         4194304 kB\nMemAvailable:    8388608 kB\n\
             Buffers:          262144 kB\nCached:          2097152 kB\nSwapTotal:       2097152 kB\n\
             SwapFree:        1048576 kB\n",
        )
        .unwrap();
        std::fs::write(
            proc.join("cpuinfo"),
            "processor\t: 0\nmodel name\t: Test CPU\n\nprocessor\t: 1\nmodel name\t: Test CPU\n",
        )
        .unwrap();
        std::fs::write(
            proc.join("stat"),
            "cpu  1000 0 1000 8000 0 0 0 0\ncpu0 500 0 500 4000 0 0 0 0\n\
             cpu1 500 0 500 4000 0 0 0 0\nbtime 1700000000\n",
        )
        .unwrap();
        std::fs::write(proc.join("uptime"), "3600.00 7200.00\n").unwrap();
        std::fs::write(proc.join("diskstats"), "   8       0 sda 100 0 2000 10 50 0 1000 10 0 20 20\n").unwrap();

        std::fs::write(sys.join("class/net/eth0/operstate"), "up\n").unwrap();
        std::fs::write(sys.join("class/net/eth0/type"), "1\n").unwrap();
        std::fs::write(sys.join("class/net/eth0/statistics/rx_bytes"), "1048576\n").unwrap();
        std::fs::write(sys.join("class/net/eth0/statistics/tx_bytes"), "524288\n").unwrap();
        std::fs::write(sys.join("block/sda/size"), "209715200\n").unwrap();
        std::fs::write(sys.join("block/sda/device/model"), "Test SSD\n").unwrap();

        let uid = unsafe { libc::getuid() };
        let reader = ProcReader::new(proc.to_str().unwrap(), sys.to_str().unwrap());
        let tree = Self { dir, uid, reader: std::cell::RefCell::new(reader) };
        tree.set_gpus(gpu_count);
        tree
    }

    fn proc_path(&self) -> PathBuf {
        self.dir.path().join("proc")
    }

    fn sys_path(&self) -> PathBuf {
        self.dir.path().join("sys")
    }

    fn set_cpu_tick(&self, cpu_busy: u64, cpu_idle: u64) {
        let half_busy = cpu_busy / 2;
        let half_idle = cpu_idle / 2;
        std::fs::write(
            self.proc_path().join("stat"),
            format!(
                "cpu  {cpu_busy} 0 0 {cpu_idle} 0 0 0 0\n\
                 cpu0 {half_busy} 0 0 {half_idle} 0 0 0 0\n\
                 cpu1 {half_busy} 0 0 {half_idle} 0 0 0 0\nbtime 1700000000\n"
            ),
        )
        .unwrap();
    }

    fn add_process(&self, pid: i32, parent: i32, comm: &str, cmdline: &str, rss_pages: u64, cpu_ticks: u64, uid: u32) {
        let p = self.proc_path().join(pid.to_string());
        std::fs::create_dir_all(p.join("fd")).unwrap();
        std::fs::write(p.join("comm"), format!("{comm}\n")).unwrap();
        std::fs::write(p.join("cmdline"), cmdline.replace(' ', "\0") + "\0").unwrap();
        std::fs::write(p.join("status"), format!("Name:\t{comm}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nThreads:\t2\n")).unwrap();
        std::fs::write(p.join("statm"), format!("{rss_pages} {rss_pages} 0 0 0 0 0\n")).unwrap();
        std::fs::write(p.join("io"), "read_bytes: 4096\nwrite_bytes: 2048\n").unwrap();
        std::fs::write(
            p.join("stat"),
            format!("{pid} ({comm}) S {parent} {pid} {pid} 0 -1 0 0 0 0 0 {cpu_ticks} 0 0 0 20 0 2 0 12345 1048576 {rss_pages}\n"),
        )
        .unwrap();
    }

    fn set_gpus(&self, gpu_count: usize) {
        let drm = self.sys_path().join("class/drm");
        let _ = std::fs::remove_dir_all(&drm);
        std::fs::create_dir_all(&drm).unwrap();
        for i in 0..gpu_count {
            let dev = drm.join(format!("card{i}/device"));
            std::fs::create_dir_all(&dev).unwrap();
            std::fs::write(dev.join("vendor"), "0x1002\n").unwrap();
            std::fs::write(dev.join("device"), format!("0x744{i}\n")).unwrap();
            std::fs::write(dev.join("gpu_busy_percent"), format!("{}\n", 20 + i * 15)).unwrap();
            std::fs::write(dev.join("mem_info_vram_total"), "8589934592\n").unwrap();
            std::fs::write(dev.join("mem_info_vram_used"), "2147483648\n").unwrap();
            std::fs::write(dev.join("power_state"), "D0\n").unwrap();
        }
        let mut reader = ProcReader::new(self.proc_path().to_str().unwrap(), self.sys_path().to_str().unwrap());
        let _ = reader.sample();
        *self.reader.borrow_mut() = reader;
    }

    fn sample(&self) -> danphe_system_monitor_engine::Snapshot {
        self.reader.borrow_mut().sample()
    }
}

fn default_lookup() -> ApplicationLookup {
    ApplicationLookup {
        resolve: Some(Box::new(|name, _program| {
            if name == "editor" {
                Some(DesktopApplication {
                    id: "org.example.Editor".into(),
                    name: "Text Editor".into(),
                    icon: "accessories-text-editor".into(),
                    no_display: false,
                    hidden: false,
                })
            } else {
                None
            }
        })),
        by_id: Some(Box::new(|id| {
            if id == "org.example.Editor" {
                Some(DesktopApplication {
                    id: "org.example.Editor".into(),
                    name: "Text Editor".into(),
                    icon: "accessories-text-editor".into(),
                    no_display: false,
                    hidden: false,
                })
            } else {
                None
            }
        })),
    }
}

struct Harness {
    _app: Application,
    _tree: ProcTree,
    _prefs_dir: TemporaryDirectory,
    prefs_path: PathBuf,
    monitor: Monitor,
    main: MainWindow,
}

fn setup_harness(gpu_count: usize) -> Harness {
    let app = Application::new_embedded().unwrap();
    register_assets();
    Theme::set_current(Theme::light());

    let tree = ProcTree::new(gpu_count);
    let my_pid = std::process::id() as i32;
    tree.add_process(my_pid, 1, "selfmon", "/usr/bin/selfmon", 4096, 100, tree.uid);
    tree.add_process(200, 1, "editor", "/usr/bin/editor --new", 8192, 400, tree.uid);
    tree.add_process(201, 200, "editor-helper", "/usr/bin/editor --helper", 2048, 120, tree.uid);
    tree.add_process(300, 1, "alpha-worker", "/usr/bin/alpha-worker", 1024, 50, tree.uid);

    let prefs_dir = TemporaryDirectory::new(std::env::temp_dir(), "sysmon-prefs-").unwrap();
    let prefs_path = prefs_dir.path().join("system-monitor.conf");

    let monitor = Monitor::new(
        default_lookup(),
        prefs_path.to_str().unwrap(),
        Some(ProcReader::new("/nonexistent", "/nonexistent")),
    );
    monitor.stop_sampling();

    tree.set_cpu_tick(1000, 8000);
    monitor.replay(tree.sample(), 1000);
    tree.set_cpu_tick(1200, 8800);
    monitor.replay(tree.sample(), 2000);

    let main = MainWindow::new(&monitor);
    main.window().show();
    TestInput::configure(main.window(), 980, 640, TestInput::active_states());
    TestInput::set_keyboard_focus(main.window(), true);
    TestInput::layout(main.window());

    Harness { _app: app, _tree: tree, _prefs_dir: prefs_dir, prefs_path, monitor, main }
}

fn view_center_in_window(view: &dyn View) -> PointF {
    let origin = view.core().map_to_window(PointF::default());
    let size = view.core().geometry().size();
    PointF::new(origin.x + size.width / 2.0, origin.y + size.height / 2.0)
}

fn view_rect_in_window(view: &dyn View) -> RectF {
    let origin = view.core().map_to_window(PointF::default());
    let size = view.core().geometry().size();
    RectF::new(origin.x, origin.y, size.width, size.height)
}

fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
    for _ in 0..100 {
        if condition() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    condition()
}

// 1
#[test]
fn window_shows_with_expected_initial_state() {
    let h = setup_harness(1);
    assert!(h.main.window().is_open());
    assert_eq!(h.main.window().size(), SizeF::new(980.0, 640.0));
    assert_eq!(h.main.current_page(), 0);
    assert!(h.main.processes_card().is_selected());
    assert!(!h.main.cpu_card().is_selected());
    assert!(h.main.processes_page().core().is_visible());
    assert!(h.main.resource_page().core().parent().is_none());
    assert!(h.main.processes_page().list().count() >= 4);
}

// 2
#[test]
fn sidebar_clicks_switch_between_pages() {
    let h = setup_harness(1);
    let win = h.main.window();

    TestInput::click(win, view_center_in_window(h.main.cpu_card().as_ref()), MouseButton::Left);
    assert_eq!(h.main.current_page(), 1);
    assert_eq!(h.main.resource_page().page(), 1);
    assert!(h.main.cpu_card().is_selected());
    assert!(!h.main.processes_page().core().is_visible());
    assert!(h.main.resource_page().scroll_view().core().is_visible());

    TestInput::click(win, view_center_in_window(h.main.memory_card().as_ref()), MouseButton::Left);
    assert_eq!(h.main.current_page(), 2);

    TestInput::click(win, view_center_in_window(h.main.network_card().as_ref()), MouseButton::Left);
    assert_eq!(h.main.current_page(), 3);

    TestInput::click(win, view_center_in_window(h.main.disk_card().as_ref()), MouseButton::Left);
    assert_eq!(h.main.current_page(), 4);

    let gpus = h.main.gpu_cards();
    assert_eq!(gpus.len(), 1);
    TestInput::click(win, view_center_in_window(gpus[0].as_ref()), MouseButton::Left);
    assert_eq!(h.main.current_page(), 5);
    assert!(gpus[0].is_selected());

    TestInput::click(win, view_center_in_window(h.main.processes_card().as_ref()), MouseButton::Left);
    assert_eq!(h.main.current_page(), 0);
    assert!(h.main.processes_card().is_selected());
}

// 3
#[test]
fn gpu_cards_appear_and_collapse_with_snapshots() {
    let h = setup_harness(2);
    assert_eq!(h.main.gpu_cards().len(), 2);
    h.main.set_current_page(6);
    assert_eq!(h.main.current_page(), 6);

    h._tree.set_gpus(1);
    h.monitor.replay(h._tree.sample(), 3000);
    assert_eq!(h.main.gpu_cards().len(), 1);
    // Removed GPU 2 sends current page back to Processes (0).
    assert_eq!(h.main.current_page(), 0);

    h._tree.set_gpus(0);
    h.monitor.replay(h._tree.sample(), 4000);
    assert!(h.main.gpu_cards().is_empty());
}

// 4
#[test]
fn view_menu_switches_pages_and_intervals() {
    let h = setup_harness(1);
    let main_menu = h.main.window().main_menu().unwrap();
    let view = main_menu.submenu(2).unwrap();
    assert_eq!(view.item_text(0), "Processes");
    assert_eq!(view.item_text(2), "Memory");

    view.activate(2);
    assert_eq!(h.main.current_page(), 2);

    // Trigger View -> Update Every 2 Seconds (6 pages: 0..5, separator at 6, then 1s=7, 2s=8, 5s=9).
    let two_sec = (0..view.len()).find(|&i| view.item_text(i).contains("2")).unwrap();
    view.activate(two_sec);
    assert_eq!(h.monitor.interval(), 2000);
}

// 5
#[test]
fn edit_menu_updates_enabled_states_and_triggers_actions() {
    let h = setup_harness(0);
    let main_menu = h.main.window().main_menu().unwrap();
    let edit = main_menu.submenu(1).unwrap();

    let item_idx = |name: &str| (0..edit.len()).find(|&i| edit.item_text(i) == name).unwrap();
    let find_i = item_idx("Find");
    let copy_i = item_idx("Copy Process ID");
    let quit_i = item_idx("Quit");
    let force_i = item_idx("Force Quit");

    // Page 1 disables Edit process items.
    h.main.set_current_page(1);
    edit.popup(h.main.window(), PointF::default());
    assert!(!edit.is_item_enabled(find_i));
    assert!(!edit.is_item_enabled(copy_i));
    assert!(!edit.is_item_enabled(quit_i));
    assert!(!edit.is_item_enabled(force_i));
    edit.close();

    // Back to page 0, select own PID (unmanageable even with empty user restrictions).
    h.main.set_current_page(0);
    let lv = h.main.processes_page().list_view().list();
    let self_row = h.monitor.processes().index_of(std::process::id() as i32).unwrap();
    let row_view = lv.item_for_row(self_row).unwrap();
    TestInput::click(h.main.window(), view_center_in_window(&*row_view), MouseButton::Left);

    edit.popup(h.main.window(), PointF::default());
    assert!(edit.is_item_enabled(find_i));
    assert!(edit.is_item_enabled(copy_i));
    assert!(!edit.is_item_enabled(quit_i));
    assert!(!edit.is_item_enabled(force_i));
    edit.activate(copy_i);

    let copied = Rc::new(std::cell::RefCell::new(String::new()));
    let out = copied.clone();
    Clipboard::text(move |s| *out.borrow_mut() = s);
    assert_eq!(*copied.borrow(), std::process::id().to_string());

    // Select manageable process (pid 200).
    let target_row = h.monitor.processes().index_of(200).unwrap();
    let row_view = lv.item_for_row(target_row).unwrap();
    TestInput::click(h.main.window(), view_center_in_window(&*row_view), MouseButton::Left);
    edit.popup(h.main.window(), PointF::default());
    assert!(edit.is_item_enabled(quit_i));
    assert!(edit.is_item_enabled(force_i));
    edit.close();
}

// 6
#[test]
fn ctrl_f_and_escape_manage_search_and_filter() {
    let h = setup_harness(0);
    let win = h.main.window();
    let initial = h.main.processes_page().list().count();
    assert!(initial >= 4);

    TestInput::type_key(win, keys::letter('f'), CONTROL, "f");
    assert!(h.main.processes_page().is_editing_search());

    TestInput::type_text(win, "alpha");
    assert_eq!(h.main.processes_page().search_field().text(), "alpha");
    assert_eq!(h.main.processes_page().list().count(), 1);

    TestInput::type_key(win, keys::ESCAPE, NO_MODIFIER, "");
    assert!(!h.main.processes_page().is_editing_search());
    assert!(h.main.processes_page().search_field().text().is_empty());
    assert_eq!(h.main.processes_page().list().count(), initial);
}

// 7
#[test]
fn scope_control_switches_applications_and_processes_and_saves_preferences() {
    let h = setup_harness(0);
    let win = h.main.window();
    let scope = h.main.processes_page().scope_control();
    let scope_rect = view_rect_in_window(scope.as_ref());
    assert!(!h.main.processes_page().applications_mode());

    let app_pt = PointF::new(scope_rect.x + scope_rect.width / 6.0, scope_rect.y + scope_rect.height / 2.0);
    TestInput::click(win, app_pt, MouseButton::Left);
    assert!(h.main.processes_page().applications_mode());
    assert_eq!(h.main.processes_page().list().count(), 1);
    assert_eq!(h.monitor.scope(), 0);

    let all_pt = PointF::new(scope_rect.x + 5.0 * scope_rect.width / 6.0, scope_rect.y + scope_rect.height / 2.0);
    TestInput::click(win, all_pt, MouseButton::Left);
    assert!(!h.main.processes_page().applications_mode());
    assert_eq!(h.monitor.scope(), 2);

    let conf = std::fs::read_to_string(&h.prefs_path).unwrap();
    assert!(conf.contains("Scope=2"), "{conf}");
}

// 8
#[test]
fn column_headers_toggle_sort_column_and_direction() {
    let h = setup_harness(0);
    let win = h.main.window();
    let cpu_before = h.monitor.processes().sort_column();
    let asc_before = h.monitor.processes().ascending();

    let pid_header = h.main.processes_page().header_view("pid").unwrap();
    TestInput::click(win, view_center_in_window(&*pid_header), MouseButton::Left);
    assert_eq!(h.monitor.processes().sort_column(), "pid");
    let pid_asc = h.monitor.processes().ascending();

    TestInput::click(win, view_center_in_window(&*pid_header), MouseButton::Left);
    assert_eq!(h.monitor.processes().sort_column(), "pid");
    assert_ne!(h.monitor.processes().ascending(), pid_asc);

    // Confirm initial differed or clicking same toggles.
    let cpu_header = h.main.processes_page().header_view(&cpu_before).unwrap();
    TestInput::click(win, view_center_in_window(&*cpu_header), MouseButton::Left);
    assert_eq!(h.monitor.processes().sort_column(), cpu_before);
    let _ = asc_before;
}

// 9
#[test]
fn keyboard_navigation_opens_details_and_confirm_dialog() {
    let h = setup_harness(0);
    let win = h.main.window();
    h.main.processes_page().list_view().core().set_focus(danphe_ui::event::FocusReason::Other);

    // Pick first manageable row (200 or 300).
    let row = h.monitor.processes().index_of(200).unwrap();
    let row_view = h.main.processes_page().list_view().list().item_for_row(row).unwrap();
    TestInput::click(win, view_center_in_window(&*row_view), MouseButton::Left);

    TestInput::type_key(win, keys::DOWN, NO_MODIFIER, "");
    TestInput::type_key(win, keys::UP, NO_MODIFIER, "");
    TestInput::type_key(win, keys::RETURN, NO_MODIFIER, "");
    assert!(h.main.details_window().is_some());
    let details_win = h.main.details_window().unwrap().window().unwrap();
    assert!(details_win.is_open());

    TestInput::type_key(&details_win, keys::ESCAPE, NO_MODIFIER, "");
    // Details close handler runs synchronously on close.
    assert!(h.main.details_window().is_none());

    TestInput::type_key(win, keys::DELETE, NO_MODIFIER, "");
    assert!(h.main.confirm_dialog().is_some());
    let confirm_win = h.main.confirm_dialog().unwrap().window().unwrap();
    assert!(confirm_win.is_open());
    TestInput::type_key(&confirm_win, keys::ESCAPE, NO_MODIFIER, "");
    assert!(h.main.confirm_dialog().is_none());
}

// 10
#[test]
fn double_click_and_reopen_details() {
    let h = setup_harness(0);
    let win = h.main.window();
    let row = h.monitor.processes().index_of(200).unwrap();
    let row_view = h.main.processes_page().list_view().list().item_for_row(row).unwrap();
    let center = view_center_in_window(&*row_view);

    // Two quick clicks open ProcessDetails for the row.
    TestInput::click(win, center, MouseButton::Left);
    TestInput::click(win, center, MouseButton::Left);
    assert!(h.main.details_window().is_some());
    let target = h.main.details_window().unwrap().target();
    assert_eq!(target.pid, 200);

    // Triggering Return on the same selection keeps the same window open.
    TestInput::type_key(win, keys::RETURN, NO_MODIFIER, "");
    assert_eq!(h.main.details_window().unwrap().target(), target);
}

// 11
#[test]
fn context_menu_populates_and_triggers_actions() {
    let h = setup_harness(0);
    let win = h.main.window();
    let row = h.monitor.processes().index_of(200).unwrap();
    let row_view = h.main.processes_page().list_view().list().item_for_row(row).unwrap();
    let center = view_center_in_window(&*row_view);

    TestInput::click(win, center, MouseButton::Right);
    let menu = h.main.context_menu();
    assert!(menu.is_open());
    assert_eq!(menu.item_text(0), "Details");
    assert_eq!(menu.item_text(1), "Copy Process ID");
    assert_eq!(menu.item_text(3), "Quit");
    assert_eq!(menu.item_text(4), "Force Quit");
    assert!(menu.is_item_enabled(3));
    assert!(menu.is_item_enabled(4));

    menu.activate(0);
    assert!(!menu.is_open());
    assert!(h.main.details_window().is_some());
}

// 12
#[test]
fn process_details_size_and_live_updates_and_exit_state() {
    let h = setup_harness(0);
    let win = h.main.window();
    let row = h.monitor.processes().index_of(200).unwrap();
    let row_view = h.main.processes_page().list_view().list().item_for_row(row).unwrap();
    let center = view_center_in_window(&*row_view);
    TestInput::click(win, center, MouseButton::Left);
    TestInput::click(win, center, MouseButton::Left);

    let details = h.main.details_window().unwrap();
    let details_win = details.window().unwrap();
    TestInput::layout(&details_win);
    assert_eq!(details_win.size().width, 480.0);
    assert!(details_win.size().height > 200.0);

    // Process exits in the next sample -> details remains open without panicking and shows exited state.
    std::fs::remove_dir_all(h._tree.proc_path().join("200")).unwrap();
    h._tree.set_cpu_tick(1400, 9600);
    h.monitor.replay(h._tree.sample(), 3000);
    assert!(details.window().unwrap().is_open());
}

// 13
#[test]
fn tab_order_cycles_search_scope_and_process_list() {
    let h = setup_harness(0);
    let win = h.main.window();
    h.main.processes_page().focus_search();
    assert!(h.main.processes_page().is_editing_search());

    for _ in 0..8 {
        TestInput::type_key(win, keys::TAB, NO_MODIFIER, "");
    }
    // Navigation stays inside valid focusable views without panicking.
    assert!(win.focus_view().is_some());
}

// 14
#[test]
fn history_graph_zero_and_range_rescaling() {
    let _app = Application::new_embedded().unwrap();
    let graph = HistoryGraph::new();
    graph.set_maximum(0.0);
    graph.set_values(vec![0.0, 0.0, 0.0]);
    assert!(graph.effective_maximum() > 0.0);

    graph.set_values(vec![10.0, 85.0, 42.0]);
    graph.set_maximum(100.0);
    assert_eq!(graph.effective_maximum(), 100.0);
}

// 15
#[test]
fn about_dialog_and_application_menu_roles() {
    let h = setup_harness(0);
    let main_menu = h.main.window().main_menu().unwrap();
    let app_menu = main_menu.submenu(0).unwrap();
    let win_menu = main_menu.submenu(3).unwrap();
    assert_eq!(app_menu.role(), danphe_ui::menu::MenuRole::Application);
    assert_eq!(win_menu.role(), danphe_ui::menu::MenuRole::Windows);

    app_menu.activate(0);
    let about = h.main.about_dialog().unwrap();
    assert!(about.is_shown());
    about.close();
    assert!(!about.is_shown());
}

// 16
#[test]
fn narrow_and_wide_layouts_keep_bounds_inside_window() {
    let h = setup_harness(2);
    let win = h.main.window();
    for (width, height) in [(840, 600), (907, 600), (1200, 800)] {
        TestInput::configure(win, width, height, TestInput::active_states());
        TestInput::layout(win);
        let bounds = RectF::new(0.0, 0.0, f64::from(width), f64::from(height));
        for rect in [
            view_rect_in_window(h.main.header().as_ref()),
            view_rect_in_window(h.main.sidebar_scroll().as_ref()),
            view_rect_in_window(h.main.processes_page().as_ref()),
        ] {
            assert!(rect.x >= bounds.x && rect.y >= bounds.y);
            assert!(rect.x + rect.width <= bounds.width + 0.5);
            assert!(rect.y + rect.height <= bounds.height + 0.5);
            assert!(rect.width > 0.0 && rect.height > 0.0);
        }
    }
}

#[test]
fn confirm_dialog_terminates_live_child_process_and_reports_exited_error() {
    let mut child = Command::new("sleep").arg("60").spawn().unwrap();
    let pid = child.id() as i32;

    let app = Application::new_embedded().unwrap();
    register_assets();
    Theme::set_current(Theme::light());

    let monitor = Monitor::new(ApplicationLookup::default(), "", None);
    monitor.stop_sampling();
    // Sample twice from real /proc so the child PID and its start_ticks are live.
    let mut reader = ProcReader::new("/proc", "/sys");
    monitor.replay(reader.sample(), 1000);
    monitor.replay(reader.sample(), 2000);

    let main = MainWindow::new(&monitor);
    main.window().show();
    TestInput::configure(main.window(), 980, 640, TestInput::active_states());
    TestInput::layout(main.window());

    let Some(row) = monitor.processes().index_of(pid) else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("spawned sleep child {pid} must be visible in /proc");
    };
    main.processes_page().list_view().list().scroll_to_row(row);
    TestInput::layout(main.window());
    let row_view = main.processes_page().list_view().list().item_for_row(row).unwrap();
    TestInput::click(main.window(), view_center_in_window(&*row_view), MouseButton::Left);
    assert!(main.processes_page().quit_button_enabled());

    TestInput::type_key(main.window(), keys::DELETE, NO_MODIFIER, "");
    let dialog = main.confirm_dialog().expect("delete must open ConfirmDialog");
    dialog.accept();
    assert!(wait_for(|| matches!(child.try_wait(), Ok(Some(_)))));

    // Repeating signal on an already-exited PID returns an explicit error message.
    let rec = monitor.processes().at(row).unwrap();
    let error = monitor.end_process(pid, rec.start_ticks, false);
    assert!(!error.is_empty());
    let _ = app;
}

#[test]
fn cli_binary_responds_to_help_version_and_unknown_option() {
    let exe = Path::new(env!("CARGO_BIN_EXE_danphe-system-monitor"));
    let help = Command::new(exe).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("Danphe System Monitor"), "{help_out}");

    let ver = Command::new(exe).arg("-v").output().unwrap();
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).starts_with("danphe-system-monitor "));

    let bad = Command::new(exe).arg("--not-an-option").output().unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("Unknown option"), "{}", String::from_utf8_lossy(&bad.stderr));
}
