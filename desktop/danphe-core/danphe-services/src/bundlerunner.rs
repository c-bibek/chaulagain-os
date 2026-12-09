// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! org.danphe.Services.BundleRunner: offers to install the program that
//! runs application bundles, then opens the bundle.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use danphe_base::application_registry::{ApplicationRegistry, ChangeListener};
use danphe_base::i18n::{format, tr};
use danphe_base::{EventLoop, Subscription, application_bundle};
use danphe_ui::cell_layout::CellLayout;
use danphe_ui::colors::{ColorId, ColorRecipe};
use danphe_ui::event::NO_MODIFIER;
use danphe_ui::geometry::Margins;
use danphe_ui::progress_bar::ProgressBar;
use danphe_ui::text_area::TextArea;
use danphe_ui::theme::Theme;
use danphe_ui::view::{Alignment, LayoutHints, View, ViewCore, new_view};
use danphe_ui::{Application, DialogButton, DialogWindow, HeaderButton, Label, Painter, ScrollView, Window, keys};
use zbus::zvariant::Value;

use crate::bus::Bus;
use crate::packagekit::{InstallState, Installer};
use crate::served::Part;

pub const PATH: &str = "/org/danphe/Services/BundleRunner";
pub const INTERFACE: &str = "org.danphe.Services.BundleRunner";
const PACKAGE: &str = "danphe-reef";

const WIDTH: f64 = 400.0;
const STOP_BUTTON: f64 = 24.0;
const STOP_GLYPH: f64 = 16.0;
// How far the stop glyph's drawing stops short of its box's end, as a share
// of the box.
const STOP_GLYPH_END_INSET: f64 = 3.0 / 56.0;
const DETAILS_HEIGHT: f64 = 140.0;

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

fn call(callback: &Callback) {
    let callback = callback.borrow().clone();
    if let Some(callback) = callback {
        callback();
    }
}

// The stop glyph in the secondary text colour, which follows the theme.
fn stop_button() -> Rc<HeaderButton> {
    let button = HeaderButton::new("", STOP_BUTTON);
    button.set_glyph("stop", STOP_GLYPH);
    button.set_before_paint(|button| button.set_glyph_color(Some(Theme::with(|theme| theme.disabled_text))));
    button
}

// The rounded plate behind the error's text.
struct DetailsPlate {
    core: ViewCore,
    content: Rc<dyn View>,
}

impl View for DetailsPlate {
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

// What the content shows: the question, the installation, or why it did
// not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Ask,
    Progress,
    Unavailable,
    Failed,
}

// The dialog's content for its page, made again when the page changes.
struct Content {
    message: Rc<Label>,
    details: Option<Rc<TextArea>>,
    progress: Option<Rc<ProgressBar>>,
    stop: Option<Rc<HeaderButton>>,
}

/// Offers to install the package a bundle needs before it can open, and
/// shows the installation.
pub struct InstallDialog {
    this: Weak<InstallDialog>,
    package: String,
    file_name: String,
    installer: Rc<Installer>,
    dialog: DialogWindow,
    page: Cell<Page>,
    content: RefCell<Option<Content>>,
    _changed: RefCell<Option<Subscription>>,
    _language_changed: RefCell<Option<Subscription>>,
    on_installed: Callback,
    on_unavailable: Callback,
    on_done: Callback,
}

