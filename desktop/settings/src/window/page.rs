// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

//! A page of the window: a vertical scroll view whose content runs up under
//! the floating window header, with the page margins and the rhythm between
//! sections. The title is drawn by the window header.

use std::rc::Rc;

use danphe_base::i18n::tr;
use danphe_ui::event::ScrollEvent;
use danphe_ui::painter::Painter;
use danphe_ui::scroll_bar;
use danphe_ui::{CellLayout, Margins, RectF, ScrollView, SizeF, Theme, View, ViewCore, new_view};

use super::settings_window::SettingsWindow;
use crate::metrics;
use crate::widgets::sections::Footnote;

/// The scroll view's content: the page's column inside its margins, as tall
/// as the column's implicit height and the margins.
struct PageContent {
    core: ViewCore,
    column: Rc<CellLayout>,
    margins: Margins,
}

impl PageContent {
    fn new() -> Rc<PageContent> {
        let column = CellLayout::column();
        column.set_spacing(metrics::SECTION_SPACING);
        let margins = Margins::new(
            metrics::PAGE_MARGIN,
            SettingsWindow::HEADER_HEIGHT + metrics::PAGE_TOP_MARGIN,
            metrics::PAGE_MARGIN,
            metrics::PAGE_MARGIN,
        );
        let content = new_view(|core| PageContent { core, column: column.clone(), margins });
        content.core.add_child(column);
        content
    }
}

impl View for PageContent {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn size_hint(&self) -> SizeF {
        let size = self.column.size_hint();
        SizeF::new(size.width + self.margins.horizontal(), size.height + self.margins.vertical())
    }

    fn height_for_width(&self, width: f64) -> f64 {
        self.column.height_for_width((width - self.margins.horizontal()).max(0.0)) + self.margins.vertical()
    }

    // The column fills the page less the margins when the page does not
    // scroll; a scrolling page is as tall as the column wants.
    fn layout(&self) {
        let geometry = self.core.geometry();
        let width = (geometry.width - self.margins.horizontal()).max(0.0);
        let height = self.column.height_for_width(width).max(geometry.height - self.margins.vertical());
        self.column.core().set_geometry(RectF::new(self.margins.left, self.margins.top, width, height));
    }
}

pub struct Page {
    core: ViewCore,
    settings_window: SettingsWindow,
    title: String,
    scroll_view: Rc<ScrollView>,
    content: Rc<CellLayout>,
}

impl Page {
    pub fn new(window: SettingsWindow, title: &str) -> Rc<Page> {
        let scroll_view = ScrollView::new();
        let page_content = scroll_view.set_content(PageContent::new());
        let content = page_content.column.clone();
        // The bar runs from under the floating header.
        scroll_view.set_vertical_bar_padding(
            SettingsWindow::HEADER_HEIGHT + scroll_bar::ScrollBar::INSET,
            scroll_bar::ScrollBar::INSET,
        );
        scroll_view.set_bottom_corner_radius(Theme::with(|theme| theme.window_radius));
        let page = new_view(|core| Page {
            core,
            settings_window: window,
            title: title.to_owned(),
            scroll_view: scroll_view.clone(),
            content,
        });
        page.core.add_child(scroll_view);
        page
    }

    /// The page shown for an entry whose page is not ported yet.
    pub fn pending(window: SettingsWindow, title: &str) -> Rc<Page> {
        let page = Page::new(window, title);
        let note = Footnote::new(&tr("This page is not ported yet."));
        page.content().core().add_child(note.view());
        page
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn settings_window(&self) -> &SettingsWindow {
        &self.settings_window
    }

    /// The column the page's sections go into.
    pub fn content(&self) -> &Rc<CellLayout> {
        &self.content
    }

    /// The scroll view inside the page, for the header backdrop.
    pub fn scroll_view(&self) -> &Rc<ScrollView> {
        &self.scroll_view
    }

    /// A wheel or touchpad scroll that landed on the header over the page.
    pub fn scroll_from_header(&self, event: &ScrollEvent) -> bool {
        self.scroll_view.scroll(event)
    }
}

impl View for Page {
    fn core(&self) -> &ViewCore {
        &self.core
    }

    fn layout(&self) {
        self.scroll_view.core().set_geometry(self.core.local_rect());
    }

    // Opaque: only the sidebar shows the window's frosted backdrop.
    fn paint(&self, painter: &mut Painter) {
        painter.fill_rect(self.core.local_rect(), Theme::with(|theme| theme.background));
    }
}
