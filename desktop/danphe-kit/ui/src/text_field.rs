// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A single-line text field. Positions are UTF-8 byte offsets; input
//! methods compose text in it while it has focus, and only then.
//!
//! A password field shows a dot for each character. Its text never reaches
//! an input method, the clipboard or the primary selection, undo never
//! brings back an earlier password, and word moves and deletes take it
//! whole, so they tell nothing of its words. Every copy of the text the
//! field lets go of is wiped.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use danphe_base::EventLoop;
use danphe_base::event_loop::TimerId;
use skia_safe::textlayout::{
    Paragraph, ParagraphBuilder, ParagraphStyle, RectHeightStyle, RectWidthStyle, TextAlign, TextDecoration,
    TextDirection, TextStyle,
};
use skia_safe::{Color as SkColor, Paint, Rect as SkRect};

use crate::clipboard::{Clipboard, ClipboardMode};
use crate::colors::{ColorId, ColorProvider, ColorRecipe};
use crate::editable_text::EditableText;
use crate::event::{
    ALT, CONTROL, CursorShape, FocusReason, KeyEvent, MouseButton, PointerEvent, SHIFT, SUPER, TextHints,
    TextInputEvent, TextInputState, TextPurpose,
};
use crate::geometry::{Color, PointF, RectF, SizeF};
use crate::keys;
use crate::menu::Menu;
use crate::painter::{Painter, RoundedShape, theme_corners};
use crate::text::{TextContext, lines};
use crate::theme::Theme;
use crate::view::{View, ViewCore, new_view};

const MINIMUM_WIDTH: f64 = 200.0;
// A medium icon and half the small spacing.
const HEIGHT: f64 = 35.0;
// The focus ring, outside the field.
const FOCUS_RING: f64 = 2.0;
// The caret blinks on a coarse timer of half the cursor flash time, which
// fires up to 5% early: 475 ms for 1000.
const CURSOR_FLASH_TIME: i32 = 1000;
// Wide enough that a single line never wraps.
const UNBOUNDED_WIDTH: f32 = 1e6;
// U+2022 BULLET, one per grapheme at the field's font size.
const PASSWORD_DOT: &str = "\u{2022}";
// The surrounding text an input method gets around the cursor.
const SURROUNDING_LIMIT: usize = 4000;

/// What the field shows of its text.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum EchoMode {
    #[default]
    Normal,
    /// Dots in place of the text, which never reaches an input method or
    /// the clipboard.
    Password,
}

// UTF-16 code units before the byte offset, as the paragraph counts.
fn utf16_index(text: &str, offset: usize) -> usize {
    text.as_bytes()
        .iter()
        .take(offset)
        .filter(|byte| *byte & 0xc0 != 0x80)
        .map(|byte| if *byte >= 0xf0 { 2 } else { 1 })
        .sum()
}

fn utf8_offset(text: &str, index: usize) -> usize {
    let mut units = 0;
    for (i, byte) in text.as_bytes().iter().enumerate() {
        if byte & 0xc0 == 0x80 {
            continue;
        }
        if units >= index {
            return i;
        }
        units += if *byte >= 0xf0 { 2 } else { 1 };
    }
    text.len()
}

fn sk(color: Color) -> SkColor {
    SkColor::new(color.argb())
}

type Callback = RefCell<Option<Rc<dyn Fn()>>>;

struct State {
    edit: EditableText,
    placeholder: String,
    echo: EchoMode,
    read_only: bool,
    maximum_length: usize,
    // The text revision as the last edit or move left it, to tell a change.
    saved_revision: u64,
    // With a validator, the editor as the last edit or move left it, with
    // its history, for a refused edit to return to.
    saved_edit: Option<EditableText>,
    font_size: f64,
    weight: i32,
    centred: bool,
    right_aligned: bool,
    family: String,
    text_color: Option<ColorRecipe>,
    placeholder_color: Option<ColorRecipe>,
    selection_color: Option<ColorRecipe>,
    selected_text_color: Option<ColorRecipe>,
    mask: String,
    caret_width: f64,
    cursor_flash_time: i32,
    fades_when_disabled: bool,
    select_by_mouse: bool,
    clipboard_enabled: bool,
    context_menu_enabled: bool,
    left_margin: f64,
    right_margin: f64,
    frame_visible: bool,
    preedit: String,
    preedit_cursor: i32,
    purpose: TextPurpose,
    hints: TextHints,

    // Laid out in logical pixels.
    paragraph: Option<Paragraph>,
    // The underline of the preedit, painted by Skia from a twin paragraph.
    decorations: Option<Paragraph>,
    display: String,
    paragraph_enabled: bool,
    paragraph_theme: u64,
    dirty: bool,
    placeholder_paragraph: Option<Paragraph>,
    placeholder_theme: u64,

    // Logical pixels the text is scrolled by to keep the cursor in sight.
    scroll_x: f64,
    caret_visible: bool,
    blink_timer: Option<TimerId>,
    selecting: bool,
    granularity: u32,
    anchor_word: (usize, usize),
}

impl Drop for State {
    fn drop(&mut self) {
        danphe_base::secret::wipe_string(&mut self.display);
        danphe_base::secret::wipe_string(&mut self.preedit);
    }
}

impl State {
    fn left(&self) -> f64 {
        if self.left_margin >= 0.0 { self.left_margin } else { Theme::with(|theme| theme.large_spacing) }
    }

    fn right(&self) -> f64 {
        if self.right_margin >= 0.0 { self.right_margin } else { Theme::with(|theme| theme.large_spacing) }
    }

    fn pixel_size(&self) -> f64 {
        TextContext::pixel_size(if self.font_size > 0.0 { self.font_size } else { Theme::with(Theme::font_size) })
    }

    // The text as shown: the preedit inside it at the cursor, or dots.
    fn display_text(&self) -> String {
        if self.echo == EchoMode::Password {
            let mut dots = String::new();
            let mut at = 0;
            while at < self.edit.text().len() {
                dots.push_str(&self.mask);
                at = self.edit.next_grapheme(at);
            }
            return dots;
        }
        if self.preedit.is_empty() {
            return self.edit.text().to_owned();
        }
        let mut text = self.edit.text().to_owned();
        text.insert_str(self.edit.cursor(), &self.preedit);
        text
    }

    fn to_display(&self, offset: usize) -> usize {
        if self.echo == EchoMode::Password {
            let mut graphemes = 0;
            let mut at = 0;
            while at < offset {
                graphemes += 1;
                at = self.edit.next_grapheme(at);
            }
            return graphemes * self.mask.len();
        }
        if offset <= self.edit.cursor() { offset } else { offset + self.preedit.len() }
    }

    fn from_display(&self, offset: usize) -> usize {
        if self.echo == EchoMode::Password {
            let mut at = 0;
            let mut dots = offset / self.mask.len().max(1);
            while dots > 0 && at < self.edit.text().len() {
                at = self.edit.next_grapheme(at);
                dots -= 1;
            }
            return at;
        }
        let cursor = self.edit.cursor();
        if offset <= cursor {
            return offset;
        }
        if offset >= cursor + self.preedit.len() {
            return offset - self.preedit.len();
        }
        cursor
    }

    // Where the caret shows, in the display text.
    fn caret_display_offset(&self) -> usize {
        let cursor = self.to_display(self.edit.cursor());
        if !self.preedit.is_empty() && self.preedit_cursor >= 0 {
            return cursor + (self.preedit_cursor as usize).min(self.preedit.len());
        }
        cursor
    }

