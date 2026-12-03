// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "pages.h"

#include "base/i18n.h"
#include "ui/combo_box.h"
#include "ui/file_chooser.h"
#include "ui/file_drop_area.h"
#include "ui/painter.h"
#include "ui/path.h"
#include "ui/progress_bar.h"
#include "ui/scroll_view.h"
#include "ui/switch.h"
#include "ui/text_field.h"
#include "ui/window.h"

#include <algorithm>
#include <cmath>
#include <ctime>

using namespace danphe;
using danphe::i18n::tr;
using ui::ColorId;

namespace {

// How long a finished send still shows on its device.
constexpr uint64_t kShowOutcomeFor = 8;
// The search for devices stops by itself after five minutes; ask again before.
constexpr std::chrono::minutes kRediscover{4};

std::string kindText(const std::string& kind)
{
    if (kind == "phone")
        return tr("Phone");
    if (kind == "tablet")
        return tr("Tablet");
    if (kind == "laptop")
        return tr("Computer");
    return tr("Device");
}

std::string transferGlyph(const share::Transfer& transfer)
{
    if (transfer.kind == "link")
        return look::glyph("link");
    if (transfer.kind == "text")
        return look::glyph("text");
    if (transfer.kind == "wifi")
        return look::glyph("wifi");
    return look::glyph(transfer.count > 1 ? "photos" : "file");
}

// "9:41" today, "Mon 9:41" this week, "2 Dec" before.
std::string timeText(uint64_t seconds)
{
    const std::time_t when = std::time_t(seconds);
    const std::time_t now = std::time(nullptr);
    std::tm local{};
    std::tm today{};
    localtime_r(&when, &local);
    localtime_r(&now, &today);
    char text[32];
    if (local.tm_year == today.tm_year && local.tm_yday == today.tm_yday)
        std::strftime(text, sizeof text, "%H:%M", &local);
    else if (now - when < 6 * 24 * 3600)
        std::strftime(text, sizeof text, "%a %H:%M", &local);
    else
        std::strftime(text, sizeof text, "%e %b", &local);
    std::string result = text;
    if (!result.empty() && result.front() == ' ')
        result.erase(0, 1);
    return result;
}

// "Today", "Yesterday", or the date.
std::string dayText(uint64_t seconds)
{
    const std::time_t when = std::time_t(seconds);
    const std::time_t now = std::time(nullptr);
    std::tm local{};
    std::tm today{};
    localtime_r(&when, &local);
    localtime_r(&now, &today);
    if (local.tm_year == today.tm_year && local.tm_yday == today.tm_yday)
        return tr("Today");
    std::time_t yesterday = now - 24 * 3600;
    std::tm before{};
    localtime_r(&yesterday, &before);
    if (local.tm_year == before.tm_year && local.tm_yday == before.tm_yday)
        return tr("Yesterday");
    char text[40];
    std::strftime(text, sizeof text, "%A %e %B", &local);
    return text;
}

std::string folderName(const std::string& path)
{
    const size_t slash = path.find_last_of('/');
    return slash == std::string::npos || slash + 1 == path.size() ? path : path.substr(slash + 1);
}

} // namespace

const std::vector<std::string>& modeIds()
{
    static const std::vector<std::string> ids{"no-one", "ten-minutes", "everyone"};
    return ids;
}

std::vector<std::string> modeNames()
{
    return {tr("Visible to no one"), tr("Everyone for 10 minutes"), tr("Everyone")};
}

static int modeIndex(const std::string& mode)
{
    const auto& ids = modeIds();
    const auto found = std::find(ids.begin(), ids.end(), mode);
    return found == ids.end() ? 1 : int(found - ids.begin());
}

// ---- Page ----

Page::Page(share::ShareService& service)
    : m_service(service)
{
}

// ---- DeviceBubble ----

DeviceBubble::DeviceBubble(share::Device device)
    : m_device(std::move(device))
    , m_avatar(addChild<Avatar>(look::deviceGlyph(m_device.kind), 64))
    , m_name(look::addLabel(this, m_device.name, 9.5, ColorId::Text, 600))
    , m_status(look::addLabel(this, kindText(m_device.kind), 8.5, ColorId::DisabledText))
    , m_drop(addChild<ui::FileDropArea>())
{
    for (ui::Label* label : {m_name, m_status}) {
        label->setTextAlignment(ui::Label::TextAlignment::Center);
        label->setElide(ui::Label::Elide::Right);
    }
    m_drop->filter = [](const std::string& url) { return url.rfind("file://", 0) == 0; };
    m_drop->onDropped = [this](const std::vector<std::string>& urls) {
        m_avatar->setHighlighted(false);
        if (onFilesDropped)
            onFilesDropped(urls);
    };
    m_drop->onContainsDragChanged = [this] { m_avatar->setHighlighted(m_drop->containsDrag()); };
}

