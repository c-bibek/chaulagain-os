// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "controls.h"
#include "icons.h"

#include "ui/cell_layout.h"
#include "ui/painter.h"
#include "ui/theme.h"
#include "ui/window.h"

#include <algorithm>
#include <cmath>

using namespace danphe::ui;
using namespace std::chrono_literals;

namespace look {

void registerGlyphs()
{
    static bool registered = false;
    if (registered)
        return;
    registered = true;
    for (const auto& [name, svg] : embeddedIcons())
        Icon::registerGlyph(glyph(std::string(name)), std::string(svg));
}

std::string glyph(const std::string& name)
{
    return "camera-" + name;
}

Label* addLabel(View* parent, std::string text, double pointSize, std::optional<Color> color, int weight)
{
    auto* label = parent->addChild<Label>(std::move(text));
    if (pointSize > 0)
        label->setFontSize(points(pointSize));
    if (color)
        label->setColor(*color);
    if (weight)
        label->setWeight(weight);
    label->setElide(Label::Elide::None);
    return label;
}

} // namespace look

Motion::Motion(double value, std::chrono::milliseconds duration, Animation::Easing easing)
    : m_duration(duration)
    , m_easing(easing)
    , m_value(value)
    , m_from(value)
    , m_to(value)
{
}

Motion::~Motion() = default;

void Motion::jumpTo(double value)
{
    if (m_animation)
        m_animation->stop();
    m_from = m_to = m_value = value;
    if (onChange)
        onChange();
}

void Motion::moveTo(View* owner, double target)
{
    if (target == m_to)
        return;
    Window* window = owner ? owner->window() : nullptr;
    if (!window) {
        jumpTo(target);
        return;
    }
    if (!m_animation || m_window != window) {
        m_animation = std::make_unique<Animation>(window);
        m_window = window;
        m_animation->setDuration(m_duration);
        m_animation->setEasing(m_easing);
        m_animation->onUpdate = [this](double t) {
            m_value = m_from + (m_to - m_from) * t;
            if (onChange)
                onChange();
        };
    }
    m_animation->stop();
    m_from = m_value;
    m_to = target;
    m_animation->start();
}

void Pressable::pointerEnter()
{
    m_hovered = true;
    requestPaint();
}

void Pressable::pointerLeave()
{
    m_hovered = false;
    requestPaint();
}

void Pressable::pointerPress(const PointerEvent& event)
{
    if (event.button != MouseButton::Left)
        return;
    m_pressed = true;
    requestPaint();
}

void Pressable::pointerRelease(const PointerEvent& event)
{
    if (!m_pressed)
        return;
    m_pressed = false;
    requestPaint();
    if (localRect().contains(event.position) && onClicked) {
        // A copy: the handler may replace it.
        const std::function<void()> clicked = onClicked;
        clicked();
    }
}

void Pressable::enabledChanged()
{
    m_pressed = false;
    requestPaint();
}

GlyphButton::GlyphButton(std::string glyph, double iconSize)
    : m_glyph(glyph)
    , m_icon(addChild<Icon>(look::glyph(glyph), iconSize))
    , m_badge(look::addLabel(this, {}, 9.5, look::white(), 600))
    , m_iconSize(iconSize)
{
    m_icon->setColor(look::white());
    m_badge->setVisible(false);
    m_badge->setFontFeatures({{"tnum", 1}});
    m_tipTimer.setSingleShot(true);
    m_tipTimer.onTimeout = [this] {
        if (!m_hovered || m_pressed || m_tip.empty() || !window())
            return;
        window()->pinToolTip(this, localRect(), m_tip);
        m_tipShown = true;
    };
}

void GlyphButton::setGlyph(std::string glyph)
{
    if (glyph == m_glyph)
        return;
    m_icon->setIconName(look::glyph(glyph));
    m_glyph = std::move(glyph);
}

void GlyphButton::setOn(bool on)
{
    if (m_on == on)
        return;
    m_on = on;
    requestPaint();
}

void GlyphButton::setTip(std::string tip)
{
    m_tip = std::move(tip);
}

