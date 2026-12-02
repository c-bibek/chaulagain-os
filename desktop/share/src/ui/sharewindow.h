// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "shareservice.h"

#include "base/timer.h"
#include "ui/window.h"

#include <chrono>
#include <map>
#include <string>
#include <vector>

class Page;
class NearbyPage;
class Sidebar;

namespace danphe::ui {
class WindowHeader;
}

// Danphe Share's window: the pages in a sidebar, like Files.
class ShareWindow
{
public:
    explicit ShareWindow(share::ShareService& service);
    ~ShareWindow();

    danphe::ui::Window& window() { return m_window; }
    // nearby, received, sent or settings.
    void showPage(const std::string& page);
    const std::string& currentPage() const { return m_current; }
    // Files waiting for a device to be picked (danphe-share --send).
    void sendFiles(std::vector<std::string> paths);

private:
    void stateChanged();
    void updateStatus();

    share::ShareService& m_service;
    danphe::ui::Window m_window;
    Sidebar* m_sidebar = nullptr;
    danphe::ui::WindowHeader* m_header = nullptr;
    NearbyPage* m_nearby = nullptr;
    std::map<std::string, Page*> m_pages;
    std::string m_current;
    // "Everyone for 10 minutes" starts when the window opens.
    bool m_shownOnOpen = false;
    // When the ten minutes end, on this computer's steady clock.
    std::chrono::steady_clock::time_point m_visibleEnd{};
    danphe::base::Timer m_countdown;
};
