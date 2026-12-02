// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "ui/color_id.h"
#include "ui/color_mixer.h"
#include "ui/icon.h"
#include "ui/label.h"
#include "ui/view.h"

#include <functional>
#include <string>

// Danphe Share's colours and sizes, from the desktop's light or dark appearance.
namespace look {

using danphe::ui::Color;
using danphe::ui::ColorId;

Color color(ColorId id);
// The accent, for the selected page, prominent buttons and progress.
Color accent();
Color good();
Color bad();
Color withAlpha(Color color, double alpha);

// A font size in points, as logical pixels.
inline double points(double size)
{
    return size * 4 / 3;
}

inline constexpr double kSidebarWidth = 208;
inline constexpr double kBarHeight = 52;
inline constexpr double kGutter = 16;

// Registers the application's glyphs, once, and names them.
void registerGlyphs();
std::string glyph(const std::string& name);
// phone, tablet, laptop or anything else.
std::string deviceGlyph(const std::string& kind);

danphe::ui::Label* addLabel(danphe::ui::View* parent, std::string text, double pointSize,
                            danphe::ui::ColorRecipe color = ColorId::Text, int weight = 0);

} // namespace look

// Takes a click: a left press let go over it calls onClicked.
class Pressable : public danphe::ui::View
{
public:
    bool acceptsPointer() const override { return isEnabled(); }
    bool isPressed() const { return m_pressed; }
    bool isPointerOver() const { return m_hovered; }

    std::function<void()> onClicked;

protected:
    void pointerEnter() override;
    void pointerLeave() override;
    void pointerPress(const danphe::ui::PointerEvent& event) override;
    void pointerRelease(const danphe::ui::PointerEvent& event) override;
    void enabledChanged() override;

    bool m_pressed = false;
    bool m_hovered = false;
};

// A button with a short text: plain, or prominent in the accent colour.
class PushButton : public Pressable
{
public:
    explicit PushButton(std::string text, bool prominent = false);

    void setText(std::string text);
    void setProminent(bool prominent);

    danphe::ui::SizeF sizeHint() const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;
    void enabledChanged() override;

private:
    void updateColors();

    danphe::ui::Label* m_label;
    bool m_prominent;
};

// A text link-looking button, in the accent colour.
class LinkButton : public Pressable
{
public:
    explicit LinkButton(std::string text);
    void setText(std::string text);
    danphe::ui::SizeF sizeHint() const override;

protected:
    void layout() override;

private:
    danphe::ui::Label* m_label;
};

// A round plate with a device's glyph: the people and machines nearby.
class Avatar : public danphe::ui::View
{
public:
    explicit Avatar(std::string glyph, double size = 60);

    void setGlyph(std::string glyph);
    // The ring around it: 0 to 1, or below 0 for none.
    void setProgress(double progress);
    // This computer: a ring in the Danphe colours.
    void setOwn(bool own);
    // A green rim, for a send that went through.
    void setDone(bool done);
    void setHighlighted(bool highlighted);

    danphe::ui::SizeF sizeHint() const override { return {m_size, m_size}; }

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Icon* m_icon;
    double m_size;
    double m_progress = -1;
    bool m_own = false;
    bool m_done = false;
    bool m_highlighted = false;
};
