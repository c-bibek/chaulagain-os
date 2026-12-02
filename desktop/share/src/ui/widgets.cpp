// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "widgets.h"

#include "icons.h"

#include "ui/event.h"
#include "ui/painter.h"
#include "ui/path.h"
#include "ui/theme.h"

#include <algorithm>
#include <cmath>

using namespace danphe;
using ui::Color;
using ui::ColorId;

namespace look {

Color color(ColorId id)
{
    return ui::ColorRecipe(id).resolve();
}

Color accent()
{
    return color(ColorId::Highlight);
}

Color good()
{
    return ui::Theme::current().darkMode ? Color{60, 196, 99, 255} : Color{35, 160, 71, 255};
}

Color bad()
{
    return ui::Theme::current().darkMode ? Color{255, 107, 124, 255} : Color{224, 71, 90, 255};
}

Color withAlpha(Color color, double alpha)
{
    color.a = uint8_t(std::clamp(alpha, 0.0, 1.0) * color.a + 0.5);
    return color;
}

void registerGlyphs()
{
    static bool registered = false;
    if (registered)
        return;
    registered = true;
    for (const auto& [name, svg] : embeddedIcons())
        ui::Icon::registerGlyph(glyph(std::string(name)), std::string(svg));
}

std::string glyph(const std::string& name)
{
    return "danphe-share-" + name;
}

std::string deviceGlyph(const std::string& kind)
{
    if (kind == "phone" || kind == "tablet" || kind == "laptop")
        return glyph(kind);
    return glyph("device");
}

ui::Label* addLabel(ui::View* parent, std::string text, double pointSize, ui::ColorRecipe color, int weight)
{
    auto* label = parent->addChild<ui::Label>(std::move(text));
    label->setFontSize(points(pointSize));
    label->setColor(color);
    if (weight)
        label->setWeight(weight);
    return label;
}

} // namespace look

// ---- Pressable ----

void Pressable::pointerEnter()
{
    m_hovered = true;
    requestPaint();
}

void Pressable::pointerLeave()
{
    m_hovered = false;
    m_pressed = false;
    requestPaint();
}

void Pressable::pointerPress(const ui::PointerEvent& event)
{
    if (event.button != ui::MouseButton::Left)
        return;
    m_pressed = true;
    requestPaint();
}

void Pressable::pointerRelease(const ui::PointerEvent& event)
{
    const bool clicked = m_pressed && localRect().contains(event.position);
    m_pressed = false;
    requestPaint();
    if (clicked && onClicked)
        onClicked();
}

void Pressable::enabledChanged()
{
    if (!isEnabled()) {
        m_pressed = false;
        m_hovered = false;
    }
    requestPaint();
}

// ---- PushButton ----

PushButton::PushButton(std::string text, bool prominent)
    : m_label(look::addLabel(this, std::move(text), 9.5, ColorId::Text, 600))
    , m_prominent(prominent)
{
    m_label->setVerticallyCentered(true);
    updateColors();
}

void PushButton::setText(std::string text)
{
    m_label->setText(std::move(text));
    requestLayout();
}

void PushButton::setProminent(bool prominent)
{
    m_prominent = prominent;
    updateColors();
    requestPaint();
}

ui::SizeF PushButton::sizeHint() const
{
    return {m_label->sizeHint().width + 24, 28};
}

void PushButton::layout()
{
    const ui::SizeF text = m_label->sizeHint();
    m_label->setGeometry({(localRect().width - text.width) / 2, 0, text.width, localRect().height});
}

void PushButton::paint(ui::Painter& painter)
{
    Color fill;
    if (m_prominent) {
        fill = look::accent();
        if (m_pressed)
            fill = look::withAlpha(fill, 0.8);
    } else {
        fill = look::color(m_pressed ? ColorId::ButtonBackgroundPressed
                                     : m_hovered ? ColorId::ButtonBackgroundHovered : ColorId::ButtonBackground);
    }
    if (!isEnabled())
        fill = look::withAlpha(fill, 0.5);
    painter.fillRoundedRect(localRect(), 8, fill);
}

