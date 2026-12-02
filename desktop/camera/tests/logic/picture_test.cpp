// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "../common/media.h"
#include "../common/pictures.h"
#include "../common/scratchfolder.h"
#include "picture.h"

#include <gtest/gtest.h>

#include <filesystem>
#include <fstream>
#include <iterator>
#include <vector>

using namespace camera;
using danphe::ui::Image;

static constexpr uint32_t kRed = 0xffff0000u;
static constexpr uint32_t kGreen = 0xff00ff00u;
static constexpr uint32_t kBlue = 0xff0000ffu;
static constexpr uint32_t kWhite = 0xffffffffu;

TEST(PictureTest, StillFramesComeThroughUnchanged)
{
    const Image card = testCard(64, 48);
    FrameDecoder decoder;
    const AVFrame* picture = decoder.decode(argbFrame(card));
    ASSERT_TRUE(picture);
    PictureScaler scaler;
    Image shown;
    ASSERT_TRUE(scaler.toImage(picture, shown));
    ASSERT_EQ(shown.width(), 64);
    ASSERT_EQ(shown.height(), 48);
    EXPECT_EQ(pixelAt(shown, 5, 5), kRed);
    EXPECT_EQ(pixelAt(shown, 60, 5), kGreen);
    EXPECT_EQ(pixelAt(shown, 5, 40), kBlue);
    EXPECT_EQ(pixelAt(shown, 60, 40), kWhite);
}

TEST(PictureTest, MirroredPicturesTurnLeftToRight)
{
    const Image card = testCard(64, 48);
    FrameDecoder decoder;
    const AVFrame* picture = decoder.decode(argbFrame(card));
    ASSERT_TRUE(picture);
    PictureScaler scaler;
    Image shown;
    ASSERT_TRUE(scaler.toImage(picture, shown, true));
    EXPECT_EQ(pixelAt(shown, 5, 5), kGreen);
    EXPECT_EQ(pixelAt(shown, 60, 5), kRed);
    EXPECT_EQ(pixelAt(shown, 5, 40), kWhite);
}

TEST(PictureTest, YuyvFramesBecomeColours)
{
    // Two rows of a white pair and a black pair, at video range.
    std::vector<uint8_t> bytes;
    for (int row = 0; row < 2; ++row) {
        for (const uint8_t byte : {235, 128, 235, 128, 16, 128, 16, 128})
            bytes.push_back(byte);
    }
    RawFrame frame;
    frame.data = bytes.data();
    frame.size = bytes.size();
    frame.format = {kYuyv, 4, 2, 1, 30};
    frame.stride = 8;
    FrameDecoder decoder;
    const AVFrame* picture = decoder.decode(frame);
    ASSERT_TRUE(picture);
    PictureScaler scaler;
    Image shown;
    ASSERT_TRUE(scaler.toImage(picture, shown));
    EXPECT_TRUE(near(pixelAt(shown, 0, 0), kWhite, 4)) << std::hex << pixelAt(shown, 0, 0);
    EXPECT_TRUE(near(pixelAt(shown, 3, 1), 0xff000000u, 4)) << std::hex << pixelAt(shown, 3, 1);
}

TEST(PictureTest, ShortFramesAreLeftOut)
{
    std::vector<uint8_t> bytes(10, 0);
    RawFrame frame;
    frame.data = bytes.data();
    frame.size = bytes.size();
    frame.format = {kYuyv, 64, 48, 1, 30};
    frame.stride = 128;
    FrameDecoder decoder;
    EXPECT_EQ(decoder.decode(frame), nullptr);
}

TEST(PictureTest, DamagedJpegFramesAreLeftOut)
{
    std::vector<uint8_t> junk(2000, 0x42);
    RawFrame frame;
    frame.data = junk.data();
    frame.size = junk.size();
    frame.format = {kMotionJpeg, 320, 240, 1, 30};
    FrameDecoder decoder;
    EXPECT_EQ(decoder.decode(frame), nullptr);
}

TEST(PictureTest, PhotosAreJpegFilesThatReadBack)
{
    ScratchFolder folder;
    const std::string path = folder.file("Photo.jpg");
    const Image card = testCard(320, 240);
    FrameDecoder decoder;
    const AVFrame* picture = decoder.decode(argbFrame(card));
    ASSERT_TRUE(picture);
    std::string error;
    ASSERT_TRUE(writeJpeg(picture, path, error)) << error;
    EXPECT_FALSE(std::filesystem::exists(folder.file(".Photo.jpg.part")));

    // Read back as a camera's Motion JPEG frame is.
    std::ifstream file(path, std::ios::binary);
    const std::vector<uint8_t> bytes((std::istreambuf_iterator<char>(file)), std::istreambuf_iterator<char>());
    ASSERT_GT(bytes.size(), 100u);
    EXPECT_EQ(bytes[0], 0xff);
    EXPECT_EQ(bytes[1], 0xd8);
    RawFrame frame;
    frame.data = bytes.data();
    frame.size = bytes.size();
    frame.format = {kMotionJpeg, 320, 240, 1, 30};
    FrameDecoder reader;
    const AVFrame* back = reader.decode(frame);
    ASSERT_TRUE(back);
    EXPECT_EQ(back->width, 320);
    EXPECT_EQ(back->height, 240);
    PictureScaler scaler;
    Image shown;
    ASSERT_TRUE(scaler.toImage(back, shown));
    EXPECT_TRUE(near(pixelAt(shown, 80, 60), kRed, 24)) << std::hex << pixelAt(shown, 80, 60);
    EXPECT_TRUE(near(pixelAt(shown, 240, 60), kGreen, 24)) << std::hex << pixelAt(shown, 240, 60);
    EXPECT_TRUE(near(pixelAt(shown, 80, 180), kBlue, 24)) << std::hex << pixelAt(shown, 80, 180);
    EXPECT_TRUE(near(pixelAt(shown, 240, 180), kWhite, 24)) << std::hex << pixelAt(shown, 240, 180);
}

TEST(PictureTest, PhotosIntoAMissingFolderFail)
{
    const Image card = testCard(32, 32);
    FrameDecoder decoder;
    const AVFrame* picture = decoder.decode(argbFrame(card));
    ASSERT_TRUE(picture);
    std::string error;
    EXPECT_FALSE(writeJpeg(picture, "/nonexistent/folder/Photo.jpg", error));
    EXPECT_FALSE(error.empty());
}

TEST(PictureTest, SmallPicturesKeepTheirShape)
{
    int width = 0;
    int height = 0;
    fitInside(1280, 720, 160, width, height);
    EXPECT_EQ(width, 160);
    EXPECT_EQ(height, 90);
    fitInside(720, 1280, 160, width, height);
    EXPECT_EQ(width, 90);
    EXPECT_EQ(height, 160);
    // Never larger than they are.
    fitInside(100, 50, 160, width, height);
    EXPECT_EQ(width, 100);
    EXPECT_EQ(height, 50);

    const Image card = testCard(320, 240);
    FrameDecoder decoder;
    const Image small = smallImage(decoder.decode(argbFrame(card)), 160);
    ASSERT_EQ(small.width(), 160);
    ASSERT_EQ(small.height(), 120);
    EXPECT_TRUE(near(pixelAt(small, 20, 20), kRed, 8));
    EXPECT_TRUE(near(pixelAt(small, 140, 100), kWhite, 8));
}
