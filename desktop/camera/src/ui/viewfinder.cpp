// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "viewfinder.h"

#include "ui/cell_layout.h"
#include "ui/painter.h"

#include <algorithm>
#include <cmath>
#include <cstdio>

using namespace danphe::ui;
using namespace std::chrono_literals;

static constexpr double kCornerRadius = 14;

StatePage::StatePage()
    : m_icon(addChild<Icon>(std::string(), 44))
    , m_title(look::addLabel(this, {}, 14, look::white(), 600))
    , m_detail(look::addLabel(this, {}, 0, look::white(0.62)))
    , m_action(addChild<TextButton>(std::string(), true))
{
    setName("statePage");
    m_icon->setColor(look::white(0.42));
    m_title->setName("statePage:title");
    m_title->setTextAlignment(Label::TextAlignment::Center);
    m_detail->setName("statePage:detail");
    m_detail->setTextAlignment(Label::TextAlignment::Center);
    m_detail->setWrap(true);
    m_action->setName("statePage:action");
    m_action->onClicked = [this] {
        if (onAction) {
            const std::function<void()> action = onAction;
            action();
        }
    };
}

void StatePage::show(const std::string& glyph, std::string title, std::string detail, std::string action)
{
    m_icon->setIconName(look::glyph(glyph));
    m_title->setText(std::move(title));
    m_detail->setText(std::move(detail));
    m_detail->setVisible(!m_detail->text().empty());
    m_action->setText(action);
    m_action->setVisible(!action.empty());
    setVisible(true);
    requestLayout();
}

void StatePage::layout()
{
    const double width = geometry().width;
    const double height = geometry().height;
    const double textWidth = std::max(0.0, std::min(width - 48, 380.0));
    const double titleHeight = std::ceil(m_title->sizeHint().height);
    const double detailHeight = m_detail->isVisible() ? std::ceil(m_detail->heightForWidth(textWidth)) : 0;
    const SizeF action = m_action->isVisible() ? m_action->sizeHint() : SizeF{};
    const double total = 44 + 14 + titleHeight + (detailHeight > 0 ? 6 + detailHeight : 0)
            + (action.height > 0 ? 18 + action.height : 0);
    double y = rounding::centeredStart(height, total);
    m_icon->setGeometry({rounding::centeredStart(width, 44), y, 44, 44});
    y += 44 + 14;
    const double left = rounding::centeredStart(width, textWidth);
    m_title->setGeometry({left, y, textWidth, titleHeight});
    y += titleHeight;
    if (detailHeight > 0) {
        y += 6;
        m_detail->setGeometry({left, y, textWidth, detailHeight});
        y += detailHeight;
    }
    if (action.height > 0) {
        y += 18;
        const double actionWidth = std::ceil(action.width);
        m_action->setGeometry({rounding::centeredStart(width, actionWidth), y, actionWidth, action.height});
    }
}

CountdownView::CountdownView()
    : m_number(look::addLabel(this, {}, 0, look::white(), 300))
    , m_pop(1, 280ms)
{
    setName("countdown");
    m_number->setName("countdown:number");
    m_number->setFontSize(84);
    m_number->setFontFeatures({{"tnum", 1}});
    m_number->setTextAlignment(Label::TextAlignment::Center);
    m_pop.onChange = [this] {
        m_number->setOpacity(0.35 + 0.65 * m_pop.value());
        requestPaint();
    };
}

void CountdownView::setSeconds(int seconds)
{
    m_number->setText(std::to_string(seconds));
    m_pop.jumpTo(0);
    m_pop.moveTo(this, 1);
    requestLayout();
}

void CountdownView::layout()
{
    const SizeF size = m_number->sizeHint();
    m_number->setGeometry({rounding::centeredStart(geometry().width, std::ceil(size.width)),
                           rounding::centeredStart(geometry().height, std::ceil(size.height)), std::ceil(size.width),
                           std::ceil(size.height)});
}

void CountdownView::paint(Painter& painter)
{
    const RectF rect = localRect();
    const double side = std::min(rect.width, rect.height) * (0.88 + 0.12 * m_pop.value());
    painter.fillEllipse({(rect.width - side) / 2, (rect.height - side) / 2, side, side}, look::black(0.36));
}

RecordingBadge::RecordingBadge()
    : m_time(look::addLabel(this, "0:00", 10, look::white(), 500))
{
    setName("recordingBadge");
    m_time->setName("recordingBadge:time");
    m_time->setFontFeatures({{"tnum", 1}});
}

void RecordingBadge::setSeconds(int seconds)
{
    const int hours = seconds / 3600;
    const int minutes = seconds / 60 % 60;
    char text[32];
    if (hours > 0)
        std::snprintf(text, sizeof(text), "%d:%02d:%02d", hours, minutes, seconds % 60);
    else
        std::snprintf(text, sizeof(text), "%d:%02d", minutes, seconds % 60);
    if (m_time->text() == text)
        return;
    const bool wider = std::string(text).size() != m_time->text().size();
    m_time->setText(text);
    if (wider && parent())
        parent()->requestLayout();
    requestLayout();
}

SizeF RecordingBadge::sizeHint() const
{
    return {std::ceil(28 + m_time->sizeHint().width + 14), 30};
}

