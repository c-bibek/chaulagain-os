// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <functional>
#include <string>
#include <vector>

#include "app.h"
#include "base/thread_pool.h"
#include "ui/scroll_view.h"

namespace danphe::ui {
class ImageView;
class Label;
}

namespace store {

class GlyphButton;
class ScreenshotThumb;

// Where verified screenshots are kept; screenshots::defaultCacheDirectory()
// unless set, as tests do.
void setScreenshotCacheDirectory(std::string directory);

// An app's screenshots in a row under its page's header, scrolled sideways:
// each fetched when the page opens, shown only once its SHA-256 is the
// catalog's, a placeholder until then. One that fails goes quietly, and the
// strip with the last one.
class ScreenshotStrip : public danphe::ui::ScrollView
{
public:
    static constexpr double kHeight = 220;

    explicit ScreenshotStrip(std::vector<Screenshot> shots);
    ~ScreenshotStrip() override;

    // The verified files shown, in order.
    std::vector<std::string> loadedFiles() const;
    // Shown, loaded or still loading.
    size_t shownCount() const;

    // A loaded screenshot was clicked: its place among loadedFiles().
    std::function<void(int index)> onOpened;

    danphe::ui::SizeF sizeHint() const override;
    double heightForWidth(double) const override { return sizeHint().height; }

protected:
    // Only sideways scrolls move the strip; a wheel and an upward or
    // downward swipe over it go on to the page.
    bool scroll(const danphe::ui::ScrollEvent& event) override;

private:
    void loaded(size_t index, std::string path, std::string error);
    void failed(size_t index);

    std::vector<ScreenshotThumb*> m_thumbs;
    std::vector<danphe::base::Job> m_jobs;
    bool m_swiping = false;
};

// Screenshots large over the whole window, one at a time, with Previous and
// Next: the arrow keys move, Escape or a click beside the picture closes.
class ScreenshotViewer : public danphe::ui::View
{
public:
    ScreenshotViewer(std::vector<std::string> files, int index);

    void showIndex(int index);
    int index() const { return m_index; }

    bool acceptsPointer() const override { return true; }
    bool acceptsFocus() const override { return true; }

    // Close, Escape or a click beside the picture; the owner removes it.
    std::function<void()> onClosed;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;
    void pointerRelease(const danphe::ui::PointerEvent& event) override;
    bool keyPress(const danphe::ui::KeyEvent& event) override;

private:
    danphe::ui::RectF pictureRect() const;
    void close();

    std::vector<std::string> m_files;
    int m_index = 0;
    danphe::ui::ImageView* m_image;
    GlyphButton* m_previous;
    GlyphButton* m_next;
    GlyphButton* m_close;
    danphe::ui::Label* m_counter;
};

} // namespace store
