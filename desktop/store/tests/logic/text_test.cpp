// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <string>
#include <vector>

#include <gtest/gtest.h>

#include "app.h"
#include "text.h"

using namespace store;

static App app(std::string name, std::string summary)
{
    App result;
    result.package = "danphe-test";
    result.name = std::move(name);
    result.summary = std::move(summary);
    return result;
}

TEST(TextTest, MatchesWordStartsOfNameAndSummary)
{
    const App calculator = app("Calculator", "Perform calculations");
    EXPECT_TRUE(text::matches(calculator, ""));
    EXPECT_TRUE(text::matches(calculator, "  "));
    EXPECT_TRUE(text::matches(calculator, "cal"));
    EXPECT_TRUE(text::matches(calculator, "CALC"));
    EXPECT_TRUE(text::matches(calculator, "perf"));
    EXPECT_TRUE(text::matches(calculator, "calc perf"));
    EXPECT_FALSE(text::matches(calculator, "lator"));
    EXPECT_FALSE(text::matches(calculator, "calc video"));

    const App monitor = app("System Monitor", "View resource usage and manage running processes");
    EXPECT_TRUE(text::matches(monitor, "mon"));
    EXPECT_TRUE(text::matches(monitor, "running"));
    EXPECT_TRUE(text::matches(monitor, "system, monitor"));

    const App editor = app("Text-Editor", "Édite du texte");
    EXPECT_TRUE(text::matches(editor, "editor"));
    EXPECT_TRUE(text::matches(editor, "ÉDITE"));
    EXPECT_TRUE(text::matches(editor, "édite"));

    const App chinese = app("计算器", "进行计算");
    EXPECT_TRUE(text::matches(chinese, "计算"));
    EXPECT_TRUE(text::matches(chinese, "算器"));
}

TEST(TextTest, FormatsSizes)
{
    EXPECT_EQ(text::formatSize(0), "");
    EXPECT_EQ(text::formatSize(-1), "");
    EXPECT_EQ(text::formatSize(512), "512 bytes");
    EXPECT_EQ(text::formatSize(999), "999 bytes");
    EXPECT_EQ(text::formatSize(1000), "1.0 KB");
    EXPECT_EQ(text::formatSize(123456), "123 KB");
    EXPECT_EQ(text::formatSize(456789), "457 KB");
    EXPECT_EQ(text::formatSize(12400000), "12.4 MB");
    EXPECT_EQ(text::formatSize(1250000000), "1.2 GB");
}

TEST(TextTest, SplitsParagraphs)
{
    EXPECT_TRUE(text::paragraphs("").empty());
    EXPECT_TRUE(text::paragraphs("\n \n").empty());
    EXPECT_EQ(text::paragraphs("One line."), std::vector<std::string>{"One line."});
    EXPECT_EQ(text::paragraphs("First line\nruns on.\n\n\nSecond.\r\n\r\n  Third.  "),
              (std::vector<std::string>{"First line runs on.", "Second.", "Third."}));
}