void DeviceBubble::setDevice(share::Device device)
{
    m_device = std::move(device);
    m_avatar->setGlyph(look::deviceGlyph(m_device.kind));
    m_name->setText(m_device.name);
}

void DeviceBubble::setTransfer(const share::Transfer* transfer, uint64_t now)
{
    std::string status = kindText(m_device.kind);
    double progress = -1;
    bool done = false;
    ui::ColorRecipe color = ColorId::DisabledText;
    if (transfer && transfer->active()) {
        if (transfer->state == "transferring") {
            progress = transfer->progress();
            status = i18n::format(tr("Sending · {percent}%"), {{"percent", std::to_string(int(std::lround(progress * 100)))}});
        } else {
            progress = 0;
            status = transfer->pin.empty() ? tr("Waiting to accept") : i18n::format(tr("Waiting · PIN {pin}"), {{"pin", transfer->pin}});
        }
    } else if (transfer && now >= transfer->updated && now - transfer->updated < kShowOutcomeFor) {
        if (transfer->state == "done") {
            status = tr("Sent");
            done = true;
            color = ui::ColorRecipe(look::good());
        } else if (transfer->state == "declined") {
            status = tr("Declined");
        } else if (transfer->state == "failed") {
            status = tr("Didn't finish");
            color = ui::ColorRecipe(look::bad());
        } else if (transfer->state == "cancelled") {
            status = tr("Cancelled");
        }
    }
    m_status->setText(status);
    m_status->setColor(color);
    m_avatar->setProgress(progress);
    m_avatar->setDone(done);
}

void DeviceBubble::layout()
{
    m_avatar->setGeometry({(localRect().width - 76) / 2, 0, 76, 76});
    m_name->setGeometry({0, 78, localRect().width, 17});
    m_status->setGeometry({0, 95, localRect().width, 16});
    m_drop->setGeometry(localRect());
}

void DeviceBubble::pointerEnter()
{
    Pressable::pointerEnter();
    m_avatar->setHighlighted(true);
}

void DeviceBubble::pointerLeave()
{
    Pressable::pointerLeave();
    m_avatar->setHighlighted(false);
}

// ---- NearbyPage ----

NearbyPage::NearbyPage(share::ShareService& service, ui::Window* window)
    : Page(service)
    , m_window(window)
    , m_title(look::addLabel(this, tr("Nearby"), 12, ColorId::Text, 800))
    , m_mode(addChild<ui::ComboBox>(modeNames()))
    , m_sendFiles(addChild<PushButton>(tr("Send Files…"), true))
    , m_hint(look::addLabel(this, tr("Drop files on a device to send them, or click one to choose files"), 9,
                            ColorId::DisabledText))
    , m_empty(look::addLabel(this, {}, 10, ColorId::DisabledText))
    , m_banner(look::addLabel(this, {}, 9.5, ColorId::Text, 600))
    , m_bannerAction(addChild<PushButton>(tr("Cancel")))
    , m_footer(look::addLabel(this, tr("Phone not here? On the phone, open its share screen and choose Receive."), 9,
                              ColorId::DisabledText))
    , m_showQr(addChild<LinkButton>(tr("Show QR Code")))
    , m_own(addChild<Avatar>(look::glyph("laptop"), 68))
    , m_ownName(look::addLabel(this, tr("This computer"), 9.5, ColorId::Text, 600))
{
    m_hint->setTextAlignment(ui::Label::TextAlignment::Center);
    m_empty->setTextAlignment(ui::Label::TextAlignment::Center);
    m_empty->setWrap(true);
    m_ownName->setTextAlignment(ui::Label::TextAlignment::Center);
    m_footer->setElide(ui::Label::Elide::Right);
    m_own->setOwn(true);
    m_showQr->onClicked = [this] {
        if (onShowQrCode)
            onShowQrCode();
    };
    m_mode->onActivated = [this](int index) {
        if (index >= 0 && index < int(modeIds().size()))
            m_service.setMode(modeIds()[size_t(index)]);
    };
    m_sendFiles->onClicked = [this] {
        chooseFiles([this](const std::vector<std::string>& paths) { setPendingFiles(paths); });
    };
    m_bannerAction->onClicked = [this] {
        if (!m_pending.empty()) {
            setPendingFiles({});
        } else {
            m_service.showForTenMinutes();
        }
    };
    m_rediscover.setInterval(kRediscover);
    m_rediscover.onTimeout = [this] { m_service.startDiscovery(); };
    updateBanner();
}

