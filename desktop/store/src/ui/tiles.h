// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <functional>
#include <optional>
#include <string>

#include "store.h"
#include "ui/view.h"

namespace danphe::ui {
class Label;
}

namespace store {

class AppIcon;
class PillButton;

// What an app's main button shows: its text, or the progress of the work
// under way.
struct ButtonState
{
    std::string text;
    std::optional<int> progress;
    bool cancellable = false;
    bool enabled = true;
};
ButtonState buttonState(const Store& store, const App& app);
void applyButtonState(PillButton& button, const ButtonState& state);

// An app in a grid: its icon, its name over its summary, and its button.
// A click anywhere else opens its page.
class AppTile : public danphe::ui::View
{
public:
    explicit AppTile(const App& app);

    const std::string& id() const { return m_id; }
    // Takes the app's catalog entry and state again.
    void update(const Store& store);

    PillButton* button() const { return m_button; }

    bool acceptsPointer() const override { return true; }

    std::function<void()> onActivated;

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;
    void hoverChanged() override;
    void pointerPress(const danphe::ui::PointerEvent& event) override;
    void pointerRelease(const danphe::ui::PointerEvent& event) override;

private:
    std::string m_id;
    AppIcon* m_icon;
    danphe::ui::Label* m_name;
    danphe::ui::Label* m_summary;
    PillButton* m_button;
    bool m_pressed = false;
};

// Tiles of one height in as many equal columns as fit at their minimum
// width.
class TileGrid : public danphe::ui::View
{
public:
    TileGrid();

    int columns(double width) const;

    danphe::ui::SizeF sizeHint() const override;
    double heightForWidth(double width) const override;

protected:
    void layout() override;

private:
    int visibleCount() const;
};

} // namespace store
