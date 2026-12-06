// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A program's About window: its icon, name, a line about it and a link,
//! centred under a dialog header with only a close control.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::colors::{ColorId, with_alpha};
use crate::event::{CursorShape, MouseButton, NO_MODIFIER, PointerEvent};
use crate::geometry::{RectF, SizeF};
use crate::icon::IconLoader;
use crate::keys;
use crate::label::Label;
use crate::painter::Painter;
use crate::text::{Span, TextAlignment};
use crate::view::{View, ViewCore, new_view};
use crate::window::Window;
use crate::window_controls;
use crate::window_header::WindowHeader;

// As wide as this; as tall as the contents, which makes it taller than wide.
const WIDTH: f64 = 280.0;
const HEADER_HEIGHT: f64 = window_controls::DIALOG_HEADER_HEIGHT;
const ICON_TOP: f64 = 40.0;
const ICON_SIZE: f64 = 112.0;
const ICON_GAP: f64 = 20.0;
const NAME_GAP: f64 = 8.0;
// The description wraps at this width.
const DESCRIPTION_WIDTH: f64 = 200.0;
const LINK_GAP: f64 = 20.0;
const BOTTOM_MARGIN: f64 = 40.0;

const PROJECT_LINK: &str = "https://github.com/c-bibek/chaulagain-os";

/// The link, opened by a click anywhere on it.
struct LinkLabel {
    label: Rc<Label>,
    core: ViewCore,
    pressed: Cell<bool>,
    clicked: RefCell<Option<Rc<dyn Fn()>>>,
}

impl View for LinkLabel {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        self.label.size_hint()
    }

    fn layout(&self) {
        self.label.core().set_geometry(self.core.local_rect());
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn cursor_shape(&self) -> CursorShape {
        CursorShape::Pointer
    }

    fn pointer_press(&self, event: &PointerEvent) {
        self.pressed.set(event.button == MouseButton::Left);
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let clicked = self.pressed.replace(false) && self.core.local_rect().contains(event.position);
        let action = self.clicked.borrow().clone();
        if let (true, Some(action)) = (clicked, action) {
            action();
        }
    }
}

/// The program's icon, a theme name or a file, its size in logical
/// pixels at any scale.
struct AboutIcon {
    core: ViewCore,
    source: String,
    size: f64,
}

impl View for AboutIcon {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        SizeF::new(self.size, self.size)
    }

    fn paint(&self, painter: &mut Painter) {
        if self.source.is_empty() {
            return;
        }
        let scale = painter.scale();
        let side = (self.size * scale).round() as i32;
        let image = IconLoader::with(|icons| {
            if self.source.starts_with('/') {
                icons.pixmap(&self.source, side)
            } else {
                icons.theme_icon(&self.source, self.size as i32, scale)
            }
        });
        let Some(image) = image else { return };
        // Where it lies, filtered.
        let origin = painter.offset();
        let mut paint = skia_safe::Paint::default();
        paint.set_alpha_f(painter.opacity() as f32);
        let rect = skia_safe::Rect::from_xywh((origin.x * scale) as f32, (origin.y * scale) as f32, side as f32, side as f32);
        let sampling = skia_safe::SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::None);
        painter.canvas().draw_image_rect_with_sampling_options(&image, None, rect, sampling, &paint);
    }
}

struct Content {
    core: ViewCore,
    header: Rc<WindowHeader>,
    icon: Rc<AboutIcon>,
    name: Rc<Label>,
    description: Rc<Label>,
    link: Rc<LinkLabel>,
}

impl Content {
    // Places the views from the top when asked to; the height they take.
    fn arrange(&self, width: f64, place: bool) -> f64 {
        let middle = width / 2.0;
        let centred = |view: &dyn View, y: f64, view_width: f64, height: f64| {
            if place {
                view.core().set_geometry(RectF::new((middle - view_width / 2.0).round(), y, view_width, height));
            }
        };
        let mut y = HEADER_HEIGHT + ICON_TOP;
        centred(&*self.icon, y, ICON_SIZE, ICON_SIZE);
        y += ICON_SIZE + ICON_GAP;
        let name_height = self.name.size_hint().height;
        centred(&*self.name, y, width, name_height);
        y += name_height + NAME_GAP;
        let description_width = DESCRIPTION_WIDTH.min(width);
        let description_height = self.description.height_for_width(description_width);
        centred(&*self.description, y, description_width, description_height);
        y += description_height + LINK_GAP;
        // Only the link's own width takes clicks.
        let link = self.link.size_hint();
        centred(&*self.link, y, link.width.min(width), link.height);
        y + link.height + BOTTOM_MARGIN
    }
}

impl View for Content {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.arrange(width, false)
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        self.header.core().set_geometry(RectF::new(0.0, 0.0, bounds.width, HEADER_HEIGHT));
        self.arrange(bounds.width, true);
    }
}

struct Inner {
    parent: Window,
    name: RefCell<String>,
    description: RefCell<String>,
    icon: RefCell<String>,
    link: RefCell<String>,
    window: RefCell<Option<Window>>,
    link_activated: RefCell<Option<Rc<dyn Fn(&str)>>>,
    closed: RefCell<Option<Rc<dyn Fn()>>>,
}