impl InstallDialog {
    pub fn new(package: &str, file_name: &str, system: Option<Bus>) -> Rc<InstallDialog> {
        let dialog = Rc::new_cyclic(|this| InstallDialog {
            this: this.clone(),
            package: package.to_owned(),
            file_name: file_name.to_owned(),
            installer: Installer::new(system),
            dialog: DialogWindow::new(None, &tr("Install Reef"), WIDTH),
            page: Cell::new(Page::Ask),
            content: RefCell::new(None),
            _changed: RefCell::new(None),
            _language_changed: RefCell::new(None),
            on_installed: RefCell::new(None),
            on_unavailable: RefCell::new(None),
            on_done: RefCell::new(None),
        });
        // Cancel, Stop or OK closes it.
        dialog.dialog.set_close_visible(false);
        dialog.set_content();
        let weak = dialog.this.clone();
        dialog.dialog.set_on_closed(move || {
            if let Some(dialog) = weak.upgrade() {
                call(&dialog.on_done);
            }
        });
        if let Some(window) = dialog.dialog.window() {
            window.set_background_color(Some(ColorRecipe::Same(ColorId::SECOND_BACKGROUND)));
            window.set_skip_taskbar(true);
            window.set_always_on_top(true);
            let weak = dialog.this.clone();
            window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || {
                if let Some(dialog) = weak.upgrade() {
                    dialog.dismiss();
                }
            });
        }
        let weak = dialog.this.clone();
        *dialog._changed.borrow_mut() = Some(dialog.installer.changed().connect(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.update();
            }
        }));
        if let Some(application) = Application::instance() {
            let weak = dialog.this.clone();
            *dialog._language_changed.borrow_mut() = Some(application.language_changed().connect(move |_| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.retranslate();
                }
            }));
        }
        dialog
    }

    /// The package is installed; the dialog closes.
    pub fn set_on_installed(&self, handler: impl Fn() + 'static) {
        *self.on_installed.borrow_mut() = Some(Rc::new(handler));
    }

    /// No package source of this system has the package.
    pub fn set_on_unavailable(&self, handler: impl Fn() + 'static) {
        *self.on_unavailable.borrow_mut() = Some(Rc::new(handler));
    }

    /// Closed, whichever way.
    pub fn set_on_done(&self, handler: impl Fn() + 'static) {
        *self.on_done.borrow_mut() = Some(Rc::new(handler));
    }

    /// The window, until the dialog closes.
    pub fn window(&self) -> Option<Window> {
        self.dialog.window()
    }

    pub fn dialog(&self) -> &DialogWindow {
        &self.dialog
    }

    pub fn page(&self) -> Page {
        self.page.get()
    }

    pub fn installer(&self) -> &Rc<Installer> {
        &self.installer
    }

    /// The message the dialog shows.
    pub fn message(&self) -> String {
        self.content.borrow().as_ref().map(|content| content.message.text()).unwrap_or_default()
    }

    /// The error's text, shown when the installation failed with one.
    pub fn details(&self) -> Option<Rc<TextArea>> {
        self.content.borrow().as_ref().and_then(|content| content.details.clone())
    }

    /// The bar shown while the package installs.
    pub fn progress_bar(&self) -> Option<Rc<ProgressBar>> {
        self.content.borrow().as_ref().and_then(|content| content.progress.clone())
    }

    /// The stop button shown while the package installs.
    pub fn stop_button(&self) -> Option<Rc<HeaderButton>> {
        self.content.borrow().as_ref().and_then(|content| content.stop.clone())
    }

    /// Shows it, raised with the token the bundle was opened with.
    pub fn show(&self, activation_token: &str) {
        let Some(window) = self.dialog.window() else { return };
        self.dialog.show();
        window.activate_with_token(activation_token);
    }

    // The content for the page, made anew.
    fn set_content(&self) {
        let page = self.page.get();
        let view = CellLayout::column();
        view.set_spacing(12.0);

        let message = Label::new("");
        message.set_wrap(true);
        message.set_color(Some(ColorRecipe::Same(ColorId::DISABLED_TEXT)));
        message.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
        view.core().add_child(message.clone());
        let mut content = Content { message, details: None, progress: None, stop: None };

        // PackageKit's error text can run to dozens of lines: it scrolls and
        // can be copied.
        let error = self.installer.error();
        if page == Page::Failed && !error.is_empty() {
            let scroll = ScrollView::new();
            scroll.set_scroll_directions(false, true);
            scroll.set_corner_radius(Theme::with(|theme| theme.small_radius));
            let area = TextArea::new(&error);
            area.set_read_only(true);
            area.set_frame_visible(false);
            area.set_padding(Margins::all(8.0));
            area.set_font_size(12.0);
            area.core().set_layout_hints(LayoutHints { fill_width: true, ..LayoutHints::default() });
            scroll.set_content(area.clone());
            let plate: Rc<dyn View> = new_view(|core| DetailsPlate { core, content: scroll.clone() });
            plate.core().add_child(scroll);
            plate.core().set_layout_hints(LayoutHints {
                fill_width: true,
                preferred_height: DETAILS_HEIGHT,
                ..LayoutHints::default()
            });
            view.core().add_child(plate);
            content.details = Some(area);
        }
        if page == Page::Progress {
            let row = CellLayout::row();
            row.set_spacing(8.0);
            row.core().set_layout_hints(LayoutHints {
                fill_width: true,
                margins: Margins { bottom: 8.0, ..Margins::default() },
                ..LayoutHints::default()
            });
            let progress = ProgressBar::new();
            progress.core().set_layout_hints(LayoutHints {
                fill_width: true,
                alignment: Alignment::Center,
                ..LayoutHints::default()
            });
            row.core().add_child(progress.clone());
            let stop = stop_button();
            stop.core().set_tool_tip(&tr("Stop"));
            stop.core().set_layout_hints(LayoutHints { alignment: Alignment::Center, ..LayoutHints::default() });
            let weak = self.this.clone();
            stop.set_on_clicked(move || {
                if let Some(dialog) = weak.upgrade() {
                    dialog.dismiss();
                }
            });
            row.core().add_child(stop.clone());
            // The button reaches past the bar's line so the lines around it
            // keep their places.
            let overhang = (STOP_BUTTON - progress.size_hint().height) / 2.0;
            row.set_padding(Margins {
                left: 0.0,
                top: -overhang,
                right: -(STOP_GLYPH_END_INSET * STOP_GLYPH + (STOP_BUTTON - STOP_GLYPH) / 2.0).round(),
                bottom: -overhang,
            });
            view.core().add_child(row);
            content.progress = Some(progress);
            content.stop = Some(stop);
        } else {
            let actions = CellLayout::row();
            actions.set_spacing(8.0);
            actions.core().set_layout_hints(LayoutHints {
                horizontal_alignment: Alignment::End,
                margins: Margins { top: 4.0, ..Margins::default() },
                ..LayoutHints::default()
            });
            if page == Page::Ask {
                let cancel = DialogButton::new(&tr("Cancel"), false);
                let weak = self.this.clone();
                cancel.set_on_clicked(move || {
                    if let Some(dialog) = weak.upgrade() {
                        dialog.dismiss();
                    }
                });
                actions.core().add_child(cancel);
                let install = DialogButton::new(&tr("Install"), true);
                let weak = self.this.clone();
                install.set_on_clicked(move || {
                    if let Some(dialog) = weak.upgrade() {
                        dialog.installer.install(&dialog.package);
                    }
                });
                actions.core().add_child(install);
            } else {
                let done = DialogButton::new(&tr("OK"), true);
                let weak = self.this.clone();
                done.set_on_clicked(move || {
                    if let Some(dialog) = weak.upgrade() {
                        dialog.dialog.close();
                    }
                });
                actions.core().add_child(done);
            }
            view.core().add_child(actions);
        }
        // Filled in as it is made, before it is placed in the window.
        self.refresh(&content);
        *self.content.borrow_mut() = Some(content);
        self.dialog.set_content_view(view);
    }

    fn refresh(&self, content: &Content) {
        let installer = &self.installer;
        match self.page.get() {
            Page::Ask => content.message.set_text(&format(
                &tr("To open “{name}”, Reef has to be downloaded and installed."),
                &[("name", &self.file_name)],
            )),
            Page::Progress => {
                content.message.set_text(&match installer.state() {
                    InstallState::Installing => tr("Installing…"),
                    InstallState::Downloading => tr("Downloading…"),
                    _ => tr("Looking for Reef…"),
                });
                let progress = installer.progress();
                if let Some(bar) = &content.progress {
                    bar.set_indeterminate(progress < 0);
                    bar.set_value(if progress < 0 { 0.0 } else { f64::from(progress) / 100.0 });
                }
                if let Some(stop) = &content.stop {
                    stop.core().set_enabled(installer.can_cancel());
                }
            }
            Page::Unavailable => content.message.set_text(&tr("Reef is not available for this computer.")),
            Page::Failed => content.message.set_text(&tr("Reef could not be installed.")),
        }
    }

    fn retranslate(&self) {
        // Closed: it goes once the event is over.
        if self.dialog.window().is_none() {
            return;
        }
        self.dialog.set_title(&tr("Install Reef"));
        self.set_content();
    }

    fn update(&self) {
        if self.dialog.window().is_none() {
            return;
        }
        let page = match self.installer.state() {
            InstallState::Installed => {
                call(&self.on_installed);
                self.dialog.close();
                return;
            }
            InstallState::Looking | InstallState::Downloading | InstallState::Installing => Page::Progress,
            InstallState::Unavailable => {
                call(&self.on_unavailable);
                Page::Unavailable
            }
            InstallState::Error => Page::Failed,
            InstallState::Idle => Page::Ask,
        };
        if page == self.page.get() {
            let content = self.content.borrow();
            if let Some(content) = content.as_ref() {
                self.refresh(content);
            }
            return;
        }
        self.page.set(page);
        self.set_content();
    }

    // An installation that can no longer be stopped keeps its dialog.
    pub fn dismiss(&self) {
        if !self.installer.is_busy() {
            self.dialog.close();
        } else if self.installer.can_cancel() {
            self.installer.cancel();
        }
    }

    /// As OK does.
    pub fn close(&self) {
        self.dialog.close();
    }
}

