// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "pages.h"

#include <algorithm>
#include <cmath>

#include "appicon.h"
#include "base/event_loop.h"
#include "base/i18n.h"
#include "colors.h"
#include "metrics.h"
#include "pillbutton.h"
#include "screenshotviews.h"
#include "text.h"
#include "tiles.h"
#include "ui/button.h"
#include "ui/cell_layout.h"
#include "ui/color_provider.h"
#include "ui/icon.h"
#include "ui/label.h"
#include "ui/painter.h"
#include "ui/progress_bar.h"
#include "ui/scroll_bar.h"
#include "ui/theme.h"

using namespace danphe::ui;
using danphe::i18n::format;
using danphe::i18n::tr;

namespace store {

namespace {

// The scroll view's content: the page's column inside the margins, the
// header's height above it. A centred page keeps its column in the middle
// of the page when it is shorter.
class PageContent : public View
{
public:
    explicit PageContent(View* page)
        : m_page(page)
    {
        column = addChild<ColumnLayout>();
        column->setSpacing(metrics::sectionSpacing);
    }

    SizeF sizeHint() const override
    {
        const SizeF size = column->sizeHint();
        return {size.width + margins.horizontal(), size.height + margins.vertical()};
    }

    double heightForWidth(double width) const override
    {
        const double height = column->heightForWidth(std::max(0.0, width - margins.horizontal())) + margins.vertical();
        return centered ? std::max(height, m_page->geometry().height) : height;
    }

    ColumnLayout* column;
    bool centered = false;
    const Margins margins{metrics::pageMargin, metrics::headerHeight + metrics::pageTopMargin, metrics::pageMargin,
                          metrics::pageMargin};

protected:
    void layout() override
    {
        const double width = std::max(0.0, geometry().width - margins.horizontal());
        const double wanted = column->heightForWidth(width);
        const double available = geometry().height - margins.vertical();
        if (centered) {
            // Centred in the page below the header, as if the header were not there.
            const double top = std::max(margins.top, std::round((geometry().height - wanted) / 2));
            column->setGeometry({margins.left, top, width, wanted});
        } else {
            column->setGeometry({margins.left, margins.top, width, std::max(wanted, available)});
        }
    }

private:
    View* m_page;
};

// A label in the theme's secondary text colour.
class SecondaryLabel : public Label
{
public:
    using Label::Label;

protected:
    void layout() override
    {
        setColor(Theme::current().disabledText);
        Label::layout();
    }
};

// A hairline across the page between its sections.
class Separator : public View
{
public:
    Separator() { setLayoutHints({.fillWidth = true, .margins = {}}); }

    SizeF sizeHint() const override { return {0, 1}; }

protected:
    void paint(Painter& painter) override
    {
        painter.drawHorizontalLine(0, 0, geometry().width, color(ColorId::Separator));
    }
};

// A fact about the app: what it is on the left, its value on the right. A
// row with an action, the website, reads as a link.
class InfoRow : public View
{
public:
    InfoRow(const std::string& name, std::string key, std::string value)
    {
        setName("app:info:" + name);
        m_key = addChild<SecondaryLabel>(std::move(key));
        m_key->setName("app:info:" + name + ":key");
        m_value = addChild<Label>(std::move(value));
        m_value->setName("app:info:" + name + ":value");
        m_value->setTextAlignment(Label::TextAlignment::Right);
        m_value->setElide(Label::Elide::Middle);
        setLayoutHints({.fillWidth = true, .margins = {}});
    }

    void setValue(std::string value)
    {
        m_value->setToolTip(value);
        m_value->setText(std::move(value));
    }

    void setAction(std::function<void()> action)
    {
        m_action = std::move(action);
        setCursorShape(m_action ? CursorShape::Pointer : CursorShape::Default);
    }

    SizeF sizeHint() const override { return {0, metrics::infoRowHeight}; }
    bool acceptsPointer() const override { return bool(m_action); }

protected:
    void layout() override
    {
        const double padding = metrics::l;
        const double width = geometry().width - 2 * padding;
        const double keyWidth = std::min(std::ceil(m_key->sizeHint().width), width / 2);
        m_key->setGeometry({padding, 0, keyWidth, geometry().height});
        m_key->setVerticallyCentered(true);
        const double valueX = padding + keyWidth + metrics::l;
        m_value->setGeometry({valueX, 0, std::max(0.0, padding + width - valueX), geometry().height});
        m_value->setVerticallyCentered(true);
        m_value->setColor(m_action ? ColorRecipe(StoreColor::Link) : ColorRecipe(ColorId::Text));
    }