void RecordingBadge::layout()
{
    const SizeF size = m_time->sizeHint();
    m_time->setGeometry({28, rounding::centeredStart(geometry().height, std::ceil(size.height)), std::ceil(size.width),
                         std::ceil(size.height)});
}

void RecordingBadge::paint(Painter& painter)
{
    const RectF rect = localRect();
    painter.drawRoundedRect(rect, {rect.height / 2, 0, Corners::Circular}, look::black(0.55));
    painter.fillEllipse({13, rounding::centeredStart(rect.height, 9), 9, 9}, look::kRecord);
}

NoticeView::NoticeView()
    : m_text(look::addLabel(this, {}, 0, look::white()))
    , m_fade(0, 200ms)
{
    setName("notice");
    m_text->setName("notice:text");
    m_text->setWrap(true);
    m_text->setTextAlignment(Label::TextAlignment::Center);
    setVisible(false);
    setOpacity(0);
    m_fade.onChange = [this] {
        setOpacity(m_fade.value());
        if (m_fade.value() <= 0 && m_fade.target() <= 0)
            setVisible(false);
    };
    m_hide.setSingleShot(true);
    m_hide.onTimeout = [this] { m_fade.moveTo(this, 0); };
}

void NoticeView::show(std::string text)
{
    m_text->setText(std::move(text));
    setVisible(true);
    m_fade.moveTo(this, 1);
    m_hide.start(5s);
    if (parent())
        parent()->requestLayout();
}

SizeF NoticeView::sizeHint() const
{
    const SizeF text = m_text->sizeHint();
    return {std::ceil(text.width) + 32, std::ceil(text.height) + 16};
}

double NoticeView::heightForWidth(double width) const
{
    return std::ceil(m_text->heightForWidth(std::max(0.0, width - 32))) + 16;
}

void NoticeView::layout()
{
    m_text->setGeometry({16, 8, std::max(0.0, geometry().width - 32), std::max(0.0, geometry().height - 16)});
}

void NoticeView::paint(Painter& painter)
{
    const RectF rect = localRect();
    painter.drawRoundedRect(rect, {std::min(16.0, rect.height / 2), 0, Corners::Circular}, look::black(0.66));
}

Viewfinder::Viewfinder()
    : m_page(addChild<StatePage>())
    , m_countdown(addChild<CountdownView>())
    , m_badge(addChild<RecordingBadge>())
    , m_notice(addChild<NoticeView>())
    , m_flash(0, 320ms, Animation::Easing::OutQuad)
{
    setName("viewfinder");
    m_page->setVisible(false);
    m_countdown->setVisible(false);
    m_badge->setVisible(false);
    m_flash.onChange = [this] { requestPaint(); };
}

void Viewfinder::pictureChanged()
{
    const SizeF size{double(m_picture.width()), double(m_picture.height())};
    if (size.width != m_laidOutSize.width || size.height != m_laidOutSize.height) {
        m_laidOutSize = size;
        requestLayout();
    }
    requestPaint(pictureRect());
}

void Viewfinder::clearPicture()
{
    m_picture = Image();
    m_laidOutSize = {};
    requestLayout();
    requestPaint();
}

RectF Viewfinder::pictureRect() const
{
    const RectF area = localRect();
    if (m_picture.isNull() || area.width <= 0 || area.height <= 0)
        return area;
    const double scale = std::min(area.width / m_picture.width(), area.height / m_picture.height());
    const double width = std::round(m_picture.width() * scale);
    const double height = std::round(m_picture.height() * scale);
    return {std::round((area.width - width) / 2), std::round((area.height - height) / 2), width, height};
}

void Viewfinder::flash()
{
    m_flash.jumpTo(0.85);
    m_flash.moveTo(this, 0);
}

void Viewfinder::layout()
{
    const RectF picture = pictureRect();
    m_page->setGeometry(localRect());
    const double side = std::min({190.0, picture.width - 24, picture.height - 24});
    m_countdown->setGeometry({picture.x + rounding::centeredStart(picture.width, side),
                              picture.y + rounding::centeredStart(picture.height, side), std::max(0.0, side),
                              std::max(0.0, side)});
    double top = picture.y + 14;
    if (m_badge->isVisible()) {
        const SizeF badge = m_badge->sizeHint();
        m_badge->setGeometry({picture.x + rounding::centeredStart(picture.width, badge.width), top, badge.width,
                              badge.height});
        top += badge.height + 8;
    }
    if (m_notice->isVisible()) {
        const double width = std::min({m_notice->sizeHint().width, picture.width - 32, 460.0});
        const double height = m_notice->heightForWidth(width);
        m_notice->setGeometry({picture.x + rounding::centeredStart(picture.width, width), top, std::max(0.0, width),
                               height});
    }
}

void Viewfinder::paint(Painter& painter)
{
    if (m_picture.isNull()) {
        painter.drawRoundedRect(localRect(), {kCornerRadius, 0, Corners::Circular}, look::white(0.04));
        return;
    }
    const RectF rect = pictureRect();
    painter.save();
    painter.clipRoundedRect(rect, kCornerRadius);
    painter.drawImage(m_picture, rect);
    if (m_flash.value() > 0)
        painter.fillRect(rect, look::white(m_flash.value()));
    painter.restore();
}
