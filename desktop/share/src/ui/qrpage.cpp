// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "qrpage.h"

#include "base/i18n.h"
#include "ui/file_chooser.h"
#include "ui/file_drop_area.h"
#include "ui/painter.h"

#include <algorithm>
#include <cmath>

using namespace danphe;
using danphe::i18n::tr;
using ui::ColorId;

namespace {

constexpr double kRowHeight = 44;
constexpr double kHeadHeight = 36;

} // namespace

// ---- QrCodeView ----

void QrCodeView::setRows(std::vector<std::string> rows)
{
    if (rows == m_rows)
        return;
    m_rows = std::move(rows);
    requestPaint();
}

void QrCodeView::paint(ui::Painter& painter)
{
    const ui::RectF box = localRect();
    painter.fillRoundedRect(box, 14, ui::Color{255, 255, 255, 255});
    painter.strokeRoundedRect(box, 14, look::color(ColorId::Separator), 1);
    if (m_rows.empty())
        return;
    // Four modules of quiet zone round the code, as scanners expect.
    const int count = int(m_rows.size());
    const double module = std::floor(std::min(box.width, box.height) / (count + 8));
    const double size = module * count;
    const double left = std::round((box.width - size) / 2);
    const double top = std::round((box.height - size) / 2);
    const ui::Color dark{22, 23, 26, 255};
    for (int y = 0; y < count; ++y) {
        const std::string& row = m_rows[size_t(y)];
        for (int x = 0; x < int(row.size()) && x < count; ++x) {
            if (row[size_t(x)] == '1')
                painter.fillRect({left + x * module, top + y * module, module, module}, dark);
        }
    }
}

// ---- FileListCard ----

FileListCard::FileListCard(std::string title, std::string empty)
    : m_title(look::addLabel(this, std::move(title), 10, ColorId::Text, 700))
    , m_empty(look::addLabel(this, std::move(empty), 9, ColorId::DisabledText))
{
    m_title->setVerticallyCentered(true);
    m_empty->setWrap(true);
}

void FileListCard::setAction(View* action)
{
    m_action = action;
    requestLayout();
}

void FileListCard::setItems(std::vector<Item> items, bool removable)
{
    for (Row& row : m_rows) {
        takeChild(row.icon);
        takeChild(row.name);
        takeChild(row.size);
        if (row.remove)
            takeChild(row.remove);
    }
    m_rows.clear();
    for (const Item& item : items) {
        Row row;
        row.icon = addChild<ui::Icon>(look::glyph("file"), 16);
        row.icon->setColor(ColorId::Text);
        row.name = look::addLabel(this, item.name, 9.5);
        row.name->setElide(ui::Label::Elide::Middle);
        row.name->setVerticallyCentered(true);
        row.size = look::addLabel(this, share::sizeText(item.size), 8.5, ColorId::DisabledText);
        row.size->setVerticallyCentered(true);
        if (removable) {
            row.remove = addChild<LinkButton>(tr("Remove"));
            const std::string id = item.id;
            row.remove->onClicked = [this, id] {
                if (onRemove)
                    onRemove(id);
            };
        }
        m_rows.push_back(row);
    }
    m_empty->setVisible(m_rows.empty());
    requestLayout();
}

double FileListCard::heightForWidth(double width) const
{
    const double body = m_rows.empty() ? m_empty->heightForWidth(width - 28) + 24 : m_rows.size() * kRowHeight + 8;
    return kHeadHeight + body;
}

void FileListCard::layout()
{
    const double w = localRect().width;
    double right = w - 10;
    if (m_action) {
        const ui::SizeF size = m_action->sizeHint();
        m_action->setGeometry({right - size.width, (kHeadHeight - size.height) / 2 + 2, size.width, size.height});
        right -= size.width + 8;
    }
    m_title->setGeometry({14, 2, right - 14, kHeadHeight});
    m_empty->setGeometry({14, kHeadHeight + 6, w - 28, m_empty->heightForWidth(w - 28)});
    double y = kHeadHeight + 4;
    for (const Row& row : m_rows) {
        double rowRight = w - 12;
        if (row.remove) {
            const ui::SizeF size = row.remove->sizeHint();
            row.remove->setGeometry({rowRight - size.width, y + (kRowHeight - size.height) / 2, size.width, size.height});
            rowRight -= size.width + 6;
        }
        const double sizeWidth = row.size->sizeHint().width;
        row.size->setGeometry({rowRight - sizeWidth, y, sizeWidth, kRowHeight});
        rowRight -= sizeWidth + 10;
        row.icon->setGeometry({16, y + (kRowHeight - 16) / 2, 16, 16});
        row.name->setGeometry({42, y, rowRight - 42, kRowHeight});
        y += kRowHeight;
    }
}

