// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A multi-line text area, laid out as a label lays out wrapped text;
//! positions are UTF-8 byte offsets. Text taller than the area scrolls
//! inside it. Read-only, the text can still be selected and copied: with
//! the pointer (a double click takes a word, a triple click a paragraph),
//! with the keyboard, by its text menu, and into the primary selection.

use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;
use skia_safe::textlayout::{Paragraph, ParagraphBuilder, ParagraphStyle};
use skia_safe::{Color as SkColor, Paint, Point, Rect as SkRect};

use crate::clipboard::{Clipboard, ClipboardMode};
use crate::editable_text::EditableText;
use crate::event::{
    ALT, CONTROL, CursorShape, FocusReason, KeyEvent, MouseButton, PointerEvent, SHIFT, SUPER, ScrollEvent,
    TextInputEvent, TextInputState,
};
use crate::geometry::{Color, Margins, PointF, RectF, SizeF};
use crate::keys;
use crate::label::Label;
use crate::menu::Menu;
use crate::painter::{Corners, Painter};
use crate::scroll_view::ScrollView;
use crate::text::lines::{
    AdvanceRule, GeometryLine, LineGlyphs, LineWrap, TextGeometry, TextLineBox, line_starts, natural_width,
    paint_text_lines, text_geometry, text_height, text_line_boxes,
};
use crate::text::{FontFamily, TextContext};
use crate::theme::Theme;
use crate::view::{View, ViewCore, ViewRc, new_view};

// A coarse timer of half the cursor flash time fires up to 5% early.
const BLINK_INTERVAL: Duration = Duration::from_millis(475);
const AUTO_SCROLL_INTERVAL: Duration = Duration::from_millis(30);
// Wide enough that nothing wraps.
const UNBOUNDED_WIDTH: f64 = 1e6;
// The background: a field width when the area has no text.
const FRAME_WIDTH: f64 = 120.0;
// The surrounding text an input method gets around the cursor.
const SURROUNDING_LIMIT: usize = 4000;

/// Where lines wrap.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum WrapMode {
    NoWrap,
    /// At word boundaries.
    #[default]
    WordWrap,
    /// At any character, for commands and paths.
    WrapAnywhere,
    /// At word boundaries, inside a word that does not fit.
    Wrap,
}

/// Where each line is placed in the width, by its advance.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum HorizontalAlignment {
    #[default]
    Left,
    Center,
    Right,
}

fn sk(color: Color) -> SkColor {
    SkColor::new(color.argb())
}

struct State {
    edit: EditableText,
    // The text revision the changed handler last told of.
    reported_revision: u64,
    placeholder: String,
    read_only: bool,
    wrap: WrapMode,
    padding: Margins,
    frame: bool,
    font_size: f64,
    font_weight: i32,
    font_family: String,
    // 0 left, 0.5 centred, 1 right.
    align: f64,
    vertically_centered: bool,
    text_color: Option<Color>,
    selection_color: Option<Color>,
    selected_text_color: Option<Color>,
    persistent_selection: bool,
    preedit: String,
    preedit_cursor: i32,

    // What is laid out: the text with the preedit at the cursor and a
    // newline where each wrapped line starts.
    display: String,
    // Display offsets of every text offset, and back.
    to_display: Vec<usize>,
    from_display: Vec<usize>,
    // The display without wrapping, which the lines are measured on.
    unwrapped: Option<Paragraph>,
    unwrapped_from_display: Vec<usize>,
    // What is drawn: the unwrapped paragraph when no line wraps.
    wrapped: Option<Paragraph>,
    dirty: bool,
    paragraph_enabled: bool,
    paragraph_theme: u64,
    layout_width: f64,
    layout_scale: f64,
    layout_hinted: bool,
    unbounded: SizeF,
    unbounded_scale: f64,
    unbounded_hinted: bool,
    lines: Vec<TextLineBox>,
    glyphs: LineGlyphs,
    geometry: TextGeometry,

    // Logical pixels the text is scrolled up by.
    scroll_y: f64,
    // Where Up and Down aim for, from the left of the text.
    goal_x: f64,
    caret_visible: bool,
    blink_timer: Option<TimerId>,
    selecting: bool,
    // Where the selecting pointer last was, in window coordinates.
    selecting_pointer: PointF,
    auto_scroll_timer: Option<TimerId>,
    granularity: u32,
    anchor_range: (usize, usize),
}

impl State {
    fn pixel_size(&self) -> f64 {
        TextContext::pixel_size(if self.font_size > 0.0 { self.font_size } else { Theme::with(Theme::font_size) })
    }

    // With breaks, a newline before each of those text offsets: the lines
    // the layout made.
    fn build_display(&mut self, breaks: &[usize]) {
        let text = self.edit.text();
        let cursor = self.edit.cursor();
        let mut display = String::with_capacity(text.len() + self.preedit.len() + breaks.len());
        let mut to_display = vec![0usize; text.len() + 1];
        let mut from_display = Vec::with_capacity(text.len() + self.preedit.len() + breaks.len() + 1);
        let bytes = text.as_bytes();
        let mut next_break = 0;
        let mut i = 0;
        loop {
            if next_break < breaks.len() && breaks[next_break] == i {
                from_display.push(i);
                display.push('\n');
                next_break += 1;
            }
            if i == cursor && !self.preedit.is_empty() {
                from_display.extend(std::iter::repeat_n(i, self.preedit.len()));
                display.push_str(&self.preedit);
            }
            to_display[i] = display.len();
            if i == text.len() {
                break;
            }
            // Whole characters at a time; each byte maps to its own offset.
            let length = utf8_length(bytes[i]);
            for k in 0..length {
                from_display.push(i + k);
                if k > 0 {
                    to_display[i + k] = display.len() + k;
                }
            }
            display.push_str(&text[i..i + length]);
            i += length;
        }
        from_display.push(text.len());
        self.display = display;
        self.to_display = to_display;
        self.from_display = from_display;
    }

    fn make(&self, enabled: bool) -> Paragraph {
        let context = TextContext::current();
        let (text, disabled) = Theme::with(|theme| (theme.text, theme.disabled_text));
        let style =
            context.style(self.font_size, self.font_weight, false, if enabled { text } else { disabled }, &self.font_family);
        let mut paragraph_style = ParagraphStyle::new();
        paragraph_style.set_text_style(&style);
        paragraph_style.set_apply_rounding_hack(false);
        let mut builder = ParagraphBuilder::new(&paragraph_style, context.font_collection());
        builder.push_style(&style);
        // An empty last line still takes a line.
        builder.add_text(&self.display);
        builder.pop();
        let mut built = builder.build();
        built.layout(UNBOUNDED_WIDTH as f32);
        built
    }

    // The text without wrapping, shaped once per change.
    fn shape(&mut self, enabled: bool) {
        if self.unwrapped.is_some()
            && !self.dirty
            && self.paragraph_enabled == enabled
            && self.paragraph_theme == Theme::generation()
        {
            return;
        }
        self.build_display(&[]);
        self.unwrapped = Some(self.make(enabled));
        self.unwrapped_from_display = self.from_display.clone();
        self.wrapped = None;
        self.dirty = false;
        self.paragraph_enabled = enabled;
        self.paragraph_theme = Theme::generation();
        self.layout_width = -1.0;
        self.layout_scale = 0.0;
        self.unbounded_scale = 0.0;
    }