NearbyPage::~NearbyPage() = default;

void NearbyPage::setPendingFiles(std::vector<std::string> paths)
{
    m_pending = std::move(paths);
    updateBanner();
    requestLayout();
}

void NearbyPage::shown()
{
    m_service.startDiscovery();
    m_rediscover.start();
}

void NearbyPage::hidden()
{
    m_rediscover.stop();
    m_service.stopDiscovery();
}

void NearbyPage::stateChanged()
{
    const share::State& state = m_service.state();
    m_mode->setCurrentIndex(modeIndex(state.mode));

    // One bubble per device, kept while it stays so a send's ring doesn't jump.
    std::vector<DeviceBubble*> kept;
    for (DeviceBubble* bubble : m_bubbles) {
        const auto found = std::find_if(state.devices.begin(), state.devices.end(),
                                        [&](const share::Device& d) { return d.id == bubble->device().id; });
        if (found == state.devices.end()) {
            takeChild(bubble);
        } else {
            bubble->setDevice(*found);
            kept.push_back(bubble);
        }
    }
    m_bubbles = kept;
    for (const share::Device& device : state.devices) {
        const bool shown = std::any_of(m_bubbles.begin(), m_bubbles.end(),
                                       [&](DeviceBubble* bubble) { return bubble->device().id == device.id; });
        if (shown || m_bubbles.size() >= 7)
            continue;
        auto* bubble = addChild<DeviceBubble>(device);
        const std::string id = device.id;
        bubble->onClicked = [this, bubble] { picked(bubble->device()); };
        bubble->onFilesDropped = [this, id](const std::vector<std::string>& paths) { m_service.sendFiles(id, paths); };
        m_bubbles.push_back(bubble);
    }
    for (DeviceBubble* bubble : m_bubbles)
        bubble->setTransfer(state.latestWith(bubble->device().name, "out"), state.now);

    if (!m_service.isAvailable())
        m_empty->setText(tr("Danphe Share's background service isn't running."));
    else
        m_empty->setText(tr("Looking for devices nearby…\nOn a phone, open its share screen and choose Receive."));
    m_empty->setVisible(m_bubbles.empty());
    m_own->setOwn(state.visible);
    updateBanner();
    requestLayout();
}

void NearbyPage::picked(const share::Device& device)
{
    if (!m_pending.empty()) {
        m_service.sendFiles(device.id, m_pending);
        setPendingFiles({});
        return;
    }
    const std::string id = device.id;
    chooseFiles([this, id](const std::vector<std::string>& paths) { m_service.sendFiles(id, paths); });
}

void NearbyPage::chooseFiles(std::function<void(const std::vector<std::string>&)> done)
{
    m_chooser = std::make_unique<ui::FileChooser>(m_window);
    m_chooser->setMode(ui::FileChooser::Mode::OpenFiles);
    m_chooser->setTitle(tr("Choose Files to Send"));
    m_chooser->setAcceptLabel(tr("Choose"));
    m_chooser->onAccepted = [done = std::move(done)](const std::vector<std::string>& paths, const std::string&) {
        if (!paths.empty())
            done(paths);
    };
    m_chooser->open();
}

void NearbyPage::updateBanner()
{
    const share::State& state = m_service.state();
    if (!m_pending.empty()) {
        const std::string name = folderName(m_pending.front());
        m_banner->setText(m_pending.size() == 1
                                  ? i18n::format(tr("Pick a device to send “{name}”"), {{"name", name}})
                                  : i18n::format(i18n::trn("Pick a device to send “{name}” and {n} more",
                                                           "Pick a device to send “{name}” and {n} more",
                                                           m_pending.size() - 1),
                                                 {{"name", name}}));
        m_bannerAction->setText(tr("Cancel"));
        m_banner->setVisible(true);
        m_bannerAction->setVisible(true);
    } else if (m_service.isAvailable() && !state.visible && state.mode != "everyone") {
        m_banner->setText(state.mode == "no-one" ? tr("Phones can't see this computer. You can still send to them.")
                                                 : tr("Phones can't see this computer right now."));
        m_bannerAction->setText(tr("Show for 10 Minutes"));
        m_banner->setVisible(true);
        m_bannerAction->setVisible(true);
    } else {
        m_banner->setVisible(false);
        m_bannerAction->setVisible(false);
    }
}

