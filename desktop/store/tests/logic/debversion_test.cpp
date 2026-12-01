// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <cstdlib>
#include <string>
#include <utility>
#include <vector>

#include <gtest/gtest.h>
#include <sys/wait.h>
#include <unistd.h>

#include "debversion.h"

using store::debversion::compare;

static int sign(int value)
{
    return (value > 0) - (value < 0);
}

// Each pair in order, older first.
static const std::vector<std::pair<std::string, std::string>> kOlderNewer{
    {"1.0", "1.1"},
    {"1.9", "1.10"},
    {"1.0~rc1", "1.0"},
    {"1.0~~", "1.0~"},
    {"1.0~", "1.0"},
    {"1.0", "1.0a"},
    {"1.0a", "1.0+"},
    {"1.0", "1.0.1"},
    {"1.0", "1.0-1"},
    {"1.0-1", "1.0-2"},
    {"1.0-9", "1.0-10"},
    {"2.0", "1:0.1"},
    {"1:1.0", "2:0.1"},
    {"1.0", "1.0+b1"},
    {"0.9-1", "1.0~git20261201133638.d4d7a24-1"},
    {"1.0~git20261201133638.d4d7a24-1+ci20261201134003", "1.0~git20261202081500.0a1b2c3-1+ci20261202082000"},
    {"1.0~git20261201133638.d4d7a24-1+ci20261201134003", "1.0~git20261201133638.d4d7a24-1+ci20261201134004"},
    {"1.0~git20261201133638.d4d7a24-1+ci20261201134003", "1.0-1"},
    {"1.0~git20261201133638.d4d7a24-1+ci20261201134003", "1.0+git20261201133638.d4d7a24+ci20261201134003"},
    {"1.2.3-4", "1.2.3-4.1"},
    {"a", "b"},
    {"", "0.1"},
};

TEST(DebVersionTest, OrdersAsDpkgDoes)
{
    for (const auto& [older, newer] : kOlderNewer) {
        EXPECT_LT(compare(older, newer), 0) << older << " < " << newer;
        EXPECT_GT(compare(newer, older), 0) << newer << " > " << older;
    }
}

TEST(DebVersionTest, EqualForms)
{
    EXPECT_EQ(compare("1.0", "1.0"), 0);
    EXPECT_EQ(compare("0:1.0", "1.0"), 0);
    EXPECT_EQ(compare("1.0-0", "1.0"), 0);
    EXPECT_EQ(compare("1.01", "1.1"), 0);
    EXPECT_EQ(compare("1.0~git1-1", "1.0~git1-1"), 0);
}

TEST(DebVersionTest, IsNewer)
{
    EXPECT_TRUE(store::debversion::isNewer("1.1", "1.0"));
    EXPECT_FALSE(store::debversion::isNewer("1.0", "1.0"));
    EXPECT_FALSE(store::debversion::isNewer("1.0~rc1", "1.0"));
}

// The same answers as dpkg itself, where it is installed.
TEST(DebVersionTest, AgreesWithDpkg)
{
    if (access("/usr/bin/dpkg", X_OK) != 0)
        GTEST_SKIP() << "dpkg is not installed";
    const auto dpkgSays = [](const std::string& a, const char* op, const std::string& b) {
        const pid_t pid = fork();
        if (pid == 0) {
            execl("/usr/bin/dpkg", "dpkg", "--compare-versions", a.c_str(), op, b.c_str(), static_cast<char*>(nullptr));
            _exit(127);
        }
        int status = 0;
        waitpid(pid, &status, 0);
        return WIFEXITED(status) && WEXITSTATUS(status) == 0;
    };
    std::vector<std::pair<std::string, std::string>> pairs = kOlderNewer;
    pairs.emplace_back("1.0", "1.0");
    pairs.emplace_back("1.0-0", "1.0");
    pairs.emplace_back("2:1.0", "10.0");
    for (const auto& [a, b] : pairs) {
        if (a.empty() || b.empty())
            continue;
        const int ours = sign(compare(a, b));
        const int theirs = dpkgSays(a, "lt", b) ? -1 : (dpkgSays(a, "eq", b) ? 0 : 1);
        EXPECT_EQ(ours, theirs) << a << " vs " << b;
    }
}