void FileListCard::paint(ui::Painter& painter)
{
    const ui::RectF box = localRect();
    painter.fillRoundedRect(box, 12, look::color(ColorId::Background));
    painter.strokeRoundedRect(box, 12, look::color(ColorId::Separator), 1);
    double y = kHeadHeight + 4;
    for (size_t i = 0; i < m_rows.size(); ++i) {
        painter.drawHorizontalLine(14, y, box.width - 28, look::color(ColorId::Separator));
        y += kRowHeight;
    }
}

// ---- QrPage ----

QrPage::QrPage(share::ShareService& service, ui::Window* window)
    : Page(service)
    , m_window(window)
    , m_title(look::addLabel(this, tr("QR Code"), 12, ColorId::Text, 800))
    , m_status(look::addLabel(this, {}, 9, ColorId::DisabledText))
    , m_stop(addChild<PushButton>(tr("Stop")))
    , m_code(addChild<QrCodeView>())
    , m_heading(look::addLabel(this, tr("Use any phone with a camera"), 11, ColorId::Text, 700))
    , m_steps(look::addLabel(this,
                             tr("1. Point the phone's camera at the code.\n2. Tap the link it shows.\n3. Send files, "
                                "or save the ones waiting here.\n\nUse it on your own Wi-Fi."),
                             9.5))
    , m_url(look::addLabel(this, {}, 8.5, ColorId::DisabledText))
    , m_offered(addChild<FileListCard>(tr("For the phone"),
                                       tr("Drop files here, or add them, and the phone can save them.")))
    , m_received(addChild<FileListCard>(tr("From the phone"), tr("What the phone sends goes to Downloads.")))
    , m_addFiles(m_offered->addChild<PushButton>(tr("Add Files…")))
    , m_drop(addChild<ui::FileDropArea>())
    , m_off(look::addLabel(this, {}, 10, ColorId::DisabledText))
    , m_start(addChild<PushButton>(tr("Show QR Code"), true))
{
    m_title->setVerticallyCentered(true);
    m_status->setVerticallyCentered(true);
    m_steps->setWrap(true);
    m_steps->setFixedLineHeight(look::points(9.5) * 1.6);
    m_url->setWrap(true);
    m_url->setWrapAnywhere(true);
    m_off->setWrap(true);
    m_off->setTextAlignment(ui::Label::TextAlignment::Center);
    // The button sits in the card's title row.
    m_offered->setAction(m_addFiles);
    m_offered->onRemove = [this](const std::string& id) { m_service.removeOffered(id); };
    m_addFiles->onClicked = [this] {
        m_chooser = std::make_unique<ui::FileChooser>(m_window);
        m_chooser->setMode(ui::FileChooser::Mode::OpenFiles);
        m_chooser->setTitle(tr("Choose Files for the Phone"));
        m_chooser->setAcceptLabel(tr("Add"));
        m_chooser->onAccepted = [this](const std::vector<std::string>& paths, const std::string&) {
            if (!paths.empty())
                m_service.offerFiles(paths);
        };
        m_chooser->open();
    };
    m_drop->filter = [](const std::string& url) { return url.rfind("file://", 0) == 0; };
    m_drop->onDropped = [this](const std::vector<std::string>& urls) { m_service.offerFiles(urls); };
    m_stop->onClicked = [this] { m_service.stopWebShare(); };
    m_start->onClicked = [this] { m_service.startWebShare(); };
    m_timer.setInterval(std::chrono::seconds(1));
    m_timer.onTimeout = [this] { updateCountdown(); };
}

QrPage::~QrPage() = default;

void QrPage::shown()
{
    // Opening the page starts the code, or keeps it going.
    m_service.startWebShare();
}