void NearbyPage::layout()
{
    const double w = localRect().width;
    const double bar = look::kBarHeight;
    m_title->setGeometry({look::kGutter, 0, 200, bar});
    m_title->setVerticallyCentered(true);
    const ui::SizeF send = m_sendFiles->sizeHint();
    m_sendFiles->setGeometry({w - look::kGutter - send.width, (bar - send.height) / 2, send.width, send.height});
    const double modeWidth = std::max(190.0, m_mode->sizeHint().width);
    m_mode->setGeometry({w - look::kGutter - send.width - 10 - modeWidth, (bar - 28) / 2, modeWidth, 28});

    const double footer = 44;
    const ui::RectF body{0, bar, w, localRect().height - bar - footer};
    const ui::SizeF qr = m_showQr->sizeHint();
    m_showQr->setGeometry({w - look::kGutter - qr.width, localRect().height - footer + (footer - qr.height) / 2, qr.width,
                           qr.height});
    m_footer->setGeometry({look::kGutter, localRect().height - footer, w - 3 * look::kGutter - qr.width, footer});
    m_footer->setVerticallyCentered(true);

    double top = body.y + 12;
    if (m_banner->isVisible()) {
        const ui::SizeF action = m_bannerAction->sizeHint();
        const double textWidth = std::min(m_banner->sizeHint().width, w - 3 * look::kGutter - action.width);
        const double total = textWidth + 12 + action.width;
        const double x = (w - total) / 2;
        m_banner->setGeometry({x, top, textWidth, 28});
        m_banner->setVerticallyCentered(true);
        m_banner->setElide(ui::Label::Elide::Right);
        m_bannerAction->setGeometry({x + textWidth + 12, top, action.width, 28});
        top += 40;
    }
    m_hint->setGeometry({look::kGutter, top, w - 2 * look::kGutter, 18});
    m_hint->setVisible(!m_bubbles.empty() && !m_banner->isVisible());

    const double cx = w / 2;
    const double bottom = body.y + body.height;
    m_own->setGeometry({cx - 40, bottom - 104, 80, 80});
    m_ownName->setGeometry({cx - 80, bottom - 26, 160, 18});

    // Places on the rings, nearest first.
    static constexpr double kSlots[][2] = {{0.24, 0.42}, {0.76, 0.40}, {0.60, 0.66}, {0.40, 0.66},
                                           {0.50, 0.20}, {0.12, 0.70}, {0.88, 0.70}};
    const double areaTop = top + 26;
    const double areaHeight = std::max(120.0, bottom - 110 - areaTop);
    for (size_t i = 0; i < m_bubbles.size(); ++i) {
        const ui::SizeF size = m_bubbles[i]->sizeHint();
        const double x = w * kSlots[i][0] - size.width / 2;
        const double y = areaTop + areaHeight * kSlots[i][1] - size.height / 2;
        m_bubbles[i]->setGeometry({x, std::max(areaTop, y), size.width, size.height});
    }
    const double emptyWidth = std::min(420.0, w - 2 * look::kGutter);
    m_empty->setGeometry({(w - emptyWidth) / 2, areaTop + areaHeight * 0.3, emptyWidth, 60});
}

void NearbyPage::paint(ui::Painter& painter)
{
    const double w = localRect().width;
    const double bar = look::kBarHeight;
    const double footer = 44;
    painter.fillRect(localRect(), look::color(ColorId::SecondBackground));
    painter.drawHorizontalLine(0, bar - 1, w, look::color(ColorId::Separator));
    painter.drawHorizontalLine(0, localRect().height - footer, w, look::color(ColorId::Separator));
    // Rings spreading from this computer.
    const double cx = w / 2;
    const double cy = localRect().height - footer - 64;
    painter.save();
    painter.clip({0, bar, w, localRect().height - bar - footer});
    const ui::Color ring = look::withAlpha(look::accent(), 0.22);
    for (double radius : {0.17, 0.31, 0.46, 0.62}) {
        const double r = std::max(w, 2 * (localRect().height - bar)) * radius;
        ui::Path circle;
        circle.addEllipse({cx - r, cy - r, 2 * r, 2 * r});
        painter.strokePath(circle, ring, 1.5);
    }
    painter.restore();
}

// ---- TransferRow ----

