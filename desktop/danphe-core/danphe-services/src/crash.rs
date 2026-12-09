// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Crash windows: one shows when an application the runtime started, or a
//! process the session restarts, dumps core. One window per application or
//! process; a repeat crash updates the open one.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::desktop_entry::DesktopEntry;
use danphe_base::i18n::{format, tr};
use danphe_ui::cell_layout::{CellLayout, CellLayoutCore, Flow};
use danphe_ui::colors::{ColorId, ColorRecipe};
use danphe_ui::event::{MouseButton, NO_MODIFIER, PointerEvent};
use danphe_ui::geometry::{Margins, PointF, SizeF};
use danphe_ui::text_area::{TextArea, WrapMode};
use danphe_ui::theme::Theme;
use danphe_ui::view::{Alignment, Container, LayoutHints, View, ViewCore, new_view};
use danphe_ui::{Application, DialogButton, Label, Painter, ScrollView, ThemeIcon, Window, keys};

use crate::bus::{Bus, Target};
use crate::coredump::Coredump;
use crate::journal::CoredumpJournal;

// Wide enough for the report, whose lines do not wrap.
const WIDTH: f64 = 520.0;
const MARGIN: f64 = 16.0;
// A drag this far from the press moves the window.
const DRAG_DISTANCE: f64 = 10.0;

fn fill_width() -> LayoutHints {
    LayoutHints { fill_width: true, ..LayoutHints::default() }
}

// The window's view: a column, and any empty part of it drags the window,
// as there is no title bar.
pub(crate) struct Content {
    core: ViewCore,
    layout: CellLayoutCore,
    pressed: Cell<bool>,
    press_position: Cell<PointF>,
}

impl Content {
    pub(crate) fn new() -> Rc<Content> {
        new_view(|core| Content {
            core,
            layout: CellLayoutCore::new(Flow::Column, 1),
            pressed: Cell::new(false),
            press_position: Cell::new(PointF::default()),
        })
    }

    pub(crate) fn set_padding(&self, padding: Margins) {
        self.layout.set_padding(&self.core, padding);
    }

    pub(crate) fn set_spacing(&self, spacing: f64) {
        self.layout.set_spacing(&self.core, spacing);
    }
}

impl View for Content {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.layout.size_hint(&self.core)
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.layout.height_for_width(&self.core, width)
    }

    fn layout(&self) {
        self.layout.layout(&self.core);
    }

    fn as_cell_layout(&self) -> Option<&CellLayoutCore> {
        Some(&self.layout)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(event.button == MouseButton::Left);
        self.press_position.set(event.position);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        let Some(window) = self.core.window() else { return };
        if !self.pressed.get() {
            return;
        }
        let from = self.press_position.get();
        if (event.position.x - from.x).abs() > DRAG_DISTANCE || (event.position.y - from.y).abs() > DRAG_DISTANCE {
            self.pressed.set(false);
            window.start_move();
        }
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        self.pressed.set(false);
    }
}

// The rounded plate behind the report.
struct ReportFrame {
    core: ViewCore,
    content: Rc<dyn View>,
}

impl View for ReportFrame {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.content.core().set_geometry(self.core.local_rect());
    }

    fn paint(&self, painter: &mut Painter) {
        let (radius, color) = Theme::with(|theme| (theme.small_radius, theme.alternate_background));
        painter.draw_smooth_rectangle(self.core.local_rect(), radius, color, 0.0, danphe_ui::Color::TRANSPARENT);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Application,
    SessionProcess,
}

/// One open crash window. An application's offers to reopen it; the session
/// restarts its own processes by itself. The name is asked again when the
/// session language changes.
pub struct CrashDialog {
    this: Weak<CrashDialog>,
    kind: Kind,
    id: String,
    name_lookup: Box<dyn Fn() -> String>,
    name: RefCell<String>,
    icon: String,
    fixed_font: String,
    dump: RefCell<Option<Coredump>>,
    finished: Cell<bool>,
    reopening: Cell<bool>,
    window: RefCell<Option<Window>>,
    text: RefCell<Option<Rc<Label>>>,
    report_frame: RefCell<Option<Rc<dyn View>>>,
    report: RefCell<Option<Rc<TextArea>>>,
    language_changed: RefCell<Option<Subscription>>,
    on_finished: RefCell<Option<Rc<dyn Fn()>>>,
}

