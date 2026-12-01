// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "screenshotviews.h"

#include <algorithm>
#include <cmath>
#include <utility>

#include "base/i18n.h"
#include "base/logging.h"
#include "colors.h"
#include "metrics.h"
#include "screenshots.h"
#include "ui/color_provider.h"
#include "ui/icon.h"
#include "ui/image_view.h"
#include "ui/keys.h"
#include "ui/label.h"
#include "ui/painter.h"
#include "ui/progress_bar.h"
#include "ui/theme.h"

using namespace danphe::ui;
using danphe::i18n::format;
using danphe::i18n::tr;
namespace base = danphe::base;

namespace store {

static const base::LogCategory kLog("danphe.store");

static constexpr double kThumbRadius = 10;
static constexpr double kThumbSpacing = 12;
// Room under the row for the scroll bar.
static constexpr double kBarRoom = 10;
static constexpr double kViewerMargin = 56;
static constexpr double kViewerButton = 36;

static std::string& cacheDirectory()
{
    static std::string directory = screenshots::defaultCacheDirectory();
    return directory;
}

void setScreenshotCacheDirectory(std::string directory)
{
    cacheDirectory() = std::move(directory);
}

// A round button of one white glyph, for the viewer's dark backdrop.
class GlyphButton : public View
{
public:
    explicit GlyphButton(std::string glyph)
    {
        m_glyph = addChild<Icon>(std::move(glyph), 16);
        m_glyph->setColor(Color::rgb(0xFFFFFF));
        setTracksHover(true);
        setCursorShape(CursorShape::Pointer);
    }

    SizeF sizeHint() const override { return {kViewerButton, kViewerButton}; }
    bool acceptsPointer() const override { return true; }

    std::function<void()> onClicked;

protected:
    void layout() override
    {
        m_glyph->setGeometry({std::round((geometry().width - 16) / 2), std::round((geometry().height - 16) / 2), 16, 16});
    }

    void paint(Painter& painter) override
    {
        const double alpha = m_pressed ? 0.34 : (isHovered() ? 0.26 : 0.16);
        painter.fillEllipse(localRect(), Color::rgb(0xFFFFFF).withAlpha(alpha));
    }

    void hoverChanged() override { requestPaint(); }

    void pointerPress(const PointerEvent& event) override
    {
        m_pressed = event.button == MouseButton::Left;
        requestPaint();
    }

    void pointerRelease(const PointerEvent& event) override
    {
        const bool clicked = m_pressed && localRect().contains(event.position);
        m_pressed = false;
        requestPaint();
        if (clicked && onClicked)
            onClicked();
    }

private:
    Icon* m_glyph;
    bool m_pressed = false;
};

// One screenshot of the strip: a placeholder while it is fetched and
// checked, then the picture with rounded corners.
class ScreenshotThumb : public View
{
public:
    explicit ScreenshotThumb(const Screenshot& shot)
    {
        // As wide as the picture is at the strip's height; 16:10 until known.
        const double ratio = shot.width > 0 && shot.height > 0 ? double(shot.width) / shot.height : 1.6;
        m_width = std::round(std::clamp(ratio, 0.4, 2.4) * ScreenshotStrip::kHeight);
        m_image = addChild<ImageView>();
        m_image->setFillMode(ImageView::FillMode::PreserveAspectCrop);
        m_image->setCornerRadius(kThumbRadius);
        m_image->setSourceSize({m_width, ScreenshotStrip::kHeight});
        m_image->setVisible(false);
        m_image->onStatusChanged = [this](ImageView::Status status) {
            if (status == ImageView::Status::Error && onFailed)
                onFailed();
            requestPaint();
        };
        m_busy = addChild<BusyIndicator>();
        setCursorShape(CursorShape::Pointer);
    }

    void setFile(std::string file)
    {
        m_file = std::move(file);
        m_busy->setRunning(false);
        m_busy->setVisible(false);
        m_image->setSource(m_file);
        m_image->setVisible(true);
        requestPaint();
    }

    const std::string& file() const { return m_file; }

    SizeF sizeHint() const override { return {m_width, ScreenshotStrip::kHeight}; }
    bool acceptsPointer() const override { return !m_file.empty(); }