    // The size of the text laid out at an unbounded width, without changing
    // the layout at the area's width.
    fn unbounded_size(&mut self, scale: f64, hinted: bool, enabled: bool) -> SizeF {
        self.shape(enabled);
        if self.unbounded_scale == scale && self.unbounded_hinted == hinted {
            return self.unbounded;
        }
        let context = TextContext::current();
        let round = context.rounds_metrics(scale, hinted);
        let width = natural_width(self.unwrapped.as_mut().expect("shaped"), AdvanceRule::from(round));
        // A line near the unbounded width may wrap even there, by its
        // overhang or spaces.
        if self.wrap != WrapMode::NoWrap && width > UNBOUNDED_WIDTH / 2.0 {
            self.layout(UNBOUNDED_WIDTH, scale, hinted, enabled);
            return SizeF::new(self.glyphs.natural_width(), self.text_height());
        }
        let typeface = context.typeface(self.font_weight, &self.font_family);
        let pixel_size = self.pixel_size();
        let boxes = text_line_boxes(self.unwrapped.as_mut(), typeface.as_ref(), pixel_size, scale, hinted);
        self.unbounded = SizeF::new(width, text_height(&boxes));
        self.unbounded_scale = scale;
        self.unbounded_hinted = hinted;
        self.unbounded
    }

    // Lays the text out in a content width, in logical pixels.
    fn layout(&mut self, width: f64, scale: f64, hinted: bool, enabled: bool) {
        self.shape(enabled);
        let context = TextContext::current();
        let round = context.rounds_metrics(scale, hinted);
        if self.layout_width == width && self.layout_scale == scale && self.layout_hinted == hinted {
            return;
        }
        // The lines made on the truncated advances, as newlines in the text.
        let mut breaks: Vec<usize> = Vec::new();
        if self.wrap != WrapMode::NoWrap {
            self.build_display(&[]);
            let mode = match self.wrap {
                WrapMode::WordWrap => LineWrap::Word,
                WrapMode::WrapAnywhere => LineWrap::Anywhere,
                _ => LineWrap::WordOrAnywhere,
            };
            let unwrapped = self.unwrapped.as_mut().expect("shaped");
            let starts = line_starts(unwrapped, &self.display, width, mode, AdvanceRule::from(round));
            let display = self.display.as_bytes();
            for &start in starts.iter().skip(1) {
                let offset = self.unwrapped_from_display[start];
                if display[start - 1] != b'\n' && breaks.last() != Some(&offset) {
                    breaks.push(offset);
                }
            }
        }
        self.build_display(&breaks);
        if breaks.is_empty() {
            self.wrapped = None;
        } else {
            self.wrapped = Some(self.make(enabled));
        }
        self.layout_width = width;
        self.layout_scale = scale;
        self.layout_hinted = hinted;
        let typeface = context.typeface(self.font_weight, &self.font_family);
        let pixel_size = self.pixel_size();
        let paragraph = match self.wrapped.as_mut() {
            Some(wrapped) => wrapped,
            None => self.unwrapped.as_mut().expect("shaped"),
        };
        self.lines = text_line_boxes(Some(&mut *paragraph), typeface.as_ref(), pixel_size, scale, hinted);
        self.glyphs = LineGlyphs::new(paragraph, AdvanceRule::from(round));
        self.geometry = text_geometry(paragraph, &self.glyphs, &self.display, width, self.align);
    }

    fn text_height(&self) -> f64 {
        text_height(&self.lines)
    }

    // Down by this when the text is shorter than the area and centred in it.
    fn centring(&self, content_height: f64) -> f64 {
        if self.vertically_centered { ((content_height - self.text_height()) / 2.0).max(0.0) } else { 0.0 }
    }

    fn display_offset(&self, offset: usize) -> usize {
        self.to_display[offset.min(self.to_display.len() - 1)]
    }

    fn text_offset(&self, offset: usize) -> usize {
        self.from_display[offset.min(self.from_display.len() - 1)]
    }

    // The display offset where the caret shows.
    fn caret_display_offset(&self) -> usize {
        let cursor = self.display_offset(self.edit.cursor());
        if !self.preedit.is_empty() && self.preedit_cursor >= 0 {
            return cursor - self.preedit.len() + (self.preedit_cursor as usize).min(self.preedit.len());
        }
        cursor
    }

    fn line_box(&self, line: usize) -> TextLineBox {
        self.lines.get(line.min(self.lines.len().saturating_sub(1))).copied().unwrap_or_default()
    }

    fn geometry_line(&self, line: usize) -> &GeometryLine {
        &self.geometry.lines[line.min(self.geometry.lines.len() - 1)]
    }
}

