// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "fakeservice.h"
#include "sharewindow.h"

#include "ui/label.h"
#include "ui/test_driver.h"
#include "ui/text_field.h"

#include <gtest/gtest.h>

using namespace danphe;

namespace {

// Every text shown, one per line, top of the tree first.
void collectText(const ui::View* view, std::string& out)
{
    if (!view->isVisible())
        return;
    if (const auto* label = dynamic_cast<const ui::Label*>(view))
        out += label->text() + '\n';
    if (const auto* field = dynamic_cast<const ui::TextField*>(view))
        out += field->text() + '\n';
    for (const auto& child : view->children())
        collectText(child.get(), out);
}

struct Opened
{
    FakeShareService service;
    std::unique_ptr<ShareWindow> window;
    std::unique_ptr<ui::TestDriver> driver;

    explicit Opened(share::State state = FakeShareService::sample())
    {
        service.current = std::move(state);
        window = std::make_unique<ShareWindow>(service);
        window->window().show();
        driver = std::make_unique<ui::TestDriver>(window->window(), [](const std::string&) {});
        driver->layout();
    }

    std::string dump() const
    {
        std::string text;
        collectText(window->window().contentView(), text);
        return text;
    }
};

bool has(const std::string& dump, const std::string& text)
{
    return dump.find(text) != std::string::npos;
}

} // namespace

TEST(ShareWindow, OpeningShowsTheComputerForTenMinutes)
{
    Opened opened;
    EXPECT_TRUE(opened.service.called("ShowForTenMinutes"));
    // Once, not on every change.
    opened.service.changed();
    int times = 0;
    for (const std::string& call : opened.service.calls)
        times += call == "ShowForTenMinutes";
    EXPECT_EQ(times, 1);
}

TEST(ShareWindow, OtherModesStayAsTheyAre)
{
    share::State state = FakeShareService::sample();
    state.mode = "everyone";
    Opened opened(state);
    EXPECT_FALSE(opened.service.called("ShowForTenMinutes"));
}

TEST(ShareWindow, NearbyLooksForDevicesWhileShown)
{
    Opened opened;
    EXPECT_EQ(opened.window->currentPage(), "nearby");
    EXPECT_TRUE(opened.service.called("StartDiscovery"));
    const std::string dump = opened.dump();
    EXPECT_TRUE(has(dump, "Asha's phone"));
    EXPECT_TRUE(has(dump, "Asha's tablet"));
    EXPECT_TRUE(has(dump, "Sending · 64%"));
    opened.window->showPage("settings");
    EXPECT_TRUE(opened.service.called("StopDiscovery"));
}

TEST(ShareWindow, ReceivedListsTheQuestionFirst)
{
    Opened opened;
    opened.window->showPage("received");
    opened.driver->layout();
    const std::string dump = opened.dump();
    EXPECT_TRUE(has(dump, "Asha's phone wants to send “IMG_2041.jpg” and 2 more"));
    EXPECT_TRUE(has(dump, "PIN 4821 should match the phone"));
    EXPECT_TRUE(has(dump, "A link from Asha's phone"));
    EXPECT_TRUE(has(dump, "“Meet at the north gate at five”"));
    EXPECT_LT(dump.find("wants to send"), dump.find("A link from"));
}

TEST(ShareWindow, SentShowsHowEachWent)
{
    Opened opened;
    opened.window->showPage("sent");
    opened.driver->layout();
    const std::string dump = opened.dump();
    EXPECT_TRUE(has(dump, "“notes.pdf” to Asha's tablet"));
    EXPECT_TRUE(has(dump, "Declined"));
}

TEST(ShareWindow, SettingsShowTheServicesValues)
{
    Opened opened;
    opened.window->showPage("settings");
    opened.driver->layout();
    const std::string dump = opened.dump();
    EXPECT_TRUE(has(dump, "Danphe laptop"));
    EXPECT_TRUE(has(dump, "Downloads"));
    EXPECT_TRUE(has(dump, "Everyone for 10 minutes"));
}

TEST(ShareWindow, FilesToSendWaitForADevice)
{
    Opened opened;
    opened.window->sendFiles({"/tmp/a.jpg", "/tmp/b.jpg"});
    opened.driver->layout();
    EXPECT_TRUE(has(opened.dump(), "Pick a device to send “a.jpg” and 1 more"));
}

TEST(ShareWindow, TheQrCodePageStartsTheWebPage)
{
    Opened opened;
    opened.window->showPage("qr");
    opened.driver->layout();
    EXPECT_TRUE(opened.service.called("StartWebShare"));
    const std::string dump = opened.dump();
    EXPECT_TRUE(has(dump, "Use any phone with a camera"));
    EXPECT_TRUE(has(dump, "http://192.168.1.20:47128/0123456789abcdef0123456789abcdef/"));
    EXPECT_TRUE(has(dump, "notes.pdf"));
    EXPECT_TRUE(has(dump, "IMG_2041.jpg"));
    EXPECT_TRUE(has(dump, "Open for 9:"));
}

TEST(ShareWindow, TheQrCodePageSaysWhenItsOff)
{
    share::State state = FakeShareService::sample();
    state.web = {};
    state.webError = "This computer isn't connected to a network.";
    Opened opened(state);
    opened.window->showPage("qr");
    opened.driver->layout();
    const std::string dump = opened.dump();
    EXPECT_TRUE(has(dump, "This computer isn't connected to a network."));
    EXPECT_TRUE(has(dump, "Try Again"));
}

TEST(ShareWindow, ClosingTheWindowEndsTheWebPage)
{
    FakeShareService service;
    service.current = FakeShareService::sample();
    {
        ShareWindow window(service);
    }
    EXPECT_TRUE(service.called("StopWebShare"));
}

TEST(ShareWindow, SaysWhenTheServiceIsntRunning)
{
    FakeShareService service;
    service.available = false;
    ShareWindow window(service);
    window.window().show();
    ui::TestDriver driver(window.window(), [](const std::string&) {});
    driver.layout();
    std::string text;
    collectText(window.window().contentView(), text);
    EXPECT_TRUE(has(text, "Danphe Share's background service isn't running."));
    EXPECT_FALSE(service.called("ShowForTenMinutes"));
}
