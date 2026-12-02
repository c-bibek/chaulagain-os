// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "widgets.h"

#include <functional>
#include <string>
#include <vector>

// One page in the sidebar: a glyph, its name and a count when there is one.
class SidebarItem : public Pressable
{
public:
    SidebarItem(std::string page, std::string glyph, std::string text);

    const std::string& page() const { return m_page; }
    void setSelected(bool selected);
    // Nothing for 0.
    void setCount(int count);

    danphe::ui::SizeF sizeHint() const override { return {180, 34}; }

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    std::string m_page;
    danphe::ui::Icon* m_icon;
    danphe::ui::Label* m_text;
    danphe::ui::Label* m_count;
    bool m_selected = false;
};

// How this computer looks to phones right now, at the foot of the sidebar.
class StatusCard : public danphe::ui::View
{
public:
    StatusCard();

    void setName(std::string name);
    void setStatus(std::string status, bool visible);

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    Avatar* m_avatar;
    danphe::ui::Label* m_name;
    danphe::ui::Label* m_status;
};

// The window's left column: the pages in groups, and the status card.
class Sidebar : public danphe::ui::View
{
public:
    Sidebar();

    void setCurrent(const std::string& page);
    void setCount(const std::string& page, int count);
    StatusCard* statusCard() const { return m_card; }
    // The header's window buttons sit above the groups.
    void setTopMargin(double margin);

    std::function<void(const std::string& page)> onPicked;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    void addSection(std::string title);
    void addItem(std::string page, std::string glyph, std::string text);

    struct Entry
    {
        danphe::ui::Label* section = nullptr;
        SidebarItem* item = nullptr;
    };
    std::vector<Entry> m_entries;
    StatusCard* m_card;
    double m_topMargin = 46;
};
