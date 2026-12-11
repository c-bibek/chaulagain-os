// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Process and application details dialog, kept current while open.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::i18n::{format, tr, tr_noop, trn};
use danphe_base::locale::{DateTime, FormatType, Locale};
use danphe_system_monitor_engine::fileutil::read_file;
use danphe_system_monitor_engine::{Monitor, ProcReader, ProcessList, ProcessRecord};
use danphe_ui::cell_layout::{CellLayout, rounding};
use danphe_ui::geometry::{Margins, RectF};
use danphe_ui::icon::ThemeIcon;
use danphe_ui::text::{Elide, TextAlignment};
use danphe_ui::text_area::{TextArea, WrapMode};
use danphe_ui::view::{LayoutHints, ViewCore, ViewRc, downcast};
use danphe_ui::{DialogWindow, Label, ListView, Painter, SizeF, Theme, View, Window, keys, new_view};
use danphe_ui::event::NO_MODIFIER;

use crate::components::{InfoRow, ListCard, PlateStyle, add_label, fill_width, paint_separator, points};
use crate::processes_page::Selection;

const TOP: f64 = 8.0;
const SPACING: f64 = 12.0;
const INSET: f64 = 16.0;
const ICON: f64 = 40.0;
const ROW_HEIGHT: f64 = 36.0;
const MEMBER_HEADER_HEIGHT: f64 = 28.0;
const VISIBLE_MEMBERS: usize = 7;
const COMMAND_LINES: f64 = 3.0;
const CPU_WIDTH: f64 = 64.0;
const MEMORY_WIDTH: f64 = 80.0;
const PID_WIDTH: f64 = 56.0;

fn dash(available: bool, text: String) -> String {
    if available { text } else { "—".into() }
}

// The full command line as the card's last row: selectable, wrapped at any
// character and scrolled past a few lines.
struct CommandRow {
    core: ViewCore,
    title: Rc<Label>,
    text: Rc<TextArea>,
    line: Rc<TextArea>,
}

impl CommandRow {
    fn new() -> Rc<CommandRow> {
        let title = Label::new(&tr("Command"));
        let text = TextArea::new("");
        let line = TextArea::new("—");
        text.core().set_name("detailsCommand");
        for area in [&text, &line] {
            area.set_read_only(true);
            area.set_wrap_mode(WrapMode::WrapAnywhere);
            area.set_font_size(points(9.0));
            area.set_padding(Margins::new(INSET, 0.0, INSET, 0.0));
            area.set_frame_visible(false);
        }
        // Measures one line of the text's font.
        line.core().set_visible(false);
        let row = new_view(|core| CommandRow { core, title: title.clone(), text: text.clone(), line: line.clone() });
        row.core.add_child(title.as_view());
        row.core.add_child(text.as_view());
        row.core.add_child(line.as_view());
        row
    }

    fn set_text(&self, text: &str) {
        if text == self.text.text() {
            return;
        }
        self.text.set_text(text);
        self.text.set_cursor_position(0);
        self.core.request_layout();
    }

    fn padding(&self) -> f64 {
        rounding::centered_start(ROW_HEIGHT, self.title.size_hint().height)
    }

    fn text_height(&self, width: f64) -> f64 {
        self.text.height_for_width(width).min(COMMAND_LINES * self.line.height_for_width(width))
    }
}

impl View for CommandRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn height_for_width(&self, width: f64) -> f64 {
        2.0 * self.padding() + self.title.size_hint().height + 2.0 + self.text_height(width)
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn layout(&self) {
        let width = self.core.geometry().width;
        let title = self.title.size_hint().height;
        let padding = self.padding();
        self.title.core().set_geometry(RectF::new(INSET, padding, (width - 2.0 * INSET).max(0.0), title));
        self.text.set_text_color(Some(Theme::with(|theme| theme.disabled_text)));
        self.text.core().set_geometry(RectF::new(0.0, padding + title + 2.0, width, self.text_height(width)));
    }
}

// One process of an application, or with no record the titles over them:
// its program, CPU, memory and PID.
struct MemberRow {
    core: ViewCore,
    header: bool,
    name: Rc<Label>,
    values: [Rc<Label>; 3],
    last: Cell<bool>,
}

