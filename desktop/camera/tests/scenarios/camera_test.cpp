// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "../common/media.h"
#include "scenario.h"
#include "viewfinder.h"

#include "base/settings.h"
#include "ui/keys.h"

#include <algorithm>
#include <filesystem>

using namespace danphe::ui;
using namespace std::chrono_literals;
namespace fs = std::filesystem;

static std::vector<std::string> filesIn(const std::string& folder)
{
    std::vector<std::string> names;
    std::error_code error;
    for (const fs::directory_entry& entry : fs::directory_iterator(folder, error))
        names.push_back(entry.path().filename().string());
    std::sort(names.begin(), names.end());
    return names;
}

TEST(CameraTest, ShowsTheCamera)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    TestDriver& driver = *scenario.driver;
    EXPECT_TRUE(driver.shows("viewfinder"));
    EXPECT_FALSE(driver.shows("statePage"));
    EXPECT_TRUE(scenario.window->viewfinder()->hasPicture());
    EXPECT_TRUE(driver.find("shutter")->isEnabled());
    // One camera: nothing to switch to.
    EXPECT_FALSE(driver.shows("switchCameraButton"));
    // Nothing taken yet.
    EXPECT_FALSE(driver.find("thumbnail")->isEnabled());
}

TEST(CameraTest, TakesAPhoto)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("shutter"));
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->lastCapture().empty(); }));

    const std::vector<std::string> photos = filesIn(scenario.folder.file("Pictures/Camera"));
    ASSERT_EQ(photos.size(), 1u);
    EXPECT_EQ(photos[0].rfind("Photo ", 0), 0u) << photos[0];
    EXPECT_EQ(fs::path(photos[0]).extension(), ".jpg");
    EXPECT_EQ(scenario.window->lastCapture(), scenario.folder.file("Pictures/Camera/" + photos[0]));
    EXPECT_TRUE(fs::is_empty(scenario.folder.file("Pictures/Camera")) == false);

    // Its thumbnail opens it.
    EXPECT_TRUE(driver.find("thumbnail")->isEnabled());
    ASSERT_TRUE(driver.click("thumbnail"));
    ASSERT_EQ(scenario.opened.size(), 1u);
    EXPECT_EQ(scenario.opened[0].first, scenario.window->lastCapture());
    EXPECT_EQ(scenario.opened[0].second, "image/jpeg");
}

TEST(CameraTest, QuickPhotosGetNamesOfTheirOwn)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    for (int i = 0; i < 3; ++i)
        ASSERT_TRUE(scenario.driver->click("shutter"));
    ASSERT_TRUE(scenario.waitFor([&] { return filesIn(scenario.folder.file("Pictures/Camera")).size() == 3; }));
}

TEST(CameraTest, KeysTakePhotos)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    scenario.driver->typeKey(key::Space);
    ASSERT_TRUE(scenario.waitFor([&] { return filesIn(scenario.folder.file("Pictures/Camera")).size() == 1; }));
    scenario.driver->typeKey(key::Return);
    ASSERT_TRUE(scenario.waitFor([&] { return filesIn(scenario.folder.file("Pictures/Camera")).size() == 2; }));
}

TEST(CameraTest, TheMenuTakesPhotos)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    ASSERT_TRUE(scenario.driver->chooseMenuItem("File", "Take Photo"));
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->lastCapture().empty(); }));
    ASSERT_TRUE(scenario.driver->chooseMenuItem("File", "Show in Files"));
    ASSERT_EQ(scenario.shownInFiles.size(), 1u);
    EXPECT_EQ(scenario.shownInFiles[0], scenario.window->lastCapture());
}

TEST(CameraTest, RecordsAVideo)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.chooseSegment("mode", 1));
    EXPECT_EQ(scenario.window->mode(), CameraWindow::Mode::Video);
    ASSERT_TRUE(driver.click("shutter"));
    ASSERT_TRUE(scenario.window->isRecording());
    EXPECT_TRUE(driver.shows("recordingBadge"));
    // No switching to photos mid-recording.
    EXPECT_FALSE(driver.find("mode")->isEnabled());
    scenario.pause(1200ms);
    EXPECT_EQ(driver.text("recordingBadge:time"), "0:01");

    ASSERT_TRUE(driver.click("shutter"));
    EXPECT_FALSE(scenario.window->isRecording());
    EXPECT_FALSE(driver.shows("recordingBadge"));
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->lastCapture().empty(); }));
    EXPECT_EQ(scenario.window->finishingRecordings(), 0u);

    const std::vector<std::string> videos = filesIn(scenario.folder.file("Videos/Camera"));
    ASSERT_EQ(videos.size(), 1u);
    EXPECT_EQ(videos[0].rfind("Video ", 0), 0u) << videos[0];
    const MediaInfo info = probeMedia(scenario.window->lastCapture());
    EXPECT_EQ(info.videoTracks, 1);
    EXPECT_EQ(info.audioTracks, 0);
    EXPECT_EQ(info.width, 160);
    EXPECT_GT(info.seconds, 0.8);

    ASSERT_TRUE(driver.click("thumbnail"));
    ASSERT_EQ(scenario.opened.size(), 1u);
    EXPECT_EQ(scenario.opened[0].second, "video/mp4");
    EXPECT_TRUE(driver.find("mode")->isEnabled());
}

