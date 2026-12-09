// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Services.Permissions: permission prompts on behalf of
//! portals and services, which only speak D-Bus and never draw. One prompt
//! per token; the answer is the delayed reply to Prompt.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};

use danphe_base::Subscription;
use danphe_base::desktop_entry::DesktopEntry;
use danphe_base::i18n::{format, tr};
use danphe_ui::cell_layout::CellLayout;
use danphe_ui::colors::{ColorId, ColorProvider, ColorRecipe, with_alpha};
use danphe_ui::event::{FocusReason, MouseButton, NO_MODIFIER, PointerEvent};
use danphe_ui::geometry::{Color, Margins, RectF, SizeF};
use danphe_ui::text::Elide;
use danphe_ui::theme::Theme;
use danphe_ui::view::{Alignment, LayoutHints, View, ViewCore, new_view};
use danphe_ui::{Application, CheckBox, DialogButton, Label, Painter, ScrollView, ThemeIcon, Window, keys};
use zbus::fdo;
use zbus::zvariant::{OwnedValue, Value};

use crate::bus::{Bus, NameWatch};
use crate::crash::Content as PromptLayout;
pub const PATH: &str = "/org/danphe/Services/Permissions";

const WIDTH: f64 = 440.0;
const MARGIN: f64 = 20.0;

/// The answer to Prompt: 0 allowed, 1 denied or dismissed, 2 failed, and
/// what the kind's content chose.
pub type Answer = (u32, HashMap<String, OwnedValue>);

fn string_of(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    map.get(key).and_then(|value| value.try_clone().ok()).and_then(|value| String::try_from(value).ok()).unwrap_or_default()
}

fn integer_of(map: &HashMap<String, OwnedValue>, key: &str) -> i64 {
    let Some(value) = map.get(key) else { return 0 };
    if let Ok(n) = i32::try_from(value) {
        return i64::from(n);
    }
    if let Ok(n) = u32::try_from(value) {
        return i64::from(n);
    }
    if let Ok(n) = i64::try_from(value) {
        return n;
    }
    if let Ok(n) = u64::try_from(value) {
        return n as i64;
    }
    if let Ok(n) = f64::try_from(value) {
        return n as i64;
    }
    0
}

