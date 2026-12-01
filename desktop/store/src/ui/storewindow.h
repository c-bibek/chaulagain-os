// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <memory>
#include <string>
#include <vector>

#include "base/signal.h"

namespace danphe::ui {
class ConfirmDialog;
class HeaderButton;
class Label;
class Toast;
class Window;
}

namespace store {

class ScreenshotViewer;
class Sidebar;
class Store;
class StorePage;
class StoreRoot;

// A place in the window, as the history keeps it.
struct Location
{
    enum class Kind {
        Discover,
        // id: the category's.
        Category,
        Installed,
        // id: the query.
        Search,
        // id: the package.
        App,
    };
    Kind kind = Kind::Discover;
    std::string id;

    bool operator==(const Location&) const = default;
};

// The App Store's window, laid out as Settings is: the sidebar with its
// search field, the page beside it, and the header floating over both with
// Back and Forward and the page's title.
class StoreWindow
{
public:
    explicit StoreWindow(Store& store);
    ~StoreWindow();

    danphe::ui::Window& window() const { return *m_window; }

    void navigate(const Location& location);
    void goBack();
    void goForward();
    bool canGoBack() const;
    bool canGoForward() const;
    const Location& location() const;
    StorePage* currentPage() const { return m_page; }

private:
    void showHistoryEntry(int index);
    void showPage();
    void updateSidebar();
    void updateSidebarCurrent();
    void updateHeader();
    void updateBackground();
    void updateBadges();
    void searchChanged();
    void act(const std::string& package);
    void confirmRemove(const std::string& package);
    void openWebsite(const std::string& package);
    void showScreenshots(std::vector<std::string> files, int index);
    void closeScreenshots();
    bool isAvailable(const Location& location) const;

    Store& m_store;
    std::unique_ptr<danphe::ui::Window> m_window;
    StoreRoot* m_root;
    Sidebar* m_sidebar;
    danphe::ui::HeaderButton* m_back;
    danphe::ui::HeaderButton* m_forward;
    danphe::ui::Label* m_title;
    StorePage* m_page = nullptr;
    ScreenshotViewer* m_viewer = nullptr;
    std::vector<Location> m_history;
    int m_historyIndex = -1;
    std::vector<std::string> m_sidebarIds;
    std::unique_ptr<danphe::ui::Toast> m_toast;
    std::unique_ptr<danphe::ui::ConfirmDialog> m_confirm;
    danphe::base::Subscription m_catalogChanged;
    danphe::base::Subscription m_appChanged;
    danphe::base::Subscription m_notice;
    danphe::base::Subscription m_languageChanged;
};

} // namespace store