impl CrashDialog {
    pub fn new(kind: Kind, id: &str, name: impl Fn() -> String + 'static, icon: &str, fixed_font: &str) -> Rc<CrashDialog> {
        let first = name();
        Rc::new_cyclic(|this| CrashDialog {
            this: this.clone(),
            kind,
            id: id.to_owned(),
            name_lookup: Box::new(name),
            name: RefCell::new(first),
            icon: icon.to_owned(),
            fixed_font: fixed_font.to_owned(),
            dump: RefCell::new(None),
            finished: Cell::new(false),
            reopening: Cell::new(false),
            window: RefCell::new(None),
            text: RefCell::new(None),
            report_frame: RefCell::new(None),
            report: RefCell::new(None),
            language_changed: RefCell::new(None),
            on_finished: RefCell::new(None),
        })
    }

    /// Reopen, Close, OK, Escape or the compositor closed it.
    pub fn set_on_finished(&self, handler: impl Fn() + 'static) {
        *self.on_finished.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn session_process(&self) -> bool {
        self.kind == Kind::SessionProcess
    }

    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    pub fn reason(&self) -> String {
        self.dump.borrow().as_ref().map(Coredump::signal_description).unwrap_or_default()
    }

    pub fn report(&self) -> String {
        match &*self.dump.borrow() {
            Some(dump) if !dump.threads.is_empty() => dump.report(&self.name.borrow()),
            _ => String::new(),
        }
    }

    /// The report as the window shows it.
    pub fn shown_report(&self) -> Option<Rc<TextArea>> {
        self.report.borrow().clone()
    }

    pub fn window(&self) -> Option<Window> {
        self.window.borrow().clone()
    }

    pub fn set_dump(&self, dump: &Coredump) {
        *self.dump.borrow_mut() = Some(dump.clone());
        self.update();
    }

    pub fn show(&self) {
        let window = Window::new();
        window.set_skip_taskbar(true);
        window.set_always_on_top(true);
        // Text lays out unhinted at every scale, so lines wrap where they
        // always did.
        window.set_hinted_text_layout(false);
        window.set_background_color(Some(ColorRecipe::Same(ColorId::SECOND_BACKGROUND)));
        let weak = self.this.clone();
        window.set_on_close_requested(move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let weak = self.this.clone();
        window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let weak = self.this.clone();
        window.add_shortcut(NO_MODIFIER, keys::RETURN, move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.accept();
            }
        });
        *self.window.borrow_mut() = Some(window.clone());
        self.build_content();
        window.resize(SizeF::new(WIDTH, 0.0));
        window.set_fits_content_height(true);
        window.show();
        window.activate();

        if let Some(application) = Application::instance() {
            let weak = self.this.clone();
            *self.language_changed.borrow_mut() = Some(application.language_changed().connect(move |_| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.retranslate();
                }
            }));
        }
    }

    /// The views are made again, in the language now in use.
    pub fn retranslate(&self) {
        if self.finished.get() {
            return;
        }
        *self.name.borrow_mut() = (self.name_lookup)();
        self.build_content();
        if let Some(window) = self.window() {
            window.set_fits_content_height(true);
        }
    }

    fn build_content(&self) {
        let Some(window) = self.window() else { return };
        let can_reopen = !self.session_process();
        let title = format(&tr("“{name}” quit unexpectedly"), &[("name", &self.name.borrow())]);
        window.set_title(&title);

        let content = Content::new();
        content.set_padding(Margins::all(MARGIN));
        content.set_spacing(12.0);

        let header = CellLayout::row();
        header.set_spacing(14.0);
        header.core().set_layout_hints(fill_width());
        let icon = ThemeIcon::new(&self.icon, 48.0);
        icon.core().set_layout_hints(LayoutHints {
            preferred_width: 48.0,
            preferred_height: 48.0,
            vertical_alignment: Alignment::Start,
            ..LayoutHints::default()
        });
        header.core().add_child(icon);
        let texts = CellLayout::column();
        texts.set_spacing(4.0);
        // At the top whether the text is shorter than the icon or not.
        texts.core().set_layout_hints(LayoutHints {
            fill_width: true,
            vertical_alignment: Alignment::Start,
            ..LayoutHints::default()
        });
        let title_label = Label::new(&title);
        title_label.core().set_layout_hints(fill_width());
        title_label.set_wrap(true);
        title_label.set_font_size(14.0);
        title_label.set_weight(600);
        texts.core().add_child(title_label);
        let text = Label::new("");
        text.core().set_layout_hints(fill_width());
        text.set_wrap(true);
        text.set_font_size(12.0);
        text.set_color(Some(ColorRecipe::Same(ColorId::DISABLED_TEXT)));
        texts.core().add_child(text.clone());
        header.core().add_child(texts);
        content.core().add_child(header);

        let scroll = ScrollView::new();
        scroll.set_scroll_directions(true, true);
        scroll.set_corner_radius(Theme::with(|theme| theme.small_radius));
        let report = TextArea::new("");
        report.set_read_only(true);
        report.set_wrap_mode(WrapMode::NoWrap);
        report.set_frame_visible(false);
        report.set_padding(Margins::all(8.0));
        report.set_font(&self.fixed_font, 11.0, 400);
        report.core().set_layout_hints(fill_width());
        scroll.set_content(report.clone());
        let frame: Rc<dyn View> = new_view(|core| ReportFrame { core, content: scroll.clone() });
        frame.core().add_child(scroll);
        frame.core().set_layout_hints(LayoutHints { fill_width: true, preferred_height: 220.0, ..LayoutHints::default() });
        content.core().add_child(frame.clone());

        let buttons = CellLayout::row();
        buttons.set_spacing(8.0);
        buttons.core().set_layout_hints(fill_width());
        let spacer = Container::new();
        spacer.core().set_layout_hints(fill_width());
        buttons.core().add_child(spacer);
        let close = DialogButton::new(&tr("Close"), false);
        close.core().set_visible(can_reopen);
        let weak = self.this.clone();
        close.set_on_clicked(move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        buttons.core().add_child(close);
        let accept = DialogButton::new(&if can_reopen { tr("Reopen") } else { tr("OK") }, true);
        let weak = self.this.clone();
        accept.set_on_clicked(move || {
            if let Some(dialog) = weak.upgrade() {
                dialog.accept();
            }
        });
        buttons.core().add_child(accept.clone());
        content.core().add_child(buttons);

        *self.text.borrow_mut() = Some(text);
        *self.report.borrow_mut() = Some(report);
        *self.report_frame.borrow_mut() = Some(frame);
        window.set_content_view(content);
        self.update();
        accept.core().set_focus(danphe_ui::event::FocusReason::Other);
    }

    fn update(&self) {
        let (Some(label), Some(report), Some(frame)) =
            (self.text.borrow().clone(), self.report.borrow().clone(), self.report_frame.borrow().clone())
        else {
            return;
        };
        let reason = self.reason();
        let mut text = if reason.is_empty() { String::new() } else { format(&tr("Reason: {reason}"), &[("reason", &reason)]) };
        if self.session_process() {
            let state = tr("It is restarted automatically.");
            text = if text.is_empty() { state } else { format!("{state}\n{text}") };
        }
        label.set_text(&text);
        label.core().set_visible(!text.is_empty());
        let details = self.report();
        if report.text() != details {
            report.set_text(&details);
        }
        frame.core().set_visible(!details.is_empty());
    }

    fn accept(&self) {
        if self.session_process() {
            self.close();
        } else {
            self.reopen();
        }
    }

    pub fn reopen(&self) {
        if self.kind != Kind::Application || self.finished.get() {
            self.close();
            return;
        }
        if self.reopening.replace(true) {
            return;
        }
        // A single-instance application hands the token to its running
        // instance, which can then be activated on another desk. The window
        // may be closed and gone before the token comes.
        let Some(window) = self.window() else { return };
        let id = self.id.clone();
        let weak = self.this.clone();
        window.request_activation_token(move |token| {
            if let Some(bus) = Bus::session() {
                let runtime = Target::new("org.danphe.AppRuntime", "/AppRuntime", "org.danphe.AppRuntime");
                bus.send(&runtime, "launchApplication", &(id.as_str(), Vec::<String>::new(), token.as_str()));
            }
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
    }

    pub fn close(&self) {
        if self.finished.replace(true) {
            return;
        }
        if let Some(window) = self.window() {
            window.hide();
        }
        let finished = self.on_finished.borrow().clone();
        if let Some(finished) = finished {
            finished();
        }
    }
}

// What danphe-session starts and restarts; danphe-services cannot report itself.
const SESSION_PROGRAMS: [&str; 3] = ["danphe-appruntime", "danphe-filemanager", "danphe-polkit-agent"];

fn lookup_entry(id: &str) -> Option<DesktopEntry> {
    // A bundle's id is its path.
    if !danphe_base::application_bundle::bundle_path(id).is_empty() {
        return danphe_base::application_bundle::read(id, &DesktopEntry::default());
    }
    let language = danphe_base::language::display_language();
    for directory in danphe_base::application_registry::desktop_paths() {
        let path = format!("{directory}/{id}.desktop");
        if let Ok(contents) = std::fs::read(&path) {
            return DesktopEntry::parse(id, &path, &String::from_utf8_lossy(&contents), &language);
        }
    }
    None
}

fn name_of(id: &str) -> String {
    if let Some(entry) = lookup_entry(id) {
        return if entry.name.is_empty() { id.to_owned() } else { entry.name };
    }
    if id == "danphe-appruntime" { tr("Application Runtime") } else { id.to_owned() }
}

// A helper process of the application may crash while its windows live on.
fn application_ended(dump: &Coredump) -> bool {
    if dump.pid == dump.application_pid() {
        return true;
    }
    match std::fs::read(format!("/sys/fs/cgroup{}/cgroup.procs", dump.cgroup)) {
        Ok(procs) => String::from_utf8_lossy(&procs).trim().is_empty(),
        Err(_) => true,
    }
}

pub struct CrashManager {
    this: Weak<CrashManager>,
    fixed_font: Box<dyn Fn() -> String>,
    journal: RefCell<Option<Rc<CoredumpJournal>>>,
    dialogs: RefCell<BTreeMap<String, Rc<CrashDialog>>>,
}

impl CrashManager {
    pub fn new(fixed_font: impl Fn() -> String + 'static) -> Rc<CrashManager> {
        let manager = Rc::new_cyclic(|this| CrashManager {
            this: this.clone(),
            fixed_font: Box::new(fixed_font),
            journal: RefCell::new(None),
            dialogs: RefCell::new(BTreeMap::new()),
        });
        let weak = manager.this.clone();
        *manager.journal.borrow_mut() = Some(CoredumpJournal::new(move |dump| {
            if let Some(manager) = weak.upgrade() {
                manager.on_coredump(dump);
            }
        }));
        manager
    }

    pub fn on_coredump(&self, dump: &Coredump) {
        let app_id = dump.application_id();
        if !app_id.is_empty() {
            if !application_ended(dump) {
                return;
            }
            self.dialog_for(&format!("app:{app_id}"), true, &app_id).set_dump(dump);
            return;
        }
        // Outside an application scope, only what the session restarts gets
        // a window.
        let program = std::path::Path::new(&dump.executable)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !SESSION_PROGRAMS.contains(&program.as_str()) {
            return;
        }
        self.dialog_for(&format!("process:{program}"), false, &program).set_dump(dump);
    }

    fn dialog_for(&self, key: &str, application: bool, id: &str) -> Rc<CrashDialog> {
        if let Some(dialog) = self.dialogs.borrow().get(key) {
            return dialog.clone();
        }
        let icon = lookup_entry(id).map(|entry| entry.icon).filter(|icon| !icon.is_empty());
        let icon = icon.unwrap_or_else(|| "application-x-executable".into());
        let kind = if application { Kind::Application } else { Kind::SessionProcess };
        let named = id.to_owned();
        let dialog = CrashDialog::new(kind, id, move || name_of(&named), &icon, &(self.fixed_font)());
        let weak = self.this.clone();
        let finished_key = key.to_owned();
        dialog.set_on_finished(move || {
            let Some(manager) = weak.upgrade() else { return };
            // A crash from now on gets a new window; this one goes once the
            // event that finished it is over.
            let finished = manager.dialogs.borrow_mut().remove(&finished_key);
            danphe_base::event_loop::post(move || drop(finished));
        });
        self.dialogs.borrow_mut().insert(key.to_owned(), dialog.clone());
        dialog.show();
        dialog
    }
}