TransferRow::TransferRow(share::ShareService& service, const share::Transfer& transfer)
    : m_tile(addChild<ui::View>())
    , m_glyph(addChild<ui::Icon>(transferGlyph(transfer), 20))
    , m_title(look::addLabel(this, {}, 10, ColorId::Text, 600))
    , m_meta(look::addLabel(this, {}, 8.5, ColorId::DisabledText))
{
    m_glyph->setColor(ColorId::Text);
    m_title->setElide(ui::Label::Elide::Right);
    m_meta->setElide(ui::Label::Elide::Right);
    const std::string id = transfer.id;
    const bool in = transfer.incoming();

    // The title: what, and who with.
    std::string title;
    if (transfer.kind == "link")
        title = in ? i18n::format(tr("A link from {peer}"), {{"peer", transfer.peer}})
                   : i18n::format(tr("A link to {peer}"), {{"peer", transfer.peer}});
    else if (transfer.kind == "text" && !transfer.text.empty())
        title = "“" + transfer.text.substr(0, 120) + "”";
    else if (transfer.kind == "wifi")
        title = i18n::format(tr("A Wi-Fi network from {peer}"), {{"peer", transfer.peer}});
    else
        title = i18n::format(in ? tr("{what} from {peer}") : tr("{what} to {peer}"),
                             {{"what", transfer.what}, {"peer", transfer.peer}});
    m_title->setText(title);

    std::vector<std::string> meta;
    if (transfer.kind == "text")
        meta.push_back(i18n::format(tr("Text from {peer}"), {{"peer", transfer.peer}}));
    if (transfer.totalBytes > 0 && transfer.kind == "files")
        meta.push_back(transfer.state == "transferring"
                               ? i18n::format(tr("{done} of {total}"), {{"done", share::sizeText(transfer.doneBytes)},
                                                                       {"total", share::sizeText(transfer.totalBytes)}})
                               : share::sizeText(transfer.totalBytes));
    if (transfer.updated)
        meta.push_back(timeText(transfer.updated));

    if (transfer.state == "asking") {
        m_asking = true;
        m_title->setText(i18n::format(tr("{peer} wants to send {what}"), {{"peer", transfer.peer}, {"what", transfer.what}}));
        if (!transfer.pin.empty())
            meta.push_back(i18n::format(tr("PIN {pin} should match the phone"), {{"pin", transfer.pin}}));
        addButton(tr("Decline"), false, [&service, id] { service.decline(id); });
        addButton(tr("Accept"), true, [&service, id] { service.accept(id); });
    } else if (transfer.state == "waiting") {
        meta.push_back(transfer.pin.empty() ? i18n::format(tr("Waiting for {peer} to accept"), {{"peer", transfer.peer}})
                                            : i18n::format(tr("Waiting for {peer} to accept · PIN {pin}"),
                                                           {{"peer", transfer.peer}, {"pin", transfer.pin}}));
        addButton(tr("Cancel"), false, [&service, id] { service.cancel(id); });
    } else if (transfer.state == "transferring") {
        m_progress = addChild<ui::ProgressBar>();
        m_progress->setValue(transfer.progress());
        addButton(tr("Cancel"), false, [&service, id] { service.cancel(id); });
    } else if (transfer.state == "declined") {
        meta.push_back(tr("Declined"));
    } else if (transfer.state == "cancelled") {
        meta.push_back(tr("Cancelled"));
    } else if (transfer.state == "failed") {
        meta.push_back(tr("Didn't finish"));
    } else if (transfer.state == "done" && in) {
        if (transfer.kind == "files") {
            addButton(tr("Show in Folder"), false, [&service, id] { service.showInFolder(id); });
            addButton(tr("Open"), true, [&service, id] { service.open(id); });
        } else if (transfer.kind == "link") {
            addButton(tr("Open"), false, [&service, id] { service.open(id); });
        } else if (transfer.kind == "text") {
            addButton(tr("Copy"), false, [&service, id] { service.copyText(id); });
        }
    }
    std::string joined;
    for (const std::string& part : meta)
        joined += (joined.empty() ? "" : " · ") + part;
    m_meta->setText(joined);
    if (transfer.state == "failed")
        m_meta->setColor(ui::ColorRecipe(look::bad()));
}

PushButton* TransferRow::addButton(std::string text, bool prominent, std::function<void()> action)
{
    auto* button = addChild<PushButton>(std::move(text), prominent);
    button->onClicked = std::move(action);
    m_buttons.push_back(button);
    return button;
}

double TransferRow::heightForWidth(double) const
{
    return m_progress ? 78 : 64;
}

void TransferRow::layout()
{
    const double tile = 40;
    m_tile->setGeometry({look::kGutter, 12, tile, tile});
    m_glyph->setGeometry({look::kGutter + 10, 22, 20, 20});
    double right = localRect().width - look::kGutter;
    for (auto it = m_buttons.rbegin(); it != m_buttons.rend(); ++it) {
        const ui::SizeF size = (*it)->sizeHint();
        (*it)->setGeometry({right - size.width, 18, size.width, size.height});
        right -= size.width + 8;
    }
    const double x = look::kGutter + tile + 12;
    m_title->setGeometry({x, 13, right - x - 8, 19});
    m_meta->setGeometry({x, 33, right - x - 8, 17});
    if (m_progress)
        m_progress->setGeometry({x, 56, localRect().width - look::kGutter - x, 6});
}