/// The program that runs bundles, offered when it is missing.
pub struct BundleRunner {
    this: Weak<BundleRunner>,
    session: Option<Bus>,
    system: Option<Bus>,
    registry: ApplicationRegistry,
    published: Cell<bool>,
    dialog: RefCell<Option<Rc<InstallDialog>>>,
    path: RefCell<String>,
    installable: Cell<bool>,
    // Waits for the registry: to finish loading, or to know the new
    // program. The registry tells of its changes on its own thread; they
    // reach the runner on the main loop through `part`.
    part: Option<Part<BundleRunner>>,
    registry_changed: RefCell<Option<ChangeListener>>,
    waiting_for: RefCell<Option<Box<dyn Fn(&BundleRunner) -> bool>>>,
    // Ends the registry's reading when the runner goes.
    _stop_registry: async_channel::Sender<()>,
}

impl BundleRunner {
    /// `registry` is read from now on, before a bundle is asked for; it
    /// follows the session's language on `session`.
    pub fn new(session: Option<Bus>, system: Option<Bus>, registry: ApplicationRegistry) -> Rc<BundleRunner> {
        let (stop, stopped) = async_channel::bounded::<()>(1);
        let connection = session.as_ref().map(|session| session.connection().clone());
        let reading = registry.run(connection.clone());
        let driver = async move {
            futures_lite::future::or(reading, async move {
                let _ = stopped.recv().await;
            })
            .await;
        };
        match &connection {
            Some(connection) => connection.executor().spawn(driver, "applications").detach(),
            None => {
                let _ = std::thread::Builder::new().name("applications".into()).spawn(move || async_io::block_on(driver));
            }
        }
        let runner = Rc::new_cyclic(|this| BundleRunner {
            this: this.clone(),
            session,
            system,
            registry,
            published: Cell::new(false),
            dialog: RefCell::new(None),
            path: RefCell::new(String::new()),
            installable: Cell::new(true),
            part: EventLoop::current().map(|event_loop| Part::new(event_loop.handle())),
            registry_changed: RefCell::new(None),
            waiting_for: RefCell::new(None),
            _stop_registry: stop,
        });
        if let Some(part) = &runner.part {
            part.attach(&runner);
        }
        runner
    }

