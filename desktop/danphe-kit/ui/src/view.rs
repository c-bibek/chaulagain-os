// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! Views: the rectangles a window is made of, in a tree. A view paints
//! itself, then its children over it, in the order they were added; input
//! goes to the topmost view under the pointer that takes it.
//!
//! Views are shared (`Rc`) and change through `&self`; their state sits in
//! `Cell`s and `RefCell`s. Each view type holds a [`ViewCore`] and
//! implements [`View`], whose methods have do-nothing defaults. Make views
//! with [`new_view`], which gives the core its back reference.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use crate::event::{CursorShape, FocusReason, KeyEvent, PointerEvent, ScrollEvent, TextInputEvent, TextInputState};
use crate::geometry::{Margins, PointF, RectF, SizeF, Transform};
use crate::painter::Painter;
use crate::window::{Window, WindowInner};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Default,
    Start,
    Center,
    End,
}

/// How a layout should size and place a view; negative sizes are unset.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutHints {
    pub fill_width: bool,
    pub fill_height: bool,
    pub stretch: f64,
    pub alignment: Alignment,
    pub preferred_width: f64,
    pub preferred_height: f64,
    pub minimum_width: f64,
    pub minimum_height: f64,
    pub maximum_width: f64,
    pub maximum_height: f64,
    pub horizontal_alignment: Alignment,
    pub vertical_alignment: Alignment,
    pub margins: Margins,
    /// An explicit width and height, which a cell layout takes as the
    /// preferred size only when the implicit size is not positive: a spacer
    /// 1 wide, not a field 40 high. Negative is unset.
    pub fallback_width: f64,
    pub fallback_height: f64,
}

impl Default for LayoutHints {
    fn default() -> Self {
        LayoutHints {
            fill_width: false,
            fill_height: false,
            stretch: 1.0,
            alignment: Alignment::Default,
            preferred_width: -1.0,
            preferred_height: -1.0,
            minimum_width: -1.0,
            minimum_height: -1.0,
            maximum_width: -1.0,
            maximum_height: -1.0,
            horizontal_alignment: Alignment::Default,
            vertical_alignment: Alignment::Default,
            margins: Margins::default(),
            fallback_width: -1.0,
            fallback_height: -1.0,
        }
    }
}

/// A rounded rectangle in a layered view's coordinates where what lies
/// under the view is blurred before the view's texture goes over it.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct BackdropArea {
    pub rect: RectF,
    pub radius: f64,
}

/// A view. Every method but [`View::core`] has a default.
pub trait View: Any {
    fn core(&self) -> &ViewCore;

    /// The size the view would like, before layout hints.
    fn size_hint(&self) -> SizeF {
        SizeF::default()
    }

    fn height_for_width(&self, _width: f64) -> f64 {
        self.size_hint().height
    }

    /// Places the children, after the view's size changed or a child asked.
    fn layout(&self) {}

    fn paint(&self, _painter: &mut Painter) {}

    /// What the view's paint may cover, in its own coordinates.
    fn visual_rect(&self) -> RectF {
        self.core().local_rect()
    }

    /// Whether the pointer's presses and moves come to this view rather
    /// than to the view under it.
    fn accepts_pointer(&self) -> bool {
        false
    }

    fn accepts_focus(&self) -> bool {
        false
    }

    fn pointer_enter(&self) {}
    fn pointer_leave(&self) {}
    fn pointer_press(&self, _event: &PointerEvent) {}
    fn pointer_move(&self, _event: &PointerEvent) {}
    fn pointer_release(&self, _event: &PointerEvent) {}
    /// The pointer came over or left a view that tracks hover; see
    /// [`ViewCore::is_hovered`].
    fn hover_changed(&self) {}
    fn hover_move(&self, _event: &PointerEvent) {}
    fn enabled_changed(&self) {}
    fn focus_in(&self, _reason: FocusReason) {}
    fn focus_out(&self) {}
    /// True when handled; unhandled keys go to the parent.
    fn key_press(&self, _event: &KeyEvent) -> bool {
        false
    }
    fn key_release(&self, _event: &KeyEvent) -> bool {
        false
    }
    fn scroll(&self, _event: &ScrollEvent) -> bool {
        false
    }
    /// Touchpad gestures, to the view under the pointer, then up through
    /// its parents; the view that takes a begin gets the rest of that
    /// gesture.
    fn gesture(&self, _event: &crate::event::GestureEvent) -> bool {
        false
    }
    /// Drops: a drag goes to the topmost view under it, or the nearest
    /// parent, whose `can_drop` takes the offer. It hears `drag_enter`,
    /// then `drag_update` on every move, which returns the action it would
    /// take (one drop action, or several with
    /// [`crate::drag::drop_actions`]), then `drag_leave` or `drop`, which
    /// returns the action taken.
    fn can_drop(&self, _offer: &dyn crate::drag::DropOffer) -> bool {
        false
    }
    fn drag_enter(&self, _event: &crate::drag::DragEvent) {}
    fn drag_update(&self, _event: &crate::drag::DragEvent) -> u32 {
        0
    }
    fn drag_leave(&self) {}
    fn drop(&self, _event: &crate::drag::DragEvent) -> u32 {
        0
    }

