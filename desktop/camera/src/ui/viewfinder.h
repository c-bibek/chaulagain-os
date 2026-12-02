// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "controls.h"

#include "base/timer.h"
#include "ui/image.h"
#include "ui/view.h"

#include <functional>
#include <string>

// What shows instead of the camera: why there is none, and what to do.
class StatePage : public danphe::ui::View
{
public:
    StatePage();

    // An empty action hides the button.
    void show(const std::string& glyph, std::string title, std::string detail, std::string action = {});
    std::function<void()> onAction;

protected:
    void layout() override;

private:
    danphe::ui::Icon* m_icon;
    danphe::ui::Label* m_title;
    danphe::ui::Label* m_detail;
    TextButton* m_action;
};

// The seconds left before the timer takes the picture, big over it.
class CountdownView : public danphe::ui::View
{
public:
    CountdownView();

    void setSeconds(int seconds);

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Label* m_number;
    // Each new number pops in.
    Motion m_pop;
};

// A red dot and the time recorded so far.
class RecordingBadge : public danphe::ui::View
{
public:
    RecordingBadge();

    void setSeconds(int seconds);
    danphe::ui::SizeF sizeHint() const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Label* m_time;
};

// A short message over the picture that goes by itself.
class NoticeView : public danphe::ui::View
{
public:
    NoticeView();

    void show(std::string text);
    danphe::ui::SizeF sizeHint() const override;
    double heightForWidth(double width) const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Label* m_text;
    Motion m_fade;
    danphe::base::Timer m_hide;
};

// The camera's picture, as large as the space allows in its own shape, with what shows over it.
class Viewfinder : public danphe::ui::View
{
public:
    Viewfinder();

    // The picture shown: the capture thread's newest is swapped in here.
    danphe::ui::Image& picture() { return m_picture; }
    void pictureChanged();
    void clearPicture();
    bool hasPicture() const { return !m_picture.isNull(); }
    // Where the picture shows.
    danphe::ui::RectF pictureRect() const;
    // A white flash over the picture, as a photo is taken.
    void flash();

    StatePage* page() const { return m_page; }
    CountdownView* countdown() const { return m_countdown; }
    RecordingBadge* badge() const { return m_badge; }
    NoticeView* notice() const { return m_notice; }

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Image m_picture;
    danphe::ui::SizeF m_laidOutSize;
    StatePage* m_page;
    CountdownView* m_countdown;
    RecordingBadge* m_badge;
    NoticeView* m_notice;
    Motion m_flash;
};