    fn text_style(&self, color: Color) -> TextStyle {
        TextContext::current().style(self.font_size, self.weight, false, color, &self.family)
    }

    fn build(&self, style: &ParagraphStyle, pieces: &[(&str, &TextStyle)]) -> Paragraph {
        let context = TextContext::current();
        let mut builder = ParagraphBuilder::new(style, context.font_collection());
        for (text, style) in pieces {
            if text.is_empty() {
                continue;
            }
            builder.push_style(style);
            builder.add_text(text);
            builder.pop();
        }
        let mut paragraph = builder.build();
        paragraph.layout(UNBOUNDED_WIDTH);
        paragraph
    }

    fn layout(&mut self, enabled: bool) {
        if self.paragraph.is_some()
            && !self.dirty
            && self.paragraph_enabled == enabled
            && self.paragraph_theme == Theme::generation()
        {
            return;
        }
        let theme = Theme::current();
        let color = match self.text_color {
            Some(recipe) => ColorProvider::current().make(recipe),
            None if enabled => theme.text,
            None => theme.disabled_text,
        };
        let normal = self.text_style(color);
        let mut style = ParagraphStyle::new();
        style.set_text_style(&normal);
        style.set_max_lines(1);
        style.set_apply_rounding_hack(false);

        let mut display = self.display_text();
        let mut decorations = None;
        let paragraph = if !self.preedit.is_empty() {
            let start = self.edit.cursor();
            let end = start + self.preedit.len();
            let mut underlined = normal.clone();
            underlined.set_decoration_type(TextDecoration::UNDERLINE);
            underlined.set_decoration_color(sk(color));
            let paragraph = self.build(
                &style,
                &[(&display[..start], &normal), (&display[start..end], &underlined), (&display[end..], &normal)],
            );
            // The same, its glyphs transparent: what Skia draws of it are
            // the underlines.
            let mut clear = normal.clone();
            clear.set_color(SkColor::TRANSPARENT);
            let mut clear_underlined = underlined.clone();
            clear_underlined.set_color(SkColor::TRANSPARENT);
            decorations = Some(self.build(
                &style,
                &[(&display[..start], &clear), (&display[start..end], &clear_underlined), (&display[end..], &clear)],
            ));
            paragraph
        } else if self.edit.has_selection() {
            let start = self.to_display(self.edit.selection_start());
            let end = self.to_display(self.edit.selection_end());
            let mut selected = normal.clone();
            let selected_color = match self.selected_text_color {
                Some(recipe) => ColorProvider::current().make(recipe),
                None => theme.highlighted_text,
            };
            selected.set_color(sk(selected_color));
            self.build(&style, &[(&display[..start], &normal), (&display[start..end], &selected), (&display[end..], &normal)])
        } else {
            self.build(&style, &[(&display, &normal)])
        };
        danphe_base::secret::wipe_string(&mut self.display);
        self.display = std::mem::take(&mut display);
        self.paragraph = Some(paragraph);
        self.decorations = decorations;
        self.paragraph_enabled = enabled;
        self.paragraph_theme = Theme::generation();
        self.dirty = false;
    }

    fn placeholder_layout(&mut self) -> &mut Paragraph {
        if self.placeholder_paragraph.is_none() || self.placeholder_theme != Theme::generation() {
            let ink = match self.placeholder_color {
                Some(recipe) => ColorProvider::current().make(recipe),
                None => ColorProvider::current().get(ColorId::TEXT_FIELD_PLACEHOLDER),
            };
            let style = self.text_style(ink);
            let mut paragraph_style = ParagraphStyle::new();
            paragraph_style.set_text_style(&style);
            if self.centred {
                paragraph_style.set_text_align(TextAlign::Center);
            } else if self.right_aligned {
                paragraph_style.set_text_align(TextAlign::Right);
            }
            paragraph_style.set_apply_rounding_hack(false);
            paragraph_style.set_max_lines(1);
            paragraph_style.set_ellipsis("…");
            let context = TextContext::current();
            let mut builder = ParagraphBuilder::new(&paragraph_style, context.font_collection());
            builder.push_style(&style);
            builder.add_text(&self.placeholder);
            builder.pop();
            self.placeholder_paragraph = Some(builder.build());
            self.placeholder_theme = Theme::generation();
        }
        self.placeholder_paragraph.as_mut().expect("the placeholder's paragraph")
    }

    // Where centred or right-aligned text starts in a content box of the
    // width while it fits, else at the start. Right-aligned text leaves
    // room for the widest caret paint draws.
    fn align_x(&self, width: f64) -> f64 {
        let Some(paragraph) = &self.paragraph else { return 0.0 };
        if !self.centred && !self.right_aligned {
            return 0.0;
        }
        let used = f64::from(paragraph.max_intrinsic_width());
        if self.centred {
            return if used <= width { (width - used) / 2.0 } else { 0.0 };
        }
        const CARET_ROOM: f64 = 1.5;
        if used + CARET_ROOM <= width { width - used - CARET_ROOM } else { 0.0 }
    }

    // Logical pixels from the start of the text to the caret at a display
    // offset.
    fn caret_x(&mut self, offset: usize) -> f64 {
        if self.display.is_empty() {
            return 0.0;
        }
        let index = utf16_index(&self.display, offset);
        let length = utf16_index(&self.display, self.display.len());
        let Some(paragraph) = self.paragraph.as_mut() else { return 0.0 };
        if index < length {
            if let Some(info) = paragraph.get_glyph_info_at_utf16_offset(index) {
                let bounds = info.grapheme_layout_bounds;
                return f64::from(if info.text_direction == TextDirection::RTL { bounds.right } else { bounds.left });
            }
        }
        if index > 0 {
            if let Some(info) = paragraph.get_glyph_info_at_utf16_offset(index - 1) {
                let bounds = info.grapheme_layout_bounds;
                return f64::from(if info.text_direction == TextDirection::RTL { bounds.left } else { bounds.right });
            }
        }
        0.0
    }

    // The display offset nearest to a logical x from the start of the text.
    fn display_offset_at(&mut self, x: f64) -> usize {
        if self.display.is_empty() {
            return 0;
        }
        let Some(paragraph) = self.paragraph.as_mut() else { return 0 };
        let middle = paragraph.height() / 2.0;
        let Some(info) = paragraph.get_closest_utf16_glyph_info_at((x as f32, middle)) else { return 0 };
        let bounds = info.grapheme_layout_bounds;
        let mut before = (x as f32) < bounds.center_x();
        if info.text_direction == TextDirection::RTL {
            before = !before;
        }
        let range = info.grapheme_cluster_text_range;
        utf8_offset(&self.display, if before { range.start } else { range.end })
    }
}

/// A single-line text field.
pub struct TextField {
    core: ViewCore,
    this: RefCell<Weak<TextField>>,
    state: RefCell<State>,
    validator: RefCell<Option<Rc<dyn Fn(&str) -> bool>>>,
    on_text_changed: Callback,
    on_text_edited: Callback,
    on_accepted: Callback,
    on_editing_finished: Callback,
    alive: Cell<bool>,
    // The text menu while it may be open.
    menu: RefCell<Option<Menu>>,
    // What a control built around the field adds: keys it takes first, its
    // own reaction to text changes, and the focus coming and going.
    key_filter: RefCell<Option<Rc<dyn Fn(&KeyEvent) -> bool>>>,
    own_text_changed: Callback,
    on_focus_changed: RefCell<Option<Rc<dyn Fn(bool)>>>,
}

