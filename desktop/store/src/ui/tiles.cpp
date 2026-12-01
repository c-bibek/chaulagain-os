// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "tiles.h"

#include <algorithm>
#include <cmath>

#include "appicon.h"
#include "base/i18n.h"
#include "colors.h"
#include "metrics.h"
#include "pillbutton.h"
#include "ui/color_provider.h"
#include "ui/label.h"
#include "ui/painter.h"
#include "ui/theme.h"

using namespace danphe::ui;
using danphe::i18n::tr;

namespace store {

ButtonState buttonState(const Store& store, const App& app)
{
    ButtonState state;
    if (const Task* task = store.task(app.id)) {
        state.progress = task->phase() == Task::Phase::Waiting ? -1 : task->progress();
        state.cancellable = task->canCancel();
        return state;
    }
    switch (store.action(app)) {
    case Store::Action::Get:
        // TRANSLATORS: the button that installs an app.
        state.text = tr("Get");
        break;
    case Store::Action::Update:
        state.text = tr("Update");
        break;
    case Store::Action::Open:
        state.text = tr("Open");
        state.enabled = !app.desktopId.empty();
        break;
    }
    return state;
}

void applyButtonState(PillButton& button, const ButtonState& state)
{
    if (!state.text.empty())
        button.setText(state.text);
    button.setProgress(state.progress);
    button.setCancellable(state.cancellable);
    button.setEnabled(state.enabled);
    button.setToolTip(state.cancellable ? tr("Stop") : std::string());
}

AppTile::AppTile(const App& app)
    : m_id(app.id)
{
    setName("tile:" + app.id);
    setTracksHover(true);
    m_icon = addChild<AppIcon>(metrics::tileIcon);
    m_name = addChild<Label>(app.name);
    m_name->setName("tile:" + app.id + ":name");
    m_name->setWeight(600);
    m_name->setFontSize(metrics::points(10));
    m_summary = addChild<Label>(app.summary);
    m_summary->setName("tile:" + app.id + ":summary");
    m_summary->setWrap(true);
    m_summary->setMaximumLineCount(2);
    m_button = addChild<PillButton>();
    m_button->setName("tile:" + app.id + ":action");
    m_icon->setApp(app);
}

void AppTile::update(const Store& store)
{
    const App* app = store.find(m_id);
    if (!app)
        return;
    m_name->setText(app->name);
    m_summary->setText(app->summary);
    m_icon->setApp(*app);
    applyButtonState(*m_button, buttonState(store, *app));
    requestLayout();
}

void AppTile::layout()
{
    const Theme& theme = Theme::current();
    const double width = geometry().width;
    const double height = geometry().height;
    const double padding = metrics::tilePadding;
    const double icon = metrics::tileIcon;
    m_icon->setGeometry({padding, std::round((height - icon) / 2), icon, icon});

    const SizeF button = m_button->sizeHint();
    const double buttonX = width - padding - button.width;
    m_button->setGeometry({buttonX, std::round((height - button.height) / 2), button.width, button.height});

    const double textX = padding + icon + metrics::m;
    const double textWidth = std::max(0.0, buttonX - metrics::m - textX);
    const double nameHeight = m_name->sizeHint().height;
    const double summaryHeight = m_summary->text().empty() ? 0 : m_summary->heightForWidth(textWidth);
    const double gap = summaryHeight > 0 ? 2 : 0;
    const double top = std::round((height - nameHeight - gap - summaryHeight) / 2);
    m_name->setGeometry({textX, top, textWidth, nameHeight});
    m_summary->setGeometry({textX, top + nameHeight + gap, textWidth, summaryHeight});
    m_summary->setColor(theme.disabledText);
}

void AppTile::paint(Painter& painter)
{
    const Theme& theme = Theme::current();
    StoreColor fill = StoreColor::TileBackground;
    if (m_pressed && isHovered())
        fill = StoreColor::TilePressed;
    else if (isHovered())
        fill = StoreColor::TileHovered;
    painter.drawRoundedRect(localRect(), {theme.bigRadius, 0, themeCorners()}, color(fill));
}

void AppTile::hoverChanged()
{
    requestPaint();
}

void AppTile::pointerPress(const PointerEvent& event)
{
    if (event.button != MouseButton::Left)
        return;
    m_pressed = true;
    requestPaint();
}

void AppTile::pointerRelease(const PointerEvent& event)
{
    if (!m_pressed)
        return;
    m_pressed = false;
    requestPaint();
    if (localRect().contains(event.position) && onActivated)
        onActivated();
}

TileGrid::TileGrid()
{
    setLayoutHints({.fillWidth = true, .margins = {}});
}

int TileGrid::columns(double width) const
{
    return std::max(1, int(std::floor((width + metrics::tileSpacing) / (metrics::tileMinimumWidth + metrics::tileSpacing))));
}

int TileGrid::visibleCount() const
{
    return int(std::count_if(children().begin(), children().end(), [](const auto& child) { return child->isVisible(); }));
}

SizeF TileGrid::sizeHint() const
{
    return {metrics::tileMinimumWidth, heightForWidth(metrics::tileMinimumWidth)};
}

double TileGrid::heightForWidth(double width) const
{
    const int count = visibleCount();
    if (count == 0)
        return 0;
    const int perRow = columns(width);
    const int rows = (count + perRow - 1) / perRow;
    return rows * metrics::tileHeight + (rows - 1) * metrics::tileSpacing;
}

void TileGrid::layout()
{
    const double width = geometry().width;
    const int perRow = columns(width);
    const double tileWidth = std::floor((width - (perRow - 1) * metrics::tileSpacing) / perRow);
    int index = 0;
    for (const auto& child : children()) {
        if (!child->isVisible())
            continue;
        const int column = index % perRow;
        const int row = index / perRow;
        // The last column takes what rounding left, so the right edges line up.
        const double x = column * (tileWidth + metrics::tileSpacing);
        const double w = column == perRow - 1 ? width - x : tileWidth;
        child->setGeometry({x, row * (metrics::tileHeight + metrics::tileSpacing), w, metrics::tileHeight});
        ++index;
    }
}

} // namespace store
