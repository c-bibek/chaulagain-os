// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "../common/media.h"
#include "scenario.h"

#include <filesystem>

using namespace danphe::ui;
using namespace std::chrono_literals;
using camera::CameraError;

TEST(StatesTest, NoCamera)
{
    Scenario scenario({});
    TestDriver& driver = *scenario.driver;
    EXPECT_EQ(scenario.window->state(), CameraWindow::State::NoCamera);
    EXPECT_TRUE(driver.shows("statePage"));
    EXPECT_EQ(driver.text("statePage:title"), "No Camera Found");
    EXPECT_FALSE(driver.shows("statePage:action"));
    EXPECT_FALSE(driver.find("shutter")->isEnabled());

    // A camera plugged in.
    scenario.cameras.push_back(FakeCamera{});
    scenario.window->refreshCameras();
    ASSERT_TRUE(scenario.waitForLive());
    EXPECT_FALSE(driver.shows("statePage"));
}

TEST(StatesTest, TheCameraSwitchedOff)
{
    Scenario scenario({}, [](CameraServices& services) {
        static_cast<FakeSwitches*>(services.privacy.get())->camera = false;
    });
    TestDriver& driver = *scenario.driver;
    EXPECT_EQ(scenario.window->state(), CameraWindow::State::CameraOff);
    EXPECT_EQ(driver.text("statePage:title"), "The Camera Is Turned Off");
    ASSERT_TRUE(driver.shows("statePage:action"));

    // Turned on, the camera comes back as its device does.
    scenario.switches->onTurnedOn = [&] { scenario.cameras.push_back(FakeCamera{}); };
    ASSERT_TRUE(driver.click("statePage:action"));
    EXPECT_EQ(scenario.switches->turnOnRequests, 1);
    ASSERT_TRUE(scenario.waitForLive());
}

TEST(StatesTest, TurningOnRefused)
{
    Scenario scenario({});
    scenario.switches->camera = false;
    scenario.switches->allowTurningOn = false;
    scenario.window->refreshCameras();
    scenario.driver->layout();
    ASSERT_EQ(scenario.window->state(), CameraWindow::State::CameraOff);
    ASSERT_TRUE(scenario.driver->click("statePage:action"));
    scenario.pause(900ms);
    EXPECT_EQ(scenario.window->state(), CameraWindow::State::CameraOff);
}

TEST(StatesTest, TheSwitchTurnedOffWhileShowing)
{
    Scenario scenario({});
    EXPECT_EQ(scenario.window->state(), CameraWindow::State::NoCamera);
    scenario.switches->camera = false;
    scenario.switches->changed.emit();
    EXPECT_EQ(scenario.window->state(), CameraWindow::State::CameraOff);
}

TEST(StatesTest, ABusyCamera)
{
    FakeCamera busy;
    busy.startError = CameraError::Busy;
    Scenario scenario({busy});
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(scenario.waitFor([&] { return scenario.window->state() == CameraWindow::State::Busy; }));
    EXPECT_EQ(driver.text("statePage:title"), "The Camera Is in Use");
    EXPECT_FALSE(driver.find("shutter")->isEnabled());

    // The other app lets go.
    scenario.cameras[0].startError = CameraError::None;
    ASSERT_TRUE(driver.click("statePage:action"));
    ASSERT_TRUE(scenario.waitForLive());
}

TEST(StatesTest, ABusyCameraIsTriedAgainByItself)
{
    FakeCamera busy;
    busy.startError = CameraError::Busy;
    Scenario scenario({busy});
    ASSERT_TRUE(scenario.waitFor([&] { return scenario.window->state() == CameraWindow::State::Busy; }));
    scenario.cameras[0].startError = CameraError::None;
    ASSERT_TRUE(scenario.waitFor([&] { return scenario.window->state() == CameraWindow::State::Live; }, 6s));
}

TEST(StatesTest, CamerasThatCannotBeUsed)
{
    FakeCamera locked;
    locked.startError = CameraError::PermissionDenied;
    Scenario denied({locked});
    ASSERT_TRUE(denied.waitFor([&] { return denied.window->state() == CameraWindow::State::NotAllowed; }));
    EXPECT_EQ(denied.driver->text("statePage:title"), "This Camera Is Not Allowed");
    EXPECT_FALSE(denied.driver->shows("statePage:action"));

    FakeCamera odd;
    odd.startError = CameraError::Unsupported;
    Scenario unsupported({odd});
    ASSERT_TRUE(unsupported.waitFor([&] { return unsupported.window->state() == CameraWindow::State::Unsupported; }));
    EXPECT_EQ(unsupported.driver->text("statePage:title"), "This Camera Is Not Supported");
}

TEST(StatesTest, ComesBackAfterTheCameraGoesAway)
{
    FakeCamera flaky;
    flaky.failAfterFrames = 5;
    Scenario scenario({flaky});
    ASSERT_TRUE(scenario.waitFor([&] { return scenario.cameras[0].opened == 2; }));
    ASSERT_TRUE(scenario.waitForLive());
}

TEST(StatesTest, ARecordingIsSavedWhenTheCameraGoesAway)
{
    FakeCamera flaky;
    flaky.failAfterFrames = 40;
    Scenario scenario({flaky});
    ASSERT_TRUE(scenario.waitForLive());
    scenario.window->setMode(CameraWindow::Mode::Video);
    scenario.window->pressShutter();
    ASSERT_TRUE(scenario.window->isRecording());
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->isRecording(); }));
    EXPECT_TRUE(scenario.driver->shows("notice"));
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->lastCapture().empty(); }));
    EXPECT_EQ(probeMedia(scenario.window->lastCapture()).videoTracks, 1);
}

TEST(StatesTest, PhotosWithNowhereToGo)
{
    Scenario scenario({FakeCamera{}}, [](CameraServices& services) { services.photoFolder = "/proc/no-photos-here"; });
    ASSERT_TRUE(scenario.waitForLive());
    ASSERT_TRUE(scenario.driver->click("shutter"));
    EXPECT_TRUE(scenario.driver->shows("notice"));
    EXPECT_EQ(scenario.driver->text("notice:text").rfind("Photos cannot be saved in /proc/no-photos-here", 0), 0u);
    EXPECT_TRUE(scenario.window->lastCapture().empty());
}