    std::function<void()> onClicked;
    std::function<void()> onFailed;

protected:
    void layout() override
    {
        m_image->setGeometry(localRect());
        const SizeF busy = m_busy->sizeHint();
        m_busy->setGeometry({std::round((geometry().width - busy.width) / 2),
                             std::round((geometry().height - busy.height) / 2), busy.width, busy.height});
        m_busy->setColor(Theme::current().disabledText);
    }

    void paint(Painter& painter) override
    {
        // The plate under the picture, and its hairline over it.
        painter.drawRoundedRect(localRect(), {kThumbRadius, 0, Corners::Circular}, color(StoreColor::IconPlaceholder));
    }

    void pointerPress(const PointerEvent& event) override { m_pressed = event.button == MouseButton::Left; }

    void pointerRelease(const PointerEvent& event) override
    {
        if (m_pressed && localRect().contains(event.position) && onClicked)
            onClicked();
        m_pressed = false;
    }

private:
    double m_width;
    std::string m_file;
    ImageView* m_image;
    BusyIndicator* m_busy;
    bool m_pressed = false;
};

namespace {

// The thumbs side by side.
class StripRow : public View
{
public:
    SizeF sizeHint() const override
    {
        double width = 0;
        for (const auto& child : children()) {
            if (!child->isVisible())
                continue;
            if (width > 0)
                width += kThumbSpacing;
            width += child->sizeHint().width;
        }
        return {width, ScreenshotStrip::kHeight + kBarRoom};
    }