    pub fn set_published(&self, published: bool) {
        self.published.set(published && self.session.is_some());
    }

    /// False once the package sources turned out not to have it.
    pub fn is_installable(&self) -> bool {
        self.installable.get()
    }

    pub fn dialog(&self) -> Option<Rc<InstallDialog>> {
        self.dialog.borrow().clone()
    }

    // Runs `check` at each change of the registry until it says it is
    // done; a later wait takes the place of this one.
    fn wait_for(&self, check: impl Fn(&BundleRunner) -> bool + 'static) {
        *self.waiting_for.borrow_mut() = Some(Box::new(check));
        let Some(part) = self.part.clone() else { return };
        let told = part.clone();
        let listener = self.registry.subscribe(move || {
            told.post(|runner| runner.registry_changed());
        });
        *self.registry_changed.borrow_mut() = Some(listener);
        // A change between the question and the subscription is seen too.
        part.post(|runner| runner.registry_changed());
    }

    fn registry_changed(&self) {
        let check = self.waiting_for.borrow_mut().take();
        let Some(check) = check else { return };
        let done = check(self);
        // The check may have started a wait of its own.
        if self.waiting_for.borrow().is_some() {
            return;
        }
        if done {
            self.registry_changed.borrow_mut().take();
        } else {
            *self.waiting_for.borrow_mut() = Some(check);
        }
    }

