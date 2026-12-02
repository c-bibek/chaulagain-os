// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "../common/scratchfolder.h"
#include "mediafiles.h"

#include <gtest/gtest.h>

#include <fstream>

using namespace camera;

static std::tm moment()
{
    std::tm time{};
    time.tm_year = 2026 - 1900;
    time.tm_mon = 11;
    time.tm_mday = 1;
    time.tm_hour = 18;
    time.tm_min = 5;
    time.tm_sec = 7;
    return time;
}

TEST(MediaFilesTest, NamedAfterTheTime)
{
    ScratchFolder folder;
    EXPECT_EQ(newFilePath(folder.path(), "Photo", moment(), "jpg"), folder.file("Photo 2026-12-01 18.05.07.jpg"));
    EXPECT_EQ(newFilePath(folder.path(), "Video", moment(), "mp4"), folder.file("Video 2026-12-01 18.05.07.mp4"));
}

TEST(MediaFilesTest, TakenNamesGetANumber)
{
    ScratchFolder folder;
    std::ofstream(folder.file("Photo 2026-12-01 18.05.07.jpg")) << "x";
    EXPECT_EQ(newFilePath(folder.path(), "Photo", moment(), "jpg"), folder.file("Photo 2026-12-01 18.05.07 (2).jpg"));
    std::ofstream(folder.file("Photo 2026-12-01 18.05.07 (2).jpg")) << "x";
    EXPECT_EQ(newFilePath(folder.path(), "Photo", moment(), "jpg"), folder.file("Photo 2026-12-01 18.05.07 (3).jpg"));
    // Another kind of file does not take the name.
    EXPECT_EQ(newFilePath(folder.path(), "Photo", moment(), "png"), folder.file("Photo 2026-12-01 18.05.07.png"));
}

TEST(MediaFilesTest, ReservedNamesAreTaken)
{
    // A photo on its way to the disk holds its name already.
    ScratchFolder folder;
    const std::string first = newFilePath(folder.path(), "Photo", moment(), "jpg");
    EXPECT_EQ(newFilePath(folder.path(), "Photo", moment(), "jpg", {first}),
              folder.file("Photo 2026-12-01 18.05.07 (2).jpg"));
}

TEST(MediaFilesTest, MakesFolders)
{
    ScratchFolder folder;
    std::string error;
    EXPECT_TRUE(makeFolder(folder.file("Pictures/Camera"), error)) << error;
    EXPECT_TRUE(std::filesystem::is_directory(folder.file("Pictures/Camera")));
    EXPECT_TRUE(makeFolder(folder.file("Pictures/Camera"), error));

    std::ofstream(folder.file("file")) << "x";
    EXPECT_FALSE(makeFolder(folder.file("file/inside"), error));
    EXPECT_FALSE(error.empty());
}

TEST(MediaFilesTest, DefaultFoldersAreCameraFolders)
{
    EXPECT_EQ(std::filesystem::path(defaultPhotoFolder()).filename(), "Camera");
    EXPECT_EQ(std::filesystem::path(defaultVideoFolder()).filename(), "Camera");
    EXPECT_NE(defaultPhotoFolder(), defaultVideoFolder());
}