// The dictionaries of an aa{sv} option; nothing for any other shape.
fn list_of(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<HashMap<String, OwnedValue>> {
    let Some(value) = map.get(key) else { return Vec::new() };
    let Ok(value) = value.try_clone() else { return Vec::new() };
    Vec::<HashMap<String, OwnedValue>>::try_from(value).unwrap_or_default()
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap_or_else(|_| OwnedValue::from(false))
}

/// The name and icon of a desktop entry; the id itself and no icon for an
/// application without one.
#[derive(Clone, Debug, Default)]
pub struct ApplicationInfo {
    pub id: String,
    pub name: String,
    pub icon: String,
}

pub fn describe_application(app_id: &str) -> ApplicationInfo {
    let mut result = ApplicationInfo { id: app_id.to_owned(), name: app_id.to_owned(), icon: String::new() };
    if app_id.is_empty() {
        return result;
    }
    // A bundle's id is its path.
    if !danphe_base::application_bundle::bundle_path(app_id).is_empty() {
        if let Some(entry) = danphe_base::application_bundle::read(app_id, &DesktopEntry::default()) {
            result.name = entry.name;
            result.icon = entry.icon;
        }
        return result;
    }
    let language = danphe_base::language::display_language();
    for directory in danphe_base::application_registry::desktop_paths() {
        let path = format!("{directory}/{app_id}.desktop");
        let Ok(contents) = std::fs::read(&path) else { continue };
        let Some(entry) = DesktopEntry::parse(app_id, &path, &String::from_utf8_lossy(&contents), &language) else {
            return result;
        };
        if !entry.name.is_empty() {
            result.name = entry.name;
        }
        result.icon = entry.icon;
        return result;
    }
    result
}

// The row's plate: a rounded rect filling the view.
struct RowBackground {
    core: ViewCore,
    color: RefCell<Option<ColorRecipe>>,
}

impl View for RowBackground {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn paint(&self, painter: &mut Painter) {
        if let Some(color) = self.color.borrow().as_ref() {
            let radius = Theme::with(|theme| theme.medium_radius);
            painter.draw_smooth_rectangle(self.core.local_rect(), radius, ColorProvider::current().make(color.clone()), 0.0, Color::TRANSPARENT);
        }
    }
}

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

fn call(callback: &Callback) {
    let callback = callback.borrow().clone();
    if let Some(callback) = callback {
        callback();
    }
}

/// One display or window to share, 52 high.
pub struct ChoiceRow {
    core: ViewCore,
    background: Rc<RowBackground>,
    row: Rc<CellLayout>,
    label: Rc<Label>,
    detail: Rc<Label>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    double_clicked: Cell<bool>,
    on_clicked: Callback,
    on_double_clicked: Callback,
}

impl ChoiceRow {
    fn new(icon: &str, label: &str, detail: &str) -> Rc<ChoiceRow> {
        let background = new_view(|core| RowBackground { core, color: RefCell::new(None) });
        let row = CellLayout::row();
        row.set_spacing(12.0);
        row.set_padding(Margins { left: 12.0, top: 0.0, right: 12.0, bottom: 0.0 });
        let icon_view = ThemeIcon::new(icon, 28.0);
        icon_view.core().set_layout_hints(LayoutHints { preferred_width: 28.0, preferred_height: 28.0, ..LayoutHints::default() });
        row.core().add_child(icon_view);
        let texts = CellLayout::column();
        texts.set_spacing(1.0);
        texts.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        let label_view = Label::new(label);
        label_view.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        label_view.set_elide(Elide::Right);
        texts.core().add_child(label_view.clone());
        let detail_view = Label::new(detail);
        detail_view.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        detail_view.set_elide(Elide::Right);
        detail_view.set_font_size(11.0);
        detail_view.core().set_opacity(0.8);
        detail_view.core().set_visible(!detail.is_empty());
        texts.core().add_child(detail_view.clone());
        row.core().add_child(texts);
        let choice = new_view(|core| ChoiceRow {
            core,
            background: background.clone(),
            row: row.clone(),
            label: label_view,
            detail: detail_view,
            selected: Cell::new(false),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            double_clicked: Cell::new(false),
            on_clicked: RefCell::new(None),
            on_double_clicked: RefCell::new(None),
        });
        choice.core.add_child(background);
        choice.core.add_child(row);
        choice.update();
        choice
    }

    fn set_selected(&self, selected: bool) {
        self.selected.set(selected);
        self.update();
    }

    fn update(&self) {
        let color = if self.selected.get() {
            Some(ColorRecipe::Same(ColorId::HIGHLIGHT))
        } else if self.hovered.get() {
            Some(with_alpha(ColorId::TEXT, 0.1))
        } else {
            None
        };
        *self.background.color.borrow_mut() = color;
        self.background.core.request_paint();
        let selected = self.selected.get();
        self.label.set_color(Some(ColorRecipe::Same(if selected { ColorId::HIGHLIGHTED_TEXT } else { ColorId::TEXT })));
        self.detail.set_color(Some(ColorRecipe::Same(if selected { ColorId::HIGHLIGHTED_TEXT } else { ColorId::DISABLED_TEXT })));
    }
}

impl View for ChoiceRow {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.background.core.set_geometry(self.core.local_rect());
        self.row.core().set_geometry(self.core.local_rect());
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn pointer_enter(&self) {
        self.hovered.set(true);
        self.update();
    }

    fn pointer_leave(&self) {
        self.hovered.set(false);
        self.update();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button != MouseButton::Left {
            return;
        }
        self.pressed.set(true);
        if event.click_count == 2 && self.on_double_clicked.borrow().is_some() {
            self.double_clicked.set(true);
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.pressed.replace(false) {
            return;
        }
        if !self.core.local_rect().contains(event.position) {
            self.double_clicked.set(false);
            return;
        }
        call(&self.on_clicked);
        if self.double_clicked.replace(false) {
            call(&self.on_double_clicked);
        }
    }
}

// A section's heading: 24 high, the text 12 in and centred on the height.
struct SectionHeading {
    core: ViewCore,
    label: Rc<Label>,
}

impl SectionHeading {
    fn new(text: &str) -> Rc<SectionHeading> {
        let label = Label::new(text);
        label.set_font_size(11.0);
        label.set_color(Some(ColorRecipe::Same(ColorId::DISABLED_TEXT)));
        label.set_vertically_centered(true);
        let heading = new_view(|core| SectionHeading { core, label: label.clone() });
        heading.core.add_child(label);
        heading
    }
}

impl View for SectionHeading {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        let geometry = self.core.geometry();
        self.label.core().set_geometry(RectF::new(12.0, 0.0, (geometry.width - 12.0).max(0.0), geometry.height));
    }
}

const ROW_HEIGHT: f64 = 52.0;
const SECTION_HEIGHT: f64 = 24.0;
const SPACING: f64 = 4.0;

struct Entry {
    section: Option<Rc<SectionHeading>>,
    row: Rc<ChoiceRow>,
}

// The rows in sections: a section's heading sits above its first row, and
// rows keep 4 apart.
struct ChoiceList {
    core: ViewCore,
    entries: RefCell<Vec<Entry>>,
}

impl ChoiceList {
    fn content_height(&self) -> f64 {
        let entries = self.entries.borrow();
        let mut height = 0.0;
        for (i, entry) in entries.iter().enumerate() {
            if i > 0 {
                height += SPACING;
            }
            height += if entry.section.is_some() { SECTION_HEIGHT } else { 0.0 } + ROW_HEIGHT;
        }
        height
    }
}

impl View for ChoiceList {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.content_height())
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.content_height()
    }

    fn layout(&self) {
        let width = (self.core.geometry().width - 2.0 * MARGIN).max(0.0);
        let mut y = 0.0;
        for entry in self.entries.borrow().iter() {
            if let Some(section) = &entry.section {
                section.core.set_geometry(RectF::new(MARGIN, y, width, SECTION_HEIGHT));
                y += SECTION_HEIGHT;
            }
            entry.row.core.set_geometry(RectF::new(MARGIN, y, width, ROW_HEIGHT));
            y += ROW_HEIGHT + SPACING;
        }
    }
}