impl MemberRow {
    fn new(header: bool) -> Rc<MemberRow> {
        let point_size = if header { 8.0 } else { 9.0 };
        let weight = if header { 500 } else { 400 };
        let titles = [tr_noop("CPU"), tr_noop("Memory"), tr_noop("PID")];
        new_view(|core| {
            let name_text = if header { tr("Name") } else { String::new() };
            let name = add_label(&core, &name_text, point_size, weight, None);
            name.set_vertically_centered(true);
            let values = std::array::from_fn(|i| {
                let text = if header { tr(titles[i]) } else { String::new() };
                let label = add_label(&core, &text, point_size, weight, None);
                label.set_vertically_centered(true);
                label.set_text_alignment(TextAlignment::Right);
                label
            });
            MemberRow { core, header, name, values, last: Cell::new(false) }
        })
    }

    fn bind(&self, member: &ProcessRecord, last: bool) {
        self.name.set_text(&ProcessList::program_name(member));
        self.values[0].set_text(&Monitor::format_percent(member.cpu));
        self.values[1].set_text(&Monitor::format_bytes(member.memory as f64));
        self.values[2].set_text(&member.pid.to_string());
        self.last.set(last);
        self.core.request_layout();
        self.core.request_paint();
    }
}

impl View for MemberRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, if self.header { MEMBER_HEADER_HEIGHT } else { ROW_HEIGHT })
    }

    fn layout(&self) {
        let theme = Theme::current();
        const COLUMNS: [(f64, bool); 3] = [(CPU_WIDTH, false), (MEMORY_WIDTH, false), (PID_WIDTH, true)];
        let geometry = self.core.geometry();
        let height = geometry.height;
        let mut x = geometry.width - INSET;
        for i in (0..COLUMNS.len()).rev() {
            let (col_width, secondary) = COLUMNS[i];
            x -= col_width;
            let color = if self.header || secondary { theme.disabled_text } else { theme.text };
            self.values[i].set_color(Some(color.into()));
            self.values[i].core().set_geometry(RectF::new(x, 0.0, col_width, height));
        }
        self.name.set_color(Some(if self.header { theme.disabled_text } else { theme.text }.into()));
        self.name.core().set_geometry(RectF::new(INSET, 0.0, (x - SPACING - INSET).max(0.0), height));
    }

    fn paint(&self, painter: &mut Painter) {
        if !self.last.get() {
            let geometry = self.core.geometry();
            paint_separator(painter, INSET, geometry.height, geometry.width - 2.0 * INSET);
        }
    }
}

// An application's processes under their column titles, as tall as a few
// of them and scrolled past that.
struct MembersCard {
    core: ViewCore,
    style: PlateStyle,
    header: Rc<MemberRow>,
    list: Rc<ListView>,
    members: Rc<RefCell<Vec<ProcessRecord>>>,
}

impl MembersCard {
    fn new() -> Rc<MembersCard> {
        let header = MemberRow::new(true);
        let list = ListView::new();
        list.scroll_view().core().set_name("detailsMembers");
        list.set_bottom_corner_radius(Theme::with(|theme| theme.big_radius));
        list.set_row_height(ROW_HEIGHT);
        let members = Rc::new(RefCell::new(Vec::<ProcessRecord>::new()));
        list.set_create_item(|| MemberRow::new(false).as_view());
        let list_members = members.clone();
        list.set_bind_item(move |item, row| {
            let members = list_members.borrow();
            if let Some(member) = members.get(row) {
                if let Some(row_view) = downcast::<MemberRow>(item) {
                    row_view.bind(member, row + 1 == members.len());
                }
            }
        });
        let radius = Theme::with(|theme| theme.big_radius);
        let card = new_view(|core| MembersCard {
            core,
            style: PlateStyle::new(radius),
            header: header.clone(),
            list: list.clone(),
            members,
        });
        card.core.add_child(header.as_view());
        card.core.add_child(list.view());
        card
    }

    fn set_members(&self, mut members: Vec<ProcessRecord>) {
        // Heaviest first; PSS changes every few seconds, so the order rarely
        // moves.
        members.sort_by(|left, right| right.memory.cmp(&left.memory).then(left.pid.cmp(&right.pid)));
        let count = members.len();
        *self.members.borrow_mut() = members;
        self.list.set_row_count(count);
        self.list.reload();
    }
}