    /// Views that edit text take input methods while they have focus.
    fn accepts_text_input(&self) -> bool {
        false
    }

    fn text_input_state(&self) -> TextInputState {
        TextInputState::default()
    }

    fn text_input(&self, _event: &TextInputEvent) {}

    fn cursor_shape(&self) -> CursorShape {
        self.core().cursor_shape.get()
    }

    /// The view's cell layout, when it lays its children out as one: a
    /// layout nested in another fills and takes its children's extents.
    fn as_cell_layout(&self) -> Option<&crate::cell_layout::CellLayoutCore> {
        None
    }
}

/// A placeholder for weak references that point nowhere.
struct Nothing(ViewCore);

impl View for Nothing {
    fn core(&self) -> &ViewCore {
        &self.0
    }
}

fn no_view() -> Weak<dyn View> {
    Weak::<Nothing>::new()
}

/// The state every view has.
pub struct ViewCore {
    this: Weak<dyn View>,
    parent: RefCell<Weak<dyn View>>,
    window: RefCell<Weak<WindowInner>>,
    children: RefCell<Vec<Rc<dyn View>>>,
    name: RefCell<String>,
    tool_tip: RefCell<String>,
    geometry: Cell<RectF>,
    layout_hints: RefCell<LayoutHints>,
    visible: Cell<bool>,
    enabled: Cell<bool>,
    opacity: Cell<f64>,
    transform: Cell<Transform>,
    clips_children: Cell<bool>,
    child_clip_radius: Cell<f64>,
    tracks_hover: Cell<bool>,
    pub(crate) hover_tracked: Cell<bool>,
    pub(crate) hover_position: Cell<Option<PointF>>,
    moves_window: Cell<bool>,
    click_focus_only: Cell<bool>,
    cursor_shape: Cell<CursorShape>,
    needs_layout: Cell<bool>,
    descendant_needs_layout: Cell<bool>,
    text_layout_mode: Cell<Option<crate::text::TextLayoutMode>>,
    // Drawn through a texture of its own (see `set_layered`), the texture,
    // and what of the view changed since the last frame: what it shows, or
    // only how it is composited (opacity, transform, a move).
    pub(crate) layered: Cell<bool>,
    pub(crate) opaque_layer: Cell<bool>,
    pub(crate) keeps_layer_on_resize: Cell<bool>,
    pub(crate) layer: RefCell<Option<Box<crate::window::compositing::Layer>>>,
    pub(crate) dirty: Cell<bool>,
    pub(crate) composite_dirty: Cell<bool>,
}

/// Makes a view: `make` gets the new view's core and builds the view
/// around it.
pub fn new_view<T: View>(make: impl FnOnce(ViewCore) -> T) -> Rc<T> {
    Rc::new_cyclic(|this: &Weak<T>| {
        let this: Weak<dyn View> = this.clone();
        make(ViewCore::new(this))
    })
}

/// As [`new_view`], `make` also given the view's own weak reference, for
/// parts that point back at it.
pub fn new_view_cyclic<T: View>(make: impl FnOnce(ViewCore, &Weak<T>) -> T) -> Rc<T> {
    Rc::new_cyclic(|this: &Weak<T>| {
        let view: Weak<dyn View> = this.clone();
        make(ViewCore::new(view), this)
    })
}

/// A view that only holds and places others, with a layout function.
pub struct Container {
    core: ViewCore,
    layout: RefCell<Option<Box<dyn Fn(&Container)>>>,
}

impl Container {
    pub fn new() -> Rc<Container> {
        new_view(|core| Container { core, layout: RefCell::new(None) })
    }