#[derive(Clone, Debug)]
struct Choice {
    window: bool,
    name: String,
    label: String,
    detail: String,
    icon: String,
}

/// What a kind shows between the header and the buttons, and its wording.
pub enum PromptContent {
    ScreenRecording(Rc<ScreenRecording>),
    ComputerControl(Rc<ComputerControl>),
}

impl PromptContent {
    pub fn title(&self) -> String {
        match self {
            PromptContent::ScreenRecording(content) => content.title(),
            PromptContent::ComputerControl(content) => content.title(),
        }
    }

    fn description(&self) -> String {
        match self {
            PromptContent::ScreenRecording(content) => content.description(),
            PromptContent::ComputerControl(_) => ComputerControl::description(),
        }
    }

    fn accept(&self) -> String {
        match self {
            PromptContent::ScreenRecording(_) => tr("Share"),
            PromptContent::ComputerControl(_) => tr("Allow"),
        }
    }

    fn ready(&self) -> bool {
        match self {
            PromptContent::ScreenRecording(content) => content.ready(),
            PromptContent::ComputerControl(_) => true,
        }
    }

    fn details(&self) -> HashMap<String, OwnedValue> {
        match self {
            PromptContent::ScreenRecording(content) => content.details(),
            PromptContent::ComputerControl(content) => content.details(),
        }
    }

    fn retranslate(&self) {
        match self {
            PromptContent::ScreenRecording(content) => content.retranslate(),
            PromptContent::ComputerControl(content) => content.retranslate(),
        }
    }

    fn view(&self) -> Rc<dyn View> {
        match self {
            PromptContent::ScreenRecording(content) => content.clone(),
            PromptContent::ComputerControl(content) => content.clone(),
        }
    }
}

/// The screen-recording kind. The request carries `monitors` and, when the
/// application may share windows, `windows`; the answer names the chosen
/// one under the matching key.
pub struct ScreenRecording {
    core: ViewCore,
    application: ApplicationInfo,
    choices: Vec<Choice>,
    has_monitors: bool,
    has_windows: bool,
    scroll: Rc<ScrollView>,
    list: Rc<ChoiceList>,
    current: Cell<i32>,
    on_accepted: Callback,
}

