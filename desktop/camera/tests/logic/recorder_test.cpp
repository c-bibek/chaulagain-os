// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "../common/media.h"
#include "../common/pictures.h"
#include "../common/scratchfolder.h"
#include "recorder.h"

#include <gtest/gtest.h>

#include <cmath>
#include <filesystem>
#include <numbers>
#include <vector>

using namespace camera;
using danphe::ui::Image;

static constexpr int64_t kStartUs = 5000000;
static constexpr int64_t kFrameUs = 33333;

// Feeds the recorder pictures at 30 a second, and a tone heard alongside them.
static void record(Recorder& recorder, const AVFrame* picture, int frames, bool sound)
{
    std::vector<float> chunk(1024);
    int64_t samples = 0;
    for (int i = 0; i < frames; ++i) {
        const int64_t time = kStartUs + i * kFrameUs;
        recorder.addVideo(picture, time);
        while (sound && (samples + 1024) * 1000000 / Recorder::kAudioRate <= time - kStartUs) {
            for (size_t j = 0; j < chunk.size(); ++j)
                chunk[j] = 0.3f * float(std::sin(2 * std::numbers::pi * 440 * double(samples + int64_t(j)) / 48000));
            samples += 1024;
            recorder.addAudio(chunk.data(), chunk.size(), kStartUs + samples * 1000000 / Recorder::kAudioRate);
        }
    }
}

static bool finish(Recorder& recorder, std::string& failure)
{
    bool saved = false;
    recorder.finish([&](bool done, const std::string& why) {
        saved = done;
        failure = why;
    });
    recorder.wait();
    return saved;
}

TEST(RecorderTest, WritesPicturesAndSound)
{
    ScratchFolder folder;
    const std::string path = folder.file("Video.mp4");
    Recorder recorder({path, 320, 240, 30, true});
    std::string error;
    ASSERT_TRUE(recorder.open(error)) << error;
    EXPECT_TRUE(recorder.hasAudio());
    const Image card = testCard(320, 240);
    FrameDecoder decoder;
    record(recorder, decoder.decode(argbFrame(card)), 45, true);
    std::string failure;
    ASSERT_TRUE(finish(recorder, failure)) << failure;

    const MediaInfo info = probeMedia(path);
    ASSERT_TRUE(info.opened);
    EXPECT_EQ(info.videoTracks, 1);
    EXPECT_EQ(info.audioTracks, 1);
    EXPECT_EQ(info.videoCodec, "h264");
    EXPECT_EQ(info.audioCodec, "aac");
    EXPECT_EQ(info.width, 320);
    EXPECT_EQ(info.height, 240);
    EXPECT_NEAR(info.seconds, 1.5, 0.25);
    EXPECT_FALSE(std::filesystem::exists(folder.file(".Video.mp4.part")));
}

TEST(RecorderTest, WithoutSound)
{
    ScratchFolder folder;
    const std::string path = folder.file("Quiet.mp4");
    Recorder recorder({path, 320, 240, 30, false});
    std::string error;
    ASSERT_TRUE(recorder.open(error)) << error;
    EXPECT_FALSE(recorder.hasAudio());
    const Image card = testCard(320, 240);
    FrameDecoder decoder;
    record(recorder, decoder.decode(argbFrame(card)), 30, false);
    std::string failure;
    ASSERT_TRUE(finish(recorder, failure)) << failure;
    const MediaInfo info = probeMedia(path);
    EXPECT_EQ(info.videoTracks, 1);
    EXPECT_EQ(info.audioTracks, 0);
}

TEST(RecorderTest, OddSizesRoundDown)
{
    ScratchFolder folder;
    const std::string path = folder.file("Odd.mp4");
    Recorder recorder({path, 321, 241, 30, false});
    std::string error;
    ASSERT_TRUE(recorder.open(error)) << error;
    const Image card = testCard(321, 241);
    FrameDecoder decoder;
    record(recorder, decoder.decode(argbFrame(card)), 10, false);
    std::string failure;
    ASSERT_TRUE(finish(recorder, failure)) << failure;
    const MediaInfo info = probeMedia(path);
    EXPECT_EQ(info.width, 320);
    EXPECT_EQ(info.height, 240);
}

TEST(RecorderTest, AnUnfinishedRecordingLeavesNothing)
{
    ScratchFolder folder;
    {
        Recorder recorder({folder.file("Gone.mp4"), 160, 120, 30, true});
        std::string error;
        ASSERT_TRUE(recorder.open(error)) << error;
        const Image card = testCard(160, 120);
        FrameDecoder decoder;
        record(recorder, decoder.decode(argbFrame(card)), 10, true);
    }
    EXPECT_TRUE(std::filesystem::is_empty(folder.path()));
}

TEST(RecorderTest, NoPicturesNoFile)
{
    ScratchFolder folder;
    Recorder recorder({folder.file("Empty.mp4"), 160, 120, 30, false});
    std::string error;
    ASSERT_TRUE(recorder.open(error)) << error;
    std::string failure;
    EXPECT_FALSE(finish(recorder, failure));
    EXPECT_FALSE(failure.empty());
    EXPECT_FALSE(std::filesystem::exists(folder.file("Empty.mp4")));
}

TEST(RecorderTest, AMissingFolderFailsToOpen)
{
    Recorder recorder({"/nonexistent/folder/Video.mp4", 160, 120, 30, false});
    std::string error;
    EXPECT_FALSE(recorder.open(error));
    EXPECT_FALSE(error.empty());
    std::string failure;
    EXPECT_FALSE(finish(recorder, failure));
}
