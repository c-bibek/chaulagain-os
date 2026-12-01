// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "sidebar.h"

#include <algorithm>
#include <cmath>
#include <map>

#include "base/i18n.h"
#include "base/strings.h"
#include "colors.h"
#include "metrics.h"
#include "ui/color_provider.h"
#include "ui/icon.h"
#include "ui/keys.h"
#include "ui/label.h"
#include "ui/painter.h"
#include "ui/scroll_view.h"
#include "ui/search_field.h"
#include "ui/theme.h"
#include "ui/window.h"

using namespace danphe::ui;
using danphe::i18n::tr;

namespace store {

static bool windowActive(const View* view)
{
    const Window* window = view->window();
    return !window || window->isActive();
}

// The count beside an entry: white figures on an accent pill.
class SidebarBadge : public View
{
public:
    SidebarBadge()
    {
        m_label = addChild<Label>();
        m_label->setFontSize(metrics::points(7));
        m_label->setWeight(600);
        m_label->setTextAlignment(Label::TextAlignment::Center);
        m_label->setVerticallyCentered(true);
        m_label->setElide(Label::Elide::None);
    }

    void setCount(int count)
    {
        m_label->setText(std::to_string(count));
        setVisible(count > 0);
        requestLayout();
    }

    SizeF sizeHint() const override
    {
        const double height = 16;
        return {std::max(height, std::ceil(m_label->sizeHint().width) + 10), height};
    }

protected:
    void layout() override
    {
        m_label->setColor(color(StoreColor::BadgeText));
        m_label->setGeometry(localRect());
    }

    void paint(Painter& painter) override
    {
        painter.drawRoundedRect(localRect(), {geometry().height / 2, 0, Corners::Circular}, color(StoreColor::Badge));
    }

private:
    Label* m_label;
};

class SidebarItem : public View
{
public:
    explicit SidebarItem(const SidebarEntry& entry)
    {
        setName("sidebar:" + entry.id);
        m_glyph = addChild<Icon>(entry.glyph, metrics::sidebarGlyph);
        m_title = addChild<Label>(entry.title);
        m_title->setFontSize(metrics::points(metrics::sidebarItemPointSize));
        m_title->setVerticallyCentered(true);
        m_badge = addChild<SidebarBadge>();
        m_badge->setName("sidebar:" + entry.id + ":badge");
        m_badge->setVisible(false);
    }

    void setCurrent(bool current)
    {
        if (current == m_current)
            return;
        m_current = current;
        requestPaint();
    }

    void setBadge(int count) { m_badge->setCount(count); }

    bool acceptsPointer() const override { return true; }

    std::function<void()> onClicked;

protected:
    void layout() override
    {
        const Theme& theme = Theme::current();
        const double height = geometry().height;
        const double padding = (metrics::sidebarItemHeight - 24) / 2;
        const double glyph = metrics::sidebarGlyph;
        // The glyph sits where Settings' 24 px tile sits, centred in it.
        m_glyph->setGeometry({padding + (24 - glyph) / 2, std::round((height - glyph) / 2), glyph, glyph});
        m_glyph->setColor(windowActive(this) ? ColorRecipe(StoreColor::SidebarGlyph) : ColorRecipe(theme.disabledText));
        double right = geometry().width - padding;
        if (m_badge->isVisible()) {
            const SizeF badge = m_badge->sizeHint();
            right -= badge.width;
            m_badge->setGeometry({right, std::round((height - badge.height) / 2), badge.width, badge.height});
            right -= metrics::xs;
        }
        const double x = padding + 24 + metrics::s;
        m_title->setGeometry({x, 0, std::max(0.0, right - x), height});
        m_title->setColor(windowActive(this) ? theme.text : theme.disabledText);
    }

    void paint(Painter& painter) override
    {
        const Theme& theme = Theme::current();
        if (m_pressed || m_current) {
            painter.drawRoundedRect(localRect(), {theme.mediumRadius, 0, themeCorners()},
                                    m_pressed ? color(ColorId::ItemPressed) : color(StoreColor::SidebarItemCurrent));
        }
    }

    void pointerPress(const PointerEvent& event) override
    {
        if (event.button != MouseButton::Left)
            return;
        m_pressed = true;
        requestPaint();
    }

    void pointerRelease(const PointerEvent& event) override
    {
        if (!m_pressed)
            return;
        m_pressed = false;
        requestPaint();
        if (localRect().contains(event.position) && onClicked)
            onClicked();
    }

private:
    Icon* m_glyph;
    Label* m_title;
    SidebarBadge* m_badge;
    bool m_current = false;
    bool m_pressed = false;
};

// The entries by group, a gap between groups.
class SidebarList : public View
{
public:
    void setEntries(const std::vector<SidebarEntry>& entries)
    {
        while (!children().empty())
            takeChild(children().front().get());
        m_items.clear();
        m_groups.clear();
        for (const SidebarEntry& entry : entries) {
            SidebarItem* item = addChild<SidebarItem>(entry);
            const std::string id = entry.id;
            item->onClicked = [this, id] {
                if (onClicked)
                    onClicked(id);
            };
            m_items[id] = item;
            m_groups.push_back(entry.group);
        }
        setCurrent(m_current);
        for (const auto& [id, count] : m_badges)
            setBadge(id, count);
        requestLayout();
    }

