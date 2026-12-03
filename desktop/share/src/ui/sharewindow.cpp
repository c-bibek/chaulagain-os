// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "sharewindow.h"

#include "pages.h"
#include "qrpage.h"
#include "sidebar.h"

#include "base/i18n.h"
#include "ui/window_header.h"

#include <algorithm>

using namespace danphe;
using danphe::i18n::tr;

namespace {

// The sidebar on the left, the page on the right, and the window's buttons over the sidebar's top.
class Root : public ui::View
{
public:
    Sidebar* sidebar = nullptr;
    ui::WindowHeader* header = nullptr;
    std::vector<Page*> pages;

protected:
    void layout() override
    {
        sidebar->setGeometry({0, 0, look::kSidebarWidth, localRect().height});
        header->setGeometry({0, 0, localRect().width, look::kBarHeight});
        for (Page* page : pages)
            page->setGeometry({look::kSidebarWidth, 0, localRect().width - look::kSidebarWidth, localRect().height});
    }
};

} // namespace

ShareWindow::ShareWindow(share::ShareService& service)
    : m_service(service)
{
    auto root = std::make_unique<Root>();
    Root* r = root.get();
    m_sidebar = root->addChild<Sidebar>();
    m_nearby = root->addChild<NearbyPage>(service, &m_window);
    m_pages["nearby"] = m_nearby;
    m_pages["qr"] = root->addChild<QrPage>(service, &m_window);
    m_pages["received"] = root->addChild<HistoryPage>(service, "in");
    m_pages["sent"] = root->addChild<HistoryPage>(service, "out");
    m_pages["settings"] = root->addChild<SettingsPage>(service, &m_window);
    for (const auto& [name, page] : m_pages) {
        page->setVisible(false);
        r->pages.push_back(page);
    }
    // Drags the window from the top of the sidebar and of each page; the pages' own controls sit
    // above it.
    m_header = root->addChild<ui::WindowHeader>(look::kBarHeight);
    m_header->setContentUnderButtons(true);
    r->sidebar = m_sidebar;
    r->header = m_header;
    root->raiseChild(m_header);
    for (Page* page : r->pages)
        root->raiseChild(page);
    // Pages cover the header right of the sidebar, but its buttons stay over the sidebar.
    root->raiseChild(m_header);
    m_sidebar->setTopMargin(look::kBarHeight);
    m_sidebar->onPicked = [this](const std::string& page) { showPage(page); };
    m_nearby->onShowQrCode = [this] { showPage("qr"); };

    m_window.setTitle(tr("Danphe Share"));
    m_window.resize({900, 600});
    m_window.setMinimumSize({700, 480});
    m_window.setContentView(std::move(root));

    m_service.onChanged = [this] { stateChanged(); };
    m_countdown.setInterval(std::chrono::seconds(1));
    m_countdown.onTimeout = [this] { updateStatus(); };
    m_countdown.start();
    showPage("nearby");
    stateChanged();
}

ShareWindow::~ShareWindow()
{
    m_service.onChanged = nullptr;
    if (!m_current.empty())
        m_pages[m_current]->hidden();
    // The QR page belongs to the window: closing it ends the page.
    if (m_service.state().web.active)
        m_service.stopWebShare();
}

void ShareWindow::showPage(const std::string& page)
{
    if (!m_pages.count(page) || page == m_current)
        return;
    if (!m_current.empty()) {
        m_pages[m_current]->hidden();
        m_pages[m_current]->setVisible(false);
    }
    m_current = page;
    m_pages[page]->setVisible(true);
    m_pages[page]->stateChanged();
    m_pages[page]->shown();
    m_sidebar->setCurrent(page);
}

void ShareWindow::sendFiles(std::vector<std::string> paths)
{
    showPage("nearby");
    m_nearby->setPendingFiles(std::move(paths));
}

void ShareWindow::stateChanged()
{
    const share::State& state = m_service.state();
    if (m_service.isAvailable() && !m_shownOnOpen) {
        m_shownOnOpen = true;
        if (state.mode == "ten-minutes")
            m_service.showForTenMinutes();
    }
    m_visibleEnd = state.visibleUntil > state.now
                           ? std::chrono::steady_clock::now() + std::chrono::seconds(state.visibleUntil - state.now)
                           : std::chrono::steady_clock::time_point{};
    int asking = 0;
    for (const share::Transfer& transfer : state.transfers) {
        if (transfer.state == "asking")
            ++asking;
    }
    m_sidebar->setCount("received", asking);
    m_sidebar->statusCard()->setName(state.deviceName.empty() ? tr("This computer") : state.deviceName);
    for (const auto& [name, page] : m_pages) {
        if (name == m_current)
            page->stateChanged();
    }
    // The hidden pages catch up when shown; the history lists also now, so their counts stay right.
    updateStatus();
}

void ShareWindow::updateStatus()
{
    const share::State& state = m_service.state();
    std::string status;
    if (!m_service.isAvailable()) {
        status = tr("Not running");
    } else if (state.visible && state.mode == "everyone") {
        status = tr("Visible to everyone");
    } else if (state.visible) {
        const auto left = std::chrono::duration_cast<std::chrono::seconds>(m_visibleEnd -
                                                                            std::chrono::steady_clock::now());
        status = i18n::format(tr("Visible to everyone · {time}"),
                              {{"time", share::minutesText(uint64_t(std::max<int64_t>(0, left.count())))}});
    } else {
        status = tr("Hidden from phones");
    }
    m_sidebar->statusCard()->setStatus(status, state.visible && m_service.isAvailable());
}
