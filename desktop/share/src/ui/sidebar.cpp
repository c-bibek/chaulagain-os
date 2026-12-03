// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "sidebar.h"

#include "base/i18n.h"
#include "ui/painter.h"

#include <string>

using namespace danphe;
using danphe::i18n::tr;
using ui::ColorId;

// ---- SidebarItem ----

SidebarItem::SidebarItem(std::string page, std::string glyph, std::string text)
    : m_page(std::move(page))
    , m_icon(addChild<ui::Icon>(std::move(glyph), 17))
    , m_text(look::addLabel(this, std::move(text), 10))
    , m_count(look::addLabel(this, {}, 8, ColorId::HighlightedText, 600))
{
    m_icon->setColor(ColorId::Text);
    m_text->setVerticallyCentered(true);
    m_text->setElide(ui::Label::Elide::Right);
    m_count->setVerticallyCentered(true);
    m_count->setTextAlignment(ui::Label::TextAlignment::Center);
    m_count->setVisible(false);
}

void SidebarItem::setSelected(bool selected)
{
    if (selected == m_selected)
        return;
    m_selected = selected;
    m_icon->setColor(selected ? ColorId::HighlightedText : ColorId::Text);
    m_text->setColor(selected ? ColorId::HighlightedText : ColorId::Text);
    m_count->setColor(selected ? ColorId::Highlight : ColorId::HighlightedText);
    requestPaint();
}

void SidebarItem::setCount(int count)
{
    m_count->setText(count > 0 ? std::to_string(count) : std::string());
    m_count->setVisible(count > 0);
    requestLayout();
}

void SidebarItem::layout()
{
    m_icon->setGeometry({10, (localRect().height - 17) / 2, 17, 17});
    double right = localRect().width - 10;
    if (m_count->isVisible()) {
        const double w = std::max(20.0, m_count->sizeHint().width + 12);
        m_count->setGeometry({right - w, (localRect().height - 18) / 2, w, 18});
        right -= w + 6;
    }
    m_text->setGeometry({37, 0, right - 37, localRect().height});
}

void SidebarItem::paint(ui::Painter& painter)
{
    if (m_selected)
        painter.fillRoundedRect(localRect(), 8, look::accent());
    else if (m_pressed)
        painter.fillRoundedRect(localRect(), 8, look::color(ColorId::ItemPressed));
    else if (m_hovered)
        painter.fillRoundedRect(localRect(), 8, look::withAlpha(look::color(ColorId::ItemPressed), 0.6));
    if (m_count->isVisible()) {
        const ui::RectF pill = m_count->geometry();
        painter.fillRoundedRect(pill, pill.height / 2, m_selected ? look::color(ColorId::HighlightedText) : look::accent());
    }
}

// ---- StatusCard ----

StatusCard::StatusCard()
    : m_avatar(addChild<Avatar>(look::glyph("laptop"), 40))
    , m_name(look::addLabel(this, {}, 9.5, ColorId::Text, 600))
    , m_status(look::addLabel(this, {}, 8.5, ColorId::DisabledText))
{
    m_avatar->setOwn(true);
    m_name->setElide(ui::Label::Elide::Right);
    m_status->setWrap(true);
    m_status->setMaximumLineCount(2);
}

void StatusCard::setName(std::string name)
{
    m_name->setText(std::move(name));
}

void StatusCard::setStatus(std::string status, bool visible)
{
    m_status->setText(std::move(status));
    m_avatar->setOwn(visible);
}

void StatusCard::layout()
{
    m_avatar->setGeometry({6, (localRect().height - 40) / 2, 40, 40});
    const double x = 50;
    const double w = localRect().width - x - 8;
    const double statusHeight = m_status->heightForWidth(w);
    const double nameHeight = m_name->sizeHint().height;
    const double top = (localRect().height - nameHeight - statusHeight - 2) / 2;
    m_name->setGeometry({x, top, w, nameHeight});
    m_status->setGeometry({x, top + nameHeight + 2, w, statusHeight});
}

void StatusCard::paint(ui::Painter& painter)
{
    painter.fillRoundedRect(localRect(), 12, look::color(ColorId::SecondBackground));
    painter.strokeRoundedRect(localRect(), 12, look::color(ColorId::Separator), 1);
}

// ---- Sidebar ----

Sidebar::Sidebar()
    : m_card(nullptr)
{
    addSection(tr("Share"));
    addItem("nearby", look::glyph("nearby"), tr("Nearby"));
    addItem("qr", look::glyph("qr"), tr("QR Code"));
    addSection(tr("History"));
    addItem("received", look::glyph("received"), tr("Received"));
    addItem("sent", look::glyph("sent"), tr("Sent"));
    addSection(tr("Danphe Share"));
    addItem("settings", look::glyph("settings"), tr("Settings"));
    m_card = addChild<StatusCard>();
}

void Sidebar::addSection(std::string title)
{
    m_entries.push_back({look::addLabel(this, std::move(title), 9, ColorId::Text, 700), nullptr});
}

void Sidebar::addItem(std::string page, std::string glyph, std::string text)
{
    auto* item = addChild<SidebarItem>(page, std::move(glyph), std::move(text));
    item->onClicked = [this, page] {
        if (onPicked)
            onPicked(page);
    };
    m_entries.push_back({nullptr, item});
}

void Sidebar::setCurrent(const std::string& page)
{
    for (const Entry& entry : m_entries) {
        if (entry.item)
            entry.item->setSelected(entry.item->page() == page);
    }
}

void Sidebar::setCount(const std::string& page, int count)
{
    for (const Entry& entry : m_entries) {
        if (entry.item && entry.item->page() == page)
            entry.item->setCount(count);
    }
}

void Sidebar::setTopMargin(double margin)
{
    m_topMargin = margin;
    requestLayout();
}

void Sidebar::layout()
{
    double y = m_topMargin;
    for (const Entry& entry : m_entries) {
        if (entry.section) {
            y += 8;
            entry.section->setGeometry({18, y, localRect().width - 28, 18});
            y += 22;
        } else {
            entry.item->setGeometry({8, y, localRect().width - 16, 34});
            y += 36;
        }
    }
    m_card->setGeometry({8, localRect().height - 8 - 64, localRect().width - 16, 64});
}

void Sidebar::paint(ui::Painter& painter)
{
    painter.fillRect(localRect(), look::color(ColorId::Background));
    painter.drawVerticalLine(localRect().width - 1, 0, localRect().height, look::color(ColorId::Separator));
}
