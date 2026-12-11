// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A folder's crumbs, or the editor in their place, which goes to a typed
//! path and searches for anything else.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::Subscription;
use danphe_base::i18n::tr;
use danphe_base::timer::Timer;
use danphe_filemanager_core::folder_model::FolderModel;
use danphe_filemanager_core::mounts::MountsClient;
use danphe_filemanager_core::path_bar_model::{Crumb, path_crumbs};
use danphe_ui::colors::{ColorId, ColorRecipe, color};
use danphe_ui::event::{KeyEvent, MouseButton, PointerEvent};
use danphe_ui::painter::{Corners, RoundedShape};
use danphe_ui::text::Elide;
use danphe_ui::view::new_view_cyclic;
use danphe_ui::{Icon, Label, Menu, Painter, PointF, RectF, SizeF, TextField, Theme, View, ViewCore, keys, new_view};

use super::completion_popup::CompletionPopup;
use super::icon_grid::centered_start;
use crate::colors::{PATH_EDITOR_BACKGROUND, PATH_EDITOR_TEXT};
use crate::style;

const SMALL_SPACING: f64 = 6.0;
const LARGE_SPACING: f64 = 12.0;

type PathHandler = RefCell<Option<Rc<dyn Fn(&str)>>>;
type Handler = RefCell<Option<Rc<dyn Fn()>>>;

fn call_path(handler: &PathHandler, path: &str) {
    let handler = handler.borrow().clone();
    if let Some(handler) = handler {
        handler(path);
    }
}

fn call(handler: &Handler) {
    let handler = handler.borrow().clone();
    if let Some(handler) = handler {
        handler();
    }
}

struct CrumbView {
    label: Rc<Label>,
    chevron: Rc<Icon>,
    x: Cell<f64>,
    width: Cell<f64>,
    folded: Cell<bool>,
}

/// A folder's crumbs. When they do not fit, the names between the root and
/// the current folder shorten first, then fold into a "…" crumb, then the
/// root does too; the current folder is elided only once nothing is left to
/// fold.
pub struct Breadcrumbs {
    core: ViewCore,
    this: RefCell<Weak<Breadcrumbs>>,
    open_actions: bool,
    crumbs: RefCell<Vec<Crumb>>,
    views: RefCell<Vec<CrumbView>>,
    fold_label: Rc<Label>,
    fold_chevron: Rc<Icon>,
    fold_first: Cell<i32>,
    fold_last: Cell<i32>,
    fold_x: Cell<f64>,
    current_text_width: Cell<f64>,
    middle_text_width: Cell<f64>,
    pressed: Cell<i32>,
    dragged: Cell<bool>,
    press_position: Cell<PointF>,
    pressed_button: Cell<MouseButton>,
    fold_menu_open: Cell<bool>,
    menu: RefCell<Option<Menu>>,
    on_item_clicked: PathHandler,
    on_open_in_new_tab: PathHandler,
    on_open_in_new_window: PathHandler,
    /// A press outside every crumb.
    on_empty_clicked: Handler,
    /// A press moved past the drag distance.
    on_drag_started: Handler,
}

impl Breadcrumbs {
    pub fn new(open_actions: bool) -> Rc<Breadcrumbs> {
        let fold_label = Label::new("…");
        let fold_chevron = Icon::new("chevron-right", 10.0);
        let crumbs = new_view(|core| Breadcrumbs {
            core,
            this: RefCell::new(Weak::new()),
            open_actions,
            crumbs: RefCell::new(Vec::new()),
            views: RefCell::new(Vec::new()),
            fold_label: fold_label.clone(),
            fold_chevron: fold_chevron.clone(),
            fold_first: Cell::new(-1),
            fold_last: Cell::new(-1),
            fold_x: Cell::new(0.0),
            current_text_width: Cell::new(0.0),
            middle_text_width: Cell::new(0.0),
            pressed: Cell::new(-1),
            dragged: Cell::new(false),
            press_position: Cell::new(PointF::default()),
            pressed_button: Cell::new(MouseButton::Left),
            fold_menu_open: Cell::new(false),
            menu: RefCell::new(None),
            on_item_clicked: RefCell::new(None),
            on_open_in_new_tab: RefCell::new(None),
            on_open_in_new_window: RefCell::new(None),
            on_empty_clicked: RefCell::new(None),
            on_drag_started: RefCell::new(None),
        });
        *crumbs.this.borrow_mut() = Rc::downgrade(&crumbs);
        crumbs.core.set_name("breadcrumbs");
        crumbs.core.set_clips_children(true);
        crumbs.core.set_tracks_hover(true);
        crumbs.core.add_child(fold_label);
        crumbs.core.add_child(fold_chevron);
        crumbs
    }