    double heightForWidth(double) const override { return ScreenshotStrip::kHeight + kBarRoom; }

protected:
    void layout() override
    {
        double x = 0;
        for (const auto& child : children()) {
            if (!child->isVisible())
                continue;
            const SizeF size = child->sizeHint();
            child->setGeometry({x, 0, size.width, size.height});
            x += size.width + kThumbSpacing;
        }
    }
};

} // namespace

ScreenshotStrip::ScreenshotStrip(std::vector<Screenshot> shots)
{
    setName("app:screenshots");
    setScrollDirections(true, false);
    StripRow* row = setContent<StripRow>();
    const std::string directory = cacheDirectory();
    for (size_t i = 0; i < shots.size(); ++i) {
        ScreenshotThumb* thumb = row->addChild<ScreenshotThumb>(shots[i]);
        thumb->setName("app:screenshot:" + std::to_string(i));
        thumb->onClicked = [this, thumb] {
            const std::vector<std::string> files = loadedFiles();
            const auto it = std::find(files.begin(), files.end(), thumb->file());
            if (it != files.end() && onOpened)
                onOpened(int(it - files.begin()));
        };
        thumb->onFailed = [this, i] { failed(i); };
        m_thumbs.push_back(thumb);
        // Fetched and checked on a thread; nothing is decoded before.
        const Screenshot shot = shots[i];
        m_jobs.push_back(base::ThreadPool::global().run(
                [shot, directory] { return screenshots::load(shot, directory); },
                [this, i](screenshots::Loaded result) { loaded(i, std::move(result.path), std::move(result.error)); }));
    }
    setVisible(!m_thumbs.empty());
}

ScreenshotStrip::~ScreenshotStrip() = default;

std::vector<std::string> ScreenshotStrip::loadedFiles() const
{
    std::vector<std::string> files;
    for (const ScreenshotThumb* thumb : m_thumbs) {
        if (thumb->isVisible() && !thumb->file().empty())
            files.push_back(thumb->file());
    }
    return files;
}

size_t ScreenshotStrip::shownCount() const
{
    return size_t(std::count_if(m_thumbs.begin(), m_thumbs.end(), [](const ScreenshotThumb* thumb) {
        return thumb->isVisible();
    }));
}

SizeF ScreenshotStrip::sizeHint() const
{
    return {0, kHeight + kBarRoom};
}

bool ScreenshotStrip::scroll(const ScrollEvent& event)
{
    if (!event.precise) {
        const bool sideways = (event.modifiers & ShiftModifier) || event.deltaX != 0 || event.value120X != 0;
        return sideways && ScrollView::scroll(event);
    }
    if (event.stop) {
        const bool mine = std::exchange(m_swiping, false);
        return mine && ScrollView::scroll(event);
    }
    // A swipe belongs to the strip from its first sideways move.
    if (!m_swiping) {
        if (std::abs(event.deltaY) >= std::abs(event.deltaX))
            return false;
        m_swiping = true;
    }
    return ScrollView::scroll(event);
}

void ScreenshotStrip::loaded(size_t index, std::string path, std::string error)
{
    if (path.empty()) {
        CF_INFO(kLog) << "A screenshot is left out:" << error;
        failed(index);
        return;
    }
    m_thumbs[index]->setFile(std::move(path));
    contentView()->requestLayout();
}

void ScreenshotStrip::failed(size_t index)
{
    m_thumbs[index]->setVisible(false);
    if (shownCount() == 0)
        setVisible(false);
    contentView()->requestLayout();
    requestLayout();
}

ScreenshotViewer::ScreenshotViewer(std::vector<std::string> files, int index)
    : m_files(std::move(files))
{
    setName("viewer");
    m_image = addChild<ImageView>();
    m_image->setName("viewer:image");
    m_image->setFillMode(ImageView::FillMode::PreserveAspectFit);
    m_previous = addChild<GlyphButton>("chevron-left");
    m_previous->setName("viewer:previous");
    m_previous->setToolTip(tr("Previous"));
    m_previous->onClicked = [this] { showIndex(m_index - 1); };
    m_next = addChild<GlyphButton>("chevron-right");
    m_next->setName("viewer:next");
    m_next->setToolTip(tr("Next"));
    m_next->onClicked = [this] { showIndex(m_index + 1); };
    m_close = addChild<GlyphButton>("close");
    m_close->setName("viewer:close");
    m_close->setToolTip(tr("Close"));
    m_close->onClicked = [this] { close(); };
    m_counter = addChild<Label>();
    m_counter->setName("viewer:counter");
    m_counter->setTextAlignment(Label::TextAlignment::Center);
    m_counter->setColor(Color::rgb(0xFFFFFF).withAlpha(0.8));
    showIndex(index);
}

void ScreenshotViewer::showIndex(int index)
{
    if (m_files.empty() || index < 0 || index >= int(m_files.size()))
        return;
    m_index = index;
    m_image->setSource(m_files[size_t(index)]);
    m_previous->setVisible(index > 0);
    m_next->setVisible(index + 1 < int(m_files.size()));
    // TRANSLATORS: which screenshot is shown, such as "2 of 4".
    m_counter->setText(format(tr("{index} of {count}"),
                              {{"index", std::to_string(index + 1)}, {"count", std::to_string(m_files.size())}}));
    m_counter->setVisible(m_files.size() > 1);
    requestLayout();
    requestPaint();
}

RectF ScreenshotViewer::pictureRect() const
{
    return localRect().adjusted(kViewerMargin + kViewerButton, kViewerMargin, -kViewerMargin - kViewerButton,
                                -kViewerMargin);
}

void ScreenshotViewer::layout()
{
    const RectF picture = pictureRect();
    m_image->setGeometry(picture);
    m_image->setSourceSize(picture.size());
    const double middle = std::round((geometry().height - kViewerButton) / 2);
    m_previous->setGeometry({metrics::xl, middle, kViewerButton, kViewerButton});
    m_next->setGeometry({geometry().width - metrics::xl - kViewerButton, middle, kViewerButton, kViewerButton});
    m_close->setGeometry({geometry().width - metrics::l - kViewerButton, metrics::l, kViewerButton, kViewerButton});
    const double counterHeight = m_counter->sizeHint().height;
    m_counter->setGeometry({0, geometry().height - kViewerMargin / 2 - counterHeight / 2, geometry().width, counterHeight});
}

void ScreenshotViewer::paint(Painter& painter)
{
    painter.fillRect(localRect(), Color::rgb(0x000000).withAlpha(0.86));
}

void ScreenshotViewer::pointerRelease(const PointerEvent& event)
{
    // A click beside the picture closes it.
    if (!pictureRect().contains(event.position))
        close();
}

bool ScreenshotViewer::keyPress(const KeyEvent& event)
{
    // Alt and the arrows still go back and forward through the pages.
    if (event.modifiers != NoModifier)
        return false;
    switch (event.key) {
    case key::Escape:
        close();
        return true;
    case key::Left:
        showIndex(m_index - 1);
        return true;
    case key::Right:
        showIndex(m_index + 1);
        return true;
    default:
        return false;
    }
}

void ScreenshotViewer::close()
{
    if (onClosed)
        onClosed();
}

} // namespace store