// The bytes of the UTF-8 character starting with `lead`.
fn utf8_length(lead: u8) -> usize {
    match lead {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

pub struct TextArea {
    core: ViewCore,
    this: RefCell<Weak<TextArea>>,
    state: RefCell<State>,
    placeholder_label: Rc<Label>,
    // The text menu while it may be open.
    menu: RefCell<Option<Menu>>,
    on_text_changed: Callback,
    // Sees each key before the area does; true takes it.
    key_filter: RefCell<Option<Rc<dyn Fn(&KeyEvent) -> bool>>>,
}

impl TextArea {
    pub fn new(text: &str) -> Rc<TextArea> {
        let mut edit = EditableText::new();
        edit.set_text(text);
        let reported_revision = edit.revision();
        let state = State {
            edit,
            reported_revision,
            placeholder: String::new(),
            read_only: false,
            wrap: WrapMode::WordWrap,
            padding: Margins::all(6.0),
            frame: true,
            font_size: 0.0,
            font_weight: 400,
            font_family: String::new(),
            align: 0.0,
            vertically_centered: false,
            text_color: None,
            selection_color: None,
            selected_text_color: None,
            persistent_selection: false,
            preedit: String::new(),
            preedit_cursor: -1,
            display: String::new(),
            to_display: vec![0],
            from_display: vec![0],
            unwrapped: None,
            unwrapped_from_display: Vec::new(),
            wrapped: None,
            dirty: true,
            paragraph_enabled: true,
            paragraph_theme: 0,
            layout_width: -1.0,
            layout_scale: 0.0,
            layout_hinted: true,
            unbounded: SizeF::default(),
            unbounded_scale: 0.0,
            unbounded_hinted: true,
            lines: Vec::new(),
            glyphs: LineGlyphs::default(),
            geometry: TextGeometry::default(),
            scroll_y: 0.0,
            goal_x: -1.0,
            caret_visible: true,
            blink_timer: None,
            selecting: false,
            selecting_pointer: PointF::default(),
            auto_scroll_timer: None,
            granularity: 1,
            anchor_range: (0, 0),
        };
        let placeholder_label = Label::new("");
        placeholder_label.core().set_visible(false);
        let area = new_view(|core| TextArea {
            core,
            this: RefCell::new(Weak::new()),
            state: RefCell::new(state),
            placeholder_label: placeholder_label.clone(),
            menu: RefCell::new(None),
            on_text_changed: RefCell::new(None),
            key_filter: RefCell::new(None),
        });
        *area.this.borrow_mut() = Rc::downgrade(&area);
        area.core.add_child(placeholder_label.as_view());
        area
    }

    /// Any change of the text, from the person or from code.
    /// Sees every key before the area handles it; true takes it.
    pub fn set_key_filter(&self, filter: impl Fn(&KeyEvent) -> bool + 'static) {
        *self.key_filter.borrow_mut() = Some(Rc::new(filter));
    }

    pub fn set_on_text_changed(&self, handler: impl Fn() + 'static) {
        *self.on_text_changed.borrow_mut() = Some(Rc::new(handler));
    }

    pub fn text(&self) -> String {
        self.state.borrow().edit.text().to_owned()
    }

    /// Moves the cursor to the end and clears the undo history.
    pub fn set_text(&self, text: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.edit.text() == text {
                return;
            }
            state.edit.set_text(text);
            state.preedit.clear();
            state.dirty = true;
        }
        self.core.request_layout();
        self.edited();
    }

    pub fn set_placeholder(&self, placeholder: &str) {
        let visible = {
            let mut state = self.state.borrow_mut();
            if state.placeholder == placeholder {
                return;
            }
            state.placeholder = placeholder.to_owned();
            !state.placeholder.is_empty() && state.edit.text().is_empty() && state.preedit.is_empty()
        };
        self.placeholder_label.set_text(placeholder);
        self.placeholder_label.core().set_visible(visible);
        self.core.request_layout();
    }

    pub fn set_read_only(&self, read_only: bool) {
        self.state.borrow_mut().read_only = read_only;
        self.core.update_text_input();
        self.core.request_paint();
    }

    pub fn is_read_only(&self) -> bool {
        self.state.borrow().read_only
    }

    /// WordWrap unless set.
    pub fn set_wrap_mode(&self, mode: WrapMode) {
        {
            let mut state = self.state.borrow_mut();
            if state.wrap == mode {
                return;
            }
            state.wrap = mode;
            state.dirty = true;
        }
        self.core.request_layout();
    }

    /// Around the text; 6 on every side unless set.
    pub fn set_padding(&self, padding: Margins) {
        if self.state.borrow().padding == padding {
            return;
        }
        self.state.borrow_mut().padding = padding;
        self.core.request_layout();
    }

    pub fn padding(&self) -> Margins {
        self.state.borrow().padding
    }

    /// The line under the text; off for an area inside a card.
    pub fn set_frame_visible(&self, visible: bool) {
        if self.state.borrow().frame == visible {
            return;
        }
        self.state.borrow_mut().frame = visible;
        self.core.request_layout();
    }

    /// Logical pixels; 0 follows the theme.
    pub fn set_font_size(&self, size: f64) {
        {
            let mut state = self.state.borrow_mut();
            if state.font_size == size {
                return;
            }
            state.font_size = size;
            state.dirty = true;
        }
        self.placeholder_label.set_font_size(size);
        self.core.request_layout();
    }

    /// A family (empty for the theme's), a pixel size (0 for the theme's)
    /// and a weight.
    pub fn set_font(&self, family: &str, pixel_size: f64, weight: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.font_family == family && state.font_size == pixel_size && state.font_weight == weight {
                return;
            }
            state.font_family = family.to_owned();
            state.font_size = pixel_size;
            state.font_weight = weight;
            state.dirty = true;
        }
        self.placeholder_label.set_font_size(pixel_size);
        self.placeholder_label.set_font_family(if family.is_empty() {
            FontFamily::System
        } else {
            FontFamily::Named(family.to_owned())
        });
        self.placeholder_label.set_weight(weight);
        self.core.request_layout();
    }

    pub fn set_horizontal_alignment(&self, alignment: HorizontalAlignment) {
        {
            let mut state = self.state.borrow_mut();
            state.align = match alignment {
                HorizontalAlignment::Left => 0.0,
                HorizontalAlignment::Center => 0.5,
                HorizontalAlignment::Right => 1.0,
            };
            state.layout_width = -1.0;
        }
        self.core.request_paint();
    }

    /// Text shorter than the area sits in its middle.
    pub fn set_vertically_centered(&self, centered: bool) {
        self.state.borrow_mut().vertically_centered = centered;
        self.core.request_paint();
    }

    /// The text and caret; unset follows the theme.
    pub fn set_text_color(&self, color: Option<Color>) {
        self.state.borrow_mut().text_color = color;
        self.core.request_paint();
    }

    /// The selection's background and text colours; unset, the theme's.
    pub fn set_selection_colors(&self, background: Option<Color>, text: Option<Color>) {
        {
            let mut state = self.state.borrow_mut();
            state.selection_color = background;
            state.selected_text_color = text;
        }
        self.core.request_paint();
    }

    /// The selection stays drawn without the focus.
    pub fn set_persistent_selection(&self, persistent: bool) {
        self.state.borrow_mut().persistent_selection = persistent;
        self.core.request_paint();
    }

    pub fn cursor_position(&self) -> usize {
        self.state.borrow().edit.cursor()
    }

    pub fn set_cursor_position(&self, position: usize) {
        {
            let mut state = self.state.borrow_mut();
            state.edit.set_cursor(position, false);
            state.goal_x = -1.0;
        }
        self.moved();
    }

    pub fn select(&self, anchor: usize, cursor: usize) {
        {
            let mut state = self.state.borrow_mut();
            state.edit.select(anchor, cursor);
            state.goal_x = -1.0;
        }
        self.moved();
    }

    pub fn select_all(&self) {
        self.state.borrow_mut().edit.select_all();
        self.moved();
    }

    pub fn has_selection(&self) -> bool {
        self.state.borrow().edit.has_selection()
    }

    pub fn selected_text(&self) -> String {
        self.state.borrow().edit.selected_text()
    }

    /// What the input method is composing, shown at the cursor.
    pub fn preedit(&self) -> String {
        self.state.borrow().preedit.clone()
    }

    /// Logical pixels the text is scrolled up by inside the area.
    pub fn scroll_offset(&self) -> f64 {
        self.state.borrow().scroll_y
    }

    /// The text menu, while it is or was last open.
    pub fn context_menu(&self) -> Option<Menu> {
        self.menu.borrow().clone()
    }

    pub fn cut(&self) {
        {
            let state = self.state.borrow();
            if state.read_only || !state.edit.has_selection() {
                return;
            }
        }
        self.copy();
        self.state.borrow_mut().edit.delete_backward(false);
        self.edited();
    }

    pub fn copy(&self) {
        let selected = {
            let state = self.state.borrow();
            if !state.edit.has_selection() {
                return;
            }
            state.edit.selected_text()
        };
        Clipboard::set_text(&selected);
    }

    pub fn paste(&self) {
        if self.state.borrow().read_only {
            return;
        }
        let weak = self.this.borrow().clone();
        Clipboard::text(move |text| {
            if let Some(area) = weak.upgrade() {
                area.insert_pasted(text);
            }
        });
    }

    fn insert_pasted(&self, text: String) {
        if text.is_empty() {
            return;
        }
        let text: String = text.chars().filter(|&c| c != '\r').collect();
        self.state.borrow_mut().edit.insert(&text, false, 0);
        self.edited();
    }

    pub fn undo(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.read_only || !state.edit.can_undo() {
                return;
            }
            state.edit.undo();
        }
        self.edited();
    }

    pub fn redo(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.read_only || !state.edit.can_redo() {
                return;
            }
            state.edit.redo();
        }
        self.edited();
    }

    fn layout_mode(&self) -> (f64, bool) {
        let mode = self.core.text_layout_mode();
        (mode.scale, mode.hinted)
    }

    fn content_width(&self) -> f64 {
        let padding = self.state.borrow().padding;
        (self.core.geometry().width - padding.horizontal()).max(0.0)
    }

    // The text laid out at the area's width as it is now.
    fn lay_out(&self) {
        let (scale, hinted) = self.layout_mode();
        let width = self.content_width();
        let enabled = self.core.is_enabled();
        self.state.borrow_mut().layout(width, scale, hinted, enabled);
    }

    fn offset_at(&self, position: PointF) -> usize {
        self.lay_out();
        let state = self.state.borrow();
        let padding = state.padding;
        let content_height = (self.core.geometry().height - padding.vertical()).max(0.0);
        let y = position.y - padding.top + state.scroll_y - state.centring(content_height);
        let mut line = 0;
        while line + 1 < state.lines.len() && y >= state.lines[line].top + state.lines[line].height {
            line += 1;
        }
        let offset = state.geometry.offset_at(line, position.x - padding.left);
        state.text_offset(offset)
    }

    // The scroll view showing the area, if any.
    fn enclosing_scroll_view(&self) -> Option<Rc<ScrollView>> {
        let mut ancestor = self.core.parent();
        while let Some(view) = ancestor {
            if Any::type_id(&*view) == std::any::TypeId::of::<ScrollView>() {
                let raw = Rc::into_raw(view.clone()) as *const ScrollView;
                // SAFETY: the view is a ScrollView, as its type id says, so
                // the pointer is to one, from Rc::into_raw.
                let scroll_view = unsafe { Rc::from_raw(raw) };
                if scroll_view.content_view().is_some() {
                    return Some(scroll_view);
                }
            }
            ancestor = view.core().parent();
        }
        None
    }

    // The part of the area its scroll view shows, or else its own bounds.
    fn visible_rect(&self) -> RectF {
        if let Some(scroll_view) = self.enclosing_scroll_view() {
            let top_left = self.core.map_from_window(scroll_view.core().map_to_window(PointF::default()));
            let size = scroll_view.core().geometry().size();
            return RectF::new(top_left.x, top_left.y, size.width, size.height);
        }
        self.core.local_rect()
    }

    fn extend_selection(&self, position: PointF) {
        let offset = self.offset_at(position);
        {
            let mut state = self.state.borrow_mut();
            if state.granularity == 1 {
                state.edit.set_cursor(offset, true);
            } else {
                let range = if state.granularity == 2 { state.edit.word_at(offset) } else { (offset, offset) };
                let anchor = state.anchor_range;
                if offset < anchor.0 {
                    state.edit.select(anchor.1, range.0);
                } else {
                    state.edit.select(anchor.0, range.1.max(anchor.1));
                }
            }
        }
        self.moved();
    }

    // Dragging a selection past an edge scrolls, faster the further out.
    fn auto_scroll(&self) {
        let pointer = self.state.borrow().selecting_pointer;
        let position = self.core.map_from_window(pointer);
        let visible = self.visible_rect();
        let mut dx = 0.0;
        let mut dy = 0.0;
        if position.x < visible.x {
            dx = position.x - visible.x;
        } else if position.x > visible.right() {
            dx = position.x - visible.right();
        }
        if position.y < visible.y {
            dy = position.y - visible.y;
        } else if position.y > visible.bottom() {
            dy = position.y - visible.bottom();
        }
        if !self.state.borrow().selecting || (dx == 0.0 && dy == 0.0) {
            self.stop_auto_scroll();
            return;
        }
        if let Some(scroll_view) = self.enclosing_scroll_view() {
            let scrolled = scroll_view.scroll_position();
            scroll_view.set_scroll_position(PointF::new(scrolled.x + dx / 2.0, scrolled.y + dy / 2.0));
        } else {
            let mut state = self.state.borrow_mut();
            let height = (self.core.geometry().height - state.padding.vertical()).max(0.0);
            let maximum = (state.text_height() - height).max(0.0);
            state.scroll_y = (state.scroll_y + dy / 2.0).clamp(0.0, maximum);
        }
        // The content moved under a still pointer.
        self.extend_selection(self.core.map_from_window(pointer));
    }

    fn stop_auto_scroll(&self) {
        let timer = self.state.borrow_mut().auto_scroll_timer.take();
        if let (Some(timer), Some(event_loop)) = (timer, EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }

    fn stop_blinking(&self) {
        let timer = self.state.borrow_mut().blink_timer.take();
        if let (Some(timer), Some(event_loop)) = (timer, EventLoop::current()) {
            event_loop.stop_timer(timer);
        }
    }

    fn start_blinking(&self) {
        let Some(event_loop) = EventLoop::current() else { return };
        let weak = self.this.borrow().clone();
        let timer = event_loop.start_timer(BLINK_INTERVAL, true, move || {
            if let Some(area) = weak.upgrade() {
                area.blink();
            }
        });
        if let Some(old) = self.state.borrow_mut().blink_timer.replace(timer) {
            event_loop.stop_timer(old);
        }
    }

    fn blink(&self) {
        // Without the keyboard no caret is drawn; the next paint with it
        // starts blinking again.
        let keyboard = self.core.window().is_some_and(|window| window.has_keyboard_focus());
        if !keyboard {
            self.stop_blinking();
            self.state.borrow_mut().caret_visible = true;
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.caret_visible = !state.caret_visible;
        }
        self.core.request_paint();
    }

    fn edited(&self) {
        let (visible, changed) = {
            let mut state = self.state.borrow_mut();
            let visible = !state.placeholder.is_empty() && state.edit.text().is_empty() && state.preedit.is_empty();
            state.dirty = true;
            state.goal_x = -1.0;
            (visible, state.edit.revision() != state.reported_revision)
        };
        self.placeholder_label.core().set_visible(visible);
        self.core.request_layout();
        self.moved();
        // A key that deletes nothing, or the input method's composing alone.
        if !changed {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.reported_revision = state.edit.revision();
        }
        let handler = self.on_text_changed.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    fn moved(&self) {
        {
            let mut state = self.state.borrow_mut();
            // The preedit shows at the cursor; the text alone does not move
            // with it.
            if !state.preedit.is_empty() {
                state.dirty = true;
            }
            state.caret_visible = true;
        }
        self.stop_blinking();
        if self.core.has_focus() && !self.state.borrow().read_only {
            self.start_blinking();
        }
        self.core.request_paint();
        self.core.update_text_input();
    }

    // The text menu, without the rows a read-only area has no use for.
    fn show_context_menu(&self, position: PointF) {
        let Some(window) = self.core.window() else { return };
        let (editable, selection, can_undo, can_redo, empty) = {
            let state = self.state.borrow();
            (
                !state.read_only,
                state.edit.has_selection(),
                state.edit.can_undo(),
                state.edit.can_redo(),
                state.edit.text().is_empty(),
            )
        };
        let tr = |text: &str| danphe_base::i18n::dtr(Some(crate::TRANSLATION_DOMAIN), text);
        let menu = Menu::new();
        let weak = self.this.borrow().clone();
        let action = |run: fn(&TextArea)| {
            let weak = weak.clone();
            move || {
                if let Some(area) = weak.upgrade() {
                    run(&area);
                }
            }
        };
        let add_editing = |text: String, run: fn(&TextArea), enabled: bool| {
            let index = menu.add_item(&text, action(run));
            menu.set_item_enabled(index, enabled);
            menu.set_item_visible(index, editable);
        };
        add_editing(tr("Undo"), TextArea::undo, can_undo);
        add_editing(tr("Redo"), TextArea::redo, can_redo);
        if editable {
            menu.add_separator();
        }
        add_editing(tr("Cut"), TextArea::cut, selection);
        let copy = menu.add_item(&tr("Copy"), action(TextArea::copy));
        menu.set_item_enabled(copy, selection);
        add_editing(tr("Paste"), TextArea::paste, true);
        add_editing(
            tr("Delete"),
            |area| {
                area.state.borrow_mut().edit.delete_backward(false);
                area.edited();
            },
            selection,
        );
        menu.add_separator();
        let select_all = menu.add_item(&tr("Select All"), action(TextArea::select_all));
        menu.set_item_enabled(select_all, !empty);
        // The menu of an earlier right press goes, closed.
        let old = self.menu.replace(Some(menu.clone()));
        if let Some(old) = old {
            old.close();
        }
        menu.popup(&window, self.core.map_to_window(position));
    }
}

impl Drop for TextArea {
    fn drop(&mut self) {
        if let Some(menu) = self.menu.borrow_mut().take() {
            menu.close();
        }
        let mut state = self.state.borrow_mut();
        if let Some(event_loop) = EventLoop::current() {
            if let Some(timer) = state.blink_timer.take() {
                event_loop.stop_timer(timer);
            }
            if let Some(timer) = state.auto_scroll_timer.take() {
                event_loop.stop_timer(timer);
            }
        }
    }
}

impl View for TextArea {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        // The content, the background's width and the placeholder, each
        // with the padding.
        let (scale, hinted) = self.layout_mode();
        let enabled = self.core.is_enabled();
        let (text, padding, frame, placeholder) = {
            let mut state = self.state.borrow_mut();
            let text = state.unbounded_size(scale, hinted, enabled);
            (text, state.padding, state.frame, !state.placeholder.is_empty())
        };
        let mut width = text.width + padding.horizontal();
        if frame {
            width = width.max(FRAME_WIDTH);
        }
        let mut height = text.height;
        if placeholder {
            let size = self.placeholder_label.size_hint();
            width = width.max(size.width + padding.horizontal());
            height = height.max(size.height);
        }
        SizeF::new(width, height + padding.vertical())
    }

    fn height_for_width(&self, width: f64) -> f64 {
        let (scale, hinted) = self.layout_mode();
        let enabled = self.core.is_enabled();
        let mut state = self.state.borrow_mut();
        let padding = state.padding;
        state.layout((width - padding.horizontal()).max(0.0), scale, hinted, enabled);
        state.text_height() + padding.vertical()
    }

    fn accepts_pointer(&self) -> bool {
        true
    }

    fn accepts_focus(&self) -> bool {
        true
    }

    fn cursor_shape(&self) -> CursorShape {
        CursorShape::Text
    }

    fn layout(&self) {
        let bounds = self.core.local_rect();
        let padding = self.state.borrow().padding;
        self.placeholder_label.set_color(Some(Theme::with(|theme| theme.disabled_text).into()));
        self.placeholder_label.core().set_geometry(RectF::new(
            padding.left,
            padding.top,
            (bounds.width - padding.horizontal()).max(0.0),
            (bounds.height - padding.vertical()).max(0.0),
        ));
    }

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let scale = painter.scale();
        let hinted = self.core.text_layout_mode().hinted;
        let bounds = self.core.local_rect();
        let focused = self.core.has_focus();
        let enabled = self.core.is_enabled();
        let window = self.core.window();
        let keyboard = window.as_ref().is_some_and(|window| window.has_keyboard_focus());

        let mut state = self.state.borrow_mut();
        let padding = state.padding;
        let content = RectF::new(
            padding.left,
            padding.top,
            (bounds.width - padding.horizontal()).max(0.0),
            (bounds.height - padding.vertical()).max(0.0),
        );
        if state.frame {
            // The background: a line half the bottom padding above the
            // bottom, thicker with focus.
            let height = if focused { 2.0 } else { 1.0 };
            painter.fill_rounded_rect(
                RectF::new(0.0, bounds.height - height - padding.bottom / 2.0, bounds.width, height),
                0.0,
                theme.background,
                Corners::Circular,
            );
        }

        state.layout(content.width, scale, hinted, enabled);
        let caret = state.caret_display_offset();
        let caret_line = state.geometry.line_of(caret);
        // Keep the caret's line in sight.
        let maximum = (state.text_height() - content.height).max(0.0);
        if focused {
            let line = state.line_box(caret_line);
            if line.top - state.scroll_y < 0.0 {
                state.scroll_y = line.top;
            }
            if line.top + line.height - state.scroll_y > content.height {
                state.scroll_y = line.top + line.height - content.height;
            }
        }
        state.scroll_y = state.scroll_y.clamp(0.0, maximum);

        let offset = painter.offset();
        let origin = PointF::new(content.x, content.y - state.scroll_y + state.centring(content.height));
        let device = |x: f64, y: f64| {
            Point::new(
                ((offset.x + origin.x + x) * scale).round() as f32,
                ((offset.y + origin.y + y) * scale).round() as f32,
            )
        };
        let canvas = painter.canvas();
        painter.save();
        painter.clip(bounds);

        // The selection's rects, line by line.
        let mut selection: Vec<SkRect> = Vec::new();
        if (focused || state.persistent_selection) && state.preedit.is_empty() && state.edit.has_selection() {
            let start = state.display_offset(state.edit.selection_start());
            let end = state.display_offset(state.edit.selection_end());
            let count = state.geometry.lines.len().min(state.lines.len());
            for l in 0..count {
                let line = &state.geometry.lines[l];
                let from = start.max(line.start);
                let to = end.min(line.end);
                if from > to || (from == to && end <= line.end) {
                    continue;
                }
                let left = state.geometry.x(from);
                let mut right = if to == line.end { line.stops.last().map_or(0.0, |stop| stop.1) } else { state.geometry.x(to) };
                // A selected line break shows as a sliver.
                if end > line.end && to == line.end {
                    right += (state.pixel_size() / 4.0).max(1.0);
                }
                let top_left = device(left, state.lines[l].top);
                let bottom_right = device(right, state.lines[l].top + state.lines[l].height);
                selection.push(SkRect::from_ltrb(top_left.x, top_left.y, bottom_right.x, bottom_right.y));
            }
            let mut paint = Paint::default();
            paint.set_color(sk(state.selection_color.unwrap_or(theme.highlight)));
            for rect in &selection {
                canvas.draw_rect(rect, &paint);
            }
        }

        // The text, and again in the highlighted text colour over the
        // selection.
        let color = if enabled { state.text_color.unwrap_or(theme.text) } else { theme.disabled_text };
        let draw = |text_color: Color| {
            canvas.save();
            canvas.translate(((offset.x * scale) as f32, (offset.y * scale) as f32));
            canvas.scale((scale as f32, scale as f32));
            let ink = sk(text_color);
            paint_text_lines(canvas, &state.glyphs, &state.lines, origin, content.width, state.align, &|_| ink, true);
            canvas.restore();
        };
        draw(color);
        if !selection.is_empty() {
            let selected = state.selected_text_color.unwrap_or(theme.highlighted_text);
            canvas.save();
            for rect in &selection {
                canvas.save();
                canvas.clip_rect(rect, None, None);
                draw(selected);
                canvas.restore();
            }
            canvas.restore();
        }

        // The input method's text is underlined.
        if !state.preedit.is_empty() {
            let start = state.display_offset(state.edit.cursor()) - state.preedit.len();
            let end = start + state.preedit.len();
            let line = state.geometry.line_of(start);
            let line_box = state.line_box(line);
            let left = device(state.geometry.x(start), line_box.top + line_box.ascent);
            let line_end = state.geometry_line(line).end;
            let right = device(state.geometry.x(end.min(line_end)), line_box.top + line_box.ascent);
            let mut paint = Paint::default();
            paint.set_color(sk(color));
            canvas.draw_rect(
                SkRect::from_ltrb(left.x, left.y + 1.0, right.x, left.y + 1.0 + (scale.round() as f32).max(1.0)),
                &paint,
            );
        }

        let read_only = state.read_only;
        if focused && window.is_some() && keyboard && !read_only && state.blink_timer.is_none() {
            drop(state);
            self.start_blinking();
            state = self.state.borrow_mut();
        }
        if focused && window.is_some() && keyboard && state.caret_visible && !read_only {
            let line_box = state.line_box(caret_line);
            let x = state.geometry.x(caret);
            let top = device(x, line_box.top);
            let bottom = device(x, line_box.top + line_box.height);
            let mut paint = Paint::default();
            paint.set_color(sk(state.text_color.unwrap_or(theme.text)));
            canvas.draw_rect(SkRect::from_xywh(top.x, top.y, scale.round().max(1.0) as f32, bottom.y - top.y), &paint);
        }
        drop(state);
        painter.restore();
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button == MouseButton::Right {
            self.show_context_menu(event.position);
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if !state.preedit.is_empty() {
                state.preedit.clear();
                state.dirty = true;
            }
        }
        let offset = self.offset_at(event.position);
        {
            let mut state = self.state.borrow_mut();
            state.selecting = true;
            state.granularity = event.click_count.clamp(1, 3);
            if state.granularity == 3 {
                // The paragraph between line breaks.
                let text = state.edit.text();
                let start = if offset == 0 { 0 } else { text[..offset].rfind('\n').map_or(0, |at| at + 1) };
                let end = text[offset..].find('\n').map_or(text.len(), |at| offset + at);
                state.anchor_range = (start, end);
                state.edit.select(start, end);
            } else if state.granularity == 2 {
                let word = state.edit.word_at(offset);
                state.anchor_range = word;
                state.edit.select(word.0, word.1);
            } else {
                state.edit.set_cursor(offset, event.modifiers & SHIFT != 0);
            }
            state.goal_x = -1.0;
        }
        self.moved();
    }

    fn pointer_move(&self, event: &PointerEvent) {
        if !self.state.borrow().selecting {
            return;
        }
        self.extend_selection(event.position);
        self.state.borrow_mut().selecting_pointer = self.core.map_to_window(event.position);
        let visible = self.visible_rect();
        let position = event.position;
        let outside = position.x < visible.x
            || position.x > visible.right()
            || position.y < visible.y
            || position.y > visible.bottom();
        if !outside {
            self.stop_auto_scroll();
        } else if self.state.borrow().auto_scroll_timer.is_none() {
            let Some(event_loop) = EventLoop::current() else { return };
            let weak = self.this.borrow().clone();
            let timer = event_loop.start_timer(AUTO_SCROLL_INTERVAL, true, move || {
                if let Some(area) = weak.upgrade() {
                    area.auto_scroll();
                }
            });
            self.state.borrow_mut().auto_scroll_timer = Some(timer);
        }
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let (selected, read_only) = {
            let mut state = self.state.borrow_mut();
            let selected = state.selecting;
            state.selecting = false;
            (selected, state.read_only)
        };
        self.stop_auto_scroll();
        // A mouse selection goes to the primary selection, and a middle
        // click pastes it where it lands.
        if event.button == MouseButton::Left && selected {
            let text = {
                let state = self.state.borrow();
                state.edit.has_selection().then(|| state.edit.selected_text())
            };
            if let Some(text) = text {
                Clipboard::set_text_in(&text, ClipboardMode::Selection);
            }
        } else if event.button == MouseButton::Middle && !read_only {
            let offset = self.offset_at(event.position);
            self.state.borrow_mut().edit.set_cursor(offset, false);
            self.moved();
            let weak = self.this.borrow().clone();
            Clipboard::text_in(ClipboardMode::Selection, move |text| {
                if let Some(area) = weak.upgrade() {
                    area.insert_pasted(text);
                }
            });
        }
    }

    fn focus_in(&self, _reason: FocusReason) {
        self.moved();
    }

    fn focus_out(&self) {
        self.state.borrow_mut().selecting = false;
        self.stop_auto_scroll();
        self.stop_blinking();
        {
            let mut state = self.state.borrow_mut();
            let cursor = state.edit.cursor();
            state.edit.set_cursor(cursor, false);
            state.preedit.clear();
            state.dirty = true;
        }
        self.core.request_paint();
    }

    fn key_press(&self, event: &KeyEvent) -> bool {
        let filter = self.key_filter.borrow().clone();
        if filter.is_some_and(|filter| filter(event)) {
            return true;
        }
        let modifiers = event.modifiers;
        let shift = modifiers & SHIFT != 0;
        let control = modifiers & CONTROL != 0;
        let command = modifiers & (CONTROL | ALT | SUPER) != 0;

        let move_to = |position: usize, keep_goal: bool| {
            {
                let mut state = self.state.borrow_mut();
                state.edit.set_cursor(position, shift);
                if !keep_goal {
                    state.goal_x = -1.0;
                }
            }
            self.moved();
            true
        };
        // The offset on another line nearest to where Up and Down aim.
        let vertical = |lines: i64| {
            self.lay_out();
            let target = {
                let mut state = self.state.borrow_mut();
                let caret = state.display_offset(state.edit.cursor());
                let line = state.geometry.line_of(caret);
                if state.goal_x < 0.0 {
                    state.goal_x = state.geometry.x(caret);
                }
                let target = line as i64 + lines;
                if target < 0 {
                    0
                } else if target as usize >= state.geometry.lines.len() {
                    state.edit.text().len()
                } else {
                    state.text_offset(state.geometry.offset_at(target as usize, state.goal_x))
                }
            };
            move_to(target, true)
        };
        let line_edge = |end: bool| {
            self.lay_out();
            let state = self.state.borrow();
            let line = state.geometry_line(state.geometry.line_of(state.display_offset(state.edit.cursor())));
            state.text_offset(if end { line.end } else { line.start })
        };

        if control && modifiers & (ALT | SUPER) == 0 {
            match event.key {
                k if k == keys::letter('a') => {
                    self.select_all();
                    return true;
                }
                k if k == keys::letter('c') => {
                    self.copy();
                    return true;
                }
                k if k == keys::letter('x') => {
                    self.cut();
                    return true;
                }
                k if k == keys::letter('v') => {
                    self.paste();
                    return true;
                }
                k if k == keys::letter('z') => {
                    if shift {
                        self.redo();
                    } else {
                        self.undo();
                    }
                    return true;
                }
                k if k == keys::letter('y') => {
                    self.redo();
                    return true;
                }
                keys::HOME => return move_to(0, false),
                keys::END => {
                    let length = self.state.borrow().edit.text().len();
                    return move_to(length, false);
                }
                _ => {}
            }
        }

        match event.key {
            keys::LEFT => {
                let (has_selection, start, previous_word, previous) = {
                    let state = self.state.borrow();
                    let edit = &state.edit;
                    (
                        edit.has_selection(),
                        edit.selection_start(),
                        edit.previous_word_start(edit.cursor()),
                        edit.previous_grapheme(edit.cursor()),
                    )
                };
                if !shift && has_selection && !control {
                    return move_to(start, false);
                }
                return move_to(if control { previous_word } else { previous }, false);
            }
            keys::RIGHT => {
                let (has_selection, end, next_word, next) = {
                    let state = self.state.borrow();
                    let edit = &state.edit;
                    (
                        edit.has_selection(),
                        edit.selection_end(),
                        edit.next_word_end(edit.cursor()),
                        edit.next_grapheme(edit.cursor()),
                    )
                };
                if !shift && has_selection && !control {
                    return move_to(end, false);
                }
                return move_to(if control { next_word } else { next }, false);
            }
            keys::UP => return vertical(-1),
            keys::DOWN => return vertical(1),
            keys::PAGE_UP | keys::PAGE_DOWN => {
                let lines = {
                    let state = self.state.borrow();
                    let height = (self.core.geometry().height - state.padding.vertical()).max(1.0);
                    let line_height = state.lines.first().map_or(1.0, |line| line.height);
                    ((height / line_height) as i64).max(1)
                };
                return vertical(if event.key == keys::PAGE_UP { -lines } else { lines });
            }
            keys::HOME => {
                let start = line_edge(false);
                return move_to(start, false);
            }
            keys::END => {
                let end = line_edge(true);
                return move_to(end, false);
            }
            keys::BACKSPACE => {
                {
                    let mut state = self.state.borrow_mut();
                    if state.read_only {
                        return true;
                    }
                    state.edit.delete_backward(control);
                }
                self.edited();
                return true;
            }
            keys::DELETE => {
                {
                    let mut state = self.state.borrow_mut();
                    if state.read_only {
                        return true;
                    }
                    state.edit.delete_forward(control);
                }
                self.edited();
                return true;
            }
            keys::RETURN | keys::KEYPAD_ENTER => {
                {
                    let mut state = self.state.borrow_mut();
                    if state.read_only {
                        return false;
                    }
                    state.edit.insert("\n", true, 0);
                }
                self.edited();
                return true;
            }
            // Moves the focus, as areas in forms do.
            keys::TAB => return false,
            _ => {}
        }

        if !event.text.is_empty() && !command {
            let read_only = self.state.borrow().read_only;
            if !read_only {
                self.state.borrow_mut().edit.insert(&event.text, true, 0);
                self.edited();
            }
            return true;
        }
        false
    }

    fn scroll(&self, event: &ScrollEvent) -> bool {
        {
            let mut state = self.state.borrow_mut();
            let height = (self.core.geometry().height - state.padding.vertical()).max(0.0);
            let maximum = (state.text_height() - height).max(0.0);
            if maximum <= 0.0 || event.delta_y == 0.0 {
                return false;
            }
            let scrolled = (state.scroll_y + event.delta_y).clamp(0.0, maximum);
            if scrolled == state.scroll_y {
                return false;
            }
            state.scroll_y = scrolled;
        }
        self.core.request_paint();
        true
    }

    fn accepts_text_input(&self) -> bool {
        !self.state.borrow().read_only && self.core.is_enabled()
    }

    fn text_input_state(&self) -> TextInputState {
        let (surrounding_text, cursor, anchor) = {
            let state = self.state.borrow();
            let text = state.edit.text();
            // A window of the text around the cursor, cut on character
            // boundaries.
            let mut start = state.edit.selection_start().saturating_sub(SURROUNDING_LIMIT / 2);
            while start > 0 && !text.is_char_boundary(start) {
                start -= 1;
            }
            let mut end = text.len().min(start + SURROUNDING_LIMIT);
            while end < text.len() && !text.is_char_boundary(end) {
                end -= 1;
            }
            (text[start..end].to_owned(), state.edit.cursor() - start, state.edit.anchor() - start)
        };
        self.lay_out();
        let state = self.state.borrow();
        let caret = state.caret_display_offset();
        let line = state.line_box(state.geometry.line_of(caret));
        let padding = state.padding;
        let top_left = self.core.map_to_window(PointF::new(
            padding.left + state.geometry.x(caret),
            padding.top + line.top - state.scroll_y,
        ));
        TextInputState {
            surrounding_text,
            cursor,
            anchor,
            cursor_rectangle: RectF::new(top_left.x, top_left.y, 1.0, line.height),
            ..TextInputState::default()
        }
    }

    fn text_input(&self, event: &TextInputEvent) {
        {
            let mut state = self.state.borrow_mut();
            state.preedit.clear();
            if event.delete_before > 0 || event.delete_after > 0 {
                let cursor = state.edit.cursor();
                let start = cursor.saturating_sub(event.delete_before as usize);
                state.edit.erase(start, cursor + event.delete_after as usize);
            }
            if !event.commit.is_empty() {
                state.edit.insert(&event.commit, true, 0);
            }
            state.preedit = event.preedit.clone();
            state.preedit_cursor = event.preedit_cursor_begin;
        }
        self.edited();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use crate::event::NO_MODIFIER;
    use crate::test_input::TestInput;
    use crate::window::Window;

    const REPORT: &str = "Thread 1\n#0  main () at /usr/bin/editor\n#1  start () at /usr/lib/libc.so.6";

    fn shown(text: &str, read_only: bool) -> (Window, Rc<TextArea>) {
        let window = Window::new();
        let area = TextArea::new(text);
        area.set_read_only(read_only);
        area.set_wrap_mode(WrapMode::NoWrap);
        area.set_frame_visible(false);
        area.set_padding(Margins::all(8.0));
        window.set_content_view(area.as_view());
        window.resize(SizeF::new(300.0, 120.0));
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        TestInput::layout(&window);
        (window, area)
    }

    fn line_height(area: &TextArea) -> f64 {
        area.lay_out();
        area.state.borrow().lines[0].height
    }

    #[test]
    fn read_only_text_still_selects_and_copies() {
        let _loop = EventLoop::new().unwrap();
        let (window, area) = shown(REPORT, true);
        area.core().set_focus(FocusReason::Mouse);
        // Typing changes nothing, and Return is left to the window.
        TestInput::type_text(&window, "x");
        TestInput::type_key(&window, keys::BACKSPACE, NO_MODIFIER, "");
        assert_eq!(area.text(), REPORT);
        let mut enter = KeyEvent::default();
        enter.key = keys::RETURN;
        assert!(!area.key_press(&enter));
        assert!(!area.accepts_text_input());
        // Keys move and select.
        area.set_cursor_position(0);
        TestInput::type_key(&window, keys::END, SHIFT, "");
        assert_eq!(area.selected_text(), "Thread 1");
        TestInput::type_key(&window, keys::letter('c'), CONTROL, "");
        let copied = Rc::new(RefCell::new(String::new()));
        let into = copied.clone();
        Clipboard::text(move |text| *into.borrow_mut() = text);
        assert_eq!(*copied.borrow(), "Thread 1");
        TestInput::type_key(&window, keys::DOWN, SHIFT, "");
        assert!(area.selected_text().starts_with("Thread 1\n#0  main"));
        TestInput::type_key(&window, keys::letter('a'), CONTROL, "");
        assert_eq!(area.selected_text(), REPORT);
        // Losing the focus lets go of the selection.
        window.inner().set_focus_view(None, FocusReason::Other);
        assert!(!area.has_selection());
    }

    #[test]
    fn the_pointer_selects_words_and_paragraphs_into_the_primary_selection() {
        let _loop = EventLoop::new().unwrap();
        let (window, area) = shown(REPORT, true);
        let height = line_height(&area);
        let first = PointF::new(14.0, 8.0 + height / 2.0);
        let second = PointF::new(12.0, 8.0 + height * 1.5);
        // A double click takes the word, a triple click the paragraph.
        TestInput::click(&window, first, MouseButton::Left);
        TestInput::click(&window, first, MouseButton::Left);
        assert_eq!(area.selected_text(), "Thread");
        TestInput::click(&window, first, MouseButton::Left);
        assert_eq!(area.selected_text(), "Thread 1");
        let primary = Rc::new(RefCell::new(String::new()));
        let into = primary.clone();
        Clipboard::text_in(ClipboardMode::Selection, move |text| *into.borrow_mut() = text);
        assert_eq!(*primary.borrow(), "Thread 1");
        // A drag from the first line to the second.
        std::thread::sleep(Duration::from_millis(450));
        TestInput::press(&window, PointF::new(8.0, 8.0 + height / 2.0), MouseButton::Left);
        TestInput::move_pointer(&window, second);
        TestInput::release(&window, second, MouseButton::Left);
        assert!(area.selected_text().starts_with("Thread 1\n"));
        assert!(area.core().has_focus());
    }

    #[test]
    fn the_text_menu_of_a_read_only_area_copies_and_selects_all() {
        let _loop = EventLoop::new().unwrap();
        let (window, area) = shown(REPORT, true);
        area.select(0, 6);
        TestInput::press(&window, PointF::new(30.0, 12.0), MouseButton::Right);
        let menu = area.context_menu().expect("a text menu");
        assert!(menu.is_open());
        let shown: Vec<(String, bool)> =
            (0..menu.len()).filter(|&i| menu.is_item_visible(i)).map(|i| (menu.item_text(i), menu.is_item_enabled(i))).collect();
        assert_eq!(shown, [("Copy".to_string(), true), (String::new(), true), ("Select All".to_string(), true)]);
        menu.activate(3);
        let copied = Rc::new(RefCell::new(String::new()));
        let into = copied.clone();
        Clipboard::text(move |text| *into.borrow_mut() = text);
        assert_eq!(*copied.borrow(), "Thread");
        // An editable area shows every row.
        area.set_read_only(false);
        TestInput::release(&window, PointF::new(30.0, 12.0), MouseButton::Right);
        TestInput::press(&window, PointF::new(30.0, 12.0), MouseButton::Right);
        let menu = area.context_menu().unwrap();
        assert!((0..menu.len()).all(|i| menu.is_item_visible(i)));
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        assert!(!menu.is_open());
    }

    #[test]
    fn lines_do_not_wrap_unless_asked() {
        let area = TextArea::new("one two three four five six seven eight nine ten");
        area.set_frame_visible(false);
        area.set_padding(Margins::all(0.0));
        area.set_wrap_mode(WrapMode::NoWrap);
        let one = area.height_for_width(60.0);
        assert!(area.size_hint().width > 60.0);
        area.set_wrap_mode(WrapMode::WordWrap);
        let wrapped = area.height_for_width(60.0);
        assert!(wrapped > 2.0 * one, "{wrapped} {one}");
        // A frame makes it a field wide at least.
        let empty = TextArea::new("");
        assert_eq!(empty.size_hint().width, FRAME_WIDTH);
    }

    #[test]
    fn editing_reports_changes_and_undoes() {
        let _loop = EventLoop::new().unwrap();
        let (window, area) = shown("ab", false);
        area.core().set_focus(FocusReason::Keyboard);
        let changes = Rc::new(Cell::new(0));
        let count = changes.clone();
        area.set_on_text_changed(move || count.set(count.get() + 1));
        TestInput::type_text(&window, "c");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "");
        TestInput::type_text(&window, "d");
        assert_eq!(area.text(), "abc\nd");
        assert_eq!(changes.get(), 3);
        TestInput::type_key(&window, keys::UP, NO_MODIFIER, "");
        assert_eq!(area.cursor_position(), 1);
        TestInput::type_key(&window, keys::letter('z'), CONTROL, "");
        assert_ne!(area.text(), "abc\nd");
        // A key that changes nothing tells nothing.
        let before = changes.get();
        area.set_cursor_position(0);
        TestInput::type_key(&window, keys::BACKSPACE, NO_MODIFIER, "");
        assert_eq!(changes.get(), before);
        // The input method composes at the cursor.
        TestInput::input_method(&window, TextInputEvent { commit: "é".into(), preedit: "ka".into(), ..TextInputEvent::default() });
        assert!(area.text().starts_with("é"));
        assert_eq!(area.preedit(), "ka");
    }

    #[test]
    fn wheel_scrolls_text_taller_than_the_area() {
        let text = (0..40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let (window, area) = shown(&text, true);
        // As laid out when painted.
        TestInput::grab(&window, 1.0);
        assert!(area.scroll(&ScrollEvent { delta_y: 30.0, ..ScrollEvent::default() }));
        assert_eq!(area.scroll_offset(), 30.0);
        assert!(area.scroll(&ScrollEvent { delta_y: -100.0, ..ScrollEvent::default() }));
        assert_eq!(area.scroll_offset(), 0.0);
        // Short text leaves the wheel to what is around it.
        let (window, short) = shown("one line", true);
        TestInput::grab(&window, 1.0);
        assert!(!short.scroll(&ScrollEvent { delta_y: 30.0, ..ScrollEvent::default() }));
    }

    #[test]
    fn display_offsets_skip_the_preedit_and_breaks() {
        let area = TextArea::new("aé b");
        {
            let mut state = area.state.borrow_mut();
            state.edit.set_cursor(1, false);
            state.preedit = "xy".into();
            state.build_display(&[4]);
            assert_eq!(state.display, "axyé \nb");
            assert_eq!(state.to_display, [0, 3, 4, 5, 7, 8]);
            assert_eq!(state.from_display, [0, 1, 1, 1, 2, 3, 4, 4, 5]);
        }
    }
}
