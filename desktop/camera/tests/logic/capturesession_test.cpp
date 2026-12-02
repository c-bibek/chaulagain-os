// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "../common/media.h"
#include "../common/pictures.h"
#include "../common/scratchfolder.h"
#include "capturesession.h"
#include "recorder.h"
#include "stillsource.h"

#include <gtest/gtest.h>

#include <chrono>
#include <condition_variable>
#include <filesystem>
#include <mutex>
#include <optional>
#include <thread>

using namespace camera;
using namespace std::chrono_literals;
using danphe::ui::Image;

// What a session told, gathered from its thread.
class Events
{
public:
    CaptureSession::Events events()
    {
        CaptureSession::Events events;
        events.started = [this](const StreamFormat& format) {
            update([&] {
                started = true;
                this->format = format;
            });
        };
        events.frameReady = [this] { update([&] { ++frames; }); };
        events.failed = [this](CameraError error, const std::string&) { update([&] { failure = error; }); };
        events.photoTaken = [this](PhotoResult photo) { update([&] { photos.push_back(std::move(photo)); }); };
        return events;
    }

    template<typename Condition>
    bool waitFor(Condition condition)
    {
        std::unique_lock lock(m_mutex);
        return m_changed.wait_for(lock, 5s, condition);
    }

    bool started = false;
    StreamFormat format;
    int frames = 0;
    std::optional<CameraError> failure;
    std::vector<PhotoResult> photos;

private:
    template<typename Change>
    void update(Change change)
    {
        {
            std::lock_guard lock(m_mutex);
            change();
        }
        m_changed.notify_all();
    }

    std::mutex m_mutex;
    std::condition_variable m_changed;
};

TEST(CaptureSessionTest, ShowsPictures)
{
    Events events;
    CaptureSession session(std::make_unique<StillSource>(testCard(64, 48)), events.events());
    session.start();
    ASSERT_TRUE(events.waitFor([&] { return events.frames > 0; }));
    EXPECT_TRUE(events.started);
    EXPECT_EQ(events.format.width, 64);
    Image image;
    ASSERT_TRUE(session.takePreview(image));
    EXPECT_EQ(image.width(), 64);
    EXPECT_EQ(image.height(), 48);
    EXPECT_EQ(pixelAt(image, 2, 2), 0xffff0000u);
    // Told once until the picture is taken, then again for the next one.
    ASSERT_TRUE(events.waitFor([&] { return events.frames > 1; }));
}

TEST(CaptureSessionTest, MirrorsWhatItShows)
{
    Events events;
    CaptureSession session(std::make_unique<StillSource>(testCard(64, 48)), events.events());
    session.setMirrored(true);
    session.start();
    ASSERT_TRUE(events.waitFor([&] { return events.frames > 0; }));
    Image image;
    ASSERT_TRUE(session.takePreview(image));
    EXPECT_EQ(pixelAt(image, 2, 2), 0xff00ff00u);
}

TEST(CaptureSessionTest, TakesPhotosTheRightWayRound)
{
    ScratchFolder folder;
    Events events;
    CaptureSession session(std::make_unique<StillSource>(testCard(64, 48)), events.events());
    session.setMirrored(true);
    session.start();
    session.takePhoto(folder.file("Photo.jpg"), 32);
    ASSERT_TRUE(events.waitFor([&] { return !events.photos.empty(); }));
    const PhotoResult& photo = events.photos.front();
    EXPECT_TRUE(photo.saved) << photo.error;
    EXPECT_EQ(photo.path, folder.file("Photo.jpg"));
    EXPECT_TRUE(std::filesystem::exists(photo.path));
    ASSERT_EQ(photo.thumbnail.width(), 32);
    ASSERT_EQ(photo.thumbnail.height(), 24);
    // Not mirrored: red stays at the top left.
    EXPECT_TRUE(near(pixelAt(photo.thumbnail, 3, 3), 0xffff0000u, 8));
}

TEST(CaptureSessionTest, ThumbnailsAlone)
{
    Events events;
    CaptureSession session(std::make_unique<StillSource>(testCard(64, 48)), events.events());
    session.start();
    session.takePhoto({}, 16);
    ASSERT_TRUE(events.waitFor([&] { return !events.photos.empty(); }));
    EXPECT_TRUE(events.photos.front().saved);
    EXPECT_TRUE(events.photos.front().path.empty());
    EXPECT_EQ(events.photos.front().thumbnail.width(), 16);
}

TEST(CaptureSessionTest, ABusyCameraFailsToStart)
{
    auto source = std::make_unique<StillSource>(testCard(64, 48));
    source->setStartError(CameraError::Busy);
    Events events;
    CaptureSession session(std::move(source), events.events());
    session.start();
    ASSERT_TRUE(events.waitFor([&] { return events.failure.has_value(); }));
    EXPECT_EQ(*events.failure, CameraError::Busy);
    EXPECT_FALSE(events.started);
}

TEST(CaptureSessionTest, ACameraUnpluggedEndsIt)
{
    auto source = std::make_unique<StillSource>(testCard(64, 48));
    source->failAfter(3, CameraError::Disconnected);
    Events events;
    CaptureSession session(std::move(source), events.events());
    session.start();
    ASSERT_TRUE(events.waitFor([&] { return events.failure.has_value(); }));
    EXPECT_EQ(*events.failure, CameraError::Disconnected);
    EXPECT_TRUE(events.started);
}

TEST(CaptureSessionTest, StopsAtOnce)
{
    Events events;
    CaptureSession session(std::make_unique<StillSource>(testCard(64, 48)), events.events());
    session.start();
    ASSERT_TRUE(events.waitFor([&] { return events.started; }));
    const auto before = std::chrono::steady_clock::now();
    session.stop();
    EXPECT_LT(std::chrono::steady_clock::now() - before, 200ms);
    EXPECT_FALSE(events.failure.has_value());
}

TEST(CaptureSessionTest, RecordsWhileARecorderIsSet)
{
    ScratchFolder folder;
    const std::string path = folder.file("Video.mp4");
    auto source = std::make_unique<StillSource>(testCard(64, 48));
    StillSource* still = source.get();
    Events events;
    CaptureSession session(std::move(source), events.events());
    session.start();
    ASSERT_TRUE(events.waitFor([&] { return events.started; }));

    Recorder recorder({path, events.format.width, events.format.height, 30, false});
    std::string error;
    ASSERT_TRUE(recorder.open(error)) << error;
    const int before = still->framesSent();
    session.setRecorder(&recorder);
    const auto deadline = std::chrono::steady_clock::now() + 5s;
    while (still->framesSent() < before + 15 && std::chrono::steady_clock::now() < deadline)
        std::this_thread::sleep_for(20ms);
    session.setRecorder(nullptr);
    ASSERT_GE(still->framesSent(), before + 15);
    bool saved = false;
    std::string failure;
    recorder.finish([&](bool done, const std::string& why) {
        saved = done;
        failure = why;
    });
    recorder.wait();
    EXPECT_TRUE(saved) << failure;
    const MediaInfo info = probeMedia(path);
    EXPECT_EQ(info.videoTracks, 1);
    EXPECT_GT(info.seconds, 0.3);
}
