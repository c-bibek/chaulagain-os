// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "storewindow.h"

#include <algorithm>
#include <cmath>
#include <utility>

#include "base/event_loop.h"
#include "base/i18n.h"
#include "base/paths.h"
#include "base/settings.h"
#include "metrics.h"
#include "pages.h"
#include "screenshotviews.h"
#include "sidebar.h"
#include "store.h"
#include "text.h"
#include "ui/application.h"
#include "ui/color_provider.h"
#include "ui/dialog_window.h"
#include "ui/header_backdrop.h"
#include "ui/header_button.h"
#include "ui/keys.h"
#include "ui/label.h"
#include "ui/navigation_buttons.h"
#include "ui/cell_layout.h"
#include "ui/painter.h"
#include "ui/sidebar_divider.h"
#include "ui/theme.h"
#include "ui/toast.h"
#include "ui/window.h"
#include "ui/window_controls.h"
#include "ui/window_header.h"

using namespace danphe::ui;
using danphe::i18n::format;
using danphe::i18n::tr;
namespace base = danphe::base;

namespace store {

static constexpr size_t kMaximumHistory = 50;
static constexpr uint32_t kBackKey = 0x1008ff26;
static constexpr uint32_t kForwardKey = 0x1008ff27;
static constexpr const char* kSidebarWidthKey = "Sidebar/width";

static std::string configPath()
{
    return base::paths::danpheConfig("store");
}

static std::string sidebarId(const Location& location)
{
    switch (location.kind) {
    case Location::Kind::Discover:
        return "discover";
    case Location::Kind::Category:
        return "category:" + location.id;
    case Location::Kind::Installed:
        return "installed";
    case Location::Kind::Search:
    case Location::Kind::App:
        break;
    }
    return {};
}

// Back, Forward and the page's title, from the sidebar's edge: the buttons
// on the window buttons' line, the title's capitals centred on them.
class HeaderBar : public View
{
public:
    explicit HeaderBar(Sidebar* sidebar)
        : m_sidebar(sidebar)
    {
        m_row = addChild<RowLayout>();
        navigation = m_row->addChild<NavigationButtons>();
        back = navigation->back();
        back->setName("window:back");
        forward = navigation->forward();
        forward->setName("window:forward");
        title = m_row->addChild<Label>();
        title->setName("window:title");
        title->setFontSize(metrics::points(metrics::headerTitlePointSize));
        title->setWeight(600);
    }

    NavigationButtons* navigation;
    HeaderButton* back;
    HeaderButton* forward;
    Label* title;

protected:
    void layout() override
    {
        const Theme& theme = Theme::current();
        const Window* window = this->window();
        const double scale = window ? window->scale() : 1;
        const auto snap = [scale](double value) { return std::round(value * scale) / scale; };
        const SizeF plate = navigation->sizeHint();
        LayoutHints buttons{.preferredWidth = plate.width, .preferredHeight = plate.height,
                            .verticalAlignment = Alignment::Start, .margins = {}};
        buttons.margins.top = static_cast<const WindowHeader*>(parent())->buttonsTop()
                - (plate.height - window_controls::kButton) / 2;
        if (!(navigation->layoutHints() == buttons))
            navigation->setLayoutHints(buttons);
        LayoutHints text{.fillWidth = true, .verticalAlignment = Alignment::Start, .margins = {}};
        const double capCenter = buttons.margins.top + plate.height / 2;
        const double baseline = snap(capCenter + title->capHeight() / 2);
        text.margins = {theme.smallSpacing, snap(baseline - title->baselineOffset()), 0, 0};
        if (!(title->layoutHints() == text))
            title->setLayoutHints(text);
        const bool active = !window || window->isActive();
        title->setColor(active ? withAlpha(ColorId::Text, 0.85) : ColorRecipe(theme.disabledText));
        const double left = snap(m_sidebar->geometry().width + buttons.margins.top);
        m_row->setGeometry({left, 0, std::max(0.0, geometry().width - left - theme.smallSpacing), geometry().height});
    }

private:
    Sidebar* m_sidebar;
    RowLayout* m_row;
};

// The header over the pages: it moves the window, and passes wheels and
// touchpad scrolls on to the page beneath.
class StoreHeader : public WindowHeader
{
public:
    explicit StoreHeader(StoreWindow& window)
        : WindowHeader(metrics::headerHeight)
        , m_window(window)
    {
    }

protected:
    bool scroll(const ScrollEvent& event) override
    {
        StorePage* page = m_window.currentPage();
        return page && page->scrollFromHeader(event);
    }

private:
    StoreWindow& m_window;
};

class StoreRoot : public View
{
public:
    explicit StoreRoot(StoreWindow& window)
    {
        sidebar = addChild<Sidebar>();
        sidebar->setName("sidebar");
        pages = addChild<View>();
        pages->setClipsChildren(true);
        header = addChild<StoreHeader>(window);
        bar = header->setContent<HeaderBar>(sidebar);
        header->setContentUnderButtons(true);
        divider = addChild<SidebarDivider>(metrics::sidebarMinimumWidth, metrics::sidebarWidth, metrics::sidebarWidth);
        divider->setName("sidebar:divider");
        const base::Settings settings(configPath());
        sidebarWidth = std::clamp(settings.doubleValue(kSidebarWidthKey, metrics::sidebarWidth),
                                  metrics::sidebarMinimumWidth, metrics::sidebarWidth);
        divider->onResized = [this](double width) {
            sidebarWidth = width;
            requestLayout();
        };
        divider->onFinished = [this](double width) {
            sidebarWidth = width;
            requestLayout();
            base::Settings settings(configPath());
            settings.setValue(kSidebarWidthKey, width);
        };
    }