void TransferRow::paint(ui::Painter& painter)
{
    if (m_asking)
        painter.fillRect(localRect(), look::withAlpha(look::accent(), 0.08));
    painter.fillRoundedRect(m_tile->geometry(), 10, look::color(ColorId::AlternateBackground));
    painter.drawHorizontalLine(look::kGutter, localRect().height - 1, localRect().width - 2 * look::kGutter,
                               look::color(ColorId::Separator));
}

// ---- HistoryPage ----

namespace {

// The rows and day headings of a history list, top to bottom.
class HistoryList : public ui::View
{
public:
    double heightForWidth(double width) const override
    {
        double y = 4;
        for (View* child : m_children)
            y += child->heightForWidth(width);
        return y + 12;
    }

    void add(ui::View* child) { m_children.push_back(child); }

protected:
    void layout() override
    {
        double y = 4;
        for (View* child : m_children) {
            const double h = child->heightForWidth(localRect().width);
            child->setGeometry({0, y, localRect().width, h});
            y += h;
        }
    }

private:
    std::vector<View*> m_children;
};

class DayHeading : public ui::View
{
public:
    explicit DayHeading(std::string text)
        : m_label(look::addLabel(this, std::move(text), 8.5, ColorId::DisabledText, 700))
    {
        m_label->setLetterSpacing(0.6);
    }
    double heightForWidth(double) const override { return 34; }

protected:
    void layout() override { m_label->setGeometry({look::kGutter, 14, localRect().width - 2 * look::kGutter, 16}); }

private:
    ui::Label* m_label;
};

} // namespace

HistoryPage::HistoryPage(share::ShareService& service, std::string direction)
    : Page(service)
    , m_direction(std::move(direction))
    , m_title(look::addLabel(this, m_direction == "in" ? tr("Received") : tr("Sent"), 12, ColorId::Text, 800))
    , m_clear(addChild<PushButton>(tr("Clear History")))
    , m_scroll(addChild<ui::ScrollView>())
    , m_list(nullptr)
    , m_empty(look::addLabel(this, m_direction == "in" ? tr("Nothing received yet.\nFiles, links and text from phones nearby show up here.")
                                                       : tr("Nothing sent yet.\nOpen Nearby and drop files on a device."),
                             10, ColorId::DisabledText))
{
    m_title->setVerticallyCentered(true);
    m_empty->setTextAlignment(ui::Label::TextAlignment::Center);
    m_empty->setWrap(true);
    m_clear->onClicked = [this] { m_service.clearHistory(m_direction); };
    m_scroll->setScrollDirections(false, true);
    rebuild();
}

void HistoryPage::stateChanged()
{
    // Rebuilt only when something shown changed.
    std::string shown;
    for (const share::Transfer* transfer : m_service.state().transfersIn(m_direction))
        shown += transfer->id + transfer->state + std::to_string(transfer->doneBytes) + transfer->pin + "|";
    if (shown == m_shown)
        return;
    m_shown = shown;
    rebuild();
}

void HistoryPage::rebuild()
{
    auto list = std::make_unique<HistoryList>();
    HistoryList* rows = list.get();
    const std::vector<const share::Transfer*> transfers = m_service.state().transfersIn(m_direction);
    bool anyActive = false;
    for (const share::Transfer* transfer : transfers) {
        if (transfer->active()) {
            if (!anyActive)
                rows->add(rows->addChild<DayHeading>(tr("Now")));
            anyActive = true;
            rows->add(rows->addChild<TransferRow>(m_service, *transfer));
        }
    }
    std::string day;
    bool anyDone = false;
    for (const share::Transfer* transfer : transfers) {
        if (transfer->active())
            continue;
        anyDone = true;
        const std::string thisDay = dayText(transfer->updated);
        if (thisDay != day) {
            day = thisDay;
            rows->add(rows->addChild<DayHeading>(day));
        }
        rows->add(rows->addChild<TransferRow>(m_service, *transfer));
    }
    m_list = list.get();
    m_scroll->setContentView(std::move(list));
    m_empty->setVisible(transfers.empty());
    m_clear->setEnabled(anyDone);
    requestLayout();
}

void HistoryPage::layout()
{
    const double bar = look::kBarHeight;
    m_title->setGeometry({look::kGutter, 0, 200, bar});
    const ui::SizeF clear = m_clear->sizeHint();
    m_clear->setGeometry({localRect().width - look::kGutter - clear.width, (bar - clear.height) / 2, clear.width, clear.height});
    m_scroll->setGeometry({0, bar, localRect().width, localRect().height - bar});
    const double emptyWidth = std::min(420.0, localRect().width - 2 * look::kGutter);
    m_empty->setGeometry({(localRect().width - emptyWidth) / 2, bar + (localRect().height - bar) * 0.3, emptyWidth, 60});
}

