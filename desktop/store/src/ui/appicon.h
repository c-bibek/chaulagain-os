// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#pragma once

#include <string>

#include "ui/view.h"

namespace danphe::ui {
class Icon;
class ImageView;
}

namespace store {

struct App;

// Where the catalog's icons are written, to be decoded as files are;
// ~/.cache/danphe-store/icons unless set, as tests do.
void setIconCacheDirectory(std::string directory);
// The file holding the app's icon, written there on first use under a name
// its contents decide; empty for an app without one.
std::string iconFile(const App& app);

// An app's icon from the catalog, drawn to fit the view; a plain plate with
// a bag on it while it is missing or cannot be read.
class AppIcon : public danphe::ui::View
{
public:
    explicit AppIcon(double size);

    void setApp(const App& app);

    danphe::ui::SizeF sizeHint() const override { return {m_size, m_size}; }

protected:
    void layout() override;
    void paint(danphe::ui::Painter& painter) override;

private:
    double m_size;
    std::string m_file;
    danphe::ui::ImageView* m_image;
    danphe::ui::Icon* m_placeholder;
    bool m_failed = false;
};

} // namespace store