impl ScreenRecording {
    fn new(application: &ApplicationInfo, request: &HashMap<String, OwnedValue>) -> Rc<ScreenRecording> {
        let mut choices = Vec::new();
        for monitor in list_of(request, "monitors") {
            let name = string_of(&monitor, "name");
            let description = string_of(&monitor, "description");
            let detail = if name.is_empty() {
                String::new()
            } else {
                format!("{name}  ·  {} × {}", integer_of(&monitor, "width"), integer_of(&monitor, "height"))
            };
            let label = if description.is_empty() { name.clone() } else { description };
            choices.push(Choice { window: false, name, label, detail, icon: "video-display".into() });
        }
        for window in list_of(request, "windows") {
            let title = string_of(&window, "title");
            let app_id = string_of(&window, "app_id");
            let icon = describe_application(&app_id).icon;
            choices.push(Choice {
                window: true,
                name: string_of(&window, "identifier"),
                label: if title.is_empty() { app_id.clone() } else { title },
                detail: app_id,
                icon: if icon.is_empty() { "window".into() } else { icon },
            });
        }
        let has_monitors = choices.iter().any(|choice| !choice.window);
        let has_windows = choices.iter().any(|choice| choice.window);
        let scroll = ScrollView::new();
        let list = new_view(|core| ChoiceList { core, entries: RefCell::new(Vec::new()) });
        list.core.set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        scroll.set_content(list.clone());
        let content = new_view(|core| ScreenRecording {
            core,
            application: application.clone(),
            choices,
            has_monitors,
            has_windows,
            scroll: scroll.clone(),
            list: list.clone(),
            current: Cell::new(-1),
            on_accepted: RefCell::new(None),
        });
        content.core.add_child(scroll);
        for (i, choice) in content.choices.iter().enumerate() {
            let section = (i == 0 || content.choices[i - 1].window != choice.window)
                .then(|| SectionHeading::new(&section_title(choice.window)));
            if let Some(section) = &section {
                list.core.add_child(section.clone());
            }
            let row = ChoiceRow::new(&choice.icon, &choice.label, &choice.detail);
            let weak = Rc::downgrade(&content);
            *row.on_clicked.borrow_mut() = Some(Rc::new(move || {
                if let Some(content) = weak.upgrade() {
                    content.select(i as i32);
                }
            }));
            let weak = Rc::downgrade(&content);
            *row.on_double_clicked.borrow_mut() = Some(Rc::new(move || {
                if let Some(content) = weak.upgrade() {
                    call(&content.on_accepted);
                }
            }));
            list.core.add_child(row.clone());
            list.entries.borrow_mut().push(Entry { section, row });
        }
        content.select(0);
        content
    }

    fn title(&self) -> String {
        format(&tr("Share your screen with “{name}”"), &[("name", &self.application.name)])
    }

    fn description(&self) -> String {
        if self.has_monitors && self.has_windows {
            return tr("Choose a display or a window. What is shown on it will be visible to the application until it stops sharing.");
        }
        if self.has_windows {
            return tr("Choose a window. Its contents will be visible to the application until it stops sharing.");
        }
        tr("Choose a display. Everything shown on it, including other windows, will be visible to the application until it stops sharing.")
    }

    fn ready(&self) -> bool {
        self.current.get() >= 0 && (self.current.get() as usize) < self.choices.len()
    }

    fn details(&self) -> HashMap<String, OwnedValue> {
        let choice = &self.choices[self.current.get() as usize];
        let key = if choice.window { "windows" } else { "monitors" };
        HashMap::from([(key.to_owned(), owned(Value::from(vec![choice.name.clone()])))])
    }

    fn retranslate(&self) {
        for (i, entry) in self.list.entries.borrow().iter().enumerate() {
            if let Some(section) = &entry.section {
                section.label.set_text(&section_title(self.choices[i].window));
            }
        }
    }

