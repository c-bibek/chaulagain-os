// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include "base/timer.h"
#include "ui/animation.h"
#include "ui/icon.h"
#include "ui/image.h"
#include "ui/label.h"
#include "ui/view.h"

#include <chrono>
#include <functional>
#include <memory>
#include <optional>
#include <string>

// The camera's colours and sizes: it is dark whatever the desktop's appearance, so its pictures show
// true.
namespace look {

using danphe::ui::Color;

inline constexpr Color white(double alpha = 1)
{
    return Color{255, 255, 255, uint8_t(alpha * 255 + 0.5)};
}

inline constexpr Color black(double alpha = 1)
{
    return Color{0, 0, 0, uint8_t(alpha * 255 + 0.5)};
}

inline constexpr Color kWindow{18, 18, 20, 255};
inline constexpr Color kRecord{242, 72, 80, 255};

// A font size in points, as logical pixels.
inline double points(double size)
{
    return size * 4 / 3;
}

// Registers the application's glyphs, once, and names them.
void registerGlyphs();
std::string glyph(const std::string& name);

danphe::ui::Label* addLabel(danphe::ui::View* parent, std::string text, double pointSize,
                            std::optional<Color> color = std::nullopt, int weight = 0);

} // namespace look

// A number moved towards a target on its window's frames.
class Motion
{
public:
    Motion(double value, std::chrono::milliseconds duration,
           danphe::ui::Animation::Easing easing = danphe::ui::Animation::Easing::OutCubic);
    ~Motion();

    double value() const { return m_value; }
    double target() const { return m_to; }
    // From where it is now; at once when the view has no window yet.
    void moveTo(danphe::ui::View* owner, double target);
    void jumpTo(double value);

    std::function<void()> onChange;

private:
    std::unique_ptr<danphe::ui::Animation> m_animation;
    danphe::ui::Window* m_window = nullptr;
    std::chrono::milliseconds m_duration;
    danphe::ui::Animation::Easing m_easing;
    double m_value;
    double m_from;
    double m_to;
};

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

// A white glyph on the dark bar: a round plate under it while pointed at or on, a tip after a moment,
// and a short text beside it when one is set.
class GlyphButton : public Pressable
{
public:
    explicit GlyphButton(std::string glyph, double iconSize = 20);

    void setGlyph(std::string glyph);
    const std::string& glyph() const { return m_glyph; }
    void setOn(bool on);
    void setTip(std::string tip);
    // Such as "3s"; the button grows to hold it.
    void setBadge(std::string badge);
    const std::string& badge() const;

    danphe::ui::SizeF sizeHint() const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;
    void pointerEnter() override;
    void pointerLeave() override;
    void pointerPress(const danphe::ui::PointerEvent& event) override;
    void enabledChanged() override;

private:
    void hideTip();

    std::string m_glyph;
    danphe::ui::Icon* m_icon;
    danphe::ui::Label* m_badge;
    double m_iconSize;
    bool m_on = false;
    std::string m_tip;
    bool m_tipShown = false;
    danphe::base::Timer m_tipTimer;
};

// A text button on the dark surfaces: a prominent one in the accent colour.
class TextButton : public Pressable
{
public:
    explicit TextButton(std::string text = {}, bool prominent = false);

    void setText(std::string text);
    danphe::ui::SizeF sizeHint() const override;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Label* m_label;
    bool m_prominent;
};

// The shutter: a white ring round a disc, white for photos and red for videos, which turns into a
// rounded square while recording.
class ShutterButton : public Pressable
{
public:
    enum class Look {
        Photo,
        Video,
        Recording,
    };

    ShutterButton();

    Look look() const { return m_look; }
    void setLook(Look look);
    danphe::ui::SizeF sizeHint() const override { return {68, 68}; }

protected:
    void paint(danphe::ui::Painter& painter) override;
    void pointerPress(const danphe::ui::PointerEvent& event) override;
    void pointerRelease(const danphe::ui::PointerEvent& event) override;
    void pointerEnter() override;
    void pointerLeave() override;
    void enabledChanged() override;

private:
    Look m_look = Look::Photo;
    // 0 white, 1 red.
    Motion m_red;
    // 0 a disc, 1 a square.
    Motion m_square;
    // How far in the press pushes the disc.
    Motion m_press;
};

// The last photo or video taken, small: a click opens it.
class ThumbnailButton : public Pressable
{
public:
    ThumbnailButton();

    void setPicture(danphe::ui::Image picture, bool video);
    bool hasPicture() const { return !m_picture.isNull(); }
    bool isVideo() const { return m_video; }
    danphe::ui::SizeF sizeHint() const override { return {52, 52}; }

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    danphe::ui::Image m_picture;
    bool m_video = false;
    danphe::ui::Icon* m_badge;
    // Grows in when a new picture arrives.
    Motion m_arrival;
};