    /// False when the program cannot be had.
    pub fn offer(&self, path: &str, activation_token: &str) -> bool {
        let bundle = application_bundle::bundle_path(path);
        if bundle.is_empty() {
            return false;
        }
        if self.registry.is_loading() {
            let token = activation_token.to_owned();
            self.wait_for(move |runner| {
                if runner.registry.is_loading() {
                    return false;
                }
                runner.offer(&bundle, &token);
                true
            });
            return self.installable.get();
        }
        if self.registry.runs_bundles() {
            self.open(&bundle);
            return true;
        }
        if !self.installable.get() {
            return false;
        }
        if self.dialog.borrow().is_none() {
            *self.path.borrow_mut() = bundle.clone();
            let file_name = std::path::Path::new(&bundle).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let dialog = InstallDialog::new(PACKAGE, &file_name, self.system.clone());
            let weak = self.this.clone();
            dialog.set_on_installed(move || {
                if let Some(runner) = weak.upgrade() {
                    runner.installed();
                }
            });
            let weak = self.this.clone();
            dialog.set_on_unavailable(move || {
                if let Some(runner) = weak.upgrade() {
                    runner.set_unavailable();
                }
            });
            let weak = self.this.clone();
            dialog.set_on_done(move || {
                if let Some(runner) = weak.upgrade() {
                    // Called from the dialog's own handlers: it goes after them.
                    let gone = runner.dialog.borrow_mut().take();
                    danphe_base::event_loop::post(move || drop(gone));
                }
            });
            *self.dialog.borrow_mut() = Some(dialog);
        }
        if let Some(dialog) = self.dialog() {
            dialog.show(activation_token);
        }
        true
    }

    // The runtime's registry may not know the new program yet.
    fn open(&self, path: &str) {
        let Some(entry) = self.registry.read_bundle(path) else {
            warning!("Cannot read the bundle {path}");
            return;
        };
        let command = entry.command();
        let working_directory = entry.working_directory.clone();
        let id = entry.id.clone();
        let connection = self.session.as_ref().map(|session| session.connection().clone());
        let launch = async move {
            danphe_core_common::runtime_client::launch_command(connection.as_ref(), &command, &working_directory, &id).await;
        };
        match &self.session {
            Some(session) => session.connection().executor().spawn(launch, "launch").detach(),
            None => {
                async_io::block_on(launch);
            }
        }
    }

    fn installed(&self) {
        let path = self.path.borrow().clone();
        if self.registry.runs_bundles() {
            self.open(&path);
            return;
        }
        self.wait_for(move |runner| {
            if !runner.registry.runs_bundles() {
                return false;
            }
            runner.open(&path);
            true
        });
    }

    fn set_unavailable(&self) {
        self.installable.set(false);
        if let (true, Some(session)) = (self.published.get(), &self.session) {
            session.emit_properties_changed(PATH, INTERFACE, HashMap::from([("installable", Value::from(false))]));
        }
    }
}

impl Drop for BundleRunner {
    fn drop(&mut self) {
        if let Some(part) = &self.part {
            part.detach();
        }
    }
}

pub use interface::BundleRunnerInterface;

mod interface {
    #![allow(non_snake_case)]

    use zbus::{fdo, interface};

    use super::BundleRunner;
    use crate::served::Part;

    /// org.danphe.Services.BundleRunner.
    pub struct BundleRunnerInterface {
        pub part: Part<BundleRunner>,
    }

    #[interface(name = "org.danphe.Services.BundleRunner")]
    impl BundleRunnerInterface {
        /// False once the package sources turned out not to have it.
        #[zbus(property, name = "installable")]
        async fn installable(&self) -> fdo::Result<bool> {
            self.part.run(|runner| runner.is_installable()).await
        }

        /// Offers to install the program that runs bundles, then opens
        /// path. False when the program cannot be had.
        #[zbus(name = "offer", out_args("offered"))]
        async fn offer(&self, path: String, activationToken: String) -> fdo::Result<bool> {
            self.part.run(move |runner| runner.offer(&path, &activationToken)).await
        }
    }
}
