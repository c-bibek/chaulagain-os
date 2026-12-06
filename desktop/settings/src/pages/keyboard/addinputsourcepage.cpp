// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include <algorithm>
#include <memory>
#include <optional>
#include <string>
#include <vector>

#include <unicode/ucasemap.h>

#include "base/event_loop.h"
#include "base/i18n.h"
#include "pages/input/checkrow.h"
#include "pages/keyboard/inputsources.h"
#include "ui/label.h"
#include "ui/list_view.h"
#include "ui/cell_layout.h"
#include "ui/theme.h"
#include "widgets/card.h"
#include "widgets/metrics.h"
#include "widgets/searchfield.h"
#include "window/page.h"
#include "window/pagelist.h"
#include "window/settingswindow.h"

using namespace danphe;
using namespace danphe::ui;
using danphe::i18n::tr;

namespace settings {

// Unicode's default lower case, as JavaScript's toLowerCase() gives it.
static std::string lowerCase(const std::string& text)
{
    UErrorCode status = U_ZERO_ERROR;
    std::unique_ptr<UCaseMap, decltype(&ucasemap_close)> map(ucasemap_open("", 0, &status), ucasemap_close);
    if (U_FAILURE(status))
        return text;
    std::string result(text.size() + 16, '\0');
    int32_t length = ucasemap_utf8ToLower(map.get(), result.data(), int32_t(result.size()), text.data(),
                                          int32_t(text.size()), &status);
    if (status == U_BUFFER_OVERFLOW_ERROR) {
        status = U_ZERO_ERROR;
        result.resize(size_t(length));
        length = ucasemap_utf8ToLower(map.get(), result.data(), int32_t(result.size()), text.data(),
                                      int32_t(text.size()), &status);
    }
    if (U_FAILURE(status))
        return text;
    result.resize(size_t(length));
    return result;
}

static std::string trimmed(const std::string& text)
{
    const auto space = [](unsigned char c) { return c == ' ' || (c >= '\t' && c <= '\r'); };
    size_t start = 0;
    size_t end = text.size();
    while (start < end && space(text[start]))
        ++start;
    while (end > start && space(text[end - 1]))
        --end;
    return text.substr(start, end - start);
}

namespace {

// The input sources that can be added, with a note over them while nothing
// matches.
class SourceList : public View
{
public:
    SourceList()
    {
        m_list = addChild<ListView>();
        m_list->setCornerRadius(Theme::current().bigRadius);
        m_list->setElastic(false);
        m_list->setRowHeight(metrics::rowHeight);
        m_empty = addChild<Label>(tr("No input sources found"));
        m_empty->setName("addinputsource:empty");
        m_empty->setVisible(false);
    }

    ListView* list() const { return m_list; }
    void setEmpty(bool empty) { m_empty->setVisible(empty); }

protected:
    void layout() override
    {
        const RectF bounds = localRect();
        m_list->setGeometry(bounds);
        m_empty->setColor(Theme::current().disabledText);
        const SizeF size = m_empty->sizeHint();
        m_empty->setGeometry({rounding::centeredStart(bounds.width, size.width),
                              rounding::centeredStart(bounds.height, size.height), size.width, size.height});
    }

private:
    ListView* m_list;
    Label* m_empty;
};

// Every keyboard layout and input method not yet among the input sources,
// searched by name or id; the one clicked is added, and Keyboard shows again.
class AddInputSourcePage : public Page
{
public:
    explicit AddInputSourcePage(SettingsWindow& window)
        : Page(window, tr("Add Input Source"))
    {
        // The list scrolls, not the page.
        setScrollDirections(false, false);
        content()->setSpacing(metrics::l);

        m_search = content()->addChild<SearchField>();
        m_search->setName("addinputsource:search");
        m_search->setPlaceholder(tr("Search input sources"));
        m_search->setLayoutHints({.fillWidth = true});
        m_search->onTextChanged = [this] {
            filter();
            m_sourceList->list()->setScrollPosition({0, 0});
        };

        Card* card = content()->addChild<Card>(Card::Style::List);
        card->setLayoutHints({.fillWidth = true, .fillHeight = true});
        m_sourceList = card->addChild<SourceList>();
        m_sourceList->setName("addinputsource:list");
        m_sourceList->setLayoutHints({.fillWidth = true, .fillHeight = true});
        ListView* list = m_sourceList->list();
        list->createItem = [] { return std::make_unique<CheckRow>(); };
        list->bindItem = [this](View* item, size_t row) {
            auto* check = static_cast<CheckRow*>(item);
            const InputSource& source = m_shown[row];
            check->setViewIndex(m_sourceList->list(), int(row));
            check->setText(source.name);
            check->onClicked = [this, id = source.id] {
                m_sources.add(id);
                // Going back replaces this page, so not from inside its row.
                base::EventLoop::current()->post([&window = settingsWindow()] { window.goBack(); });
            };
        };

        m_catalog = m_sources.catalog();
        m_changed = m_sources.changed.connect([this] {
            m_catalog = m_sources.catalog();
            filter();
        });
        filter();
    }

private:
    void filter()
    {
        const std::string query = lowerCase(trimmed(m_search->text()));
        m_shown.clear();
        for (const InputSource& source : m_catalog) {
            if (query.empty() || lowerCase(source.name).find(query) != std::string::npos
                || lowerCase(source.id).find(query) != std::string::npos)
                m_shown.push_back(source);
        }
        m_sourceList->list()->setRowCount(m_shown.size());
        m_sourceList->list()->reload();
        m_sourceList->setEmpty(m_shown.empty());
    }

    InputSources& m_sources = InputSources::shared();
    base::Subscription m_changed;
    SearchField* m_search;
    SourceList* m_sourceList;
    std::vector<InputSource> m_catalog;
    std::vector<InputSource> m_shown;
};

} // namespace

static const PageRegistration registration("addinputsource", [](SettingsWindow& window) -> std::unique_ptr<Page> {
    return std::make_unique<AddInputSourcePage>(window);
});

} // namespace settings