    void setCurrent(const std::string& id)
    {
        m_current = id;
        for (const auto& [itemId, item] : m_items)
            item->setCurrent(itemId == id);
    }

    void setBadge(const std::string& id, int count)
    {
        m_badges[id] = count;
        const auto it = m_items.find(id);
        if (it != m_items.end()) {
            it->second->setBadge(count);
            it->second->requestLayout();
        }
    }

    SizeF sizeHint() const override { return {0, measure(nullptr)}; }
    double heightForWidth(double) const override { return measure(nullptr); }

    std::function<void(const std::string& id)> onClicked;

protected:
    void layout() override { measure(this); }

private:
    double measure(SidebarList* place) const
    {
        const double width = geometry().width - 2 * metrics::sidebarMargin;
        double y = metrics::sidebarMargin;
        for (size_t i = 0; i < children().size(); ++i) {
            if (i > 0)
                y += m_groups[i] != m_groups[i - 1] ? metrics::sidebarGroupSpacing : metrics::sidebarItemSpacing;
            if (place)
                children()[i]->setGeometry({metrics::sidebarMargin, y, width, metrics::sidebarItemHeight});
            y += metrics::sidebarItemHeight;
        }
        return y + metrics::sidebarMargin;
    }

    std::map<std::string, SidebarItem*> m_items;
    std::map<std::string, int> m_badges;
    std::vector<int> m_groups;
    std::string m_current;
};

Sidebar::Sidebar()
{
    m_search = addChild<SearchField>(tr("Search"));
    m_search->setName("sidebar:search");
    m_search->setFill(StoreColor::SidebarSearch);
    m_search->setIconMetrics(metrics::s, metrics::xs, metrics::xs);
    m_search->onTextChanged = [this] {
        if (onSearchChanged)
            onSearchChanged();
    };
    m_scroll = addChild<ScrollView>();
    m_scroll->setName("sidebar:list");
    m_list = m_scroll->setContent<SidebarList>();
    m_list->onClicked = [this](const std::string& id) {
        if (onActivated)
            onActivated(id);
    };
}

Sidebar::~Sidebar() = default;

SizeF Sidebar::sizeHint() const
{
    return {metrics::sidebarWidth, 0};
}

void Sidebar::setEntries(std::vector<SidebarEntry> entries)
{
    m_entries = std::move(entries);
    m_list->setEntries(m_entries);
}

void Sidebar::setCurrent(const std::string& id)
{
    m_list->setCurrent(id);
}

void Sidebar::setBadge(const std::string& id, int count)
{
    m_list->setBadge(id, count);
}

std::string Sidebar::searchText() const
{
    return std::string(danphe::base::strings::trimmed(m_search->text()));
}

void Sidebar::setSearchText(const std::string& text)
{
    if (m_search->text() != text)
        m_search->setText(text);
}

void Sidebar::focusSearch()
{
    m_search->setFocus(FocusReason::Keyboard);
    m_search->selectAll();
}

void Sidebar::releaseSearch(PointF windowPosition)
{
    if (m_search->hasFocus() && !m_search->localRect().contains(m_search->mapFromWindow(windowPosition)))
        m_search->window()->contentView()->setFocus();
}

void Sidebar::setSearchPlaceholder(std::string text)
{
    m_search->setPlaceholder(std::move(text));
}

bool Sidebar::keyPress(const KeyEvent& event)
{
    if (!m_search->hasFocus() || event.key != key::Escape)
        return false;
    if (!m_search->text().empty())
        m_search->setText({});
    else
        m_search->window()->contentView()->setFocus();
    return true;
}

void Sidebar::layout()
{
    const double width = geometry().width;
    const double height = geometry().height;
    const double searchTop = metrics::headerHeight + metrics::sidebarTopMargin;
    m_search->setGeometry({metrics::sidebarMargin, searchTop, width - 2 * metrics::sidebarMargin,
                           metrics::sidebarSearchHeight});
    const double listTop = searchTop + metrics::sidebarSearchHeight;
    m_scroll->setGeometry({0, listTop, width, std::max(0.0, height - listTop)});
}

void Sidebar::paint(Painter& painter)
{
    painter.fillRect(localRect(), color(StoreColor::SidebarBackground));
    // The header backdrop's hairline down the edge, half a pixel wide.
    const double scale = painter.scale();
    const double devicePixels = std::max(1.0, std::round(0.5 * scale));
    const double lineWidth = devicePixels / scale;
    const Color separator = color(ColorId::HeaderSeparator);
    painter.drawRoundedRect({geometry().width - lineWidth, 0, lineWidth, geometry().height}, {0},
                            separator.withAlpha(separator.a / 255.0 * 0.5 * scale / devicePixels));
}

} // namespace store