void HistoryPage::paint(ui::Painter& painter)
{
    painter.fillRect(localRect(), look::color(ColorId::SecondBackground));
    painter.drawHorizontalLine(0, look::kBarHeight - 1, localRect().width, look::color(ColorId::Separator));
}

// ---- SettingsPage ----

namespace {

// A rounded group of rows, each a text (with a note under it) and a control at the right.
class SettingsGroup : public ui::View
{
public:
    explicit SettingsGroup(std::string title)
        : m_title(look::addLabel(this, std::move(title), 9, ColorId::DisabledText, 700))
    {
    }

    template<typename Control, typename... Args>
    Control* addRow(std::string text, std::string note, Args&&... args)
    {
        Row row;
        row.text = look::addLabel(this, std::move(text), 10);
        if (!note.empty()) {
            row.note = look::addLabel(this, std::move(note), 8.5, ColorId::DisabledText);
            row.note->setWrap(true);
        }
        auto* control = addChild<Control>(std::forward<Args>(args)...);
        row.control = control;
        m_rows.push_back(row);
        return control;
    }

    double heightForWidth(double width) const override
    {
        double h = 24;
        for (const Row& row : m_rows)
            h += rowHeight(row, width);
        return h;
    }

protected:
    void layout() override
    {
        const double w = localRect().width;
        m_title->setGeometry({6, 0, w - 12, 18});
        double y = 24;
        for (const Row& row : m_rows) {
            const double h = rowHeight(row, w);
            const ui::SizeF size = controlSize(row, w);
            row.control->setGeometry({w - 14 - size.width, y + (h - size.height) / 2, size.width, size.height});
            const double textWidth = w - 14 - size.width - 28;
            if (row.note) {
                row.text->setGeometry({14, y + 10, textWidth, 19});
                row.note->setGeometry({14, y + 30, textWidth, h - 40});
            } else {
                row.text->setGeometry({14, y, textWidth, h});
                row.text->setVerticallyCentered(true);
            }
            y += h;
        }
    }

    void paint(ui::Painter& painter) override
    {
        const ui::RectF box{0, 24, localRect().width, localRect().height - 24};
        painter.fillRoundedRect(box, 12, look::color(ColorId::Background));
        painter.strokeRoundedRect(box, 12, look::color(ColorId::Separator), 1);
        double y = 24;
        for (size_t i = 0; i + 1 < m_rows.size(); ++i) {
            y += rowHeight(m_rows[i], localRect().width);
            painter.drawHorizontalLine(14, y, localRect().width - 28, look::color(ColorId::Separator));
        }
    }

private:
    struct Row
    {
        ui::Label* text = nullptr;
        ui::Label* note = nullptr;
        ui::View* control = nullptr;
    };

    static ui::SizeF controlSize(const Row& row, double width)
    {
        ui::SizeF size = row.control->sizeHint();
        size.width = std::min(size.width, width * 0.45);
        return size;
    }

    // A row with a note grows to hold it.
    static double rowHeight(const Row& row, double width)
    {
        if (!row.note)
            return 44;
        const double textWidth = width - 14 - controlSize(row, width).width - 28;
        return std::max(56.0, 40 + row.note->heightForWidth(textWidth));
    }

    ui::Label* m_title;
    std::vector<Row> m_rows;
};

class SettingsContent : public ui::View
{
public:
    double heightForWidth(double width) const override
    {
        double y = 16;
        for (View* child : m_children)
            y += child->heightForWidth(width - 2 * look::kGutter) + 18;
        return y;
    }
    template<typename T, typename... Args>
    T* add(Args&&... args)
    {
        T* child = addChild<T>(std::forward<Args>(args)...);
        m_children.push_back(child);
        return child;
    }

protected:
    void layout() override
    {
        double y = 16;
        const double w = std::min(640.0, localRect().width - 2 * look::kGutter);
        const double x = (localRect().width - w) / 2;
        for (View* child : m_children) {
            const double h = child->heightForWidth(w);
            child->setGeometry({x, y, w, h});
            y += h + 18;
        }
    }

private:
    std::vector<View*> m_children;
};

// A short text under the groups.
class Note : public ui::View
{
public:
    explicit Note(std::string text)
        : m_label(look::addLabel(this, std::move(text), 8.5, ColorId::DisabledText))
    {
        m_label->setWrap(true);
    }
    ui::Label* label() const { return m_label; }
    double heightForWidth(double width) const override { return m_label->heightForWidth(width - 12); }

protected:
    void layout() override { m_label->setGeometry({6, 0, localRect().width - 12, localRect().height}); }

private:
    ui::Label* m_label;
};

} // namespace