impl View for MembersCard {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        let rows = self.members.borrow().len().clamp(1, VISIBLE_MEMBERS);
        MEMBER_HEADER_HEIGHT + rows as f64 * ROW_HEIGHT
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        self.header.core().set_geometry(RectF::new(0.0, 0.0, geometry.width, MEMBER_HEADER_HEIGHT));
        self.list
            .view()
            .core()
            .set_geometry(RectF::new(0.0, MEMBER_HEADER_HEIGHT, geometry.width, (geometry.height - MEMBER_HEADER_HEIGHT).max(0.0)));
    }

    fn paint(&self, painter: &mut Painter) {
        self.style.paint(painter, self.core.local_rect());
    }
}

struct Content {
    core: ViewCore,
    application: bool,
    column: Rc<CellLayout>,
    boot_time: i64,
    icon: Rc<ThemeIcon>,
    name: Rc<Label>,
    subtitle: Rc<Label>,
    cpu: Rc<InfoRow>,
    memory: Rc<InfoRow>,
    resident: Option<Rc<InfoRow>>,
    read: Rc<InfoRow>,
    write: Rc<InfoRow>,
    threads: Rc<InfoRow>,
    open_files: Option<Rc<InfoRow>>,
    parent: Option<Rc<InfoRow>>,
    running: Rc<InfoRow>,
    nice: Option<Rc<InfoRow>>,
    unit: Option<Rc<InfoRow>>,
    executable: Option<Rc<InfoRow>>,
    command: Option<Rc<CommandRow>>,
    members: Option<Rc<MembersCard>>,
}

impl Content {
    fn add_row(card: &ListCard, text: &str) -> Rc<InfoRow> {
        let row = card.add_row(text, "—");
        row.core().set_layout_hints(LayoutHints { preferred_height: ROW_HEIGHT, ..LayoutHints::default() });
        row
    }

    fn new(application: bool) -> Rc<Content> {
        let column = CellLayout::column();
        column.set_spacing(SPACING);
        let header = CellLayout::row();
        header.set_spacing(SPACING);
        header.core().set_layout_hints(fill_width());
        column.core().add_child(header.as_view());

        let icon = ThemeIcon::new("application-x-executable", ICON);
        icon.core().set_layout_hints(LayoutHints { preferred_width: ICON, preferred_height: ICON, ..LayoutHints::default() });
        header.core().add_child(icon.as_view());

        let names = CellLayout::column();
        names.set_spacing(4.0);
        names.core().set_layout_hints(fill_width());
        header.core().add_child(names.as_view());
        let name = add_label(names.core(), "", 12.0, 500, None);
        name.core().set_layout_hints(fill_width());
        let subtitle = add_label(names.core(), "", 9.0, 400, None);
        subtitle.core().set_name("detailsSubtitle");
        subtitle.core().set_layout_hints(fill_width());

        let activity = ListCard::new();
        activity.core().set_name("detailsActivity");
        activity.core().set_layout_hints(fill_width());
        column.core().add_child(activity.as_view());
        let cpu = Self::add_row(&activity, &tr("CPU"));
        let memory = Self::add_row(&activity, &tr("Memory"));
        let resident = if !application { Some(Self::add_row(&activity, &tr("Resident memory"))) } else { None };
        let read = Self::add_row(&activity, &tr("Disk read"));
        let write = Self::add_row(&activity, &tr("Disk write"));
        let threads = Self::add_row(&activity, &tr("Threads"));

        let (running, open_files, parent, nice, unit, executable, command, members) = if application {
            let running = Self::add_row(&activity, &tr("Running time"));
            let members = MembersCard::new();
            members.core().set_layout_hints(fill_width());
            column.core().add_child(members.as_view());
            (running, None, None, None, None, None, None, Some(members))
        } else {
            let open_files = Self::add_row(&activity, &tr("Open files"));
            let process = ListCard::new();
            process.core().set_name("detailsProcess");
            process.core().set_layout_hints(fill_width());
            column.core().add_child(process.as_view());
            let parent = Self::add_row(&process, &tr("Parent process"));
            let running = Self::add_row(&process, &tr("Running time"));
            let nice = Self::add_row(&process, &tr("Nice value"));
            let unit = Self::add_row(&process, &tr("Unit"));
            unit.set_value_elide(Elide::Middle);
            let executable = Self::add_row(&process, &tr("Executable"));
            executable.set_value_elide(Elide::Middle);
            let command = CommandRow::new();
            process.core().add_child(command.as_view());
            // The command follows the last row.
            executable.set_separator_visible(true);
            (running, Some(open_files), Some(parent), Some(nice), Some(unit), Some(executable), Some(command), None)
        };

        let boot_time = ProcReader::boot_time(&read_file("/proc/stat"));
        let content = new_view(|core| Content {
            core,
            application,
            column: column.clone(),
            boot_time,
            icon,
            name,
            subtitle,
            cpu,
            memory,
            resident,
            read,
            write,
            threads,
            open_files,
            parent,
            running,
            nice,
            unit,
            executable,
            command,
            members,
        });
        content.core.add_child(column.as_view());
        content
    }