void QrPage::stateChanged()
{
    const share::State& state = m_service.state();
    const share::WebShare& web = state.web;
    const bool on = web.active;
    for (View* view : std::initializer_list<View*>{m_code, m_heading, m_steps, m_url, m_offered, m_received, m_drop,
                                                   m_stop, m_status})
        view->setVisible(on);
    m_off->setVisible(!on);
    m_start->setVisible(!on);
    if (!on) {
        m_timer.stop();
        m_off->setText(!state.webError.empty() ? state.webError
                                               : std::string(tr("The QR code is off. Show it to let a phone send "
                                                                "or save files through its web browser.")));
        m_start->setText(state.webError.empty() ? tr("Show QR Code") : tr("Try Again"));
        requestLayout();
        return;
    }
    m_code->setRows(web.qr);
    m_url->setText(web.url);
    m_end = web.until > state.now ? std::chrono::steady_clock::now() + std::chrono::seconds(web.until - state.now)
                                  : std::chrono::steady_clock::now();
    std::string lists;
    for (const auto& item : web.offered)
        lists += item.id + "|";
    lists += "#";
    for (const auto& item : web.received)
        lists += item.name + "|";
    if (lists != m_shownLists) {
        m_shownLists = lists;
        std::vector<FileListCard::Item> offered;
        for (const auto& item : web.offered)
            offered.push_back({item.id, item.name, item.size});
        m_offered->setItems(offered, true);
        std::vector<FileListCard::Item> received;
        for (auto it = web.received.rbegin(); it != web.received.rend(); ++it)
            received.push_back({{}, it->name, it->size});
        m_received->setItems(received, false);
    }
    updateCountdown();
    m_timer.start();
    requestLayout();
}

void QrPage::updateCountdown()
{
    const auto left = std::chrono::duration_cast<std::chrono::seconds>(m_end - std::chrono::steady_clock::now());
    const uint64_t seconds = uint64_t(std::max<int64_t>(0, left.count()));
    m_status->setText(i18n::format(tr("Open for {time} more"), {{"time", share::minutesText(seconds)}}));
    requestLayout();
}

void QrPage::layout()
{
    const double w = localRect().width;
    const double h = localRect().height;
    const double bar = look::kBarHeight;
    m_title->setGeometry({look::kGutter, 0, 200, bar});
    const ui::SizeF stop = m_stop->sizeHint();
    m_stop->setGeometry({w - look::kGutter - stop.width, (bar - stop.height) / 2, stop.width, stop.height});
    const double statusWidth = m_status->sizeHint().width;
    m_status->setGeometry({w - look::kGutter - stop.width - 12 - statusWidth, 0, statusWidth, bar});

    const double offWidth = std::min(420.0, w - 2 * look::kGutter);
    const double offHeight = m_off->heightForWidth(offWidth);
    m_off->setGeometry({(w - offWidth) / 2, bar + (h - bar) * 0.3, offWidth, offHeight});
    const ui::SizeF start = m_start->sizeHint();
    m_start->setGeometry({(w - start.width) / 2, bar + (h - bar) * 0.3 + offHeight + 16, start.width, start.height});

    // The code and the steps on the left, the files on the right; one column when narrow.
    const bool wide = w >= 620;
    const double gutter = look::kGutter + 4;
    const double leftWidth = wide ? 240 : w - 2 * gutter;
    double y = bar + 20;
    m_code->setGeometry({gutter, y, 200, 200});
    y += 214;
    m_heading->setGeometry({gutter, y, leftWidth, 22});
    y += 28;
    const double stepsHeight = m_steps->heightForWidth(leftWidth);
    m_steps->setGeometry({gutter, y, leftWidth, stepsHeight});
    y += stepsHeight + 10;
    m_url->setGeometry({gutter, y, leftWidth, m_url->heightForWidth(leftWidth)});
    y += m_url->heightForWidth(leftWidth) + 20;

    const double rightX = wide ? gutter + leftWidth + 24 : gutter;
    const double rightWidth = wide ? w - rightX - gutter : w - 2 * gutter;
    double ry = wide ? bar + 20 : y;
    const double offeredHeight = m_offered->heightForWidth(rightWidth);
    m_offered->setGeometry({rightX, ry, rightWidth, offeredHeight});
    m_drop->setGeometry(m_offered->geometry());
    ry += offeredHeight + 16;
    m_received->setGeometry({rightX, ry, rightWidth, m_received->heightForWidth(rightWidth)});
}

void QrPage::paint(ui::Painter& painter)
{
    painter.fillRect(localRect(), look::color(ColorId::SecondBackground));
    painter.drawHorizontalLine(0, look::kBarHeight - 1, localRect().width, look::color(ColorId::Separator));
}