    fn select(&self, index: i32) {
        self.current.set(index);
        for (i, entry) in self.list.entries.borrow().iter().enumerate() {
            entry.row.set_selected(i as i32 == index);
        }
    }

    /// The rows, for tests.
    pub fn rows(&self) -> Vec<Rc<ChoiceRow>> {
        self.list.entries.borrow().iter().map(|entry| entry.row.clone()).collect()
    }

    fn height(&self) -> f64 {
        self.list.content_height().min(5.0 * ROW_HEIGHT + 4.0 * SPACING + 2.0 * SECTION_HEIGHT)
    }
}

fn section_title(window: bool) -> String {
    if window { tr("Windows") } else { tr("Displays") }
}

impl View for ScreenRecording {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(0.0, self.height())
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.height()
    }

    fn layout(&self) {
        // The scroll area spans the window, past the prompt's padding.
        let geometry = self.core.geometry();
        self.scroll.core().set_geometry(RectF::new(-MARGIN, 0.0, geometry.width + 2.0 * MARGIN, geometry.height));
    }
}

/// The computer-control kind. The request carries `agent_name`, the
/// agent's own name for itself; the compositor asks, so there is no app id
/// to show. With `rememberable` the person may allow the agent's
/// application from now on, and the answer says so in `remember`.
pub struct ComputerControl {
    core: ViewCore,
    agent_name: String,
    remember: Option<Rc<CheckBox>>,
}

// The box lines up with the header's text, past its icon.
const TEXT_INSET: f64 = 48.0 + 14.0;

impl ComputerControl {
    fn new(request: &HashMap<String, OwnedValue>) -> Rc<ComputerControl> {
        let rememberable = request.get("rememberable").and_then(|value| bool::try_from(value).ok()).unwrap_or(false);
        let remember = rememberable.then(|| CheckBox::new(&tr("Always allow this app")));
        let content = new_view(|core| ComputerControl { core, agent_name: string_of(request, "agent_name"), remember: remember.clone() });
        match remember {
            Some(remember) => content.core.add_child(remember),
            None => content.core.set_visible(false),
        }
        content
    }

    fn title(&self) -> String {
        if self.agent_name.is_empty() {
            return tr("Let “An app” control this computer?");
        }
        format(&tr("Let “{name}” control this computer?"), &[("name", &self.agent_name)])
    }

    fn description() -> String {
        tr("It will see your screen and use the pointer and keyboard until you stop it with the Stop button in the menu bar. Using the pointer or keyboard yourself pauses it, and it cannot answer system dialogs like this one.")
    }

    fn details(&self) -> HashMap<String, OwnedValue> {
        match &self.remember {
            Some(remember) => HashMap::from([("remember".to_owned(), OwnedValue::from(remember.is_checked()))]),
            None => HashMap::new(),
        }
    }

    fn retranslate(&self) {
        if let Some(remember) = &self.remember {
            remember.set_text(&tr("Always allow this app"));
        }
    }

    /// The "always allow" box, when the request offered it; for tests.
    pub fn remember(&self) -> Option<Rc<CheckBox>> {
        self.remember.clone()
    }
}

impl View for ComputerControl {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.remember.as_ref().map(|remember| remember.size_hint()).unwrap_or_default()
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.size_hint().height
    }

    // The box lines up with the header's text, past its icon.
    fn layout(&self) {
        let Some(remember) = &self.remember else { return };
        let geometry = self.core.geometry();
        let x = TEXT_INSET - remember.padding().left;
        remember.core().set_geometry(RectF::new(x, 0.0, (geometry.width - x).max(0.0), geometry.height));
    }
}

const KINDS: [(&str, &str); 2] = [("screen-recording", "video-display"), ("computer-control", "computer")];

/// One open prompt window; the content for its kind supplies the wording
/// and the choice's details.
pub struct PermissionPrompt {
    this: Weak<PermissionPrompt>,
    answer: RefCell<Option<async_channel::Sender<Answer>>>,
    caller: String,
    kind_icon: String,
    parent_window: String,
    application: ApplicationInfo,
    content: PromptContent,
    finished: Cell<bool>,
    caller_watch: RefCell<NameWatch>,
    window: RefCell<Option<Window>>,
    title: RefCell<Option<Rc<Label>>>,
    description: RefCell<Option<Rc<Label>>>,
    cancel: RefCell<Option<Rc<DialogButton>>>,
    accept: RefCell<Option<Rc<DialogButton>>>,
    language_changed: RefCell<Option<Subscription>>,
    on_finished: Callback,
}