    void pointerPress(const PointerEvent& event) override { m_pressed = event.button == MouseButton::Left; }

    void pointerRelease(const PointerEvent& event) override
    {
        if (m_pressed && localRect().contains(event.position) && m_action)
            m_action();
        m_pressed = false;
    }

private:
    Label* m_key;
    Label* m_value;
    std::function<void()> m_action;
    bool m_pressed = false;
};

} // namespace

// The rows of facts on a card, hairlines between them.
class InfoCard : public ColumnLayout
{
public:
    InfoCard()
    {
        setSpacing(0);
        setLayoutHints({.fillWidth = true, .margins = {}});
    }

    InfoRow* addRow(const std::string& name, std::string key, std::string value)
    {
        InfoRow* row = addChild<InfoRow>(name, std::move(key), std::string());
        row->setValue(std::move(value));
        m_rows[name] = row;
        return row;
    }

    InfoRow* row(const std::string& name) const
    {
        const auto it = m_rows.find(name);
        return it == m_rows.end() ? nullptr : it->second;
    }

protected:
    void paint(Painter& painter) override
    {
        const Theme& theme = Theme::current();
        painter.drawRoundedRect(localRect(), {theme.bigRadius, 0, themeCorners()}, theme.secondBackground);
        const Color line = color(ColorId::Separator);
        bool first = true;
        for (const auto& child : children()) {
            if (!child->isVisible())
                continue;
            if (!first)
                painter.drawHorizontalLine(metrics::l, child->geometry().y, geometry().width - 2 * metrics::l, line);
            first = false;
        }
    }

private:
    std::map<std::string, InfoRow*> m_rows;
};

StorePage::StorePage(Store& store, PageActions actions, std::string title)
    : m_store(store)
    , m_actions(std::move(actions))
    , m_title(std::move(title))
{
    m_content = setContent<PageContent>(this)->column;
    // The bar runs from under the floating header.
    setVerticalBarPadding(metrics::headerHeight + ScrollBar::inset, ScrollBar::inset);
    setBottomCornerRadius(Theme::current().windowRadius);
}

StorePage::~StorePage() = default;

void StorePage::paint(Painter& painter)
{
    painter.fillRect(localRect(), Theme::current().background);
}

GridPage::GridPage(Store& store, PageActions actions, std::string title, Filter filter, std::string emptyText)
    : StorePage(store, std::move(actions), std::move(title))
    , m_filter(std::move(filter))
{
    m_grid = content()->addChild<TileGrid>();
    m_grid->setName("grid");
    m_empty = content()->addChild<SecondaryLabel>(std::move(emptyText));
    m_empty->setName("grid:empty");
    m_empty->setWrap(true);
    m_empty->setTextAlignment(Label::TextAlignment::Center);
    m_empty->setLayoutHints({.fillWidth = true, .margins = {}});
    rebuild();
}

std::vector<std::string> GridPage::apps() const
{
    std::vector<std::string> ids;
    for (const AppTile* tile : m_tiles)
        ids.push_back(tile->id());
    return ids;
}

void GridPage::rebuild()
{
    std::vector<std::string> wanted;
    for (const App& app : m_store.apps()) {
        if (m_filter(app))
            wanted.push_back(app.id);
    }
    if (wanted != apps()) {
        for (AppTile* tile : m_tiles) {
            std::shared_ptr<View> old = m_grid->takeChild(tile);
            // The tile may be the one whose click got here.
            danphe::base::EventLoop::current()->post([old] {});
        }
        m_tiles.clear();
        for (const std::string& id : wanted) {
            AppTile* tile = m_grid->addChild<AppTile>(*m_store.find(id));
            tile->onActivated = [this, id] { m_actions.showApp(id); };
            tile->button()->onClicked = [this, id] { m_actions.act(id); };
            m_tiles.push_back(tile);
        }
    }
    for (AppTile* tile : m_tiles)
        tile->update(m_store);
    m_empty->setVisible(m_tiles.empty());
    content()->requestLayout();
}

void GridPage::appChanged(const std::string& package)
{
    if (package.empty()) {
        rebuild();
        return;
    }
    // The package's apps may come or go, as on Installed.
    const std::vector<std::string> shown = apps();
    for (const App& app : m_store.apps()) {
        if (app.package != package)
            continue;
        const bool isShown = std::find(shown.begin(), shown.end(), app.id) != shown.end();
        if (m_filter(app) != isShown) {
            rebuild();
            return;
        }
    }
    for (AppTile* tile : m_tiles) {
        const App* app = m_store.find(tile->id());
        if (app && app->package == package)
            tile->update(m_store);
    }
}

AppPage::AppPage(Store& store, PageActions actions, std::string id)
    : StorePage(store, std::move(actions), {})
    , m_id(std::move(id))
{
    setName("page:app:" + m_id);
    App missing;
    missing.id = m_id;
    missing.package = m_id;
    missing.name = m_id;
    const App* app = m_store.find(m_id);
    build(app ? *app : missing);
    update();
}

void AppPage::build(const App& app)
{
    RowLayout* top = content()->addChild<RowLayout>();
    top->setSpacing(metrics::xl);
    top->setLayoutHints({.fillWidth = true, .margins = {}});
    m_icon = top->addChild<AppIcon>(metrics::pageIcon);
    m_icon->setName("app:icon");
    m_icon->setApp(app);
    m_icon->setLayoutHints({.preferredWidth = metrics::pageIcon, .preferredHeight = metrics::pageIcon,
                            .verticalAlignment = Alignment::Start, .margins = {}});

    ColumnLayout* details = top->addChild<ColumnLayout>();
    details->setSpacing(metrics::xs);
    details->setLayoutHints({.fillWidth = true, .verticalAlignment = Alignment::Center, .margins = {}});
    m_name = details->addChild<Label>(app.name);
    m_name->setName("app:name");
    m_name->setFontSize(metrics::points(metrics::titlePointSize));
    m_name->setWeight(700);
    m_name->setWrap(true);
    m_name->setLayoutHints({.fillWidth = true, .margins = {}});
    m_summary = details->addChild<SecondaryLabel>(app.summary);
    m_summary->setName("app:summary");
    m_summary->setFontSize(metrics::points(10.5));
    m_summary->setWrap(true);
    m_summary->setLayoutHints({.fillWidth = true, .margins = {}});
    m_summary->setVisible(!app.summary.empty());
    m_developer = details->addChild<Label>(app.developer);
    m_developer->setName("app:developer");
    m_developer->setColor(StoreColor::Link);
    m_developer->setLayoutHints({.fillWidth = true, .margins = {}});
    m_developer->setVisible(!app.developer.empty());

    View* gap = details->addChild<View>();
    gap->setLayoutHints({.preferredHeight = metrics::s, .margins = {}});

    m_buttons = details->addChild<RowLayout>();
    m_buttons->setSpacing(metrics::s);
    m_action = m_buttons->addChild<PillButton>(PillButton::Style::Prominent, metrics::largePillHeight);
    m_action->setName("app:action");
    m_action->onClicked = [this] { m_actions.act(m_id); };
    m_remove = m_buttons->addChild<Button>(tr("Remove"));
    m_remove->setName("app:remove");
    m_remove->onClicked = [this] { m_actions.remove(m_id); };

    m_progressArea = details->addChild<ColumnLayout>();
    m_progressArea->setName("app:progress-area");
    m_progressArea->setSpacing(metrics::xs);
    m_progressArea->setLayoutHints({.fillWidth = true, .maximumWidth = 360, .margins = {}});
    RowLayout* bar = m_progressArea->addChild<RowLayout>();
    bar->setSpacing(metrics::m);
    bar->setLayoutHints({.fillWidth = true, .margins = {}});
    m_progress = bar->addChild<ProgressBar>();
    m_progress->setName("app:progress");
    m_progress->setLayoutHints({.fillWidth = true, .margins = {}});
    m_cancel = bar->addChild<Button>(tr("Cancel"));
    m_cancel->setName("app:cancel");
    m_cancel->onClicked = [this] { m_actions.cancel(m_id); };
    m_status = m_progressArea->addChild<SecondaryLabel>();
    m_status->setName("app:status");
    m_status->setLayoutHints({.fillWidth = true, .margins = {}});

    m_problem = details->addChild<Label>();
    m_problem->setName("app:problem");
    m_problem->setWrap(true);
    m_problem->setColor(StoreColor::ProblemText);
    m_problem->setLayoutHints({.fillWidth = true, .maximumWidth = metrics::textMaximumWidth, .margins = {}});

    // The screenshots under the header, fetched as the page opens.
    if (!app.screenshots.empty()) {
        m_screenshots = content()->addChild<ScreenshotStrip>(app.screenshots);
        m_screenshots->setLayoutHints({.fillWidth = true, .margins = {}});
        m_screenshots->onOpened = [this](int index) {
            if (m_actions.showScreenshots)
                m_actions.showScreenshots(m_screenshots->loadedFiles(), index);
        };
    }

    const std::vector<std::string> paragraphs = text::paragraphs(app.description);
    if (!paragraphs.empty()) {
        content()->addChild<Separator>();
        m_description = content()->addChild<ColumnLayout>();
        m_description->setName("app:description");
        m_description->setSpacing(metrics::m);
        m_description->setLayoutHints({.fillWidth = true, .maximumWidth = metrics::textMaximumWidth, .margins = {}});
        for (const std::string& paragraph : paragraphs) {
            Label* label = m_description->addChild<Label>(paragraph);
            label->setWrap(true);
            label->setLayoutHints({.fillWidth = true, .margins = {}});
        }
    } else {
        m_description = nullptr;
    }

    content()->addChild<Separator>();
    ColumnLayout* information = content()->addChild<ColumnLayout>();
    information->setSpacing(metrics::s);
    information->setLayoutHints({.fillWidth = true, .margins = {}});
    Label* heading = information->addChild<Label>(tr("Information"));
    heading->setName("app:info:heading");
    heading->setWeight(600);
    heading->setFontSize(metrics::points(11));
    m_info = information->addChild<InfoCard>();
    m_info->setName("app:info");
    if (!app.version.empty())
        m_info->addRow("version", tr("Version"), app.version);
    if (const std::string size = text::formatSize(app.installedSize); !size.empty())
        m_info->addRow("size", tr("Size"), size);
    if (const std::string size = text::formatSize(app.downloadSize); !size.empty())
        m_info->addRow("download", tr("Download Size"), size);
    m_info->addRow("category", tr("Category"), tr(categoryFor(app.category).title));
    if (!app.developer.empty())
        m_info->addRow("developer", tr("Developer"), app.developer);
    if (!app.website.empty()) {
        InfoRow* website = m_info->addRow("website", tr("Website"), app.website);
        website->setAction([this] { m_actions.openWebsite(m_id); });
    }
    m_info->addRow("package", tr("Package"), app.package);
}

void AppPage::appChanged(const std::string& package)
{
    const App* app = m_store.find(m_id);
    if (package.empty() || (app && package == app->package))
        update();
}

void AppPage::update()
{
    const App* app = m_store.find(m_id);
    if (!app)
        return;
    const Task* task = m_store.task(m_id);
    const Store::Operation operation = m_store.operation(m_id);
    m_buttons->setVisible(!task);
    m_progressArea->setVisible(task != nullptr);
    if (task) {
        const int progress = task->phase() == Task::Phase::Waiting ? -1 : task->progress();
        m_progress->setIndeterminate(progress < 0);
        m_progress->setValue(std::max(progress, 0) / 100.0);
        m_cancel->setEnabled(task->canCancel());
        std::string status;
        const auto withPercent = [progress](const char* busy, const char* percent) {
            return progress >= 0 ? format(percent, {{"percent", std::to_string(progress)}}) : std::string(busy);
        };
        switch (task->phase()) {
        case Task::Phase::Waiting:
            status = tr("Preparing…");
            break;
        case Task::Phase::Downloading:
            // TRANSLATORS: {percent} is how far it has come, such as 42.
            status = withPercent(tr("Downloading…"), tr("Downloading… {percent}%"));
            break;
        case Task::Phase::Installing:
            status = operation == Store::Operation::Updating
                    ? withPercent(tr("Updating…"), tr("Updating… {percent}%"))
                    : withPercent(tr("Installing…"), tr("Installing… {percent}%"));
            break;
        case Task::Phase::Removing:
            status = withPercent(tr("Removing…"), tr("Removing… {percent}%"));
            break;
        }
        m_status->setText(status);
    } else {
        applyButtonState(*m_action, buttonState(m_store, *app));
        m_remove->setVisible(m_store.isInstalled(app->package));
    }

    const std::string problem = m_store.problem(m_id);
    m_problem->setText(problem);
    m_problem->setVisible(!problem.empty());

    if (InfoRow* version = m_info->row("version")) {
        const std::string installed = m_store.installedVersion(app->package);
        if (!installed.empty() && installed != app->version) {
            // TRANSLATORS: the version on the update server, then the one
            // installed.
            version->setValue(format(tr("{available} ({installed} installed)"),
                                     {{"available", app->version}, {"installed", installed}}));
        } else {
            version->setValue(app->version);
        }
    }
    content()->requestLayout();
}

MessagePage::MessagePage(Store& store, PageActions actions, std::string title)
    : StorePage(store, std::move(actions), std::move(title))
{
    setName("page:message");
    static_cast<PageContent*>(contentView())->centered = true;
    ColumnLayout* column = content();
    column->setSpacing(metrics::s);
    m_glyph = column->addChild<Icon>("store-bag", 48);
    m_glyph->setLayoutHints({.horizontalAlignment = Alignment::Center, .margins = {}});
    m_busy = column->addChild<BusyIndicator>();
    m_busy->setLayoutHints({.horizontalAlignment = Alignment::Center, .margins = {}});
    m_heading = column->addChild<Label>();
    m_heading->setName("message:title");
    m_heading->setFontSize(metrics::points(13));
    m_heading->setWeight(600);
    m_heading->setTextAlignment(Label::TextAlignment::Center);
    m_heading->setLayoutHints({.fillWidth = true, .margins = {}});
    m_text = column->addChild<SecondaryLabel>();
    m_text->setName("message:text");
    m_text->setWrap(true);
    m_text->setTextAlignment(Label::TextAlignment::Center);
    m_text->setLayoutHints(
            {.fillWidth = true, .maximumWidth = 420, .horizontalAlignment = Alignment::Center, .margins = {}});
    View* gap = column->addChild<View>();
    gap->setLayoutHints({.preferredHeight = metrics::xs, .margins = {}});
    m_retry = column->addChild<Button>(tr("Try Again"));
    m_retry->setName("message:retry");
    m_retry->setLayoutHints({.horizontalAlignment = Alignment::Center, .margins = {}});
    m_retry->onClicked = [this] { m_actions.retry(); };
    update();
}

void MessagePage::update()
{
    const bool busy = m_store.catalogState() == Store::CatalogState::Loading || m_store.isRefreshing();
    m_glyph->setColor(Theme::current().disabledText);
    m_glyph->setVisible(!busy);
    m_busy->setVisible(busy);
    m_busy->setRunning(busy);
    m_retry->setVisible(!busy);
    if (m_store.catalogState() == Store::CatalogState::Loading) {
        m_heading->setText(tr("Loading Apps…"));
        m_text->setText({});
    } else if (m_store.isRefreshing()) {
        m_heading->setText(tr("Checking for Apps…"));
        m_text->setText(tr("The list of apps is being fetched from the update server."));
    } else if (m_store.catalogState() == Store::CatalogState::Unreadable) {
        m_heading->setText(tr("The Apps Can't Be Shown"));
        m_text->setText(tr("The list of apps from the update server can't be read. A newer version of the App "
                           "Store may be needed."));
    } else if (m_store.catalogState() == Store::CatalogState::Missing) {
        m_heading->setText(tr("No Apps Yet"));
        m_text->setText(tr("The list of apps hasn't come from the update server yet. Check the network "
                           "connection and try again."));
    } else {
        m_heading->setText(tr("No Apps Yet"));
        m_text->setText(tr("The update server doesn't offer any apps yet."));
    }
    m_text->setVisible(!m_text->text().empty());
    content()->requestLayout();
}

} // namespace store