impl TextField {
    pub fn new(text: &str) -> Rc<TextField> {
        let mut edit = EditableText::new();
        edit.set_text(text);
        let saved_revision = edit.revision();
        let state = State {
            edit,
            placeholder: String::new(),
            echo: EchoMode::Normal,
            read_only: false,
            maximum_length: 0,
            saved_revision,
            saved_edit: None,
            font_size: 0.0,
            weight: 400,
            centred: false,
            right_aligned: false,
            family: String::new(),
            text_color: None,
            placeholder_color: None,
            selection_color: None,
            selected_text_color: None,
            mask: PASSWORD_DOT.into(),
            caret_width: 0.0,
            cursor_flash_time: CURSOR_FLASH_TIME,
            fades_when_disabled: true,
            select_by_mouse: true,
            clipboard_enabled: true,
            context_menu_enabled: true,
            left_margin: -1.0,
            right_margin: -1.0,
            frame_visible: true,
            preedit: String::new(),
            preedit_cursor: -1,
            purpose: TextPurpose::Normal,
            hints: 0,
            paragraph: None,
            decorations: None,
            display: String::new(),
            paragraph_enabled: true,
            paragraph_theme: 0,
            dirty: true,
            placeholder_paragraph: None,
            placeholder_theme: 0,
            scroll_x: 0.0,
            caret_visible: true,
            blink_timer: None,
            selecting: false,
            granularity: 1,
            anchor_word: (0, 0),
        };
        let field = new_view(|core| TextField {
            core,
            this: RefCell::new(Weak::new()),
            state: RefCell::new(state),
            validator: RefCell::new(None),
            on_text_changed: RefCell::new(None),
            on_text_edited: RefCell::new(None),
            on_accepted: RefCell::new(None),
            on_editing_finished: RefCell::new(None),
            alive: Cell::new(true),
            menu: RefCell::new(None),
            key_filter: RefCell::new(None),
            own_text_changed: RefCell::new(None),
            on_focus_changed: RefCell::new(None),
        });
        *field.this.borrow_mut() = Rc::downgrade(&field);
        field
    }

    fn call(callback: &Callback) {
        let callback = callback.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    /// Any change of the text, from the user or from code.
    pub fn set_on_text_changed(&self, handler: impl Fn() + 'static) {
        *self.on_text_changed.borrow_mut() = Some(Rc::new(handler));
    }

    /// Changes the user made.
    pub fn set_on_text_edited(&self, handler: impl Fn() + 'static) {
        *self.on_text_edited.borrow_mut() = Some(Rc::new(handler));
    }

    /// Keys the filter takes (returning true) never reach the field, as a
    /// combo box opens its list on the arrows.
    pub fn set_key_filter(&self, filter: impl Fn(&KeyEvent) -> bool + 'static) {
        *self.key_filter.borrow_mut() = Some(Rc::new(filter));
    }

    /// The focus came (true) or went (false).
    pub fn set_on_focus_changed(&self, handler: impl Fn(bool) + 'static) {
        *self.on_focus_changed.borrow_mut() = Some(Rc::new(handler));
    }

    /// Any change of the text, before the text changed handler: for a
    /// control built around the field, which leaves that handler to its
    /// own users.
    pub(crate) fn set_own_text_changed(&self, handler: impl Fn() + 'static) {
        *self.own_text_changed.borrow_mut() = Some(Rc::new(handler));
    }

    fn focus_changed(&self, focused: bool) {
        let handler = self.on_focus_changed.borrow().clone();
        if let Some(handler) = handler {
            handler(focused);
        }
    }

    /// Return or Enter.
    pub fn set_on_accepted(&self, handler: impl Fn() + 'static) {
        *self.on_accepted.borrow_mut() = Some(Rc::new(handler));
    }

    /// Return, Enter or losing the focus.
    pub fn set_on_editing_finished(&self, handler: impl Fn() + 'static) {
        *self.on_editing_finished.borrow_mut() = Some(Rc::new(handler));
    }

    /// A copy of the text. For a password, wipe it once used.
    pub fn text(&self) -> String {
        self.state.borrow().edit.text().to_owned()
    }

    /// Reads the text without copying it.
    pub fn with_text<R>(&self, read: impl FnOnce(&str) -> R) -> R {
        read(self.state.borrow().edit.text())
    }

    pub fn is_empty(&self) -> bool {
        self.state.borrow().edit.text().is_empty()
    }

    /// Moves the cursor to the end and clears the undo history.
    pub fn set_text(&self, text: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.edit.text() == text {
                return;
            }
            state.edit.set_text(text);
            danphe_base::secret::wipe_string(&mut state.preedit);
        }
        self.moved();
        Self::call(&self.own_text_changed);
        Self::call(&self.on_text_changed);
    }

    /// Empties the field.
    pub fn clear(&self) {
        self.set_text("");
    }

