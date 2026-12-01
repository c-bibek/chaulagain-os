// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <functional>
#include <map>
#include <string>
#include <vector>

#include "store.h"
#include "ui/scroll_view.h"

namespace danphe::ui {
class BusyIndicator;
class Button;
class ColumnLayout;
class Icon;
class Label;
class ProgressBar;
class RowLayout;
}

namespace store {

class AppIcon;
class AppTile;
class InfoCard;
class PillButton;
class ScreenshotStrip;
class TileGrid;

// What the pages ask the window to do.
struct PageActions
{
    std::function<void(const std::string& package)> showApp;
    // The main button: Get, Open or Update, or stop the work under way.
    std::function<void(const std::string& package)> act;
    std::function<void(const std::string& package)> remove;
    std::function<void(const std::string& package)> cancel;
    std::function<void(const std::string& package)> openWebsite;
    std::function<void()> retry;
    // Verified screenshot files, large, from the one at the index.
    std::function<void(std::vector<std::string> files, int index)> showScreenshots;
};

// A page of the window: a vertical scroll view whose content runs up under
// the floating header, inside the page margins; opaque, as only the sidebar
// shows the window's frosted backdrop. The header shows its title.
class StorePage : public danphe::ui::ScrollView
{
public:
    StorePage(Store& store, PageActions actions, std::string title);
    ~StorePage() override;

    const std::string& title() const { return m_title; }
    danphe::ui::ColumnLayout* content() const { return m_content; }

    // An app's state changed; an empty name for every app.
    virtual void appChanged(const std::string& package) = 0;

    // A wheel or touchpad scroll over the header above the page.
    bool scrollFromHeader(const danphe::ui::ScrollEvent& event) { return scroll(event); }

protected:
    void paint(danphe::ui::Painter& painter) override;

    Store& m_store;
    PageActions m_actions;

private:
    std::string m_title;
    danphe::ui::ColumnLayout* m_content;
};

// Apps as tiles: Discover, a category, Installed or search results. The
// tiles follow the apps the filter picks as they come and go.
class GridPage : public StorePage
{
public:
    using Filter = std::function<bool(const App& app)>;

    GridPage(Store& store, PageActions actions, std::string title, Filter filter, std::string emptyText);

    void appChanged(const std::string& package) override;

    // The ids of the apps shown, in order.
    std::vector<std::string> apps() const;

private:
    void rebuild();

    Filter m_filter;
    TileGrid* m_grid;
    danphe::ui::Label* m_empty;
    std::vector<AppTile*> m_tiles;
};

// One app: its icon, name, summary and developer, its buttons or the
// progress of the work under way, its description and the facts about it.
class AppPage : public StorePage
{
public:
    AppPage(Store& store, PageActions actions, std::string id);

    const std::string& id() const { return m_id; }
    void appChanged(const std::string& package) override;

private:
    void build(const App& app);
    void update();

    std::string m_id;
    AppIcon* m_icon;
    danphe::ui::Label* m_name;
    danphe::ui::Label* m_summary;
    danphe::ui::Label* m_developer;
    danphe::ui::RowLayout* m_buttons;
    PillButton* m_action;
    danphe::ui::Button* m_remove;
    danphe::ui::ColumnLayout* m_progressArea;
    danphe::ui::ProgressBar* m_progress;
    danphe::ui::Button* m_cancel;
    danphe::ui::Label* m_status;
    danphe::ui::Label* m_problem;
    danphe::ui::ColumnLayout* m_description;
    InfoCard* m_info;
    ScreenshotStrip* m_screenshots = nullptr;
};

// The page shown while there are no apps to show: the catalog is loading,
// missing or cannot be read, with a Try Again button.
class MessagePage : public StorePage
{
public:
    MessagePage(Store& store, PageActions actions, std::string title);

    void appChanged(const std::string&) override {}
    // Takes the catalog's state again.
    void update();

private:
    danphe::ui::Icon* m_glyph;
    danphe::ui::BusyIndicator* m_busy;
    danphe::ui::Label* m_heading;
    danphe::ui::Label* m_text;
    danphe::ui::Button* m_retry;
};

} // namespace store
