// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "cameras.h"
#include "streamformat.h"

#include <gtest/gtest.h>

using namespace camera;

static StreamFormat format(uint32_t pixelFormat, int width, int height, int rate)
{
    return {pixelFormat, width, height, 1, uint32_t(rate)};
}

TEST(StreamFormatTest, PrefersTheLargestSmoothPictureUpTo720p)
{
    const std::vector<StreamFormat> offered = {
        format(kYuyv, 640, 480, 30),
        format(kYuyv, 1280, 720, 10),
        format(kMotionJpeg, 1280, 720, 30),
        format(kMotionJpeg, 1920, 1080, 30),
        format(kMotionJpeg, 640, 480, 30),
    };
    EXPECT_EQ(chooseFormat(offered), format(kMotionJpeg, 1280, 720, 30));
}

TEST(StreamFormatTest, SmoothnessComesBeforeSize)
{
    // 720p only ten times a second loses to 480p at 30.
    const std::vector<StreamFormat> offered = {format(kYuyv, 1280, 720, 10), format(kYuyv, 640, 480, 30)};
    EXPECT_EQ(chooseFormat(offered), format(kYuyv, 640, 480, 30));
}

TEST(StreamFormatTest, ThirtyRatherThanSixty)
{
    const std::vector<StreamFormat> offered = {format(kMotionJpeg, 1280, 720, 60), format(kMotionJpeg, 1280, 720, 30)};
    EXPECT_EQ(chooseFormat(offered), format(kMotionJpeg, 1280, 720, 30));
}

TEST(StreamFormatTest, UncompressedWhenAsGood)
{
    const std::vector<StreamFormat> offered = {format(kMotionJpeg, 640, 480, 30), format(kYuyv, 640, 480, 30)};
    EXPECT_EQ(chooseFormat(offered), format(kYuyv, 640, 480, 30));
}

TEST(StreamFormatTest, TheSmallestWhenNothingFits)
{
    const std::vector<StreamFormat> offered = {format(kMotionJpeg, 3840, 2160, 30), format(kMotionJpeg, 1920, 1080, 30)};
    EXPECT_EQ(chooseFormat(offered), format(kMotionJpeg, 1920, 1080, 30));
}

TEST(StreamFormatTest, NothingReadable)
{
    const uint32_t grey = fourCc('G', 'R', 'E', 'Y');
    EXPECT_FALSE(chooseFormat({format(grey, 640, 480, 30)}));
    EXPECT_FALSE(chooseFormat({}));
    EXPECT_FALSE(chooseFormat({format(kYuyv, 0, 480, 30)}));
}

TEST(StreamFormatTest, Names)
{
    EXPECT_EQ(pixelFormatName(kMotionJpeg), "MJPG");
    EXPECT_EQ(pixelFormatName(kYuyv), "YUYV");
    EXPECT_DOUBLE_EQ(format(kYuyv, 640, 480, 30).framesPerSecond(), 30);
}

TEST(CamerasTest, DisplayNames)
{
    EXPECT_EQ(displayName("HP HD Webcam [Fixed]: HP HD Webc"), "HP HD Webcam [Fixed]");
    EXPECT_EQ(displayName("Integrated Camera: Integrated C"), "Integrated Camera");
    EXPECT_EQ(displayName("USB Camera"), "USB Camera");
    EXPECT_EQ(displayName("Studio: Desk"), "Studio: Desk");
    EXPECT_EQ(displayName("  "), "");
}

TEST(CamerasTest, VideoDeviceNames)
{
    EXPECT_TRUE(isVideoDeviceName("video0"));
    EXPECT_TRUE(isVideoDeviceName("video12"));
    EXPECT_FALSE(isVideoDeviceName("video"));
    EXPECT_FALSE(isVideoDeviceName("video0p"));
    EXPECT_FALSE(isVideoDeviceName("media0"));
    EXPECT_FALSE(isVideoDeviceName("v4l-subdev0"));
}

TEST(CamerasTest, NoCamerasInAnEmptyFolder)
{
    EXPECT_TRUE(findCameras("/nonexistent").empty());
}
