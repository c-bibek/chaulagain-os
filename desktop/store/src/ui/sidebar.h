// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <functional>
#include <string>
#include <vector>

#include "ui/view.h"

namespace danphe::ui {
class ScrollView;
class SearchField;
}

namespace store {

class SidebarList;

struct SidebarEntry
{
    std::string id;
    // Shown as it is: translated already.
    std::string title;
    std::string glyph;
    // Entries of another group are set apart.
    int group = 0;
};

// The window's left column, as Settings has it: a search field over the
// pages, Discover first, then the categories, then Installed.
class Sidebar : public danphe::ui::View
{
public:
    Sidebar();
    ~Sidebar() override;

    void setEntries(std::vector<SidebarEntry> entries);
    const std::vector<SidebarEntry>& entries() const { return m_entries; }
    // The entry shown; none while searching.
    void setCurrent(const std::string& id);
    // A count beside the entry, such as the updates beside Installed; 0
    // shows none.
    void setBadge(const std::string& id, int count);

    // Trimmed.
    std::string searchText() const;
    void setSearchText(const std::string& text);
    void focusSearch();
    // A press at this point of the window, outside the search field, takes
    // the focus off it.
    void releaseSearch(danphe::ui::PointF windowPosition);
    void setSearchPlaceholder(std::string text);

    std::function<void(const std::string& id)> onActivated;
    // The search text changed.
    std::function<void()> onSearchChanged;

    danphe::ui::SizeF sizeHint() const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;
    bool keyPress(const danphe::ui::KeyEvent& event) override;

private:
    std::vector<SidebarEntry> m_entries;
    danphe::ui::SearchField* m_search;
    danphe::ui::ScrollView* m_scroll;
    SidebarList* m_list;
};

} // namespace store