    pub fn set_on_item_clicked(&self, handler: impl Fn(&str) + 'static) {
        *self.on_item_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_in_new_tab(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_tab.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_in_new_window(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_window.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_empty_clicked(&self, handler: impl Fn() + 'static) {
        *self.on_empty_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_drag_started(&self, handler: impl Fn() + 'static) {
        *self.on_drag_started.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_crumbs(&self, crumbs: Vec<Crumb>) {
        *self.crumbs.borrow_mut() = crumbs;
        let count = self.crumbs.borrow().len();
        {
            let mut views = self.views.borrow_mut();
            while views.len() > count {
                if let Some(view) = views.pop() {
                    let label: Rc<dyn View> = view.label;
                    let chevron: Rc<dyn View> = view.chevron;
                    self.core.take_child(&label);
                    self.core.take_child(&chevron);
                }
            }
            while views.len() < count {
                let label = Label::new("");
                let chevron = Icon::new("chevron-right", 10.0);
                self.core.add_child(label.clone());
                self.core.add_child(chevron.clone());
                views.push(CrumbView { label, chevron, x: Cell::new(0.0), width: Cell::new(0.0), folded: Cell::new(false) });
            }
            for (view, crumb) in views.iter().zip(self.crumbs.borrow().iter()) {
                view.label.set_text(&crumb.name);
            }
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    pub fn crumbs(&self) -> Vec<Crumb> {
        self.crumbs.borrow().clone()
    }

    fn highlight_height(&self) -> f64 {
        self.fold_label.size_hint().height + SMALL_SPACING
    }

    // The folding laid out at once: the widest names that fit, folding the
    // middle from the root side, then the root, then all but the current.
    fn relayout(&self) {
        let views = self.views.borrow();
        let n = views.len();
        let side_margin = SMALL_SPACING;
        let crumb_padding = LARGE_SPACING;
        let separator_width = 10.0 + SMALL_SPACING;
        let grid_unit = style::font_height();
        let ancestor_max = grid_unit * 8.0;
        let ancestor_min = grid_unit * 4.0;
        let current_min = grid_unit * 2.0;

        let natural: Vec<f64> = views.iter().map(|view| view.label.size_hint().width).collect();

        let crumb_width = |i: usize, middle: f64| {
            let text = if i == n - 1 { natural[i] } else { natural[i].min(if i == 0 { ancestor_max } else { middle }) };
            text + crumb_padding
        };
        let fold_width = self.fold_label.size_hint().width + crumb_padding;
        let total_width = |fold: (i32, i32), middle: f64| {
            let mut width = 0.0;
            let mut count = 0;
            if fold.0 >= 0 {
                width += fold_width;
                count += 1;
            }
            for i in 0..n {
                if i as i32 >= fold.0 && i as i32 <= fold.1 {
                    continue;
                }
                width += crumb_width(i, middle);
                count += 1;
            }
            width + separator_width * f64::from(0.max(count - 1))
        };

        let mut candidates: Vec<(i32, i32)> = vec![(-1, -1)];
        let mut last = 1;
        while last <= n as i32 - 3 {
            candidates.push((1, last));
            last += 1;
        }
        if n >= 3 {
            candidates.push((0, n as i32 - 3));
        }
        if n >= 2 {
            candidates.push((0, n as i32 - 2));
        }

        let available = self.core.geometry().width - side_margin * 2.0;
        let mut fold = *candidates.last().expect("at least the unfolded one");
        let mut middle = ancestor_max;
        for candidate in &candidates {
            if total_width(*candidate, ancestor_max) <= available {
                fold = *candidate;
                break;
            }
            if total_width(*candidate, ancestor_min) <= available {
                // The longest names give way first: the widest cap that fits.
                let mut low = ancestor_min;
                let mut high = ancestor_max;
                while high - low > 0.5 {
                    let mid = (low + high) / 2.0;
                    if total_width(*candidate, mid) <= available {
                        low = mid;
                    } else {
                        high = mid;
                    }
                }
                fold = *candidate;
                middle = low.floor();
                break;
            }
        }

        let others = if n > 0 { total_width(fold, middle) - crumb_width(n - 1, middle) } else { 0.0 };
        self.current_text_width.set(if n > 0 {
            natural[n - 1].min(current_min.max(available - others - crumb_padding))
        } else {
            0.0
        });
        self.middle_text_width.set(middle);
        self.fold_first.set(fold.0);
        self.fold_last.set(fold.1);

        let mut x = side_margin;
        for j in 0..n {
            if j as i32 == fold.0 {
                self.fold_x.set(x);
                x += fold_width + separator_width;
            }
            let view = &views[j];
            view.folded.set(j as i32 >= fold.0 && j as i32 <= fold.1);
            if view.folded.get() {
                continue;
            }
            view.x.set(x);
            let text_width = if j == n - 1 {
                self.current_text_width.get()
            } else {
                natural[j].min(if j == 0 { ancestor_max } else { middle })
            };
            view.width.set(text_width + crumb_padding);
            x += view.width.get() + separator_width;
        }
    }

    // The crumb under a point; the fold is -2, nothing -1.
    fn crumb_at(&self, point: PointF) -> i32 {
        if point.y < 2.0 || point.y > self.core.geometry().height - 2.0 {
            return -1;
        }
        for (i, view) in self.views.borrow().iter().enumerate() {
            if !view.folded.get() && point.x >= view.x.get() && point.x < view.x.get() + view.width.get() {
                return i as i32;
            }
        }
        if self.fold_first.get() >= 0
            && point.x >= self.fold_x.get()
            && point.x < self.fold_x.get() + self.fold_label.size_hint().width + LARGE_SPACING
        {
            return -2;
        }
        -1
    }
}

impl View for Breadcrumbs {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        self.relayout();
        let (text, _) = Theme::with(|theme| (theme.text, ()));
        let ancestor = style::text_alpha(0.6);
        let height = self.core.geometry().height - 4.0;
        let crumbs = self.crumbs.borrow();
        let views = self.views.borrow();
        let n = crumbs.len();

        for i in 0..n {
            let view = &views[i];
            let selected = i == n - 1;
            view.label.core().set_visible(!view.folded.get());
            view.chevron.core().set_visible(!view.folded.get() && !selected);
            if view.folded.get() {
                continue;
            }
            view.label.set_color(Some(ColorRecipe::from(if selected { text } else { ancestor })));
            // The end of a name, often a version or a suffix, tells folders apart.
            view.label.set_elide(if selected { Elide::Middle } else { Elide::Right });
            let hint = view.label.size_hint();
            let text_width = view.width.get() - LARGE_SPACING;
            view.label.core().set_geometry(RectF::new(
                view.x.get() + centered_start(view.width.get(), text_width),
                2.0 + centered_start(height, hint.height),
                text_width,
                hint.height,
            ));
            let elided = view.label.with(|block| block.is_elided());
            view.label.core().set_tool_tip(if elided { &crumbs[i].name } else { "" });
            view.chevron.set_color(Some(ColorRecipe::from(ancestor)));
            view.chevron.core().set_geometry(RectF::new(
                view.x.get() + view.width.get() + SMALL_SPACING / 2.0,
                2.0 + centered_start(height, 10.0),
                10.0,
                10.0,
            ));
        }

        let folded = self.fold_first.get() >= 0;
        self.fold_label.core().set_visible(folded);
        self.fold_chevron.core().set_visible(folded);
        if folded {
            let hint = self.fold_label.size_hint();
            let width = hint.width + LARGE_SPACING;
            self.fold_label.set_color(Some(ColorRecipe::from(ancestor)));
            self.fold_label.core().set_geometry(RectF::new(
                self.fold_x.get() + centered_start(width, hint.width),
                2.0 + centered_start(height, hint.height),
                hint.width,
                hint.height,
            ));
            self.fold_chevron.set_color(Some(ColorRecipe::from(ancestor)));
            self.fold_chevron.core().set_geometry(RectF::new(
                self.fold_x.get() + width + SMALL_SPACING / 2.0,
                2.0 + centered_start(height, 10.0),
                10.0,
                10.0,
            ));
        }
    }

    fn paint(&self, painter: &mut Painter) {
        let small_radius = Theme::current().small_radius;
        let pressed_color = color(ColorId::ITEM_PRESSED);
        let height = self.core.geometry().height - 4.0;
        let plate = self.highlight_height();
        let mut draw_plate = |x: f64, width: f64| {
            painter.draw_smooth_rectangle(
                RectF::new(x, 2.0 + (height - plate) / 2.0, width, plate),
                small_radius,
                pressed_color,
                0.0,
                danphe_ui::Color::TRANSPARENT,
            );
        };
        let pressed = self.pressed.get();
        let views = self.views.borrow();
        if pressed >= 0 && (pressed as usize) < views.len() && !views[pressed as usize].folded.get() {
            draw_plate(views[pressed as usize].x.get(), views[pressed as usize].width.get());
        }
        if self.fold_first.get() >= 0 && (pressed == -2 || self.fold_menu_open.get()) {
            draw_plate(self.fold_x.get(), self.fold_label.size_hint().width + LARGE_SPACING);
        }
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(self.crumb_at(event.position));
        self.pressed_button.set(event.button);
        self.press_position.set(event.position);
        self.dragged.set(false);
        self.core.request_paint();
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if self.dragged.get() {
            return;
        }
        let press = self.press_position.get();
        if (event.position.x - press.x).abs() > 4.0 || (event.position.y - press.y).abs() > 4.0 {
            self.dragged.set(true);
            call(&self.on_drag_started);
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let pressed = self.pressed.replace(-1);
        self.core.request_paint();
        if !self.dragged.get() && pressed == -1 && event.button == MouseButton::Left && self.on_empty_clicked.borrow().is_some() {
            call(&self.on_empty_clicked);
            return;
        }
        if self.dragged.get() || pressed == -1 || self.crumb_at(event.position) != pressed {
            return;
        }
        let Some(window) = self.core.window() else { return };
        let weak = self.this.borrow().clone();

        if pressed == -2 {
            let menu = Menu::new();
            let (first, last) = (self.fold_first.get(), self.fold_last.get());
            for i in first..=last {
                let crumb = self.crumbs.borrow()[i as usize].clone();
                let weak = weak.clone();
                menu.add_item(&crumb.name, move || {
                    if let Some(bar) = weak.upgrade() {
                        call_path(&bar.on_item_clicked, &crumb.path);
                    }
                });
            }
            self.fold_menu_open.set(true);
            let weak = weak.clone();
            menu.set_on_closed(move || {
                if let Some(bar) = weak.upgrade() {
                    bar.fold_menu_open.set(false);
                    bar.core.request_paint();
                }
            });
            menu.popup(&window, self.core.map_to_window(event.position));
            *self.menu.borrow_mut() = Some(menu);
            return;
        }

        let path = self.crumbs.borrow()[pressed as usize].path.clone();
        let button = self.pressed_button.get();
        if button == MouseButton::Right && self.open_actions {
            let menu = Menu::new();
            let (tab_path, window_path) = (path.clone(), path.clone());
            let (tab_weak, window_weak) = (weak.clone(), weak.clone());
            menu.add_item(&tr("Open In New Tab"), move || {
                if let Some(bar) = tab_weak.upgrade() {
                    call_path(&bar.on_open_in_new_tab, &tab_path);
                }
            });
            menu.add_item(&tr("Open In New Window"), move || {
                if let Some(bar) = window_weak.upgrade() {
                    call_path(&bar.on_open_in_new_window, &window_path);
                }
            });
            menu.popup(&window, self.core.map_to_window(event.position));
            *self.menu.borrow_mut() = Some(menu);
        } else if button == MouseButton::Middle && self.open_actions {
            call_path(&self.on_open_in_new_tab, &path);
        } else if button == MouseButton::Left {
            call_path(&self.on_item_clicked, &path);
        }
    }
}

/// The clear button inside the editor while a search shows.
struct ClearButton {
    core: ViewCore,
    icon: Rc<Icon>,
    on_clicked: Handler,
}

impl View for ClearButton {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(16.0, 16.0)
    }

    fn layout(&self) {
        self.icon.core().set_geometry(self.core.local_rect());
    }

    fn pointer_release(&self, _event: &PointerEvent) {
        call(&self.on_clicked);
    }
}

/// The breadcrumbs, or the editor in their place, which goes to a typed path
/// and searches for anything else.
pub struct PathBar {
    core: ViewCore,
    this: Weak<PathBar>,
    model: RefCell<Option<Rc<FolderModel>>>,
    url: RefCell<String>,
    editing: Cell<bool>,
    crumbs: Rc<Breadcrumbs>,
    editor: Rc<TextField>,
    clear: Rc<ClearButton>,
    debounce: Timer,
    completion: CompletionPopup,
    dragged: Cell<bool>,
    press: Cell<PointF>,
    search_changed: RefCell<Option<Subscription>>,
    mounts_changed: RefCell<Option<Subscription>>,
    on_item_clicked: PathHandler,
    on_editor_accepted: PathHandler,
    on_open_in_new_tab: PathHandler,
    on_open_in_new_window: PathHandler,
    /// The editor gave the keys back to the folder view.
    on_finished: Handler,
}

impl PathBar {
    pub fn new() -> Rc<PathBar> {
        let crumbs = Breadcrumbs::new(true);
        let editor = TextField::new("");
        let clear_icon = Icon::new("clear", 16.0);
        let clear = new_view(|core| ClearButton { core, icon: clear_icon.clone(), on_clicked: RefCell::new(None) });
        clear.core.add_child(clear_icon);
        let bar = new_view_cyclic(|core, this: &Weak<PathBar>| PathBar {
            core,
            this: this.clone(),
            model: RefCell::new(None),
            url: RefCell::new(String::new()),
            editing: Cell::new(false),
            crumbs: crumbs.clone(),
            editor: editor.clone(),
            clear: clear.clone(),
            debounce: Timer::new(),
            completion: CompletionPopup::new(&editor),
            dragged: Cell::new(false),
            press: Cell::new(PointF::default()),
            search_changed: RefCell::new(None),
            mounts_changed: RefCell::new(None),
            on_item_clicked: RefCell::new(None),
            on_editor_accepted: RefCell::new(None),
            on_open_in_new_tab: RefCell::new(None),
            on_open_in_new_window: RefCell::new(None),
            on_finished: RefCell::new(None),
        });
        bar.core.set_name("pathBar");
        // Clicks open the editor or a folder; drags move the window.
        bar.core.set_moves_window(true);
        bar.core.add_child(crumbs.clone());
        crumbs.core().set_moves_window(true);
        let weak = Rc::downgrade(&bar);
        crumbs.set_on_item_clicked({
            let weak = weak.clone();
            move |path| {
                if let Some(bar) = weak.upgrade() {
                    call_path(&bar.on_item_clicked, path);
                }
            }
        });
        crumbs.set_on_open_in_new_tab({
            let weak = weak.clone();
            move |path| {
                if let Some(bar) = weak.upgrade() {
                    call_path(&bar.on_open_in_new_tab, path);
                }
            }
        });
        crumbs.set_on_open_in_new_window({
            let weak = weak.clone();
            move |path| {
                if let Some(bar) = weak.upgrade() {
                    call_path(&bar.on_open_in_new_window, path);
                }
            }
        });
        crumbs.set_on_empty_clicked({
            let weak = weak.clone();
            move || {
                if let Some(bar) = weak.upgrade() {
                    bar.open_editor();
                }
            }
        });
        // A window opened on a new mount can come before the mount's own listing does.
        *bar.mounts_changed.borrow_mut() = Some(MountsClient::instance().mounts_changed.connect({
            let weak = weak.clone();
            move |_| {
                let Some(bar) = weak.upgrade() else { return };
                let url = bar.url.borrow().clone();
                if !url.is_empty() {
                    bar.update_url(&url);
                }
            }
        }));

        bar.core.add_child(editor.clone());
        editor.core().set_name("pathEditor");
        editor.set_frame_visible(false);
        editor.set_placeholder(&tr("Search or Enter Path"));
        editor.set_select_by_mouse(true);
        editor.core().set_visible(false);
        bar.core.add_child(clear.clone());
        clear.core.set_visible(false);
        *clear.on_clicked.borrow_mut() = Some(Rc::new({
            let weak = weak.clone();
            move || {
                let Some(bar) = weak.upgrade() else { return };
                bar.end_search();
                call(&bar.on_finished);
            }
        }));

        bar.debounce.set_single_shot(true);
        bar.debounce.set_interval(Duration::from_millis(150));
        bar.debounce.set_on_timeout({
            let weak = weak.clone();
            move || {
                let Some(bar) = weak.upgrade() else { return };
                let model = bar.model.borrow().clone();
                if let Some(model) = model {
                    model.set_search_text(&bar.editor.text());
                }
            }
        });

        editor.set_on_text_edited({
            let weak = weak.clone();
            move || {
                let Some(bar) = weak.upgrade() else { return };
                let text = bar.editor.text();
                if Self::is_path(&text) {
                    bar.debounce.stop();
                    if bar.searching() {
                        if let Some(model) = bar.model.borrow().clone() {
                            model.set_search_text("");
                        }
                    }
                } else {
                    bar.debounce.start();
                }
                bar.completion.edited(Self::is_path(&bar.editor.text()));
            }
        });
        editor.set_on_text_changed({
            let weak = weak.clone();
            move || {
                let Some(bar) = weak.upgrade() else { return };
                bar.completion.text_changed();
                bar.layout();
            }
        });
        editor.set_on_accepted({
            let weak = weak.clone();
            move || {
                let Some(bar) = weak.upgrade() else { return };
                bar.debounce.stop();
                let text = bar.editor.text();
                if Self::is_path(&text) {
                    call_path(&bar.on_editor_accepted, &text);
                    bar.close_editor();
                } else if let Some(model) = bar.model.borrow().clone() {
                    model.set_search_text(&text);
                }
                call(&bar.on_finished);
            }
        });
        // The editor: keys go to the completion first; losing the keys closes it.
        editor.set_key_filter({
            let weak = weak.clone();
            move |event| weak.upgrade().is_some_and(|bar| bar.editor_key(event))
        });
        editor.set_on_focus_changed({
            let weak = weak.clone();
            move |focused| {
                if let Some(bar) = weak.upgrade() {
                    bar.editor_focus_changed(focused);
                }
            }
        });

        bar.completion.set_on_activated({
            let weak = weak.clone();
            move |path| {
                let Some(bar) = weak.upgrade() else { return };
                call_path(&bar.on_editor_accepted, path);
                bar.close_editor();
            }
        });
        bar
    }

    pub fn set_on_item_clicked(&self, handler: impl Fn(&str) + 'static) {
        *self.on_item_clicked.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_editor_accepted(&self, handler: impl Fn(&str) + 'static) {
        *self.on_editor_accepted.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_in_new_tab(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_tab.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_open_in_new_window(&self, handler: impl Fn(&str) + 'static) {
        *self.on_open_in_new_window.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_finished(&self, handler: impl Fn() + 'static) {
        *self.on_finished.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn breadcrumbs(&self) -> &Rc<Breadcrumbs> {
        &self.crumbs
    }

    pub fn editor(&self) -> &Rc<TextField> {
        &self.editor
    }

    fn is_path(text: &str) -> bool {
        // File names cannot hold a slash, so text with one is a path to go to.
        text.contains('/') || text.starts_with('~') || text.starts_with("trash:") || text.starts_with("file:")
    }

    fn searching(&self) -> bool {
        self.model.borrow().as_ref().is_some_and(|model| !model.search_text().is_empty())
    }

    pub fn is_editing(&self) -> bool {
        self.editing.get()
    }

    pub fn set_folder_model(&self, model: Option<&Rc<FolderModel>>) {
        *self.model.borrow_mut() = model.cloned();
        *self.search_changed.borrow_mut() = None;
        if let Some(model) = model {
            let weak = self.this.clone();
            let subscription = model.search_changed.connect(move |_| {
                let Some(bar) = weak.upgrade() else { return };
                // Ended from elsewhere: Back, or a folder opened from the results.
                if !bar.debounce.is_active() && !bar.editor.core().has_focus() {
                    let text = bar.model.borrow().as_ref().map(|model| model.search_text()).unwrap_or_default();
                    bar.editor.set_text(&text);
                }
                bar.update_visibility();
            });
            *self.search_changed.borrow_mut() = Some(subscription);
        }
        self.update_visibility();
    }

    pub fn update_url(&self, url: &str) {
        let (crumbs, resolved) = path_crumbs(url);
        *self.url.borrow_mut() = resolved;
        self.crumbs.set_crumbs(crumbs);
    }

    /// The editor's placeholder; the crumbs follow the next `update_url`.
    pub fn retranslate(&self) {
        self.editor.set_placeholder(&tr("Search or Enter Path"));
    }

    fn update_visibility(&self) {
        let editor_shown = self.editing.get() || self.searching();
        self.editor.core().set_visible(editor_shown);
        self.crumbs.core().set_visible(!editor_shown);
        self.clear.core.set_visible(editor_shown && self.searching());
        self.core.request_layout();
        self.core.request_paint();
    }

    pub fn open_editor(&self) {
        self.debounce.stop();
        self.completion.reset();
        self.editor.set_text(&self.url.borrow());
        self.editing.set(true);
        self.update_visibility();
        self.editor.core().set_focus(danphe_ui::event::FocusReason::Other);
        self.editor.select_all();
    }

    pub fn open_search(&self) {
        self.debounce.stop();
        self.completion.reset();
        let text = if self.searching() {
            self.model.borrow().as_ref().map(|model| model.search_text()).unwrap_or_default()
        } else {
            String::new()
        };
        self.editor.set_text(&text);
        self.editing.set(true);
        self.update_visibility();
        self.editor.core().set_focus(danphe_ui::event::FocusReason::Other);
        self.editor.select_all();
    }

    pub fn end_search(&self) {
        self.debounce.stop();
        self.editing.set(false);
        self.editor.set_text("");
        if self.searching() {
            if let Some(model) = self.model.borrow().clone() {
                model.set_search_text("");
            }
        }
        self.update_visibility();
    }

    /// Shows the current tab's search, if it has one, without the keys.
    pub fn close_editor(&self) {
        self.debounce.stop();
        self.editing.set(false);
        let text = if self.searching() {
            self.model.borrow().as_ref().map(|model| model.search_text()).unwrap_or_default()
        } else {
            String::new()
        };
        self.editor.set_text(&text);
        self.completion.reset();
        self.update_visibility();
    }

    fn editor_focus_changed(&self, focused: bool) {
        if !focused && self.editing.get() {
            self.editing.set(false);
            self.update_visibility();
        }
        if !focused {
            self.completion.hide();
        }
    }

    fn editor_key(&self, event: &KeyEvent) -> bool {
        if self.completion.handle_key(event, Self::is_path(&self.editor.text())) {
            return true;
        }
        if event.key == keys::ESCAPE {
            self.end_search();
            call(&self.on_finished);
            return true;
        }
        false
    }
}

impl View for PathBar {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let rect = self.core.local_rect();
        self.crumbs.core().set_geometry(rect);

        // Lower than the header buttons, centred on them.
        let height = 28.0;
        self.editor.core().set_geometry(RectF::new(0.0, centered_start(rect.height, height), rect.width, height));
        self.editor.set_text_color(Some(ColorRecipe::from(color(PATH_EDITOR_TEXT))));
        let clear_x = rect.width - SMALL_SPACING * 1.5 - 16.0;
        self.clear.core.set_geometry(RectF::new(clear_x, centered_start(rect.height, 16.0), 16.0, 16.0));
        self.clear.icon.set_color(Some(ColorRecipe::from(Theme::current().disabled_text)));
        self.editor.set_text_margins(
            LARGE_SPACING,
            if self.clear.core.is_visible() { rect.width - clear_x + SMALL_SPACING } else { LARGE_SPACING },
        );
    }

    fn paint(&self, painter: &mut Painter) {
        if !self.editor.core().is_visible() {
            return;
        }
        let theme = Theme::current();
        let field = self.editor.core().geometry();
        let background = color(PATH_EDITOR_BACKGROUND);
        // A search left showing keeps a faint outline, so it still reads as a field.
        let border = if self.editor.core().has_focus() { theme.highlight } else { style::text_alpha(0.15) };
        painter.draw_rounded_rect(field, RoundedShape::new(theme.small_radius, 0.0, Corners::Circular), background, 1.0, border);
    }

    // Clicking anywhere that is not a crumb opens the editor.
    fn pointer_press(&self, event: &PointerEvent) {
        self.dragged.set(false);
        self.press.set(event.position);
    }

    fn pointer_move(&self, event: &PointerEvent) {
        let press = self.press.get();
        if (event.position.x - press.x).abs() > 4.0 || (event.position.y - press.y).abs() > 4.0 {
            self.dragged.set(true);
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        if !self.dragged.get() && event.button == MouseButton::Left {
            self.open_editor();
        }
    }
}
