// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "controls.h"
#include "scenario.h"

using namespace danphe::ui;
using namespace std::chrono_literals;

static void withSound(CameraServices& services)
{
    services.sound = true;
}

TEST(MicrophoneTest, TurningTheCameraOnTurnsTheMicrophoneOnToo)
{
    Scenario scenario({}, [](CameraServices& services) {
        services.sound = true;
        auto* switches = static_cast<FakeSwitches*>(services.privacy.get());
        switches->camera = false;
        switches->microphone = false;
    });
    TestDriver& driver = *scenario.driver;
    ASSERT_EQ(scenario.window->state(), CameraWindow::State::CameraOff);
    EXPECT_EQ(driver.text("statePage:action"), "Turn On Camera and Microphone…");

    scenario.switches->onTurnedOn = [&] { scenario.cameras.push_back(FakeCamera{}); };
    ASSERT_TRUE(driver.click("statePage:action"));
    EXPECT_TRUE(scenario.switches->camera);
    EXPECT_TRUE(scenario.switches->microphone);
    // One password for both.
    EXPECT_EQ(scenario.switches->passwordPrompts, 1);
    ASSERT_TRUE(scenario.waitForLive());
}

TEST(MicrophoneTest, OnlyTheCameraWhenTheMicrophoneIsOn)
{
    Scenario scenario({}, [](CameraServices& services) {
        services.sound = true;
        static_cast<FakeSwitches*>(services.privacy.get())->camera = false;
    });
    TestDriver& driver = *scenario.driver;
    EXPECT_EQ(driver.text("statePage:action"), "Turn On Camera…");
    ASSERT_TRUE(driver.click("statePage:action"));
    EXPECT_EQ(scenario.switches->microphoneRequests, 0);
}

TEST(MicrophoneTest, ACancelledPasswordTurnsNothingOn)
{
    Scenario scenario({}, [](CameraServices& services) {
        services.sound = true;
        auto* switches = static_cast<FakeSwitches*>(services.privacy.get());
        switches->camera = false;
        switches->microphone = false;
        switches->allowTurningOn = false;
    });
    ASSERT_TRUE(scenario.driver->click("statePage:action"));
    EXPECT_FALSE(scenario.switches->camera);
    EXPECT_FALSE(scenario.switches->microphone);
    EXPECT_EQ(scenario.switches->microphoneRequests, 0);
}

TEST(MicrophoneTest, VideoModeShowsTheMicrophone)
{
    Scenario scenario({FakeCamera{}}, withSound);
    scenario.switches->microphone = false;
    ASSERT_TRUE(scenario.waitForLive());
    TestDriver& driver = *scenario.driver;
    // Photos have no sound.
    EXPECT_FALSE(driver.shows("microphoneButton"));

    ASSERT_TRUE(driver.chooseSegment("mode", 1));
    ASSERT_TRUE(driver.shows("microphoneButton"));
    auto* button = driver.find<GlyphButton>("microphoneButton");
    EXPECT_EQ(button->glyph(), "microphone-off");

    // A click turns it on, at the password, and the button follows the switch.
    ASSERT_TRUE(driver.click("microphoneButton"));
    EXPECT_TRUE(scenario.switches->microphone);
    EXPECT_EQ(scenario.switches->passwordPrompts, 1);
    EXPECT_EQ(button->glyph(), "microphone");

    // Turned off elsewhere, as in Control Center.
    scenario.switches->microphone = false;
    scenario.switches->changed.emit();
    driver.layout();
    EXPECT_EQ(button->glyph(), "microphone-off");

    // And off from here, which asks nothing.
    scenario.switches->microphone = true;
    scenario.switches->changed.emit();
    driver.layout();
    const int prompts = scenario.switches->passwordPrompts;
    ASSERT_TRUE(driver.click("microphoneButton"));
    EXPECT_FALSE(scenario.switches->microphone);
    EXPECT_EQ(scenario.switches->passwordPrompts, prompts);
}

TEST(MicrophoneTest, NotWhileRecording)
{
    Scenario scenario({FakeCamera{}}, withSound);
    scenario.switches->microphone = false;
    ASSERT_TRUE(scenario.waitForLive());
    scenario.window->setMode(CameraWindow::Mode::Video);
    scenario.window->pressShutter();
    ASSERT_TRUE(scenario.window->isRecording());
    scenario.driver->layout();
    EXPECT_FALSE(scenario.driver->find("microphoneButton")->isEnabled());
    scenario.window->pressShutter();
    ASSERT_TRUE(scenario.waitFor([&] { return scenario.window->finishingRecordings() == 0; }));
}