    fn running_time(&self, process: &ProcessRecord) -> String {
        // SAFETY: sysconf only reads configuration.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if self.boot_time <= 0 || ticks <= 0 {
            return "—".into();
        }
        let started = self.boot_time + (process.start_ticks / ticks as u64) as i64;
        // SAFETY: time(NULL) returns current epoch seconds.
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let locale = Locale::system();
        let start = DateTime::from_seconds_since_epoch(started);
        let today = start.date == DateTime::from_seconds_since_epoch(now).date;
        let time = if today {
            locale.to_string_time(&start.time, FormatType::Short)
        } else {
            locale.to_string_date_time(&start, FormatType::Short)
        };
        format(&tr("{duration}, since {time}"), &[("duration", &Monitor::format_duration(now - started)), ("time", &time)])
    }

    fn update(&self, monitor: &Monitor, process: Option<&ProcessRecord>, pid: i32) {
        self.icon.set_icon_name(process.filter(|p| !p.icon_name.is_empty()).map_or("application-x-executable", |p| &p.icon_name));
        self.name.set_text(&match process {
            Some(p) => p.display_name.clone(),
            None if self.application => tr("Application quit"),
            None => tr("Process exited"),
        });
        let mut subtitle = vec![format(&tr("PID {pid}"), &[("pid", &pid.to_string())])];
        if let Some(process) = process {
            if self.application {
                let count = process.members.len();
                subtitle.push(format(&trn("{count} process", "{count} processes", count as u64), &[("count", &count.to_string())]));
            } else {
                let state = ProcReader::state_name(&process.state);
                if !state.is_empty() {
                    subtitle.push(state);
                }
                if !process.user.is_empty() {
                    subtitle.push(process.user.clone());
                }
            }
        }
        self.subtitle.set_text(&subtitle.join(" · "));

        self.cpu.set_value(&dash(process.is_some(), process.map_or(String::new(), |p| Monitor::format_percent(p.cpu))));
        self.memory.set_value(&dash(process.is_some(), process.map_or(String::new(), |p| Monitor::format_bytes(p.memory as f64))));
        let mut read_bytes = process.map_or(0, |p| p.read_bytes);
        let mut write_bytes = process.map_or(0, |p| p.write_bytes);
        if let Some(process) = process.filter(|_| self.application) {
            read_bytes = 0;
            write_bytes = 0;
            for member in &process.members {
                if member.io_available {
                    read_bytes = read_bytes.wrapping_add(member.read_bytes);
                    write_bytes = write_bytes.wrapping_add(member.write_bytes);
                }
            }
        }
        let io = process.is_some_and(|p| p.io_available);
        let transfer = tr_noop("{rate}, {total} in total");
        self.read.set_value(&dash(
            io,
            if io {
                format(
                    &tr(transfer),
                    &[
                        ("rate", &Monitor::format_rate(process.unwrap().read_rate)),
                        ("total", &Monitor::format_bytes(read_bytes as f64)),
                    ],
                )
            } else {
                String::new()
            },
        ));
        self.write.set_value(&dash(
            io,
            if io {
                format(
                    &tr(transfer),
                    &[
                        ("rate", &Monitor::format_rate(process.unwrap().write_rate)),
                        ("total", &Monitor::format_bytes(write_bytes as f64)),
                    ],
                )
            } else {
                String::new()
            },
        ));
        self.threads
            .set_value(&dash(process.is_some_and(|p| p.threads != 0), process.map_or(String::new(), |p| p.threads.to_string())));
        self.running.set_value(&process.map_or_else(|| "—".into(), |p| self.running_time(p)));

        if let Some(members) = &self.members {
            members.set_members(process.map_or_else(Vec::new, |p| p.members.clone()));
        }
        if self.application {
            self.core.request_layout();
            return;
        }

        let extras = process.map_or_else(Default::default, |p| ProcReader::read_extras("/proc", p.pid, p.start_ticks));
        if let Some(resident) = &self.resident {
            resident.set_value(&dash(process.is_some(), process.map_or(String::new(), |p| Monitor::format_bytes(p.rss as f64))));
        }
        if let Some(open_files) = &self.open_files {
            open_files.set_value(&dash(extras.open_files >= 0, extras.open_files.to_string()));
        }
        let parent_text = match process.filter(|p| p.parent_pid > 0) {
            Some(process) => match monitor.processes().find(process.parent_pid) {
                Some(record) => format(&tr("{name} ({pid})"), &[("name", &record.display_name), ("pid", &process.parent_pid.to_string())]),
                None => process.parent_pid.to_string(),
            },
            None => "—".into(),
        };
        if let Some(parent) = &self.parent {
            parent.set_value(&parent_text);
        }
        if let Some(nice) = &self.nice {
            nice.set_value(&process.map_or_else(|| "—".into(), |p| p.nice.to_string()));
        }
        if let Some(process) = process {
            if let Some(unit) = &self.unit {
                unit.set_value(&dash(!extras.unit.is_empty(), extras.unit.clone()));
                unit.core().set_tool_tip(&extras.unit);
            }
            if let Some(executable) = &self.executable {
                executable.set_value(&dash(!process.executable.is_empty(), process.executable.clone()));
                executable.core().set_tool_tip(&process.executable);
            }
            if let Some(command) = &self.command {
                command.set_text(&if !process.command.is_empty() {
                    process.command.clone()
                } else {
                    dash(!process.executable.is_empty(), process.executable.clone())
                });
            }
        }
        self.core.request_layout();
    }
}