    pub fn set_placeholder(&self, placeholder: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.placeholder == placeholder {
                return;
            }
            state.placeholder = placeholder.to_owned();
            state.placeholder_paragraph = None;
        }
        self.core.request_layout();
    }

    pub fn placeholder(&self) -> String {
        self.state.borrow().placeholder.clone()
    }

    pub fn set_echo_mode(&self, mode: EchoMode) {
        {
            let mut state = self.state.borrow_mut();
            state.echo = mode;
            state.dirty = true;
        }
        self.core.update_text_input();
        self.core.request_paint();
    }

    pub fn echo_mode(&self) -> EchoMode {
        self.state.borrow().echo
    }

    pub fn set_read_only(&self, read_only: bool) {
        self.state.borrow_mut().read_only = read_only;
        self.core.update_text_input();
    }

    pub fn is_read_only(&self) -> bool {
        self.state.borrow().read_only
    }

    /// Hints for the input method: the content purpose and a mask of text
    /// hints. A password field takes no input method.
    pub fn set_input_purpose(&self, purpose: TextPurpose) {
        self.state.borrow_mut().purpose = purpose;
        self.core.update_text_input();
    }

    pub fn set_input_hints(&self, hints: TextHints) {
        self.state.borrow_mut().hints = hints;
        self.core.update_text_input();
    }

    /// The maximum length, in UTF-16 units; 0 for none. Typing and pasting
    /// stop at it.
    pub fn set_maximum_length(&self, length: usize) {
        self.state.borrow_mut().maximum_length = length;
    }

    /// An edit the validator refuses does not happen.
    pub fn set_validator(&self, validator: Option<Rc<dyn Fn(&str) -> bool>>) {
        let set = validator.is_some();
        *self.validator.borrow_mut() = validator;
        let mut state = self.state.borrow_mut();
        state.saved_edit = set.then(|| state.edit.clone());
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
            state.placeholder_paragraph = None;
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    /// 400 unless set, as a CSS weight.
    pub fn set_font_weight(&self, weight: i32) {
        {
            let mut state = self.state.borrow_mut();
            if state.weight == weight {
                return;
            }
            state.weight = weight;
            state.dirty = true;
            state.placeholder_paragraph = None;
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    /// The text centred in the field while it fits; the placeholder too.
    pub fn set_horizontally_centered(&self, centred: bool) {
        {
            let mut state = self.state.borrow_mut();
            state.centred = centred;
            state.placeholder_paragraph = None;
        }
        self.core.request_paint();
    }

    /// The text against the right margin while it fits, the caret after
    /// it; the placeholder too.
    pub fn set_right_aligned(&self, right_aligned: bool) {
        {
            let mut state = self.state.borrow_mut();
            state.right_aligned = right_aligned;
            state.placeholder_paragraph = None;
        }
        self.core.request_paint();
    }

    /// Around the text, left and right; the theme's large spacing unless
    /// set.
    pub fn set_text_margins(&self, left: f64, right: f64) {
        {
            let mut state = self.state.borrow_mut();
            if state.left_margin == left && state.right_margin == right {
                return;
            }
            state.left_margin = left;
            state.right_margin = right;
        }
        self.core.request_layout();
    }

    /// The rounded background and its border; off for a field drawn into
    /// something else.
    pub fn set_frame_visible(&self, visible: bool) {
        self.state.borrow_mut().frame_visible = visible;
        self.core.request_paint();
    }

    /// A disabled field fades to half unless this is off.
    pub fn set_fades_when_disabled(&self, fades: bool) {
        self.state.borrow_mut().fades_when_disabled = fades;
        self.enabled_changed();
    }

    /// The text and the caret, in every state; unset follows the theme.
    pub fn set_text_color(&self, color: Option<ColorRecipe>) {
        {
            let mut state = self.state.borrow_mut();
            state.text_color = color;
            state.dirty = true;
        }
        self.core.request_paint();
    }

    pub fn set_placeholder_color(&self, color: Option<ColorRecipe>) {
        {
            let mut state = self.state.borrow_mut();
            state.placeholder_color = color;
            state.placeholder_paragraph = None;
        }
        self.core.request_paint();
    }

    /// The selection's background and text colours; unset, the theme's
    /// highlight colours.
    pub fn set_selection_colors(&self, background: Option<ColorRecipe>, text: Option<ColorRecipe>) {
        {
            let mut state = self.state.borrow_mut();
            state.selection_color = background;
            state.selected_text_color = text;
            state.dirty = true;
        }
        self.core.request_paint();
    }

    /// A family name; empty follows the theme.
    pub fn set_font_family(&self, family: &str) {
        {
            let mut state = self.state.borrow_mut();
            if state.family == family {
                return;
            }
            state.family = family.to_owned();
            state.dirty = true;
            state.placeholder_paragraph = None;
        }
        self.core.request_layout();
        self.core.request_paint();
    }

    /// What a password shows for each character; U+2022 unless set.
    pub fn set_password_character(&self, character: &str) {
        {
            let mut state = self.state.borrow_mut();
            state.mask = if character.is_empty() { PASSWORD_DOT.into() } else { character.to_owned() };
            state.dirty = true;
        }
        self.core.request_paint();
    }

    /// Logical; drawn as whole device pixels, at least one. Unset, one
    /// device pixel per whole scale.
    pub fn set_caret_width(&self, width: f64) {
        self.state.borrow_mut().caret_width = width;
        self.core.request_paint();
    }

    /// The caret is shown and hidden for half of it each, on a coarse
    /// timer that may fire 5% early; 1000 unless set.
    pub fn set_cursor_flash_time(&self, milliseconds: i32) {
        self.state.borrow_mut().cursor_flash_time = if milliseconds > 0 { milliseconds } else { CURSOR_FLASH_TIME };
    }

    /// Off, a press only moves the cursor.
    pub fn set_select_by_mouse(&self, select: bool) {
        self.state.borrow_mut().select_by_mouse = select;
    }

    /// Off, copy, cut and paste do nothing.
    pub fn set_clipboard_enabled(&self, enabled: bool) {
        self.state.borrow_mut().clipboard_enabled = enabled;
    }

    /// The text menu on a right press; on by default.
    pub fn set_context_menu_enabled(&self, enabled: bool) {
        self.state.borrow_mut().context_menu_enabled = enabled;
    }

    /// The text menu, while it is or was last open.
    pub fn context_menu(&self) -> Option<Menu> {
        self.menu.borrow().clone()
    }

    // The text menu, without the rows a read-only field has no use for.
    fn show_context_menu(&self, position: PointF) {
        let Some(window) = self.core.window() else { return };
        let (editable, clipboard, selection, can_undo, can_redo, empty) = {
            let state = self.state.borrow();
            (
                !state.read_only,
                state.echo == EchoMode::Normal,
                state.edit.has_selection(),
                state.edit.can_undo(),
                state.edit.can_redo(),
                state.edit.text().is_empty(),
            )
        };
        let tr = |text: &str| danphe_base::i18n::dtr(Some(crate::TRANSLATION_DOMAIN), text);
        let menu = Menu::new();
        let weak = self.this.borrow().clone();
        let action = |run: fn(&TextField)| {
            let weak = weak.clone();
            move || {
                if let Some(field) = weak.upgrade() {
                    run(&field);
                }
            }
        };
        let add_editing = |text: String, run: fn(&TextField), enabled: bool| {
            let index = menu.add_item(&text, action(run));
            menu.set_item_enabled(index, enabled);
            menu.set_item_visible(index, editable);
        };
        add_editing(tr("Undo"), TextField::undo, can_undo);
        add_editing(tr("Redo"), TextField::redo, can_redo);
        if editable {
            menu.add_separator();
        }
        add_editing(tr("Cut"), TextField::cut, selection && clipboard);
        let copy = menu.add_item(&tr("Copy"), action(TextField::copy));
        menu.set_item_enabled(copy, selection && clipboard);
        add_editing(tr("Paste"), TextField::paste, true);
        add_editing(
            tr("Delete"),
            |field| {
                field.state.borrow_mut().edit.delete_backward(false);
                field.edited();
            },
            selection,
        );
        menu.add_separator();
        let select_all = menu.add_item(&tr("Select All"), action(TextField::select_all));
        menu.set_item_enabled(select_all, !empty);
        // The menu of an earlier right press goes, closed.
        let old = self.menu.replace(Some(menu.clone()));
        if let Some(old) = old {
            old.close();
        }
        menu.popup(&window, self.core.map_to_window(position));
    }

    pub fn cursor_position(&self) -> usize {
        self.state.borrow().edit.cursor()
    }

    pub fn set_cursor_position(&self, position: usize) {
        self.state.borrow_mut().edit.set_cursor(position, false);
        self.moved();
    }

    pub fn select(&self, anchor: usize, cursor: usize) {
        self.state.borrow_mut().edit.select(anchor, cursor);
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

    pub fn cut(&self) {
        {
            let state = self.state.borrow();
            if !state.clipboard_enabled
                || state.read_only
                || state.echo == EchoMode::Password
                || !state.edit.has_selection()
            {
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
            if !state.clipboard_enabled || state.echo == EchoMode::Password || !state.edit.has_selection() {
                return;
            }
            state.edit.selected_text()
        };
        Clipboard::set_text(&selected);
    }

    pub fn paste(&self) {
        {
            let state = self.state.borrow();
            if !state.clipboard_enabled || state.read_only {
                return;
            }
        }
        let weak = self.this.borrow().clone();
        Clipboard::text(move |text| {
            let Some(field) = weak.upgrade() else { return };
            field.insert_pasted(text, false);
        });
    }

    // One line: line breaks become spaces.
    fn insert_pasted(&self, mut text: String, at_cursor: bool) {
        if text.is_empty() {
            return;
        }
        // In one buffer of its final size: what is pasted into a password
        // field is a password.
        let mut line = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '\n' => line.push(' '),
                '\r' => {}
                c => line.push(c),
            }
        }
        danphe_base::secret::wipe_string(&mut text);
        {
            let mut state = self.state.borrow_mut();
            if at_cursor {
                let cursor = state.edit.cursor();
                state.edit.set_cursor(cursor, false);
            }
            let maximum = state.maximum_length;
            state.edit.insert(&line, false, maximum);
        }
        danphe_base::secret::wipe_string(&mut line);
        self.edited();
    }

    pub fn undo(&self) {
        {
            let mut state = self.state.borrow_mut();
            // Earlier passwords stay out of reach of undo.
            if state.read_only || state.echo == EchoMode::Password || !state.edit.can_undo() {
                return;
            }
            state.edit.undo();
        }
        self.edited();
    }

    pub fn redo(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.read_only || state.echo == EchoMode::Password || !state.edit.can_redo() {
                return;
            }
            state.edit.redo();
        }
        self.edited();
    }

    fn content_width(&self) -> f64 {
        let state = self.state.borrow();
        (self.core.geometry().width - state.left() - state.right()).max(0.0)
    }

    fn layout_mode(&self) -> (f64, bool) {
        let mode = self.core.text_layout_mode();
        (mode.scale, mode.hinted)
    }

    // The single line box of the text, at a scale.
    fn line_box(&self, state: &mut State, scale: f64, hinted: bool) -> lines::TextLineBox {
        let context = TextContext::current();
        let typeface = context.typeface(state.weight, &state.family);
        let pixel_size = state.pixel_size();
        let boxes = lines::text_line_boxes(state.paragraph.as_mut(), typeface.as_ref(), pixel_size, scale, hinted);
        boxes.first().copied().unwrap_or_default()
    }

    /// Where the text's baseline lies from the field's top, at its height.
    pub fn baseline(&self) -> f64 {
        let enabled = self.core.is_enabled();
        let (scale, hinted) = self.layout_mode();
        let mut state = self.state.borrow_mut();
        state.layout(enabled);
        let line = self.line_box(&mut state, scale, hinted);
        (self.core.geometry().height - line.height) / 2.0 + line.ascent
    }

    // After the user's edit; false when it was refused and undone.
    fn edited(&self) -> bool {
        let changed = {
            let state = self.state.borrow();
            state.edit.revision() != state.saved_revision
        };
        let validator = self.validator.borrow().clone();
        if let (true, Some(validator)) = (changed, validator) {
            let accepted = {
                let state = self.state.borrow();
                validator(state.edit.text())
            };
            if !accepted {
                {
                    let mut state = self.state.borrow_mut();
                    if let Some(saved) = state.saved_edit.clone() {
                        state.edit = saved;
                    }
                }
                self.moved();
                return false;
            }
        }
        self.moved();
        // A key that deletes nothing, or the input method's composing alone.
        if !changed {
            return true;
        }
        Self::call(&self.own_text_changed);
        Self::call(&self.on_text_changed);
        Self::call(&self.on_text_edited);
        true
    }

    fn moved(&self) {
        {
            let mut state = self.state.borrow_mut();
            state.saved_revision = state.edit.revision();
            if self.validator.borrow().is_some() {
                state.saved_edit = Some(state.edit.clone());
            }
            state.dirty = true;
            state.caret_visible = true;
            if let Some(timer) = state.blink_timer.take() {
                if let Some(event_loop) = EventLoop::current() {
                    event_loop.stop_timer(timer);
                }
            }
        }
        if self.core.has_focus() {
            self.start_blinking();
        }
        self.core.request_paint();
        self.core.update_text_input();
    }

    fn start_blinking(&self) {
        let Some(event_loop) = EventLoop::current() else { return };
        let flash = self.state.borrow().cursor_flash_time;
        let interval = Duration::from_micros((i64::from(flash) * 1000 / 2 * 95 / 100) as u64);
        let weak = self.this.borrow().clone();
        let timer = event_loop.start_timer(interval, true, move || {
            let Some(field) = weak.upgrade() else { return };
            field.blink();
        });
        if let Some(old) = self.state.borrow_mut().blink_timer.replace(timer) {
            event_loop.stop_timer(old);
        }
    }

    fn blink(&self) {
        // Without the keyboard no caret is drawn; the next paint with it
        // starts blinking again.
        let keyboard = self.core.window().is_some_and(|window| window.has_keyboard_focus());
        let mut state = self.state.borrow_mut();
        if !keyboard {
            if let (Some(timer), Some(event_loop)) = (state.blink_timer.take(), EventLoop::current()) {
                event_loop.stop_timer(timer);
            }
            state.caret_visible = true;
            return;
        }
        state.caret_visible = !state.caret_visible;
        drop(state);
        self.core.request_paint();
    }

    fn pointer_x(&self, event: &PointerEvent) -> f64 {
        let width = self.content_width();
        let state = self.state.borrow();
        event.position.x - state.left() - state.align_x(width) + state.scroll_x
    }
}

impl Drop for TextField {
    fn drop(&mut self) {
        self.alive.set(false);
        if let Some(menu) = self.menu.borrow_mut().take() {
            menu.close();
        }
        if let Some(timer) = self.state.borrow_mut().blink_timer.take() {
            if let Some(event_loop) = EventLoop::current() {
                event_loop.stop_timer(timer);
            }
        }
    }
}

impl View for TextField {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let mut state = self.state.borrow_mut();
        let mut width = MINIMUM_WIDTH;
        if !state.placeholder.is_empty() {
            let margins = state.left() + state.right();
            let placeholder = state.placeholder_layout();
            placeholder.layout(UNBOUNDED_WIDTH);
            width = width.max(f64::from(placeholder.max_intrinsic_width()) + margins);
        }
        SizeF::new(width, HEIGHT)
    }

    fn visual_rect(&self) -> RectF {
        self.core.local_rect().adjusted(-FOCUS_RING, -FOCUS_RING, FOCUS_RING, FOCUS_RING)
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

    fn paint(&self, painter: &mut Painter) {
        let theme = Theme::current();
        let provider = ColorProvider::current();
        let scale = painter.scale();
        let bounds = self.core.local_rect();
        let focused = self.core.has_focus();
        let enabled = self.core.is_enabled();
        let window = self.core.window();
        let hinted = self.core.text_layout_mode().hinted;
        let keyboard = window.as_ref().is_some_and(|window| window.has_keyboard_focus());

        let mut state = self.state.borrow_mut();
        // The background, its focus ring concentric through the inset.
        if state.frame_visible {
            painter.draw_rounded_rect(
                bounds,
                RoundedShape::new(theme.small_radius, 0.0, theme_corners()),
                theme.alternate_background,
                1.0,
                if focused { theme.highlight } else { theme.alternate_background },
            );
        }
        if focused && state.frame_visible {
            painter.draw_rounded_rect(
                bounds.adjusted(-FOCUS_RING, -FOCUS_RING, FOCUS_RING, FOCUS_RING),
                RoundedShape::new(theme.small_radius, -FOCUS_RING, theme_corners()),
                Color::TRANSPARENT,
                2.0,
                provider.get(ColorId::TEXT_FIELD_FOCUS_RING),
            );
        }

        let content = bounds.adjusted(state.left(), 0.0, -state.right(), 0.0);
        state.layout(enabled);
        let width = content.width;

        // Keep the caret in sight, and no empty space past the end of the
        // text.
        let caret_pixels =
            if state.caret_width > 0.0 { (state.caret_width * scale).round().max(1.0) } else { scale.round().max(1.0) };
        let caret_width = caret_pixels / scale;
        let caret_offset = state.caret_display_offset();
        let caret = state.caret_x(caret_offset);
        let text_width = state.paragraph.as_ref().map_or(0.0, |paragraph| f64::from(paragraph.max_intrinsic_width()));
        if caret - state.scroll_x > width - caret_width {
            state.scroll_x = caret - width + caret_width;
        }
        if caret - state.scroll_x < 0.0 {
            state.scroll_x = caret;
        }
        state.scroll_x = state.scroll_x.min(text_width + caret_width - width).max(0.0);

        // One line box, centred in the field, unsnapped.
        let line = self.line_box(&mut state, scale, hinted);
        let origin_x = content.x + state.align_x(width) - state.scroll_x;
        let line_top = (bounds.height - line.height) / 2.0;
        let offset = painter.offset();
        let device = |x: f64, y: f64| (((offset.x + x) * scale).round() as f32, ((offset.y + y) * scale).round() as f32);
        let canvas = painter.canvas();

        painter.save();
        painter.clip(content);
        // The selection, the glyphs and the caret draw on the canvas itself;
        // a faded field fades them through a layer.
        let faded = painter.opacity() < 1.0;
        if faded {
            let area = painter.device_rect(content);
            let rect = SkRect::from_xywh(area.x as f32, area.y as f32, area.width as f32, area.height as f32);
            canvas.save_layer_alpha_f(rect, painter.opacity() as f32);
        }
        // A selection shows with or without the focus.
        if state.preedit.is_empty() && state.edit.has_selection() {
            let selection_color = match state.selection_color {
                Some(recipe) => provider.make(recipe),
                None => theme.highlight,
            };
            let mut paint = Paint::default();
            paint.set_color(sk(selection_color));
            let start = utf16_index(&state.display, state.to_display(state.edit.selection_start()));
            let end = utf16_index(&state.display, state.to_display(state.edit.selection_end()));
            if let Some(paragraph) = state.paragraph.as_ref() {
                for text_box in paragraph.get_rects_for_range(start..end, RectHeightStyle::Max, RectWidthStyle::Tight) {
                    let (left, top) = device(origin_x + f64::from(text_box.rect.left), line_top);
                    let (right, bottom) = device(origin_x + f64::from(text_box.rect.right), line_top + line.height);
                    canvas.draw_rect(SkRect::from_ltrb(left, top, right, bottom), &paint);
                }
            }
        }

        // The paragraphs draw in logical pixels from the field's origin;
        // their first baseline goes on the line box's.
        canvas.save();
        canvas.translate(((offset.x * scale) as f32, (offset.y * scale) as f32));
        canvas.scale((scale as f32, scale as f32));
        if state.display.is_empty() && !state.placeholder.is_empty() {
            let placeholder_color = sk(match state.placeholder_color {
                Some(recipe) => provider.make(recipe),
                None => provider.get(ColorId::TEXT_FIELD_PLACEHOLDER),
            });
            let placeholder = state.placeholder_layout();
            placeholder.layout(width as f32);
            let baseline = f64::from(placeholder.alphabetic_baseline());
            lines::paint_paragraph(
                canvas,
                placeholder,
                content.x,
                line_top + line.ascent - baseline,
                &|_| placeholder_color,
                None,
            );
        }
        {
            let state = &mut *state;
            let normal = state.paragraph_color(enabled, &theme, &provider);
            let selected = match state.selected_text_color {
                Some(recipe) => sk(provider.make(recipe)),
                None => sk(theme.highlighted_text),
            };
            let selection = if state.preedit.is_empty() && state.edit.has_selection() {
                Some((state.to_display(state.edit.selection_start()), state.to_display(state.edit.selection_end())))
            } else {
                None
            };
            if let Some(paragraph) = state.paragraph.as_mut() {
                let baseline = f64::from(paragraph.alphabetic_baseline());
                let color = |at: usize| match selection {
                    Some((start, end)) if at >= start && at < end => selected,
                    _ => normal,
                };
                lines::paint_paragraph(
                    canvas,
                    paragraph,
                    origin_x,
                    line_top + line.ascent - baseline,
                    &color,
                    state.decorations.as_ref(),
                );
            }
        }
        canvas.restore();

        if focused && window.is_some() && keyboard && state.blink_timer.is_none() {
            drop(state);
            self.start_blinking();
            state = self.state.borrow_mut();
        }
        if focused && window.is_some() && keyboard && state.caret_visible {
            let caret_color = match state.text_color {
                Some(recipe) => provider.make(recipe),
                None => theme.text,
            };
            let mut paint = Paint::default();
            paint.set_color(sk(caret_color));
            let (left, top) = device(origin_x + caret, line_top);
            let (_, bottom) = device(origin_x + caret, line_top + line.height);
            canvas.draw_rect(SkRect::from_xywh(left, top, caret_pixels as f32, bottom - top), &paint);
        }
        if faded {
            canvas.restore();
        }
        drop(state);
        painter.restore();
    }

    fn enabled_changed(&self) {
        // Disabled: half opaque, its text in the disabled colour.
        let fades = self.state.borrow().fades_when_disabled;
        self.core.set_opacity(if self.core.is_enabled() || !fades { 1.0 } else { 0.5 });
    }

    fn pointer_press(&self, event: &PointerEvent) {
        if event.button == MouseButton::Right {
            if self.state.borrow().context_menu_enabled {
                self.show_context_menu(event.position);
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        // Text inside the padding, as in paint.
        let x = self.pointer_x(event);
        {
            let mut state = self.state.borrow_mut();
            if !state.preedit.is_empty() {
                danphe_base::secret::wipe_string(&mut state.preedit);
                state.dirty = true;
            }
            // Against the text as last laid out, as painted.
            let display_offset = state.display_offset_at(x);
            let offset = state.from_display(display_offset);
            if !state.select_by_mouse {
                state.edit.set_cursor(offset, false);
            } else {
                state.selecting = true;
                // An obscured text is one word.
                state.granularity = event.click_count.clamp(1, 3);
                if state.echo == EchoMode::Password && state.granularity == 2 {
                    state.granularity = 3;
                }
                if state.granularity == 3 {
                    state.edit.select_all();
                } else if state.granularity == 2 {
                    let word = state.edit.word_at(offset);
                    state.anchor_word = word;
                    state.edit.select(word.0, word.1);
                } else {
                    state.edit.set_cursor(offset, event.modifiers & SHIFT != 0);
                }
            }
        }
        self.moved();
    }

    fn pointer_move(&self, event: &PointerEvent) {
        {
            let state = self.state.borrow();
            if !state.selecting || state.granularity == 3 {
                return;
            }
        }
        let x = self.pointer_x(event);
        {
            let mut state = self.state.borrow_mut();
            let display_offset = state.display_offset_at(x);
            let offset = state.from_display(display_offset);
            if state.granularity == 2 {
                let word = state.edit.word_at(offset);
                let anchor = state.anchor_word;
                if offset < anchor.0 {
                    state.edit.select(anchor.1, word.0);
                } else {
                    state.edit.select(anchor.0, word.1);
                }
            } else {
                state.edit.set_cursor(offset, true);
            }
        }
        self.moved();
    }

    fn pointer_release(&self, event: &PointerEvent) {
        let (selected, clipboard, password, read_only) = {
            let mut state = self.state.borrow_mut();
            let selected = state.selecting;
            state.selecting = false;
            (selected, state.clipboard_enabled, state.echo == EchoMode::Password, state.read_only)
        };
        if !clipboard {
            return;
        }
        // A mouse selection goes to the primary selection, and a middle
        // click pastes it at the cursor.
        if event.button == MouseButton::Left && selected {
            let text = {
                let state = self.state.borrow();
                (!password && state.edit.has_selection()).then(|| state.edit.selected_text())
            };
            if let Some(text) = text {
                Clipboard::set_text_in(&text, ClipboardMode::Selection);
            }
        } else if event.button == MouseButton::Middle && !read_only {
            let weak = self.this.borrow().clone();
            Clipboard::text_in(ClipboardMode::Selection, move |text| {
                let Some(field) = weak.upgrade() else { return };
                field.insert_pasted(text, true);
            });
        }
    }

    fn focus_in(&self, _reason: FocusReason) {
        self.moved();
        self.focus_changed(true);
    }

    fn focus_out(&self) {
        Self::call(&self.on_editing_finished);
        {
            let mut state = self.state.borrow_mut();
            if let (Some(timer), Some(event_loop)) = (state.blink_timer.take(), EventLoop::current()) {
                event_loop.stop_timer(timer);
            }
            let cursor = state.edit.cursor();
            state.edit.set_cursor(cursor, false);
            danphe_base::secret::wipe_string(&mut state.preedit);
            state.dirty = true;
        }
        self.core.request_paint();
        self.focus_changed(false);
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
                _ => {}
            }
        }

        // Word moves and deletes take a password whole.
        let obscured = self.state.borrow().echo == EchoMode::Password;
        let move_to = |position: usize| {
            self.state.borrow_mut().edit.set_cursor(position, shift);
            self.moved();
            true
        };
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
                    return move_to(start);
                }
                if control && obscured {
                    return move_to(0);
                }
                return move_to(if control { previous_word } else { previous });
            }
            keys::RIGHT => {
                let (has_selection, end, length, next_word, next) = {
                    let state = self.state.borrow();
                    let edit = &state.edit;
                    (
                        edit.has_selection(),
                        edit.selection_end(),
                        edit.text().len(),
                        edit.next_word_end(edit.cursor()),
                        edit.next_grapheme(edit.cursor()),
                    )
                };
                if !shift && has_selection && !control {
                    return move_to(end);
                }
                if control && obscured {
                    return move_to(length);
                }
                return move_to(if control { next_word } else { next });
            }
            keys::HOME => return move_to(0),
            keys::END => {
                let length = self.state.borrow().edit.text().len();
                return move_to(length);
            }
            keys::BACKSPACE => {
                {
                    let mut state = self.state.borrow_mut();
                    if state.read_only {
                        return true;
                    }
                    if control && obscured && !state.edit.has_selection() {
                        let cursor = state.edit.cursor();
                        state.edit.erase(0, cursor);
                    } else {
                        state.edit.delete_backward(control);
                    }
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
                    if control && obscured && !state.edit.has_selection() {
                        let (cursor, length) = (state.edit.cursor(), state.edit.text().len());
                        state.edit.erase(cursor, length);
                    } else {
                        state.edit.delete_forward(control);
                    }
                }
                self.edited();
                return true;
            }
            keys::RETURN | keys::KEYPAD_ENTER => {
                Self::call(&self.on_accepted);
                // A dialog may close, and let the field go, on Return.
                if !self.alive.get() || self.core.window().is_none() {
                    return true;
                }
                Self::call(&self.on_editing_finished);
                return true;
            }
            _ => {}
        }

        if !event.text.is_empty() && !command {
            let read_only = self.state.borrow().read_only;
            if !read_only {
                {
                    let mut state = self.state.borrow_mut();
                    let maximum = state.maximum_length;
                    state.edit.insert(&event.text, true, maximum);
                }
                self.edited();
            }
            return true;
        }
        false
    }

    fn accepts_text_input(&self) -> bool {
        let state = self.state.borrow();
        !state.read_only && state.echo == EchoMode::Normal && self.core.is_enabled()
    }

    fn text_input_state(&self) -> TextInputState {
        let enabled = self.core.is_enabled();
        let (scale, hinted) = self.layout_mode();
        let width = self.content_width();
        let mut state = self.state.borrow_mut();
        let text = state.edit.text();
        // A window of the text around the cursor, cut on character
        // boundaries.
        let selection_start = state.edit.selection_start();
        let mut start = selection_start.saturating_sub(SURROUNDING_LIMIT / 2);
        while start > 0 && !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = text.len().min(start + SURROUNDING_LIMIT);
        while end < text.len() && !text.is_char_boundary(end) {
            end -= 1;
        }
        let surrounding_text = text[start..end].to_owned();
        let cursor = state.edit.cursor() - start;
        let anchor = state.edit.anchor() - start;

        let padding = state.left();
        // The state follows an edit before it is painted; lay the new text
        // out first.
        state.layout(enabled);
        let caret_offset = state.caret_display_offset();
        let x = padding + state.align_x(width) + state.caret_x(caret_offset) - state.scroll_x;
        let height = self.line_box(&mut state, scale, hinted).height;
        let top_left = self.core.map_to_window(PointF::new(x, (self.core.geometry().height - height) / 2.0));
        TextInputState {
            surrounding_text,
            cursor,
            anchor,
            cursor_rectangle: RectF::new(top_left.x, top_left.y, 1.0, height),
            purpose: state.purpose,
            hints: state.hints,
        }
    }

    fn text_input(&self, event: &TextInputEvent) {
        {
            let mut state = self.state.borrow_mut();
            danphe_base::secret::wipe_string(&mut state.preedit);
            if event.delete_before > 0 || event.delete_after > 0 {
                let cursor = state.edit.cursor();
                let start = cursor.saturating_sub(event.delete_before as usize);
                state.edit.erase(start, cursor + event.delete_after as usize);
            }
            if !event.commit.is_empty() {
                let maximum = state.maximum_length;
                state.edit.insert(&event.commit, true, maximum);
            }
            state.preedit = event.preedit.clone();
            state.preedit_cursor = event.preedit_cursor_begin;
        }
        self.edited();
    }
}