    void setPage(std::unique_ptr<StorePage> page)
    {
        // The old page may be the one whose click got here; it goes once
        // the event is done with it.
        while (!pages->children().empty()) {
            std::shared_ptr<View> old = pages->takeChild(pages->children().front().get());
            base::EventLoop::current()->post([old] {});
        }
        StorePage* view = page.get();
        pages->addChild(std::move(page));
        if (backdrop) {
            std::shared_ptr<View> old = takeChild(backdrop);
            base::EventLoop::current()->post([old] {});
        }
        backdrop = addChild<HeaderBackdrop>(view);
        backdrop->setBaseColor(Theme::current().background);
        raiseChild(header);
        raiseChild(divider);
        requestLayout();
    }

    std::function<void()> onLayout;

    Sidebar* sidebar;
    View* pages;
    HeaderBackdrop* backdrop = nullptr;
    StoreHeader* header;
    HeaderBar* bar;
    SidebarDivider* divider;
    double sidebarWidth;

protected:
    void layout() override
    {
        const Window* window = this->window();
        const double scale = window ? window->scale() : 1;
        const double width = geometry().width;
        const double height = geometry().height;
        // On whole device pixels, so the sidebar's edge and the page's clip
        // share one.
        const double left = std::round(sidebarWidth * scale) / scale;
        sidebar->setGeometry({0, 0, left, height});
        divider->setSidebarWidth(left);
        divider->setGeometry({left - SidebarDivider::kWidth / 2, 0, SidebarDivider::kWidth, height});
        bar->requestLayout();
        pages->setGeometry({left, 0, std::max(0.0, width - left), height});
        for (const auto& page : pages->children())
            page->setGeometry({0, 0, pages->geometry().width, height});
        if (backdrop)
            backdrop->setGeometry({left, 0, std::max(0.0, width - left), metrics::headerHeight});
        header->setGeometry({0, 0, width, metrics::headerHeight});
        if (onLayout)
            onLayout();
    }
};

StoreWindow::StoreWindow(Store& store)
    : m_store(store)
    , m_window(std::make_unique<Window>())
{
    m_window->setTitle(tr("App Store"));
    m_window->resize({980, 640});
    m_window->setMinimumSize({720, 480});
    m_window->setRestoresSize("main");
    auto root = std::make_unique<StoreRoot>(*this);
    m_root = root.get();
    m_sidebar = m_root->sidebar;
    m_back = m_root->bar->back;
    m_forward = m_root->bar->forward;
    m_title = m_root->bar->title;
    m_window->setContentView(std::move(root));
    m_root->onLayout = [this] { updateBackground(); };
    m_toast = std::make_unique<Toast>(m_window.get());

    m_back->onClicked = [this] { goBack(); };
    m_forward->onClicked = [this] { goForward(); };
    m_sidebar->onActivated = [this](const std::string& id) {
        if (id == "discover")
            navigate({Location::Kind::Discover, {}});
        else if (id == "installed")
            navigate({Location::Kind::Installed, {}});
        else if (id.starts_with("category:"))
            navigate({Location::Kind::Category, id.substr(9)});
    };
    m_sidebar->onSearchChanged = [this] { searchChanged(); };

    m_window->addShortcut(AltModifier, key::Left, [this] { goBack(); });
    m_window->addShortcut(AltModifier, key::Right, [this] { goForward(); });
    m_window->addShortcut(NoModifier, kBackKey, [this] { goBack(); });
    m_window->addShortcut(NoModifier, kForwardKey, [this] { goForward(); });
    m_window->addShortcut(ControlModifier, key::letter('f'), [this] { m_sidebar->focusSearch(); });
    m_window->onStatesChanged = [this] {
        updateBackground();
        m_root->requestLayout();
        m_root->requestPaint();
    };
    m_window->onActiveChanged = [this] {
        updateBackground();
        // Views colour their text by it as they lay out.
        m_window->requestLayout();
        m_root->requestPaint();
    };
    m_window->onPointerPressed = [this](PointF position, MouseButton) { m_sidebar->releaseSearch(position); };

    m_catalogChanged = m_store.catalogChanged.connect([this] {
        updateSidebar();
        updateBadges();
        const bool message = dynamic_cast<MessagePage*>(m_page) != nullptr;
        const bool wantsMessage = m_store.catalogState() != Store::CatalogState::Ready || m_store.apps().empty();
        if (message != wantsMessage || (m_historyIndex >= 0 && !isAvailable(location())))
            showPage();
        else if (auto* page = dynamic_cast<MessagePage*>(m_page))
            page->update();
        else if (m_page)
            m_page->appChanged(std::string());
    });
    m_appChanged = m_store.appChanged.connect([this](const std::string& package) {
        if (m_page)
            m_page->appChanged(package);
        updateBadges();
    });
    m_notice = m_store.notice.connect([this](const std::string& text) { m_toast->show(text); });
    if (Application* application = Application::instance()) {
        m_languageChanged = application->languageChanged.connect([this] {
            m_window->setTitle(tr("App Store"));
            m_sidebar->setSearchPlaceholder(tr("Search"));
            m_sidebarIds.clear();
            updateSidebar();
            showPage();
        });
    }

    updateSidebar();
    navigate({Location::Kind::Discover, {}});
}

StoreWindow::~StoreWindow() = default;

const Location& StoreWindow::location() const
{
    static const Location none;
    return m_historyIndex >= 0 ? m_history[size_t(m_historyIndex)] : none;
}

bool StoreWindow::isAvailable(const Location& location) const
{
    switch (location.kind) {
    case Location::Kind::Category: {
        const std::vector<const Category*> present = categoriesOf(m_store.apps());
        return std::any_of(present.begin(), present.end(),
                           [&location](const Category* category) { return location.id == category->id; });
    }
    case Location::Kind::App:
        return m_store.find(location.id) != nullptr;
    case Location::Kind::Discover:
    case Location::Kind::Installed:
    case Location::Kind::Search:
        break;
    }
    return true;
}

void StoreWindow::updateSidebar()
{
    std::vector<SidebarEntry> entries;
    entries.push_back({"discover", tr("Discover"), "store-discover", 0});
    for (const Category* category : categoriesOf(m_store.apps()))
        entries.push_back({std::string("category:") + category->id, tr(category->title), category->glyph, 1});
    entries.push_back({"installed", tr("Installed"), "store-installed", 2});
    std::vector<std::string> ids;
    for (const SidebarEntry& entry : entries)
        ids.push_back(entry.id);
    // Rebuilt only when the entries change: a rebuild drops the press.
    if (ids == m_sidebarIds)
        return;
    m_sidebarIds = ids;
    m_sidebar->setEntries(std::move(entries));
    updateSidebarCurrent();
}

void StoreWindow::updateSidebarCurrent()
{
    if (m_historyIndex < 0)
        return;
    // The sidebar entry of the page, or for an app the one it was reached
    // from; none for a search.
    const Location& shown = location();
    std::string current = sidebarId(shown);
    if (shown.kind == Location::Kind::App) {
        for (int i = m_historyIndex - 1; i >= 0 && current.empty(); --i) {
            if (m_history[size_t(i)].kind == Location::Kind::Search)
                break;
            current = sidebarId(m_history[size_t(i)]);
        }
    }
    m_sidebar->setCurrent(current);
}

void StoreWindow::updateBadges()
{
    const int updates = int(std::count_if(m_store.apps().begin(), m_store.apps().end(),
                                          [this](const App& app) { return m_store.hasUpdate(app); }));
    m_sidebar->setBadge("installed", updates);
}

void StoreWindow::navigate(const Location& location)
{
    if (m_historyIndex >= 0) {
        Location& current = m_history[size_t(m_historyIndex)];
        if (current == location)
            return;
        // Typing refines the search shown rather than adding to the history.
        if (current.kind == Location::Kind::Search && location.kind == Location::Kind::Search) {
            current = location;
            showHistoryEntry(m_historyIndex);
            return;
        }
    }
    m_history.resize(size_t(m_historyIndex + 1));
    m_history.push_back(location);
    if (m_history.size() > kMaximumHistory)
        m_history.erase(m_history.begin(), m_history.end() - kMaximumHistory);
    showHistoryEntry(int(m_history.size()) - 1);
}

bool StoreWindow::canGoBack() const
{
    return m_historyIndex > 0;
}

bool StoreWindow::canGoForward() const
{
    return m_historyIndex >= 0 && m_historyIndex + 1 < int(m_history.size());
}

void StoreWindow::goBack()
{
    if (canGoBack())
        showHistoryEntry(m_historyIndex - 1);
}

void StoreWindow::goForward()
{
    if (canGoForward())
        showHistoryEntry(m_historyIndex + 1);
}

void StoreWindow::showHistoryEntry(int index)
{
    m_historyIndex = index;
    showPage();
}

void StoreWindow::searchChanged()
{
    const std::string query = m_sidebar->searchText();
    if (!query.empty()) {
        navigate({Location::Kind::Search, query});
        return;
    }
    // Cleared: the search goes from the history, and what was shown before
    // it comes back.
    if (location().kind != Location::Kind::Search)
        return;
    m_history.erase(m_history.begin() + m_historyIndex);
    if (m_history.empty())
        m_history.push_back({Location::Kind::Discover, {}});
    showHistoryEntry(std::clamp(m_historyIndex - 1, 0, int(m_history.size()) - 1));
}

void StoreWindow::showPage()
{
    closeScreenshots();
    if (m_historyIndex < 0)
        return;
    if (!isAvailable(location())) {
        m_history[size_t(m_historyIndex)] = {Location::Kind::Discover, {}};
    }
    const Location shown = location();

    // The search field follows the history: a search's query, nothing
    // elsewhere but on an app's page.
    if (shown.kind == Location::Kind::Search && m_sidebar->searchText() != shown.id) {
        const auto handler = std::exchange(m_sidebar->onSearchChanged, nullptr);
        m_sidebar->setSearchText(shown.id);
        m_sidebar->onSearchChanged = handler;
    } else if (shown.kind != Location::Kind::Search && shown.kind != Location::Kind::App
               && !m_sidebar->searchText().empty()) {
        const auto handler = std::exchange(m_sidebar->onSearchChanged, nullptr);
        m_sidebar->setSearchText({});
        m_sidebar->onSearchChanged = handler;
    }
    updateSidebarCurrent();

    PageActions actions;
    actions.showApp = [this](const std::string& package) { navigate({Location::Kind::App, package}); };
    actions.act = [this](const std::string& package) { act(package); };
    actions.remove = [this](const std::string& package) { confirmRemove(package); };
    actions.cancel = [this](const std::string& package) { m_store.cancel(package); };
    actions.openWebsite = [this](const std::string& package) { openWebsite(package); };
    actions.retry = [this] { m_store.refresh(); };
    actions.showScreenshots = [this](std::vector<std::string> files, int index) {
        showScreenshots(std::move(files), index);
    };

    std::unique_ptr<StorePage> page;
    const bool ready = m_store.catalogState() == Store::CatalogState::Ready && !m_store.apps().empty();
    std::string title;
    switch (shown.kind) {
    case Location::Kind::Discover:
        title = tr("Discover");
        if (ready)
            page = std::make_unique<GridPage>(m_store, actions, title, [](const App&) { return true; }, std::string());
        break;
    case Location::Kind::Category: {
        const Category* category = findCategory(shown.id);
        title = category ? tr(category->title) : shown.id;
        const std::string id = shown.id;
        if (ready)
            page = std::make_unique<GridPage>(
                    m_store, actions, title, [id](const App& app) { return id == categoryFor(app.category).id; },
                    std::string());
        break;
    }
    case Location::Kind::Installed:
        title = tr("Installed");
        if (ready)
            page = std::make_unique<GridPage>(
                    m_store, actions, title, [this](const App& app) { return m_store.isInstalled(app.package); },
                    tr("Apps you get from the App Store show up here."));
        break;
    case Location::Kind::Search: {
        title = format(tr("Results for “{query}”"), {{"query", shown.id}});
        const std::string query = shown.id;
        if (ready)
            page = std::make_unique<GridPage>(m_store, actions, title,
                                              [query](const App& app) { return text::matches(app, query); },
                                              format(tr("No apps match “{query}”."), {{"query", query}}));
        break;
    }
    case Location::Kind::App:
        if (ready)
            page = std::make_unique<AppPage>(m_store, actions, shown.id);
        break;
    }
    if (!page)
        page = std::make_unique<MessagePage>(m_store, actions, title);
    if (page->name().empty())
        page->setName("page:" + (sidebarId(shown).empty() ? std::string("search") : sidebarId(shown)));
    m_page = page.get();
    m_root->setPage(std::move(page));
    updateHeader();
}

void StoreWindow::updateHeader()
{
    m_back->setEnabled(canGoBack());
    m_forward->setEnabled(canGoForward());
    m_title->setText(m_page ? m_page->title() : std::string());
}

void StoreWindow::updateBackground()
{
    const Theme& theme = Theme::current();
    const bool active = m_window->isActive();
    m_window->setBackgroundColor(
        color(active ? ColorId::TranslucentWindowBackground : ColorId::TranslucentWindowBackgroundInactive));
    if (m_root->backdrop)
        m_root->backdrop->setBaseColor(theme.background);
    const SizeF size = m_window->size();
    const double left = m_sidebar->geometry().width > 0 ? m_sidebar->geometry().width : m_root->sidebarWidth;
    const double radius = theme.windowRadius;
    // Past the sidebar's edge by the corner radius, so the opaque page hides
    // the blur's rounded corners there.
    m_window->setBackgroundBlur({0, 0, std::min(size.width, left + radius), size.height}, radius);
}

void StoreWindow::act(const std::string& package)
{
    const App* app = m_store.find(package);
    if (!app)
        return;
    if (m_store.operation(package) != Store::Operation::None) {
        m_store.cancel(package);
        return;
    }
    switch (m_store.action(*app)) {
    case Store::Action::Get:
        m_store.get(package);
        break;
    case Store::Action::Update:
        m_store.update(package);
        break;
    case Store::Action::Open: {
        // The app opens focused, with a token from the click that asked.
        Store* store = &m_store;
        m_window->requestActivationToken([store, package](const std::string& token) { store->open(package, token); });
        break;
    }
    }
}

void StoreWindow::confirmRemove(const std::string& package)
{
    const App* app = m_store.find(package);
    if (!app || m_store.operation(package) != Store::Operation::None)
        return;
    m_confirm = std::make_unique<ConfirmDialog>(
            m_window.get(), format(tr("Remove {name}?"), {{"name", app->name}}),
            format(tr("{name} is removed from this computer. You can get it again from the App Store."),
                   {{"name", app->name}}));
    m_confirm->setConfirmText(tr("Remove"));
    m_confirm->setCancelText(tr("Cancel"));
    m_confirm->setDestructive(true);
    m_confirm->onAccepted = [this, package] { m_store.remove(package); };
    m_confirm->show();
}

void StoreWindow::openWebsite(const std::string& package)
{
    Store* store = &m_store;
    m_window->requestActivationToken([store, package](const std::string& token) { store->openWebsite(package, token); });
}

void StoreWindow::showScreenshots(std::vector<std::string> files, int index)
{
    closeScreenshots();
    if (files.empty())
        return;
    m_viewer = m_window->overlay()->addChild<ScreenshotViewer>(std::move(files), index);
    m_viewer->onClosed = [this] { closeScreenshots(); };
    m_viewer->setFocus(FocusReason::Other);
    m_window->requestLayout();
}

void StoreWindow::closeScreenshots()
{
    if (!m_viewer)
        return;
    // The viewer may be what asked; it goes once that call is over.
    std::shared_ptr<View> old = m_window->overlay()->takeChild(m_viewer);
    m_viewer = nullptr;
    base::EventLoop::current()->post([old] {});
    m_window->contentView()->setFocus();
    m_window->requestPaint();
}

} // namespace store