impl View for Content {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn height_for_width(&self, width: f64) -> f64 {
        TOP + self.column.height_for_width(width)
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height_for_width(0.0))
    }

    fn layout(&self) {
        self.subtitle.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        self.column.core().set_geometry(self.core.local_rect().adjusted(0.0, TOP, 0.0, 0.0));
    }
}

struct DetailsInner {
    monitor: Monitor,
    target: Selection,
    dialog: DialogWindow,
    content: Rc<Content>,
    _updated: RefCell<Option<Subscription>>,
    on_closed: RefCell<Option<Rc<dyn Fn()>>>,
}

/// A process's or application's details, kept current while open.
#[derive(Clone)]
pub struct ProcessDetails(Rc<DetailsInner>);

impl ProcessDetails {
    pub fn new(parent: Option<&Window>, monitor: &Monitor, target: Selection) -> ProcessDetails {
        let title = if target.application { tr("Application Details") } else { tr("Process Details") };
        let dialog = DialogWindow::new(parent, &title, 480.0);
        let content = Content::new(target.application);
        dialog.set_content_view(content.as_view());
        let inner = Rc::new(DetailsInner {
            monitor: monitor.clone(),
            target,
            dialog: dialog.clone(),
            content,
            _updated: RefCell::new(None),
            on_closed: RefCell::new(None),
        });
        let weak: Weak<DetailsInner> = Rc::downgrade(&inner);
        dialog.set_on_closed(move || {
            if let Some(inner) = weak.upgrade() {
                if let Some(handler) = inner.on_closed.borrow().clone() {
                    handler();
                }
            }
        });
        let weak: Weak<DetailsInner> = Rc::downgrade(&inner);
        *inner._updated.borrow_mut() = Some(monitor.updated().connect(move |_| {
            if let Some(inner) = weak.upgrade() {
                ProcessDetails(inner).update();
            }
        }));
        let details = ProcessDetails(inner);
        details.update();
        details
    }

    pub fn set_on_closed(&self, handler: impl Fn() + 'static) {
        *self.0.on_closed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn show(&self) {
        self.0.dialog.show();
        if let Some(window) = self.0.dialog.window() {
            let dialog = self.0.dialog.clone();
            window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || dialog.close());
        }
    }

    pub fn window(&self) -> Option<Window> {
        self.0.dialog.window()
    }

    pub fn target(&self) -> Selection {
        self.0.target
    }

    fn update(&self) {
        let target = self.0.target;
        let record = if target.application {
            self.0.monitor.application(target.pid, target.start_ticks)
        } else {
            self.0.monitor.process(target.pid, target.start_ticks)
        };
        self.0.content.update(&self.0.monitor, record.as_deref(), target.pid);
    }
}