impl PermissionPrompt {
    /// Known kinds have a content; an unknown kind is refused.
    pub fn supports(kind: &str) -> bool {
        KINDS.iter().any(|(name, _)| *name == kind)
    }

    fn new(
        kind: &str,
        app_id: &str,
        parent_window: &str,
        options: &HashMap<String, OwnedValue>,
        caller: &str,
        answer: async_channel::Sender<Answer>,
    ) -> Rc<PermissionPrompt> {
        let application = describe_application(app_id);
        let kind_icon = KINDS.iter().find(|(name, _)| *name == kind).map(|(_, icon)| *icon).unwrap_or("").to_owned();
        let content = if kind == "screen-recording" {
            PromptContent::ScreenRecording(ScreenRecording::new(&application, options))
        } else {
            PromptContent::ComputerControl(ComputerControl::new(options))
        };
        let prompt = Rc::new_cyclic(|this| PermissionPrompt {
            this: this.clone(),
            answer: RefCell::new(Some(answer)),
            caller: caller.to_owned(),
            kind_icon,
            parent_window: parent_window.to_owned(),
            application,
            content,
            finished: Cell::new(false),
            caller_watch: RefCell::new(NameWatch::default()),
            window: RefCell::new(None),
            title: RefCell::new(None),
            description: RefCell::new(None),
            cancel: RefCell::new(None),
            accept: RefCell::new(None),
            language_changed: RefCell::new(None),
            on_finished: RefCell::new(None),
        });
        if let PromptContent::ScreenRecording(content) = &prompt.content {
            let weak = prompt.this.clone();
            *content.on_accepted.borrow_mut() = Some(Rc::new(move || {
                if let Some(prompt) = weak.upgrade() {
                    prompt.allow();
                }
            }));
        }
        prompt
    }

    pub fn caller(&self) -> &str {
        &self.caller
    }

    pub fn content(&self) -> &PromptContent {
        &self.content
    }

    pub fn window(&self) -> Option<Window> {
        self.window.borrow().clone()
    }

    /// The parent window the caller named, which the prompt is a dialog of.
    pub fn parent_window(&self) -> &str {
        &self.parent_window
    }

    /// Dismisses the prompt once the caller leaves the bus.
    fn watch_caller(&self, bus: Option<&Bus>) {
        let Some(bus) = bus else { return };
        let weak = self.this.clone();
        *self.caller_watch.borrow_mut() = bus.watch_name(&self.caller, move |owner| {
            if owner.is_empty() {
                if let Some(prompt) = weak.upgrade() {
                    prompt.dismiss();
                }
            }
        });
    }