/// An About window for `parent`'s program. Cheap to clone.
#[derive(Clone)]
pub struct AboutDialog(Rc<Inner>);

impl AboutDialog {
    pub fn new(parent: &Window) -> AboutDialog {
        AboutDialog(Rc::new(Inner {
            parent: parent.clone(),
            name: RefCell::new(String::new()),
            description: RefCell::new(String::new()),
            icon: RefCell::new(String::new()),
            link: RefCell::new(PROJECT_LINK.to_owned()),
            window: RefCell::new(None),
            link_activated: RefCell::new(None),
            closed: RefCell::new(None),
        }))
    }

    pub fn set_name(&self, name: &str) {
        *self.0.name.borrow_mut() = name.to_owned();
    }

    pub fn set_description(&self, description: &str) {
        *self.0.description.borrow_mut() = description.to_owned();
    }

    /// A theme icon's name, or a file's path.
    pub fn set_icon_source(&self, icon: &str) {
        *self.0.icon.borrow_mut() = icon.to_owned();
    }

    pub fn set_link(&self, link: &str) {
        *self.0.link.borrow_mut() = link.to_owned();
    }

    /// Instead of opening the link in the browser.
    pub fn set_on_link_activated(&self, handler: impl Fn(&str) + 'static) {
        *self.0.link_activated.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn set_on_closed(&self, handler: impl Fn() + 'static) {
        *self.0.closed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn is_shown(&self) -> bool {
        self.0.window.borrow().is_some()
    }

    pub fn window(&self) -> Option<Window> {
        self.0.window.borrow().clone()
    }

    pub fn show(&self) {
        if self.is_shown() {
            return;
        }
        let window = Window::new();
        window.set_transient_parent(Some(&self.0.parent), true);
        window.set_content_view(self.content());
        window.resize(SizeF::new(WIDTH, 0.0));
        window.set_fits_content_height(true);
        window.set_user_resizable(false);
        let weak = Rc::downgrade(&self.0);
        window.set_on_close_requested(move || close(&weak));
        let weak = Rc::downgrade(&self.0);
        window.add_shortcut(NO_MODIFIER, keys::ESCAPE, move || close(&weak));
        *self.0.window.borrow_mut() = Some(window.clone());
        window.show();
    }

    pub fn close(&self) {
        close(&Rc::downgrade(&self.0));
    }

    fn content(&self) -> Rc<Content> {
        let header = WindowHeader::new(HEADER_HEIGHT);
        header.set_close_only(true);
        let icon = new_view(|core| AboutIcon { core, source: self.0.icon.borrow().clone(), size: ICON_SIZE });
        let name = Label::new(&self.0.name.borrow());
        name.set_font_size(22.0);
        name.set_weight(700);
        name.set_text_alignment(TextAlignment::Center);
        let description = Label::new(&self.0.description.borrow());
        description.set_font_size(12.0);
        description.set_color(Some(with_alpha(ColorId::TEXT, 0.7)));
        description.set_text_alignment(TextAlignment::Center);
        description.set_wrap(true);
        let url = self.0.link.borrow().clone();
        let link_label = Label::new("");
        link_label.edit(|block| {
            let mut span = Span::new(url.clone());
            span.color = Some(ColorId::HIGHLIGHT.into());
            span.underline = true;
            span.link = url.clone();
            block.set_spans(vec![span]);
        });
        let link = new_view(|core| LinkLabel {
            label: link_label.clone(),
            core,
            pressed: Cell::new(false),
            clicked: RefCell::new(None),
        });
        link.core().add_child(link_label);
        let weak = Rc::downgrade(&self.0);
        *link.clicked.borrow_mut() = Some(Rc::new(move || {
            let Some(inner) = weak.upgrade() else { return };
            let url = inner.link.borrow().clone();
            let handler = inner.link_activated.borrow().clone();
            match handler {
                Some(handler) => handler(&url),
                None => {
                    // Waited for on a thread of its own, so it leaves no zombie.
                    if let Ok(mut child) = std::process::Command::new("xdg-open").arg(&url).spawn() {
                        std::thread::spawn(move || child.wait());
                    }
                }
            }
        }));
        let content = new_view(|core| Content {
            core,
            header: header.clone(),
            icon: icon.clone(),
            name: name.clone(),
            description: description.clone(),
            link: link.clone(),
        });
        for child in [header as Rc<dyn View>, icon, name, description, link] {
            content.core().add_child(child);
        }
        content
    }
}

fn close(inner: &Weak<Inner>) {
    let Some(inner) = inner.upgrade() else { return };
    let window = inner.window.borrow_mut().take();
    let Some(window) = window else { return };
    window.hide();
    // Dropped on a later turn: this may run from the window's own handler.
    danphe_base::event_loop::post(move || drop(window));
    let handler = inner.closed.borrow().clone();
    if let Some(handler) = handler {
        handler();
    }
}
