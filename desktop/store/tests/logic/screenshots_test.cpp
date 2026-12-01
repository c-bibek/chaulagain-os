// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <filesystem>
#include <optional>
#include <string>

#include <gtest/gtest.h>

#include "base/file.h"
#include "base/hash.h"
#include "screenshots.h"

using namespace store;
using screenshots::resolve;
namespace base = danphe::base;

static constexpr const char* kCatalog =
        "https://c-bibek.github.io/chaulagain-os/debian/dists/trixie-nightly/main/store/catalog.json";
static constexpr const char* kStore = "https://c-bibek.github.io/chaulagain-os/debian/dists/trixie-nightly/main/store/";

static std::string sha256(const std::string& bytes)
{
    return base::CryptographicHash::hashHex(bytes, base::CryptographicHash::Algorithm::Sha256);
}

TEST(ScreenshotsTest, ResolvesAgainstTheCatalogsAddress)
{
    EXPECT_EQ(resolve("screenshots/danphe-calculator/1.png", kCatalog),
              std::string(kStore) + "screenshots/danphe-calculator/1.png");
    EXPECT_EQ(resolve("./screenshots/../2.png", kCatalog), std::string(kStore) + "2.png");
    EXPECT_EQ(resolve("../../shared/3.png", kCatalog),
              "https://c-bibek.github.io/chaulagain-os/debian/dists/trixie-nightly/shared/3.png");
    EXPECT_EQ(resolve("../../../../../../../../4.png", kCatalog), "https://c-bibek.github.io/4.png");
    EXPECT_EQ(resolve("/chaulagain-os/5.png", kCatalog), "https://c-bibek.github.io/chaulagain-os/5.png");
    EXPECT_EQ(resolve("6.png?size=2x", kCatalog), std::string(kStore) + "6.png?size=2x");
    EXPECT_EQ(resolve("7.png", "https://example.org"), "https://example.org/7.png");
    EXPECT_EQ(resolve("8.png", "https://example.org/a/catalog.json?x=1/2"), "https://example.org/a/8.png");
}

TEST(ScreenshotsTest, TakesHttpsAddressesAsTheyAre)
{
    EXPECT_EQ(resolve("https://example.org/shot.png", kCatalog), "https://example.org/shot.png");
    EXPECT_EQ(resolve("HTTPS://example.org/shot.png", kCatalog), "HTTPS://example.org/shot.png");
    EXPECT_EQ(resolve("  https://example.org/shot.png  ", kCatalog), "https://example.org/shot.png");
}

TEST(ScreenshotsTest, RefusesEverythingElse)
{
    EXPECT_EQ(resolve("", kCatalog), "");
    EXPECT_EQ(resolve("http://example.org/shot.png", kCatalog), "");
    EXPECT_EQ(resolve("file:///etc/passwd", kCatalog), "");
    EXPECT_EQ(resolve("ftp://example.org/shot.png", kCatalog), "");
    EXPECT_EQ(resolve("data:image/png;base64,AAAA", kCatalog), "");
    EXPECT_EQ(resolve("javascript:alert(1)", kCatalog), "");
    EXPECT_EQ(resolve("https:shot.png", kCatalog), "");
    EXPECT_EQ(resolve("https:///shot.png", kCatalog), "");
    EXPECT_EQ(resolve("//example.org/shot.png", kCatalog), "");
    EXPECT_EQ(resolve("a shot.png", kCatalog), "");
    EXPECT_EQ(resolve("a\\shot.png", kCatalog), "");
    EXPECT_EQ(resolve("shot\n.png", kCatalog), "");
    // A catalog that came over plain http, or from nowhere known.
    EXPECT_EQ(resolve("shot.png", "http://example.org/main/store/catalog.json"), "");
    EXPECT_EQ(resolve("shot.png", ""), "");
    EXPECT_EQ(resolve("shot.png", "catalog.json"), "");
}

TEST(ScreenshotsTest, ResolvesBesideACatalogFile)
{
    EXPECT_EQ(resolve("screenshots/1.png", "/home/user/catalog/catalog.json"), "/home/user/catalog/screenshots/1.png");
    EXPECT_EQ(resolve("../2.png", "/home/user/catalog/catalog.json"), "/home/user/2.png");
    EXPECT_EQ(resolve("https://example.org/3.png", "/home/user/catalog.json"), "https://example.org/3.png");
    EXPECT_EQ(resolve("4.png?x", "/home/user/catalog.json"), "");
}

