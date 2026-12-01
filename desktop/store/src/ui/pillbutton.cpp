// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "pillbutton.h"

#include <algorithm>
#include <cmath>

#include "colors.h"
#include "metrics.h"
#include "ui/color_provider.h"
#include "ui/keys.h"
#include "ui/label.h"
#include "ui/painter.h"
#include "ui/path.h"
#include "ui/progress_bar.h"
#include "ui/theme.h"

using namespace danphe::ui;

namespace store {

static constexpr double kRingWidth = 2.5;
static constexpr double kStopSquare = 7;
static constexpr double kBusySize = 18;

PillButton::PillButton(Style style, double height)
    : m_style(style)
    , m_height(height)
{
    m_label = addChild<Label>();
    m_label->setTextAlignment(Label::TextAlignment::Center);
    m_label->setVerticallyCentered(true);
    m_label->setWeight(600);
    m_label->setFadesWhenDisabled(false);
    m_label->setElide(Label::Elide::None);
    m_busy = addChild<BusyIndicator>();
    m_busy->setVisible(false);
    m_busy->setRunning(false);
}

PillButton::~PillButton() = default;

void PillButton::setText(std::string text)
{
    if (text == m_label->text())
        return;
    m_label->setText(std::move(text));
    requestLayout();
}

const std::string& PillButton::text() const
{
    return m_label->text();
}

void PillButton::setProgress(std::optional<int> progress)
{
    if (progress == m_progress)
        return;
    const bool indeterminate = progress && *progress < 0;
    m_progress = progress;
    m_label->setVisible(!progress);
    m_busy->setVisible(indeterminate);
    m_busy->setRunning(indeterminate);
    if (progress)
        m_pressed = false;
    requestLayout();
    requestPaint();
}

void PillButton::setCancellable(bool cancellable)
{
    if (cancellable == m_cancellable)
        return;
    m_cancellable = cancellable;
    requestPaint();
}

SizeF PillButton::sizeHint() const
{
    const SizeF text = m_label->sizeHint();
    return {std::max(metrics::pillMinimumWidth, std::ceil(text.width) + 2 * metrics::pillPadding), m_height};
}

bool PillButton::acceptsPointer() const
{
    return !m_progress || m_cancellable;
}

RectF PillButton::ringRect() const
{
    const double size = metrics::progressRing;
    return {std::round((geometry().width - size) / 2), std::round((geometry().height - size) / 2), size, size};
}

void PillButton::layout()
{
    const double size = m_style == Style::Prominent ? metrics::points(10) : metrics::points(9);
    m_label->setFontSize(size);
    const bool enabled = isEnabled();
    const StoreColor text = m_style == Style::Prominent ? StoreColor::ProminentPillText : StoreColor::PillText;
    m_label->setColor(enabled ? ColorRecipe(text) : withAlpha(text, 0.45));
    m_label->setGeometry(localRect().adjusted(metrics::pillPadding / 2, 0, -metrics::pillPadding / 2, 0));
    const RectF ring = ringRect();
    m_busy->setGeometry({ring.x + (ring.width - kBusySize) / 2, ring.y + (ring.height - kBusySize) / 2, kBusySize,
                         kBusySize});
    m_busy->setColor(color(StoreColor::PillText));
}

void PillButton::paint(Painter& painter)
{
    if (m_progress) {
        if (*m_progress < 0)
            return;
        const RectF ring = ringRect();
        const double inset = kRingWidth / 2;
        const RectF circle = ring.adjusted(inset, inset, -inset, -inset);
        Path track;
        track.arcTo(circle, 90, 360);
        painter.strokePath(track, color(StoreColor::ProgressTrack), kRingWidth);
        const double share = std::clamp(*m_progress, 0, 100) / 100.0;
        if (share > 0) {
            Path arc;
            // From twelve o'clock, clockwise.
            arc.arcTo(circle, 90, -360 * share);
            painter.strokePath(arc, color(StoreColor::PillText), kRingWidth, LineCap::Round);
        }
        if (m_cancellable) {
            const RectF stop{ring.x + (ring.width - kStopSquare) / 2, ring.y + (ring.height - kStopSquare) / 2,
                             kStopSquare, kStopSquare};
            Color fill = color(StoreColor::PillText);
            if (m_pressed)
                fill = fill.withAlpha(0.6);
            painter.fillRoundedRect(stop, 1.5, fill);
        }
        return;
    }

    const bool prominent = m_style == Style::Prominent;
    const bool down = m_pressed && m_hovered && isEnabled();
    Color fill = color(prominent ? (down ? StoreColor::ProminentPillBackgroundPressed : StoreColor::ProminentPillBackground)
                                 : (down ? StoreColor::PillBackgroundPressed : StoreColor::PillBackground));
    if (!isEnabled())
        fill = fill.withAlpha(fill.a / 255.0 * 0.5);
    const double radius = geometry().height / 2;
    painter.drawRoundedRect(localRect(), {radius, 0, Corners::Circular}, fill, hasVisibleFocus() ? 1 / painter.scale() : 0,
                            hasVisibleFocus() ? color(ColorId::ButtonFocusRing) : Color{0, 0, 0, 0});
}

void PillButton::enabledChanged()
{
    requestLayout();
    requestPaint();
}

void PillButton::pointerEnter()
{
    m_hovered = true;
    requestPaint();
}

void PillButton::pointerLeave()
{
    m_hovered = false;
    requestPaint();
}

void PillButton::pointerPress(const PointerEvent& event)
{
    if (event.button != MouseButton::Left)
        return;
    m_pressed = true;
    m_hovered = true;
    requestPaint();
}

void PillButton::pointerRelease(const PointerEvent& event)
{
    if (!m_pressed)
        return;
    m_pressed = false;
    requestPaint();
    if (!localRect().contains(event.position))
        return;
    if (m_progress && !m_cancellable)
        return;
    if (onClicked)
        onClicked();
}

bool PillButton::keyPress(const KeyEvent& event)
{
    if (event.modifiers != NoModifier || m_progress)
        return false;
    if (event.key == key::Space || event.key == key::Return || event.key == key::KeypadEnter) {
        if (onClicked)
            onClicked();
        return true;
    }
    return false;
}

} // namespace store