SettingsPage::SettingsPage(share::ShareService& service, ui::Window* window)
    : Page(service)
    , m_window(window)
    , m_title(look::addLabel(this, tr("Settings"), 12, ColorId::Text, 800))
    , m_scroll(addChild<ui::ScrollView>())
{
    m_title->setVerticallyCentered(true);
    m_scroll->setScrollDirections(false, true);
    auto content = std::make_unique<SettingsContent>();
    SettingsContent* page = content.get();

    auto* computer = page->add<SettingsGroup>(tr("This computer"));
    m_name = computer->addRow<ui::TextField>(tr("Name others see"), tr("Shown on phones nearby"));
    m_name->setMaximumLength(60);
    m_name->onAccepted = [this] { applyName(); };
    m_name->onEditingFinished = [this] { applyName(); };

    auto* visibility = page->add<SettingsGroup>(tr("Who can see this computer"));
    m_mode = visibility->addRow<ui::ComboBox>(
            tr("Phones nearby can see it"),
            tr("Everyone for 10 minutes: whenever you open Danphe Share or its Control Center panel, then it turns "
               "itself off. You can always send."),
            modeNames());
    m_mode->onActivated = [this](int index) {
        if (index >= 0 && index < int(modeIds().size()))
            m_service.setMode(modeIds()[size_t(index)]);
    };

    auto* receiving = page->add<SettingsGroup>(tr("Receiving"));
    m_folder = receiving->addRow<PushButton>(tr("Save files in"), {}, tr("Downloads"));
    m_folder->onClicked = [this] {
        m_chooser = std::make_unique<ui::FileChooser>(m_window);
        m_chooser->setMode(ui::FileChooser::Mode::OpenFolder);
        m_chooser->setTitle(tr("Save Received Files In"));
        m_chooser->setAcceptLabel(tr("Choose"));
        if (!m_service.state().saveFolder.empty())
            m_chooser->setCurrentFolder(m_service.state().saveFolder);
        m_chooser->onAccepted = [this](const std::vector<std::string>& paths, const std::string&) {
            if (!paths.empty())
                m_service.setSaveFolder(paths.front());
        };
        m_chooser->open();
    };
    m_openLinks = receiving->addRow<ui::Switch>(tr("Open links straight away"),
                                                tr("In Danphe Browser. When off, a notification offers to open them."));
    m_openLinks->onToggled = [this](bool on) { m_service.setOpenLinks(on); };
    m_copyText = receiving->addRow<ui::Switch>(tr("Put text on the clipboard"),
                                               tr("When off, a notification offers to copy it."));
    m_copyText->onToggled = [this](bool on) { m_service.setCopyText(on); };

    auto* note = page->add<Note>(std::string());
    m_restartNote = note->label();

    m_content = page;
    m_scroll->setContentView(std::move(content));
}

SettingsPage::~SettingsPage() = default;

void SettingsPage::applyName()
{
    std::string name = m_name->text();
    while (!name.empty() && name.back() == ' ')
        name.pop_back();
    if (!name.empty() && name != m_service.state().deviceName)
        m_service.setDeviceName(name);
}

void SettingsPage::stateChanged()
{
    const share::State& state = m_service.state();
    if (!m_name->hasFocus())
        m_name->setText(state.deviceName);
    m_mode->setCurrentIndex(modeIndex(state.mode));
    m_folder->setText(state.saveFolder.empty() ? tr("Downloads") : folderName(state.saveFolder));
    m_openLinks->setChecked(state.openLinks);
    m_copyText->setChecked(state.copyText);
    std::string note = tr("Every transfer asks first, with a PIN to compare. A phone's name can be copied, and there's "
                          "no account to prove who is who, so Danphe Share never accepts on its own.");
    if (state.restartPending)
        note = std::string(tr("The new name or folder takes effect once nothing is being sent or received.")) +
               "\n\n" + note;
    m_restartNote->setText(note);
    m_content->requestLayout();
    requestLayout();
}

void SettingsPage::layout()
{
    const double bar = look::kBarHeight;
    m_title->setGeometry({look::kGutter, 0, 200, bar});
    m_scroll->setGeometry({0, bar, localRect().width, localRect().height - bar});
}

void SettingsPage::paint(ui::Painter& painter)
{
    painter.fillRect(localRect(), look::color(ColorId::SecondBackground));
    painter.drawHorizontalLine(0, look::kBarHeight - 1, localRect().width, look::color(ColorId::Separator));
}