    /// Runs `layout` whenever the container lays out its children.
    pub fn set_layout(&self, layout: impl Fn(&Container) + 'static) {
        *self.layout.borrow_mut() = Some(Box::new(layout));
        self.core.request_layout();
    }
}

impl View for Container {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        if let Some(layout) = self.layout.borrow().as_ref() {
            layout(self);
        }
    }
}

impl ViewCore {
    fn new(this: Weak<dyn View>) -> ViewCore {
        ViewCore {
            this,
            parent: RefCell::new(no_view()),
            window: RefCell::new(Weak::new()),
            children: RefCell::new(Vec::new()),
            name: RefCell::new(String::new()),
            tool_tip: RefCell::new(String::new()),
            geometry: Cell::new(RectF::default()),
            layout_hints: RefCell::new(LayoutHints::default()),
            visible: Cell::new(true),
            enabled: Cell::new(true),
            opacity: Cell::new(1.0),
            transform: Cell::new(Transform::default()),
            clips_children: Cell::new(false),
            child_clip_radius: Cell::new(0.0),
            tracks_hover: Cell::new(false),
            hover_tracked: Cell::new(false),
            hover_position: Cell::new(None),
            moves_window: Cell::new(false),
            click_focus_only: Cell::new(false),
            cursor_shape: Cell::new(CursorShape::Default),
            needs_layout: Cell::new(true),
            descendant_needs_layout: Cell::new(false),
            text_layout_mode: Cell::new(None),
            layered: Cell::new(false),
            opaque_layer: Cell::new(false),
            keeps_layer_on_resize: Cell::new(false),
            layer: RefCell::new(None),
            dirty: Cell::new(false),
            composite_dirty: Cell::new(false),
        }
    }

    /// The view this core belongs to.
    pub fn view(&self) -> Option<Rc<dyn View>> {
        self.this.upgrade()
    }

    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    pub fn set_name(&self, name: &str) {
        *self.name.borrow_mut() = name.to_owned();
    }

    pub fn parent(&self) -> Option<Rc<dyn View>> {
        self.parent.borrow().upgrade()
    }

    pub fn children(&self) -> Vec<Rc<dyn View>> {
        self.children.borrow().clone()
    }

    pub(crate) fn window_inner(&self) -> Option<Rc<WindowInner>> {
        self.window.borrow().upgrade()
    }

    /// Hands the window's pointer to a drag of `source`, from the press
    /// the view holds: the view hears no release. False when nothing can
    /// drag, as headless.
    pub fn start_drag(&self, source: crate::drag::DragSource) -> bool {
        self.window_inner().is_some_and(|window| window.start_drag(source))
    }

    /// The window the view is in, if any.
    pub fn window(&self) -> Option<Window> {
        self.window_inner().map(Window::from_inner)
    }

    /// Adds `child` on top of the others.
    pub fn add_child(&self, child: Rc<dyn View>) {
        if let Some(old) = child.core().parent() {
            old.core().take_child(&child);
        }
        *child.core().parent.borrow_mut() = self.this.clone();
        child.core().set_window(&self.window.borrow());
        self.children.borrow_mut().push(child.clone());
        child.core().needs_layout.set(true);
        self.mark_descendant_layout();
        // Damaged where it lands, once the frame places it.
        child.core().invalidate();
        self.request_layout();
    }

    /// Removes `child`; it stays alive while someone holds it.
    pub fn take_child(&self, child: &Rc<dyn View>) {
        if !self.children.borrow().iter().any(|other| Rc::ptr_eq(other, child)) {
            return;
        }
        // Damaged where it was, while it is still in the window.
        child.core().invalidate();
        if let Some(window) = self.window_inner() {
            window.view_removed(child);
        }
        self.children.borrow_mut().retain(|other| !Rc::ptr_eq(other, child));
        *child.core().parent.borrow_mut() = no_view();
        child.core().set_window(&Weak::new());
        self.request_layout();
    }

    /// Moves `child` above its siblings.
    pub fn raise_child(&self, child: &Rc<dyn View>) {
        let index = {
            let children = self.children.borrow();
            match children.iter().position(|other| Rc::ptr_eq(other, child)) {
                Some(index) if index + 1 < children.len() => index,
                _ => return,
            }
        };
        child.core().invalidate();
        let mut children = self.children.borrow_mut();
        let child = children.remove(index);
        children.push(child);
        drop(children);
        // Layouts place children in their order.
        self.request_layout();
    }