void GlyphButton::setBadge(std::string badge)
{
    if (badge == m_badge->text())
        return;
    m_badge->setVisible(!badge.empty());
    m_badge->setText(std::move(badge));
    requestLayout();
    if (parent())
        parent()->requestLayout();
}

const std::string& GlyphButton::badge() const
{
    return m_badge->text();
}

SizeF GlyphButton::sizeHint() const
{
    if (!m_badge->isVisible())
        return {36, 36};
    return {std::ceil(10 + m_iconSize + 4 + m_badge->sizeHint().width + 12), 36};
}

void GlyphButton::layout()
{
    const RectF rect = localRect();
    if (!m_badge->isVisible()) {
        m_icon->setGeometry({rounding::centeredStart(rect.width, m_iconSize), rounding::centeredStart(rect.height, m_iconSize),
                             m_iconSize, m_iconSize});
        return;
    }
    const SizeF badge = m_badge->sizeHint();
    m_icon->setGeometry({10, rounding::centeredStart(rect.height, m_iconSize), m_iconSize, m_iconSize});
    m_badge->setGeometry({10 + m_iconSize + 4, rounding::centeredStart(rect.height, std::ceil(badge.height)),
                          std::ceil(badge.width), std::ceil(badge.height)});
}

void GlyphButton::paint(Painter& painter)
{
    const RectF rect = localRect();
    const double alpha = m_pressed ? 0.24 : m_on ? 0.16 : m_hovered ? 0.1 : 0;
    if (alpha > 0)
        painter.drawRoundedRect(rect, {rect.height / 2, 0, Corners::Circular}, look::white(alpha));
}

void GlyphButton::pointerEnter()
{
    Pressable::pointerEnter();
    if (!m_tip.empty())
        m_tipTimer.start(700ms);
}

void GlyphButton::pointerLeave()
{
    Pressable::pointerLeave();
    hideTip();
}

void GlyphButton::pointerPress(const PointerEvent& event)
{
    hideTip();
    Pressable::pointerPress(event);
}

void GlyphButton::enabledChanged()
{
    Pressable::enabledChanged();
    setOpacity(isEnabled() ? 1 : 0.35);
    hideTip();
}

void GlyphButton::hideTip()
{
    m_tipTimer.stop();
    if (m_tipShown && window())
        window()->unpinToolTip(this);
    m_tipShown = false;
}

TextButton::TextButton(std::string text, bool prominent)
    : m_label(look::addLabel(this, std::move(text), 0, look::white(), 500))
    , m_prominent(prominent)
{
}

void TextButton::setText(std::string text)
{
    m_label->setText(std::move(text));
    requestLayout();
}

SizeF TextButton::sizeHint() const
{
    return {std::ceil(m_label->sizeHint().width) + 28, 30};
}

void TextButton::layout()
{
    m_label->setTextAlignment(Label::TextAlignment::Center);
    m_label->setVerticallyCentered(true);
    m_label->setGeometry(localRect());
}

void TextButton::paint(Painter& painter)
{
    const RectF rect = localRect();
    Color fill;
    if (m_prominent) {
        const Color highlight = Theme::current().highlight;
        fill = m_pressed ? highlight.darker(1.15) : m_hovered ? highlight.lighter(1.08) : highlight;
    } else {
        fill = look::white(m_pressed ? 0.3 : m_hovered ? 0.22 : 0.15);
    }
    painter.drawRoundedRect(rect, {rect.height / 2, 0, Corners::Circular}, fill);
}

ShutterButton::ShutterButton()
    : m_red(0, 220ms)
    , m_square(0, 240ms)
    , m_press(0, 90ms)
{
    for (Motion* motion : {&m_red, &m_square, &m_press})
        motion->onChange = [this] { requestPaint(); };
}

void ShutterButton::setLook(Look look)
{
    if (m_look == look)
        return;
    m_look = look;
    m_red.moveTo(this, look == Look::Photo ? 0 : 1);
    m_square.moveTo(this, look == Look::Recording ? 1 : 0);
    requestPaint();
}

