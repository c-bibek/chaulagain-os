// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <functional>
#include <optional>
#include <string>

#include "ui/view.h"

namespace danphe::ui {
class BusyIndicator;
class Label;
}

namespace store {

// The store's capsule button, Get, Open or Update: grey with the text in the
// accent colour, or filled with the accent colour on an app's page. While
// its app is being installed it shows the progress as a ring, with a stop
// square inside while the work can be cancelled, and a click cancels.
class PillButton : public danphe::ui::View
{
public:
    enum class Style {
        Tinted,
        Prominent,
    };

    explicit PillButton(Style style = Style::Tinted, double height = 26);
    ~PillButton() override;

    void setText(std::string text);
    const std::string& text() const;

    // From 0 to 100, -1 while unknown; nothing shows the text again.
    void setProgress(std::optional<int> progress);
    const std::optional<int>& progress() const { return m_progress; }
    void setCancellable(bool cancellable);
    bool isCancellable() const { return m_cancellable; }

    danphe::ui::SizeF sizeHint() const override;
    bool acceptsPointer() const override;
    bool acceptsFocus() const override { return !m_progress; }

    // A click on the text, or on the ring while it can be cancelled.
    std::function<void()> onClicked;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;
    void enabledChanged() override;
    void pointerEnter() override;
    void pointerLeave() override;
    void pointerPress(const danphe::ui::PointerEvent& event) override;
    void pointerRelease(const danphe::ui::PointerEvent& event) override;
    bool keyPress(const danphe::ui::KeyEvent& event) override;

private:
    danphe::ui::RectF ringRect() const;

    Style m_style;
    double m_height;
    danphe::ui::Label* m_label;
    danphe::ui::BusyIndicator* m_busy;
    std::optional<int> m_progress;
    bool m_cancellable = false;
    bool m_hovered = false;
    bool m_pressed = false;
};

} // namespace store