void PushButton::enabledChanged()
{
    Pressable::enabledChanged();
    updateColors();
}

void PushButton::updateColors()
{
    if (m_prominent)
        m_label->setColor(ColorId::HighlightedText);
    else
        m_label->setColor(isEnabled() ? ui::ColorRecipe(ColorId::Text) : ui::ColorRecipe(ColorId::DisabledText));
}

// ---- LinkButton ----

LinkButton::LinkButton(std::string text)
    : m_label(look::addLabel(this, std::move(text), 9.5, ColorId::Highlight, 600))
{
    m_label->setVerticallyCentered(true);
}

void LinkButton::setText(std::string text)
{
    m_label->setText(std::move(text));
    requestLayout();
}

ui::SizeF LinkButton::sizeHint() const
{
    return {m_label->sizeHint().width + 8, 24};
}

void LinkButton::layout()
{
    m_label->setGeometry({4, 0, localRect().width - 8, localRect().height});
}

// ---- Avatar ----

Avatar::Avatar(std::string glyph, double size)
    : m_icon(addChild<ui::Icon>(std::move(glyph), std::round(size * 0.42)))
    , m_size(size)
{
    m_icon->setColor(ColorId::Text);
}

void Avatar::setGlyph(std::string glyph)
{
    m_icon->setIconName(std::move(glyph));
}

void Avatar::setProgress(double progress)
{
    if (progress == m_progress)
        return;
    m_progress = progress;
    requestPaint();
}

void Avatar::setOwn(bool own)
{
    m_own = own;
    requestPaint();
}

void Avatar::setDone(bool done)
{
    m_done = done;
    requestPaint();
}

void Avatar::setHighlighted(bool highlighted)
{
    if (highlighted == m_highlighted)
        return;
    m_highlighted = highlighted;
    requestPaint();
}

void Avatar::layout()
{
    const double icon = std::round(m_size * 0.42);
    m_icon->setGeometry({(localRect().width - icon) / 2, (localRect().height - icon) / 2, icon, icon});
}

void Avatar::paint(ui::Painter& painter)
{
    const ui::RectF plate = localRect().adjusted(6, 6, -6, -6);
    const bool dark = ui::Theme::current().darkMode;
    painter.drawShadow(plate, plate.width / 2, 6, Color{0, 0, 0, uint8_t(dark ? 90 : 34)}, {0, 2});
    painter.fillEllipse(plate, look::color(ColorId::SecondBackground));
    if (m_own) {
        // The Danphe's colours, round the plate.
        static constexpr Color kSheen[] = {{31, 181, 168, 255}, {51, 133, 255, 255}, {130, 102, 255, 255},
                                           {217, 115, 58, 255}};
        const ui::RectF ring = plate.adjusted(1.5, 1.5, -1.5, -1.5);
        for (int i = 0; i < 4; ++i) {
            ui::Path arc;
            arc.arcTo(ring, 90 - i * 90.0, -92);
            painter.strokePath(arc, kSheen[i], 3, ui::LineCap::Butt);
        }
    } else {
        painter.strokeRoundedRect(plate, plate.width / 2, look::color(ColorId::Separator), 1);
    }
    if (m_done)
        painter.strokeRoundedRect(plate.adjusted(-2, -2, 2, 2), plate.width / 2 + 2, look::good(), 2);
    if (m_highlighted)
        painter.strokeRoundedRect(plate.adjusted(-4, -4, 4, 4), plate.width / 2 + 4, look::accent(), 3);
    if (m_progress >= 0) {
        const ui::RectF ring = plate.adjusted(-4, -4, 4, 4);
        ui::Path track;
        track.addEllipse(ring);
        painter.strokePath(track, look::withAlpha(look::accent(), 0.18), 3.5);
        if (m_progress > 0) {
            ui::Path done;
            done.arcTo(ring, 90, -360 * std::min(m_progress, 1.0));
            painter.strokePath(done, look::accent(), 3.5);
        }
    }
}