impl State {
    fn paragraph_color(&self, enabled: bool, theme: &Theme, provider: &ColorProvider) -> SkColor {
        sk(match self.text_color {
            Some(recipe) => provider.make(recipe),
            None if enabled => theme.text,
            None => theme.disabled_text,
        })
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::NO_MODIFIER;
    use crate::geometry::PointF;
    use crate::test_input::TestInput;
    use crate::view::ViewRc;
    use crate::window::Window;

    fn focused(text: &str, echo: EchoMode) -> (Window, Rc<TextField>) {
        let window = Window::new();
        let field = TextField::new(text);
        field.set_echo_mode(echo);
        window.set_content_view(field.as_view());
        window.resize(SizeF::new(300.0, HEIGHT));
        field.core().set_focus(FocusReason::Other);
        TestInput::configure(&window, 0, 0, TestInput::active_states());
        TestInput::set_keyboard_focus(&window, true);
        (window, field)
    }

    #[test]
    fn a_password_hides_its_words() {
        let (window, field) = focused("", EchoMode::Password);
        TestInput::type_text(&window, "two words");
        assert!(!field.accepts_text_input());
        // Control+Left goes to the start, not to the last word.
        TestInput::type_key(&window, keys::LEFT, CONTROL, "");
        assert_eq!(field.cursor_position(), 0);
        TestInput::type_key(&window, keys::RIGHT, CONTROL, "");
        assert_eq!(field.cursor_position(), 9);
        TestInput::type_key(&window, keys::LEFT, NO_MODIFIER, "");
        // Control+Backspace takes everything before the cursor.
        TestInput::type_key(&window, keys::BACKSPACE, CONTROL, "");
        assert_eq!(field.text(), "s");
        // Undo brings nothing back.
        TestInput::type_key(&window, keys::letter('z'), CONTROL, "");
        assert_eq!(field.text(), "s");
        let (window, field) = focused("", EchoMode::Normal);
        TestInput::type_text(&window, "two words");
        TestInput::type_key(&window, keys::LEFT, CONTROL, "");
        assert_eq!(field.cursor_position(), 4);
        TestInput::type_key(&window, keys::BACKSPACE, CONTROL, "");
        assert_eq!(field.text(), "words");
        TestInput::type_key(&window, keys::letter('z'), CONTROL, "");
        assert_eq!(field.text(), "two words");
    }

    #[test]
    fn the_input_method_composes_in_a_shown_field() {
        let (window, field) = focused("ab", EchoMode::Normal);
        assert!(field.accepts_text_input());
        let state = field.text_input_state();
        assert_eq!((state.surrounding_text.as_str(), state.cursor, state.anchor), ("ab", 2, 2));
        let event = TextInputEvent { commit: "é".into(), preedit: "ka".into(), preedit_cursor_begin: 2, ..TextInputEvent::default() };
        TestInput::input_method(&window, event);
        assert_eq!(field.text(), "abé");
        assert_eq!(field.preedit(), "ka");
        let event = TextInputEvent { delete_before: 2, commit: "かa".into(), ..TextInputEvent::default() };
        TestInput::input_method(&window, event);
        assert_eq!(field.text(), "abかa");
        assert_eq!(field.preedit(), "");
        // A password field takes no input method.
        let (window, field) = focused("ab", EchoMode::Password);
        TestInput::input_method(&window, TextInputEvent { commit: "x".into(), ..TextInputEvent::default() });
        assert_eq!(field.text(), "ab");
    }

    #[test]
    fn return_accepts_and_limits_hold() {
        let (window, field) = focused("", EchoMode::Normal);
        let accepted = Rc::new(Cell::new(0));
        let count = accepted.clone();
        field.set_on_accepted(move || count.set(count.get() + 1));
        field.set_maximum_length(3);
        TestInput::type_text(&window, "abcd");
        assert_eq!(field.text(), "abc");
        TestInput::type_key(&window, keys::RETURN, NO_MODIFIER, "");
        TestInput::type_key(&window, keys::KEYPAD_ENTER, NO_MODIFIER, "");
        assert_eq!(accepted.get(), 2);
        field.set_maximum_length(0);
        field.set_validator(Some(Rc::new(|text: &str| text.chars().all(|c| c.is_ascii_alphabetic()))));
        TestInput::type_text(&window, "d1e");
        assert_eq!(field.text(), "abcde");
    }

    fn menu_rows(menu: &Menu) -> Vec<(String, bool, bool)> {
        (0..menu.len()).map(|i| (menu.item_text(i), menu.is_item_enabled(i), menu.is_item_visible(i))).collect()
    }

    fn rows(rows: &[(&str, bool, bool)]) -> Vec<(String, bool, bool)> {
        rows.iter().map(|(text, enabled, visible)| (text.to_string(), *enabled, *visible)).collect()
    }

    #[test]
    fn the_text_menu_keeps_a_password_off_the_clipboard() {
        let _loop = EventLoop::new().unwrap();
        let (window, field) = focused("secret", EchoMode::Password);
        field.select_all();
        TestInput::press(&window, PointF::new(30.0, 17.0), MouseButton::Right);
        let menu = field.context_menu().expect("a text menu");
        assert!(menu.is_open());
        assert_eq!(
            menu_rows(&menu),
            rows(&[
                ("Undo", false, true),
                ("Redo", false, true),
                ("", true, true),
                ("Cut", false, true),
                ("Copy", false, true),
                ("Paste", true, true),
                ("Delete", true, true),
                ("", true, true),
                ("Select All", true, true),
            ])
        );
        // Delete takes the selection; nothing reached the clipboard.
        menu.activate(6);
        assert!(!menu.is_open());
        assert!(field.is_empty());
        let copied = std::rc::Rc::new(RefCell::new(None));
        let into = copied.clone();
        Clipboard::text(move |text| *into.borrow_mut() = Some(text));
        assert_eq!(*copied.borrow(), None);
    }

    #[test]
    fn the_text_menu_follows_the_field() {
        let _loop = EventLoop::new().unwrap();
        let (window, field) = focused("two words", EchoMode::Normal);
        TestInput::type_text(&window, "!");
        field.select(0, 3);
        TestInput::press(&window, PointF::new(30.0, 17.0), MouseButton::Right);
        let menu = field.context_menu().unwrap();
        assert_eq!(
            menu_rows(&menu),
            rows(&[
                ("Undo", true, true),
                ("Redo", false, true),
                ("", true, true),
                ("Cut", true, true),
                ("Copy", true, true),
                ("Paste", true, true),
                ("Delete", true, true),
                ("", true, true),
                ("Select All", true, true),
            ])
        );
        menu.activate(4);
        let copied = std::rc::Rc::new(RefCell::new(String::new()));
        let into = copied.clone();
        Clipboard::text(move |text| *into.borrow_mut() = text);
        assert_eq!(*copied.borrow(), "two");
        // Read-only: the editing rows hide, Copy and Select All stay.
        field.set_read_only(true);
        TestInput::press(&window, PointF::new(30.0, 17.0), MouseButton::Right);
        let menu = field.context_menu().unwrap();
        let shown: Vec<String> = menu_rows(&menu).into_iter().filter(|row| row.2).map(|row| row.0).collect();
        assert_eq!(shown, ["Copy", "", "Select All"]);
        // Keys go to the open menu: Escape closes it, not the window's.
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        assert!(!menu.is_open());
    }

    #[test]
    fn the_pointer_takes_the_text_look_over_the_field() {
        let _loop = EventLoop::new().unwrap();
        let (window, field) = focused("two words", EchoMode::Normal);
        TestInput::enter_pointer(&window, PointF::new(30.0, 17.0));
        assert_eq!(TestInput::cursor_shape(&window), Some(CursorShape::Text));
        // The field's own menu leaves the window's look as it was.
        TestInput::press(&window, PointF::new(30.0, 17.0), MouseButton::Right);
        let menu = field.context_menu().unwrap();
        assert!(menu.is_open());
        assert_eq!(TestInput::cursor_shape(&window), Some(CursorShape::Text));
        TestInput::type_key(&window, keys::ESCAPE, NO_MODIFIER, "");
        TestInput::release(&window, PointF::new(30.0, 17.0), MouseButton::Right);
        // Disabled, the field has no look: the views around it give theirs.
        field.core().set_enabled(false);
        TestInput::move_pointer(&window, PointF::new(31.0, 17.0));
        assert_eq!(TestInput::cursor_shape(&window), Some(CursorShape::Default));
        // Coming in again asks once more.
        TestInput::leave_pointer(&window);
        TestInput::enter_pointer(&window, PointF::new(400.0, 400.0));
        assert_eq!(TestInput::cursor_shape(&window), Some(CursorShape::Default));
    }

    #[test]
    fn disabled_it_fades_and_lets_go_of_the_focus() {
        let (window, field) = focused("x", EchoMode::Normal);
        field.core().set_enabled(false);
        assert_eq!(field.core().opacity(), 0.5);
        assert!(window.focus_view().is_none());
        TestInput::type_text(&window, "y");
        assert_eq!(field.text(), "x");
    }
}