static Color mix(Color a, Color b, double t)
{
    const auto channel = [t](uint8_t from, uint8_t to) { return uint8_t(std::lround(from + (to - from) * t)); };
    return {channel(a.r, b.r), channel(a.g, b.g), channel(a.b, b.b), channel(a.a, b.a)};
}

void ShutterButton::paint(Painter& painter)
{
    const RectF rect = localRect();
    const double side = std::min(rect.width, rect.height);
    const RectF ring{rounding::centeredStart(rect.width, side), rounding::centeredStart(rect.height, side), side, side};
    painter.strokeRoundedRect(ring, side / 2, look::white(m_hovered ? 1 : 0.9), std::max(1, int(std::lround(3 * painter.scale()))));

    // Inside the ring and a gap: a disc, or a rounded square while recording.
    const double disc = side - 14;
    const double square = side * 0.36;
    const double shape = (disc + (square - disc) * m_square.value()) * (1 - 0.08 * m_press.value());
    const double radius = shape / 2 + (6 - shape / 2) * m_square.value();
    const Color colour = mix(look::white(), look::kRecord, m_red.value());
    const RectF inner{ring.x + (side - shape) / 2, ring.y + (side - shape) / 2, shape, shape};
    painter.fillRoundedRect(inner, radius, m_hovered && !m_pressed ? colour.lighter(1.04) : colour);
}

void ShutterButton::pointerPress(const PointerEvent& event)
{
    Pressable::pointerPress(event);
    if (m_pressed)
        m_press.moveTo(this, 1);
}

void ShutterButton::pointerRelease(const PointerEvent& event)
{
    m_press.moveTo(this, 0);
    Pressable::pointerRelease(event);
}

void ShutterButton::pointerEnter()
{
    Pressable::pointerEnter();
}

void ShutterButton::pointerLeave()
{
    Pressable::pointerLeave();
}

void ShutterButton::enabledChanged()
{
    Pressable::enabledChanged();
    m_press.jumpTo(0);
    setOpacity(isEnabled() ? 1 : 0.4);
}

ThumbnailButton::ThumbnailButton()
    : m_badge(addChild<Icon>(look::glyph("video"), 12))
    , m_arrival(1, 260ms)
{
    setName("thumbnail");
    m_badge->setColor(look::white());
    m_badge->setVisible(false);
    m_arrival.onChange = [this] { requestPaint(); };
}

void ThumbnailButton::setPicture(Image picture, bool video)
{
    m_picture = std::move(picture);
    m_video = video;
    m_badge->setVisible(video && !m_picture.isNull());
    m_arrival.jumpTo(0.55);
    m_arrival.moveTo(this, 1);
    requestPaint();
}

void ThumbnailButton::layout()
{
    const RectF rect = localRect();
    m_badge->setGeometry({7, rect.height - 7 - 12, 12, 12});
}

void ThumbnailButton::paint(Painter& painter)
{
    const RectF rect = localRect();
    if (m_picture.isNull()) {
        painter.strokeRoundedRect(rect, 10, look::white(0.14), 1);
        return;
    }
    // Grows from the middle as it arrives.
    const double grown = m_arrival.value();
    const RectF box{rect.x + rect.width * (1 - grown) / 2, rect.y + rect.height * (1 - grown) / 2, rect.width * grown,
                    rect.height * grown};
    painter.save();
    painter.clipRoundedRect(box, 10 * grown);
    // Filling the box, cut to it.
    const double scale = std::max(box.width / m_picture.width(), box.height / m_picture.height());
    const double width = m_picture.width() * scale;
    const double height = m_picture.height() * scale;
    painter.drawImage(m_picture, {box.x + (box.width - width) / 2, box.y + (box.height - height) / 2, width, height});
    if (m_video)
        painter.fillRect({box.x, box.bottom() - 26, box.width, 26}, look::black(0.35));
    if (m_pressed)
        painter.fillRect(box, look::black(0.25));
    else if (m_hovered)
        painter.fillRect(box, look::white(0.1));
    painter.restore();
    painter.strokeRoundedRect(box, 10 * grown, look::white(0.28), 1);
}