TEST(ScreenshotsTest, MatchesTheDigest)
{
    EXPECT_TRUE(screenshots::matches("abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    EXPECT_FALSE(screenshots::matches("abd", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    EXPECT_FALSE(screenshots::matches("abc", "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"));
}

TEST(ScreenshotsTest, FetchesOverHttpsOrFromFilesOnly)
{
    std::string error;
    EXPECT_FALSE(screenshots::fetch("http://example.org/shot.png", &error));
    EXPECT_FALSE(error.empty());
    error.clear();
    EXPECT_FALSE(screenshots::fetch("ftp://example.org/shot.png", &error));
    EXPECT_FALSE(error.empty());
}

class LoadTest : public testing::Test
{
protected:
    void SetUp() override
    {
        ASSERT_TRUE(directory.isValid());
        cache = directory.path() + "/cache";
        source = directory.path() + "/shot.png";
        bytes = std::string("\x89PNG\r\n\x1a\n", 8) + std::string(300, 'x') + "the picture";
        ASSERT_TRUE(base::file::writeAtomically(source, bytes));
        shot.location = source;
        shot.sha256 = sha256(bytes);
    }

    // Reads the file, counting.
    screenshots::Fetcher counting()
    {
        return [this](const std::string& location, std::string* error) {
            ++fetches;
            return screenshots::fetch(location, error);
        };
    }

    base::file::TemporaryDirectory directory{"/tmp", "store-screenshots"};
    std::string cache;
    std::string source;
    std::string bytes;
    Screenshot shot;
    int fetches = 0;
};

TEST_F(LoadTest, AGoodFileLoadsAndIsCached)
{
    const screenshots::Loaded loaded = screenshots::load(shot, cache, counting());
    EXPECT_EQ(loaded.error, "");
    EXPECT_EQ(loaded.path, cache + "/" + shot.sha256 + ".png");
    EXPECT_EQ(base::file::read(loaded.path), bytes);
    EXPECT_EQ(fetches, 1);

    // The cached file is used while it matches.
    const screenshots::Loaded again = screenshots::load(shot, cache, counting());
    EXPECT_EQ(again.path, loaded.path);
    EXPECT_EQ(fetches, 1);
}

TEST_F(LoadTest, AChangedByteIsRefused)
{
    std::string changed = bytes;
    changed[20] ^= 1;
    ASSERT_TRUE(base::file::writeAtomically(source, changed));
    const screenshots::Loaded loaded = screenshots::load(shot, cache, counting());
    EXPECT_EQ(loaded.path, "");
    EXPECT_FALSE(loaded.error.empty());
    // Nothing that failed the check is kept.
    EXPECT_FALSE(std::filesystem::exists(cache + "/" + shot.sha256 + ".png"));
}

TEST_F(LoadTest, ACachedFileThatNoLongerMatchesIsFetchedAgain)
{
    ASSERT_TRUE(base::file::writeAtomically(cache + "/" + shot.sha256 + ".png", "tampered"));
    const screenshots::Loaded loaded = screenshots::load(shot, cache, counting());
    EXPECT_EQ(loaded.error, "");
    EXPECT_EQ(fetches, 1);
    EXPECT_EQ(base::file::read(loaded.path), bytes);

    // Tampered with, and the source gone or changed too: nothing.
    ASSERT_TRUE(base::file::writeAtomically(loaded.path, "tampered"));
    ASSERT_TRUE(base::file::writeAtomically(source, "something else"));
    const screenshots::Loaded refused = screenshots::load(shot, cache, counting());
    EXPECT_EQ(refused.path, "");
    EXPECT_FALSE(std::filesystem::exists(loaded.path));
}

TEST_F(LoadTest, NeedsADigestAndAnAddress)
{
    Screenshot noDigest = shot;
    noDigest.sha256 = "1234";
    EXPECT_EQ(screenshots::load(noDigest, cache, counting()).path, "");
    Screenshot traversal = shot;
    traversal.sha256 = "../../" + std::string(58, 'a');
    EXPECT_EQ(screenshots::load(traversal, cache, counting()).path, "");
    Screenshot nowhere = shot;
    nowhere.location.clear();
    EXPECT_EQ(screenshots::load(nowhere, cache, counting()).path, "");
    EXPECT_EQ(fetches, 0);
}

TEST(ScreenshotsTest, CachesUnderXdgCacheHome)
{
    const std::string directory = screenshots::defaultCacheDirectory();
    EXPECT_TRUE(directory.ends_with("/danphe-store/screenshots")) << directory;
}