    pub(crate) fn set_window(&self, window: &Weak<WindowInner>) {
        *self.window.borrow_mut() = window.clone();
        for child in self.children() {
            child.core().set_window(window);
        }
    }

    /// Where the view is in its parent.
    pub fn geometry(&self) -> RectF {
        self.geometry.get()
    }

    /// The view's own rectangle: its size, at (0, 0).
    pub fn local_rect(&self) -> RectF {
        RectF::from_size(self.geometry.get().size())
    }

    pub fn set_geometry(&self, geometry: RectF) {
        let old = self.geometry.get();
        if old == geometry {
            return;
        }
        let resized = old.size() != geometry.size();
        // A texture moved whole device pixels is kept, as is one resized
        // about its top left that asks for its changes itself.
        let kept = !resized || (self.keeps_layer_on_resize.get() && geometry.top_left() == old.top_left());
        if kept && self.needs_layer() {
            self.invalidate_composite();
        } else {
            self.invalidate();
        }
        self.geometry.set(geometry);
        if resized {
            self.needs_layout.set(true);
            if let Some(parent) = self.parent() {
                parent.core().mark_descendant_layout();
            }
            self.schedule_layout();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    pub fn set_visible(&self, visible: bool) {
        if self.visible.get() == visible {
            return;
        }
        // Damaged where it is now; a hidden view stays dirty and is damaged
        // where it shows again.
        self.invalidate();
        self.visible.set(visible);
        // Hidden, a view keeps neither the focus nor the pointer.
        if !visible {
            if let (Some(window), Some(view)) = (self.window_inner(), self.view()) {
                window.view_removed(&view);
            }
        }
        // Hidden views take no space in layouts.
        self.request_layout();
        if let Some(window) = self.window_inner() {
            window.hover_maybe_changed();
        }
    }

    /// Whether this view and all above it are enabled.
    pub fn is_enabled(&self) -> bool {
        if !self.enabled.get() {
            return false;
        }
        self.parent().is_none_or(|parent| parent.core().is_enabled())
    }

    pub fn set_enabled(&self, enabled: bool) {
        if self.enabled.replace(enabled) == enabled {
            return;
        }
        // Disabled, a view keeps neither the focus nor the pointer.
        if !enabled {
            if let (Some(window), Some(view)) = (self.window_inner(), self.view()) {
                window.view_removed(&view);
            }
        }
        fn notify(view: &Rc<dyn View>) {
            view.enabled_changed();
            for child in view.core().children() {
                notify(&child);
            }
        }
        if let Some(view) = self.view() {
            notify(&view);
        }
        self.request_paint();
        // Views may lay out by it, and a layout looks again at what is
        // under the pointer.
        self.request_layout();
        if let Some(window) = self.window_inner() {
            window.hover_maybe_changed();
        }
    }

    pub fn opacity(&self) -> f64 {
        self.opacity.get()
    }

    /// Applies to the view and its children: to each thing they draw, or,
    /// layered, to their texture as one.
    pub fn set_opacity(&self, opacity: f64) {
        if self.opacity.get() == opacity {
            return;
        }
        self.invalidate_composite();
        self.opacity.set(opacity);
    }

    pub fn transform(&self) -> Transform {
        self.transform.get()
    }

    /// Applied as the view and its children are painted and hit; layout
    /// ignores it. Anything but the identity draws the view through a
    /// texture, as [`ViewCore::set_layered`] does.
    pub fn set_transform(&self, transform: Transform) {
        if self.transform.get() == transform {
            return;
        }
        self.invalidate_composite();
        self.transform.set(transform);
        // Hit testing follows the transform.
        if let Some(window) = self.window_inner() {
            window.schedule_layout();
        }
    }

    /// Paints the view and its children into a texture of their own, kept
    /// until they change, so opacity and transform changes cost no repaint.
    /// Opacity then applies to them as one, and text loses subpixel colour.
    pub fn set_layered(&self, layered: bool) {
        if self.layered.get() == layered {
            return;
        }
        self.invalidate_composite();
        self.layered.set(layered);
    }

    pub fn is_layered(&self) -> bool {
        self.layered.get()
    }

    /// A layered view that paints every pixel of its rect opaquely keeps
    /// subpixel colour in its text; its texture holds that rect only, so
    /// nothing it or its children paint reaches outside.
    pub fn set_opaque_layer(&self, opaque: bool) {
        if self.opaque_layer.get() == opaque {
            return;
        }
        self.opaque_layer.set(opaque);
        if let Some(layer) = self.layer.borrow_mut().as_mut() {
            layer.surface = None;
        }
        self.invalidate();
    }

    pub fn has_opaque_layer(&self) -> bool {
        self.opaque_layer.get()
    }

    /// A layered view that asks itself for the parts a change of its size
    /// changes keeps its texture when it grows or shrinks about its top
    /// left: only what the new size uncovers is painted then, with whatever
    /// it asked for. Otherwise a change of size paints it whole.
    pub fn set_keeps_layer_on_resize(&self, keeps: bool) {
        self.keeps_layer_on_resize.set(keeps);
    }

    pub fn keeps_layer_on_resize(&self) -> bool {
        self.keeps_layer_on_resize.get()
    }

    /// Moves what the view last painted inside `rect`, in its coordinates,
    /// by (`dx`, `dy`) and paints only what that uncovers, along with
    /// whatever was waiting to be painted there, moved with it. A view
    /// without a layer, or a move that is not whole device pixels, paints
    /// the rect again.
    pub fn scroll_painted(&self, rect: RectF, dx: f64, dy: f64) {
        let scrolled = match (self.window_inner(), self.view()) {
            (Some(window), Some(view)) if !self.dirty.get() => window.scroll_layer(&view, rect, dx, dy),
            _ => false,
        };
        if !scrolled {
            self.request_paint_rect(rect);
        }
    }

    /// A layered view's backdrop: in each rounded rect, in the view's
    /// coordinates, what the window composites under the view is blurred
    /// by `blur` logical pixels and its saturation multiplied before the
    /// view's texture goes over it. No areas, or no blur, composite the
    /// texture alone.
    pub fn set_backdrop(&self, areas: &[BackdropArea], blur: f64, saturation: f64) {
        let Some(view) = self.view() else { return };
        if crate::window::compositing::set_backdrop(&view, areas, blur, saturation) {
            self.invalidate_composite();
        }
    }

    /// Clips the children (not the view's own paint) to its rectangle,
    /// rounded by `radius`.
    pub fn set_clips_children(&self, clips: bool) {
        if self.clips_children.get() == clips {
            return;
        }
        self.invalidate();
        self.clips_children.set(clips);
    }

    /// Whether the children are clipped to the view's rectangle.
    pub fn clips_children(&self) -> bool {
        self.clips_children.get()
    }

    pub fn set_child_clip_radius(&self, radius: f64) {
        if self.child_clip_radius.get() == radius {
            return;
        }
        self.invalidate();
        self.child_clip_radius.set(radius);
    }

    pub fn child_clip_radius(&self) -> f64 {
        self.child_clip_radius.get()
    }

    // Drawn through a texture: layered or transformed.
    pub(crate) fn needs_layer(&self) -> bool {
        self.layered.get() || !self.transform.get().is_identity()
    }

    // Drawn from its texture: as last painted, or as it will be.
    pub(crate) fn is_composited(&self, painted: bool) -> bool {
        if painted { self.layer.borrow().is_some() } else { self.needs_layer() }
    }

    /// Before a change: damages where the view and its children are now,
    /// once until the next frame, which damages where they are then.
    pub(crate) fn invalidate(&self) {
        let window = self.window_inner();
        if let Some(window) = &window {
            if !self.dirty.get() && !self.composite_dirty.get() {
                if let Some(view) = self.view() {
                    window.damage_now(&view);
                }
            }
        }
        self.dirty.set(true);
        if let Some(window) = window {
            window.schedule_frame();
        }
    }

    /// As [`ViewCore::invalidate`], but keeps a layer's texture: its
    /// opacity or transform changed, not what it shows.
    pub(crate) fn invalidate_composite(&self) {
        let window = self.window_inner();
        if let Some(window) = &window {
            if !self.dirty.get() && !self.composite_dirty.get() {
                if let Some(view) = self.view() {
                    window.damage_now(&view);
                }
            }
        }
        self.composite_dirty.set(true);
        if let Some(window) = window {
            window.schedule_frame();
        }
    }

    /// Only part of the view, in its coordinates, is painted again: the
    /// rest of the window keeps what the last frame drew there.
    pub fn request_paint_rect(&self, rect: RectF) {
        let Some(window) = self.window_inner() else {
            self.invalidate();
            return;
        };
        if !self.dirty.get() {
            if let Some(view) = self.view() {
                if self.layer.borrow().is_some() {
                    window.damage_layer(&view, rect);
                }
                if !self.composite_dirty.get() {
                    window.damage_rect(&view, rect);
                }
            }
        }
        window.schedule_frame();
    }

    pub fn set_tracks_hover(&self, tracks: bool) {
        self.tracks_hover.set(tracks);
    }

    pub fn tracks_hover(&self) -> bool {
        self.tracks_hover.get()
    }

    /// The pointer is over the view, for views that track hover.
    pub fn is_hovered(&self) -> bool {
        self.hover_tracked.get()
    }

    /// A press on the view drags the window, in a window header.
    pub fn set_moves_window(&self, moves: bool) {
        self.moves_window.set(moves);
    }

    pub fn moves_window(&self) -> bool {
        self.moves_window.get()
    }

    pub fn set_click_focus_only(&self, click_only: bool) {
        self.click_focus_only.set(click_only);
    }

    pub fn is_click_focus_only(&self) -> bool {
        self.click_focus_only.get()
    }

    pub fn set_cursor_shape(&self, shape: CursorShape) {
        self.cursor_shape.set(shape);
        if let Some(window) = self.window_inner() {
            window.update_cursor();
        }
    }

    pub fn tool_tip(&self) -> String {
        self.tool_tip.borrow().clone()
    }

    pub fn set_tool_tip(&self, text: &str) {
        *self.tool_tip.borrow_mut() = text.to_owned();
    }

    pub fn layout_hints(&self) -> LayoutHints {
        self.layout_hints.borrow().clone()
    }

    pub fn set_layout_hints(&self, hints: LayoutHints) {
        if *self.layout_hints.borrow() == hints {
            return;
        }
        *self.layout_hints.borrow_mut() = hints;
        self.request_layout();
    }

    pub fn has_focus(&self) -> bool {
        let (Some(window), Some(view)) = (self.window_inner(), self.view()) else { return false };
        window.focus_view().is_some_and(|focus| Rc::ptr_eq(&focus, &view))
    }

    pub fn set_focus(&self, reason: FocusReason) {
        if let (Some(window), Some(view)) = (self.window_inner(), self.view()) {
            window.set_focus_view(Some(view), reason);
        }
    }

    /// Focus that came from the keyboard, in an active window: what
    /// controls draw a ring for.
    pub fn has_visible_focus(&self) -> bool {
        let Some(window) = self.window_inner() else { return false };
        self.has_focus() && window.focus_reason() == FocusReason::Keyboard && window.is_active()
    }

    /// Tells the input method that the view's text input state changed.
    pub fn update_text_input(&self) {
        if self.has_focus() {
            if let Some(window) = self.window_inner() {
                window.update_text_input();
            }
        }
    }

    /// How the view's text lays out: as its window's, or out of a window as
    /// the nearest [`ViewCore::set_text_layout_mode`] up the tree says, else
    /// at scale 1, hinted.
    pub fn text_layout_mode(&self) -> crate::text::TextLayoutMode {
        if let Some(window) = self.window() {
            return crate::text::TextLayoutMode { scale: window.scale(), hinted: window.hinted_text_layout() };
        }
        if let Some(mode) = self.text_layout_mode.get() {
            return mode;
        }
        match self.parent() {
            Some(parent) => parent.core().text_layout_mode(),
            None => crate::text::TextLayoutMode { scale: 1.0, hinted: true },
        }
    }

    /// Text in this tree, while it is in no window, lays out as in a window
    /// of this mode, so content measures as drawn before its window exists.
    pub fn set_text_layout_mode(&self, mode: crate::text::TextLayoutMode) {
        self.text_layout_mode.set(Some(mode));
        self.invalidate_tree();
    }

    /// The view and every view under it lay out again: what they measure
    /// may have changed, as with the window's text layout.
    pub fn invalidate_tree(&self) {
        self.needs_layout.set(true);
        self.descendant_needs_layout.set(true);
        for child in self.children() {
            child.core().invalidate_tree();
        }
        self.request_layout();
    }

    /// The view's own enabled flag, whatever its parents'.
    pub fn is_enabled_itself(&self) -> bool {
        self.enabled.get()
    }

    /// Asks for this view to be laid out again, and those above it to
    /// place it again.
    pub fn request_layout(&self) {
        // What it measures may change what it shows.
        self.invalidate();
        self.needs_layout.set(true);
        let mut parent = self.parent();
        while let Some(view) = parent {
            view.core().needs_layout.set(true);
            parent = view.core().parent();
        }
        self.schedule_layout();
    }

    fn mark_descendant_layout(&self) {
        self.descendant_needs_layout.set(true);
        let mut parent = self.parent();
        while let Some(view) = parent {
            view.core().descendant_needs_layout.set(true);
            parent = view.core().parent();
        }
    }

    fn schedule_layout(&self) {
        if let Some(window) = self.window_inner() {
            window.schedule_layout();
        }
    }

    /// The view and its children are painted again in the next frame.
    pub fn request_paint(&self) {
        self.invalidate();
    }

    /// `point` in the parent's coordinates, in this view's.
    pub fn map_from_parent(&self, point: PointF) -> PointF {
        let geometry = self.geometry.get();
        let mut local = point - geometry.top_left();
        let transform = self.transform.get();
        if !transform.is_identity() {
            let centre = PointF::new(geometry.width / 2.0, geometry.height / 2.0);
            local = (local - centre - transform.translation) / transform.scale + centre;
        }
        local
    }

    /// `point` in this view's coordinates, in the parent's.
    pub fn map_to_parent(&self, point: PointF) -> PointF {
        let geometry = self.geometry.get();
        let mut mapped = point;
        let transform = self.transform.get();
        if !transform.is_identity() {
            let centre = PointF::new(geometry.width / 2.0, geometry.height / 2.0);
            mapped = (mapped - centre) * transform.scale + centre + transform.translation;
        }
        mapped + geometry.top_left()
    }

    pub fn map_from_window(&self, point: PointF) -> PointF {
        match self.parent() {
            Some(parent) => self.map_from_parent(parent.core().map_from_window(point)),
            None => self.map_from_parent(point),
        }
    }

    pub fn map_to_window(&self, point: PointF) -> PointF {
        let mapped = self.map_to_parent(point);
        match self.parent() {
            Some(parent) => parent.core().map_to_window(mapped),
            None => mapped,
        }
    }

    /// Whether `view` is this view or below it.
    pub fn contains(&self, view: &Rc<dyn View>) -> bool {
        let Some(this) = self.view() else { return false };
        let mut current = Some(view.clone());
        while let Some(candidate) = current {
            if Rc::ptr_eq(&candidate, &this) {
                return true;
            }
            current = candidate.core().parent();
        }
        false
    }

}

/// The preferred size: the size hint, with the layout hints' preferred
/// width and height over it.
pub fn preferred_size(view: &dyn View) -> SizeF {
    let mut size = view.size_hint();
    let hints = view.core().layout_hints.borrow();
    if hints.preferred_width >= 0.0 {
        size.width = hints.preferred_width;
    }
    if hints.preferred_height >= 0.0 {
        size.height = hints.preferred_height;
    }
    size
}

/// The topmost visible view at `point` (in `view`'s parent's coordinates);
/// with `input`, only enabled views that take the pointer.
pub(crate) fn view_at(view: &Rc<dyn View>, point: PointF, input: bool) -> Option<Rc<dyn View>> {
    let core = view.core();
    let local = core.map_from_parent(point);
    if !core.visible.get() || !core.local_rect().contains(local) || (input && !core.enabled.get()) {
        return None;
    }
    for child in core.children().iter().rev() {
        if let Some(found) = view_at(child, local, input) {
            return Some(found);
        }
    }
    (!input || view.accepts_pointer()).then(|| view.clone())
}

/// Lays out what needs it, top down.
pub(crate) fn layout_tree(view: &Rc<dyn View>) {
    let core = view.core();
    if core.needs_layout.replace(false) {
        view.layout();
    }
    core.descendant_needs_layout.set(false);
    for child in core.children() {
        let child_core = child.core();
        if child_core.needs_layout.get() || child_core.descendant_needs_layout.get() {
            layout_tree(&child);
        }
    }
}

pub(crate) fn tree_needs_layout(view: &Rc<dyn View>) -> bool {
    view.core().needs_layout.get() || view.core().descendant_needs_layout.get()
}

/// Paints `view` and its children, in its parent's coordinates.
pub(crate) fn paint_tree(view: &Rc<dyn View>, painter: &mut Painter) {
    let core = view.core();
    if !core.visible.get() || core.opacity.get() <= 0.0 {
        return;
    }
    let geometry = core.geometry.get();
    painter.save();
    painter.translate(geometry.top_left());
    let transform = core.transform.get();
    if !transform.is_identity() {
        apply_transform(painter, geometry, transform);
    }
    painter.multiply_opacity(core.opacity.get());
    // A view that clips its children is clipped itself too, as the C++
    // toolkit paints it.
    if core.clips_children.get() {
        let radius = core.child_clip_radius.get();
        if radius > 0.0 {
            painter.clip_rounded_rect(core.local_rect(), radius, crate::painter::Corners::Circular);
        } else {
            painter.clip(core.local_rect());
        }
    }
    view.paint(painter);
    for child in &core.children() {
        paint_tree(child, painter);
    }
    painter.restore();
}

// A scale about the view's centre and a move, on the canvas itself: device
// pixel snapping inside the view then works in the view's own scale.
fn apply_transform(painter: &mut Painter, geometry: RectF, transform: Transform) {
    let scale = painter.scale();
    let offset = painter.offset();
    let centre = PointF::new(
        (offset.x + geometry.width / 2.0 + transform.translation.x) * scale,
        (offset.y + geometry.height / 2.0 + transform.translation.y) * scale,
    );
    let origin = PointF::new((offset.x + geometry.width / 2.0) * scale, (offset.y + geometry.height / 2.0) * scale);
    let canvas = painter.canvas();
    canvas.translate((centre.x as f32, centre.y as f32));
    canvas.scale((transform.scale as f32, transform.scale as f32));
    canvas.translate((-origin.x as f32, -origin.y as f32));
}

/// Convenience over `Rc<T>` views.
pub trait ViewRc {
    fn as_view(&self) -> Rc<dyn View>;
}

impl<T: View> ViewRc for Rc<T> {
    fn as_view(&self) -> Rc<dyn View> {
        self.clone()
    }
}

/// `view` as the view type it is, when it is a `T`.
pub fn downcast<T: View>(view: &Rc<dyn View>) -> Option<Rc<T>> {
    if Any::type_id(&**view) != std::any::TypeId::of::<T>() {
        return None;
    }
    let raw = Rc::into_raw(view.clone()) as *const T;
    // SAFETY: the type id says the view is a `T`; the pointer came from an
    // `Rc` of it and goes back into one.
    Some(unsafe { Rc::from_raw(raw) })
}

/// `view` as the view type it is, borrowed, when it is a `T`.
pub fn downcast_ref<T: View>(view: &dyn View) -> Option<&T> {
    if Any::type_id(view) != std::any::TypeId::of::<T>() {
        return None;
    }
    // SAFETY: the type id says the view is a `T`.
    Some(unsafe { &*(view as *const dyn View as *const T) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Color, SizeF};
    use crate::test_input::TestInput;
    use crate::window::Window;

    /// Paints a block reaching `reach` past its own rect.
    struct Spill {
        core: ViewCore,
        reach: f64,
    }

    impl View for Spill {
        fn core(&self) -> &ViewCore {
            &self.core
        }
        fn paint(&self, painter: &mut Painter) {
            let reach = self.reach;
            painter.fill_rect(self.core.local_rect().adjusted(-reach, -reach, reach, reach), Color::rgb(0xFF0000));
        }
    }

    // As the C++ toolkit paints it: a view that clips its children is
    // clipped itself, half pixels of its edge included.
    #[test]
    fn a_clipping_view_clips_its_own_paint() {
        let outer = Container::new();
        let spill = new_view(|core| Spill { core, reach: 4.0 });
        outer.core().add_child(spill.clone());
        let placed = spill.clone();
        outer.set_layout(move |_| placed.core().set_geometry(RectF::new(10.0, 10.0, 20.0, 20.0)));
        let window = Window::new();
        window.resize(SizeF::new(40.0, 40.0));
        window.set_background_color(Some(Color::WHITE.into()));
        window.set_content_view(outer.clone());
        TestInput::layout(&window);
        let red = |image: &skia_safe::Image, x: i32, y: i32| image.peek_pixels().unwrap().get_color((x, y)).g() < 128;
        let loose = TestInput::grab(&window, 1.0);
        assert!(red(&loose, 7, 15));
        spill.core().set_clips_children(true);
        let clipped = TestInput::grab(&window, 1.0);
        assert!(!red(&clipped, 7, 15));
        assert!(red(&clipped, 10, 15));
        assert!(!red(&clipped, 30, 15));
    }
}