    fn show(&self) {
        let window = Window::new();
        window.set_title(&self.content.title());
        window.set_skip_taskbar(true);
        window.set_always_on_top(true);
        // Text lays out unhinted at every scale, so lines wrap where they
        // always did.
        window.set_hinted_text_layout(false);
        window.set_background_color(Some(ColorRecipe::Same(ColorId::SECOND_BACKGROUND)));
        let weak = self.this.clone();
        window.set_on_close_requested(move || {
            if let Some(prompt) = weak.upgrade() {
                prompt.deny();
            }
        });
        if !self.parent_window.is_empty() {
            window.set_transient_for_foreign(&self.parent_window, true);
        }

        let layout = PromptLayout::new();
        layout.set_padding(Margins::all(MARGIN));
        layout.set_spacing(16.0);

        let header = CellLayout::row();
        header.set_spacing(14.0);
        header.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        let icon_name = if self.application.icon.is_empty() { &self.kind_icon } else { &self.application.icon };
        let icon = ThemeIcon::new(icon_name, 48.0);
        icon.core().set_layout_hints(LayoutHints {
            preferred_width: 48.0,
            preferred_height: 48.0,
            vertical_alignment: Alignment::Start,
            ..LayoutHints::default()
        });
        header.core().add_child(icon);
        let texts = CellLayout::column();
        texts.set_spacing(4.0);
        texts.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        let title = Label::new(&self.content.title());
        title.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        title.set_wrap(true);
        title.set_font_size(14.0);
        title.set_weight(600);
        texts.core().add_child(title.clone());
        let description = Label::new(&self.content.description());
        description.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        description.set_wrap(true);
        description.set_font_size(12.0);
        description.set_color(Some(ColorRecipe::Same(ColorId::DISABLED_TEXT)));
        texts.core().add_child(description.clone());
        header.core().add_child(texts);
        layout.core().add_child(header);

        let content = self.content.view();
        content.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        layout.core().add_child(content);

        let buttons = CellLayout::row();
        buttons.set_spacing(8.0);
        buttons.core().set_layout_hints(LayoutHints { horizontal_alignment: Alignment::End, ..LayoutHints::default() });
        let cancel = DialogButton::new(&tr("Cancel"), false);
        let weak = self.this.clone();
        cancel.set_on_clicked(move || {
            if let Some(prompt) = weak.upgrade() {
                prompt.deny();
            }
        });
        buttons.core().add_child(cancel.clone());
        let accept = DialogButton::new(&self.content.accept(), true);
        accept.core().set_enabled(self.content.ready());
        let weak = self.this.clone();
        accept.set_on_clicked(move || {
            if let Some(prompt) = weak.upgrade() {
                prompt.allow();
            }
        });
        buttons.core().add_child(accept.clone());
        layout.core().add_child(buttons);

        let weak = self.this.clone();
        window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || {
            if let Some(prompt) = weak.upgrade() {
                prompt.deny();
            }
        });
        let weak = self.this.clone();
        window.add_shortcut(NO_MODIFIER, keys::RETURN, move || {
            if let Some(prompt) = weak.upgrade() {
                prompt.allow();
            }
        });

        window.set_content_view(layout);
        window.resize(SizeF::new(WIDTH, 0.0));
        window.set_fits_content_height(true);
        accept.core().set_focus(FocusReason::Other);
        *self.title.borrow_mut() = Some(title);
        *self.description.borrow_mut() = Some(description);
        *self.cancel.borrow_mut() = Some(cancel);
        *self.accept.borrow_mut() = Some(accept);
        *self.window.borrow_mut() = Some(window.clone());
        window.show();
        window.activate();

        if let Some(application) = Application::instance() {
            let weak = self.this.clone();
            *self.language_changed.borrow_mut() = Some(application.language_changed().connect(move |_| {
                if let Some(prompt) = weak.upgrade() {
                    prompt.retranslate();
                }
            }));
        }
    }

    pub fn retranslate(&self) {
        if let Some(window) = self.window() {
            window.set_title(&self.content.title());
        }
        if let Some(title) = &*self.title.borrow() {
            title.set_text(&self.content.title());
        }
        if let Some(description) = &*self.description.borrow() {
            description.set_text(&self.content.description());
        }
        if let Some(cancel) = &*self.cancel.borrow() {
            cancel.set_text(&tr("Cancel"));
        }
        if let Some(accept) = &*self.accept.borrow() {
            accept.set_text(&self.content.accept());
        }
        self.content.retranslate();
    }

    pub fn dismiss(&self) {
        self.reply(1, HashMap::new());
    }

    pub fn allow(&self) {
        if !self.content.ready() {
            return;
        }
        self.reply(0, self.content.details());
    }

    pub fn deny(&self) {
        self.reply(1, HashMap::new());
    }

    fn reply(&self, response: u32, results: HashMap<String, OwnedValue>) {
        if self.finished.replace(true) {
            return;
        }
        if let Some(answer) = self.answer.borrow_mut().take() {
            let _ = answer.try_send((response, results));
        }
        if let Some(window) = self.window() {
            window.hide();
        }
        call(&self.on_finished);
    }
}

impl Drop for PermissionPrompt {
    /// Replies "failed" when nothing answered yet.
    fn drop(&mut self) {
        if let Some(answer) = self.answer.borrow_mut().take() {
            let _ = answer.try_send((2, HashMap::new()));
        }
    }
}

