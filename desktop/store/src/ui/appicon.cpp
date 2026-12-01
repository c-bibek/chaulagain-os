// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "appicon.h"

#include <cmath>
#include <filesystem>
#include <map>
#include <utility>

#include "app.h"
#include "base/file.h"
#include "base/hash.h"
#include "base/paths.h"
#include "colors.h"
#include "ui/color_provider.h"
#include "ui/icon.h"
#include "ui/image_view.h"
#include "ui/painter.h"
#include "ui/theme.h"

using namespace danphe::ui;
namespace base = danphe::base;

namespace store {

static std::string& cacheDirectory()
{
    static std::string directory = base::paths::cacheHome() + "/danphe-store/icons";
    return directory;
}

void setIconCacheDirectory(std::string directory)
{
    cacheDirectory() = std::move(directory);
}

std::string iconFile(const App& app)
{
    if (app.iconData.empty() || (app.iconFormat != "svg" && app.iconFormat != "png"))
        return {};
    // The same icon is asked for by every tile and page that shows the app.
    static std::map<std::pair<std::string, std::string>, std::string> written;
    const std::string digest =
            base::CryptographicHash::hashHex(app.iconData, base::CryptographicHash::Algorithm::Sha256).substr(0, 32);
    const std::string path = cacheDirectory() + "/" + digest + "." + app.iconFormat;
    const auto key = std::make_pair(cacheDirectory(), digest);
    if (written.contains(key))
        return written[key];
    std::error_code error;
    if (!std::filesystem::exists(path, error) && !base::file::writeAtomically(path, app.iconData))
        return {};
    written[key] = path;
    return path;
}

AppIcon::AppIcon(double size)
    : m_size(size)
{
    m_image = addChild<ImageView>();
    m_image->setFillMode(ImageView::FillMode::PreserveAspectFit);
    m_image->setSourceSize({size, size});
    m_image->onStatusChanged = [this](ImageView::Status status) {
        const bool failed = status == ImageView::Status::Error;
        if (failed == m_failed)
            return;
        m_failed = failed;
        m_placeholder->setVisible(m_failed || m_file.empty());
        requestPaint();
    };
    m_placeholder = addChild<Icon>("store-bag", size * 0.45);
}

void AppIcon::setApp(const App& app)
{
    const std::string file = iconFile(app);
    if (file == m_file && !m_image->source().empty())
        return;
    m_file = file;
    m_failed = false;
    m_image->setSource(m_file);
    m_image->setVisible(!m_file.empty());
    m_placeholder->setVisible(m_file.empty());
    requestPaint();
}

void AppIcon::layout()
{
    m_image->setGeometry(localRect());
    const double glyph = std::round(geometry().width * 0.45);
    m_placeholder->setSize(glyph);
    m_placeholder->setGeometry({std::round((geometry().width - glyph) / 2), std::round((geometry().height - glyph) / 2),
                                glyph, glyph});
    m_placeholder->setColor(Theme::current().disabledText);
}

void AppIcon::paint(Painter& painter)
{
    if (!m_placeholder->isVisible())
        return;
    // The plate of the theme's app icons: inset as theirs, with their corners.
    const double inset = std::round(geometry().width / 16);
    const RectF plate = localRect().adjusted(inset, inset, -inset, -inset);
    painter.drawRoundedRect(plate, {plate.width * 0.225, 0, Corners::Continuous}, color(StoreColor::IconPlaceholder));
}

} // namespace store