TEST(CameraTest, ClosingWhileRecordingKeepsTheVideo)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    scenario.window->setMode(CameraWindow::Mode::Video);
    scenario.window->pressShutter();
    ASSERT_TRUE(scenario.window->isRecording());
    scenario.pause(500ms);
    scenario.driver.reset();
    scenario.window.reset();
    const std::vector<std::string> videos = filesIn(scenario.folder.file("Videos/Camera"));
    ASSERT_EQ(videos.size(), 1u);
    EXPECT_EQ(probeMedia(scenario.folder.file("Videos/Camera/" + videos[0])).videoTracks, 1);
}

TEST(CameraTest, TheMicrophoneSwitchIsHeard)
{
    Scenario scenario({FakeCamera{}}, [](CameraServices& services) { services.sound = true; });
    scenario.switches->microphone = false;
    ASSERT_TRUE(scenario.waitForLive());
    scenario.window->setMode(CameraWindow::Mode::Video);
    scenario.window->pressShutter();
    scenario.driver->layout();
    EXPECT_TRUE(scenario.driver->shows("notice"));
    EXPECT_EQ(scenario.driver->text("notice:text"), "The microphone is turned off, so this video has no sound.");
    scenario.pause(300ms);
    scenario.window->pressShutter();
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->lastCapture().empty(); }));
    EXPECT_EQ(probeMedia(scenario.window->lastCapture()).audioTracks, 0);
}

TEST(CameraTest, TheTimerCountsDown)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    TestDriver& driver = *scenario.driver;
    ASSERT_TRUE(driver.click("timerButton"));
    ASSERT_TRUE(driver.choosePopupItem("3 Seconds"));
    EXPECT_EQ(scenario.window->timerSeconds(), 3);
    EXPECT_EQ(driver.text("timerButton"), "3s");

    ASSERT_TRUE(driver.click("shutter"));
    EXPECT_TRUE(scenario.window->isCountingDown());
    EXPECT_TRUE(driver.shows("countdown"));
    EXPECT_EQ(driver.text("countdown:number"), "3");
    // Escape calls it off.
    driver.typeKey(key::Escape);
    EXPECT_FALSE(scenario.window->isCountingDown());
    EXPECT_FALSE(driver.shows("countdown"));

    ASSERT_TRUE(driver.click("shutter"));
    scenario.pause(1300ms);
    EXPECT_EQ(driver.text("countdown:number"), "2");
    EXPECT_TRUE(scenario.window->lastCapture().empty());
    ASSERT_TRUE(scenario.waitFor([&] { return !scenario.window->lastCapture().empty(); }));
    EXPECT_FALSE(driver.shows("countdown"));
}

TEST(CameraTest, ChoicesAreRemembered)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    scenario.driver->chooseSegment("mode", 1);
    scenario.window->setMirrored(false);
    scenario.window->setTimerSeconds(10);
    scenario.open();
    EXPECT_EQ(scenario.window->mode(), CameraWindow::Mode::Video);
    EXPECT_FALSE(scenario.window->isMirrored());
    EXPECT_EQ(scenario.window->timerSeconds(), 10);
    ASSERT_TRUE(scenario.waitForLive());
    EXPECT_EQ(scenario.driver->text("timerButton"), "10s");
}

TEST(CameraTest, MirrorsThePictureOnly)
{
    Scenario scenario;
    ASSERT_TRUE(scenario.waitForLive());
    ASSERT_TRUE(scenario.window->isMirrored());
    const Image& shown = scenario.window->viewfinder()->picture();
    // The test card's green quarter is on the right; in the mirror it is on the left.
    EXPECT_EQ(pixelAt(shown, 10, 10), 0xff00ff00u);
    scenario.window->setMirrored(false);
    ASSERT_TRUE(scenario.waitFor([&] { return pixelAt(scenario.window->viewfinder()->picture(), 10, 10) == 0xffff0000u; }));
}

TEST(CameraTest, SwitchesCameras)
{
    Scenario scenario({FakeCamera{"Desk Camera"}, FakeCamera{"Document Camera"}});
    ASSERT_TRUE(scenario.waitForLive());
    TestDriver& driver = *scenario.driver;
    EXPECT_EQ(scenario.window->currentCamera(), 0u);
    ASSERT_TRUE(driver.shows("switchCameraButton"));
    ASSERT_TRUE(driver.click("switchCameraButton"));
    ASSERT_TRUE(driver.choosePopupItem("Document Camera"));
    ASSERT_TRUE(scenario.waitForLive());
    EXPECT_EQ(scenario.window->currentCamera(), 1u);
    EXPECT_EQ(scenario.cameras[1].opened, 1);

    // The choice outlasts the window.
    scenario.open();
    ASSERT_TRUE(scenario.waitForLive());
    EXPECT_EQ(scenario.window->currentCamera(), 1u);
}