pub struct PermissionManager {
    this: Weak<PermissionManager>,
    session: Option<Bus>,
    prompts: RefCell<BTreeMap<String, Rc<PermissionPrompt>>>,
}

impl PermissionManager {
    pub fn new(session: Option<Bus>) -> Rc<PermissionManager> {
        Rc::new_cyclic(|this| PermissionManager { this: this.clone(), session, prompts: RefCell::new(BTreeMap::new()) })
    }

    /// The prompt a token opened, for tests.
    pub fn prompt(&self, token: &str) -> Option<Rc<PermissionPrompt>> {
        self.prompts.borrow().get(token).cloned()
    }

    fn open(
        &self,
        token: &str,
        kind: &str,
        app_id: &str,
        parent_window: &str,
        options: &HashMap<String, OwnedValue>,
        caller: &str,
    ) -> Result<async_channel::Receiver<Answer>, fdo::Error> {
        if token.is_empty() || self.prompts.borrow().contains_key(token) {
            return Err(fdo::Error::InvalidArgs("Prompt token is empty or in use".into()));
        }
        if !PermissionPrompt::supports(kind) {
            return Err(fdo::Error::InvalidArgs("Unknown permission kind".into()));
        }
        let (sender, receiver) = async_channel::bounded(1);
        let prompt = PermissionPrompt::new(kind, app_id, parent_window, options, caller, sender);
        let weak = self.this.clone();
        let finished = token.to_owned();
        *prompt.on_finished.borrow_mut() = Some(Rc::new(move || {
            if let Some(manager) = weak.upgrade() {
                manager.remove(&finished);
            }
        }));
        // A caller that goes away takes its question with it.
        prompt.watch_caller(self.session.as_ref());
        self.prompts.borrow_mut().insert(token.to_owned(), prompt.clone());
        prompt.show();
        Ok(receiver)
    }

    fn dismiss(&self, token: &str, sender: &str) -> Result<(), fdo::Error> {
        let prompt = self.prompt(token);
        let Some(prompt) = prompt.filter(|prompt| prompt.caller() == sender) else {
            return Err(fdo::Error::AccessDenied("No such prompt for this caller".into()));
        };
        prompt.dismiss();
        Ok(())
    }

    fn remove(&self, token: &str) {
        // Goes once the event that finished it is over.
        let finished = self.prompts.borrow_mut().remove(token);
        danphe_base::event_loop::post(move || drop(finished));
    }
}

pub use interface::PermissionsInterface;

// The object on the bus, in a module of its own: its arguments keep the
// names the interface has always given them, which its introspection shows.
mod interface {
    #![allow(non_snake_case)]

    use std::collections::HashMap;

    use zbus::message::Header;
    use zbus::zvariant::OwnedValue;
    use zbus::{fdo, interface};

    use super::PermissionManager;
    use crate::served::Part;

    /// org.danphe.Services.Permissions.
    pub struct PermissionsInterface {
        pub part: Part<PermissionManager>,
    }


    #[interface(name = "org.danphe.Services.Permissions")]
    impl PermissionsInterface {
        /// Replies (response, results): 0 allowed, 1 denied or dismissed, 2
        /// failed; results carries whatever the kind's content chose.
        #[zbus(name = "Prompt", out_args("response", "results"))]
        async fn prompt(
            &self,
            token: String,
            kind: String,
            appId: String,
            parentWindow: String,
            options: HashMap<String, OwnedValue>,
            #[zbus(header)] header: Header<'_>,
        ) -> fdo::Result<(u32, HashMap<String, OwnedValue>)> {
            let caller = header.sender().map(|sender| sender.to_string()).unwrap_or_default();
            let receiver = self
                .part
                .run(move |manager| manager.open(&token, &kind, &appId, &parentWindow, &options, &caller))
                .await??;
            Ok(receiver.recv().await.unwrap_or((2, HashMap::new())))
        }

        #[zbus(name = "Dismiss")]
        async fn dismiss(&self, token: String, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
            let sender = header.sender().map(|sender| sender.to_string()).unwrap_or_default();
            self.part.run(move |manager| manager.dismiss(&token, &sender)).await?
        }
    }
}
