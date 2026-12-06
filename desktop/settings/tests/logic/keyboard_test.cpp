// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include <gtest/gtest.h>

#include <optional>
#include <string>
#include <unistd.h>
#include <vector>

#include "base/file.h"
#include "pages/keyboard/inputsources.h"
#include "pages/keyboard/keyboard.h"

using namespace settings;

static constexpr const char* kRules = R"(<?xml version="1.0" encoding="UTF-8"?>
<xkbConfigRegistry version="1.1">
  <modelList>
    <model><configItem><name>pc105</name><description>Generic 105-key PC</description></configItem></model>
  </modelList>
  <layoutList>
    <layout>
      <configItem><name>us</name><shortDescription>en</shortDescription><description>English (US)</description></configItem>
      <variantList>
        <variant><configItem><name>intl</name><description>English (US, intl., with dead keys)</description></configItem></variant>
      </variantList>
    </layout>
    <layout>
      <configItem><name>custom</name><description>A user-defined custom Layout</description></configItem>
    </layout>
    <layout>
      <configItem><name>de</name><description>German</description></configItem>
      <variantList>
        <variant><configItem><name>nodeadkeys</name><description>German (no dead keys)</description></configItem></variant>
      </variantList>
    </layout>
    <layout>
      <configItem><name>ad</name><description>catalan &amp; andorra</description></configItem>
    </layout>
  </layoutList>
  <optionList>
    <group><configItem><name>grp</name><description>Switching to another layout</description></configItem></group>
  </optionList>
</xkbConfigRegistry>
)";

TEST(KeyboardLayouts, ReadsLayoutsAndVariantsSortedByName)
{
    char path[] = "/tmp/settings-rules-XXXXXX";
    const int fd = mkstemp(path);
    ASSERT_GE(fd, 0);
    close(fd);
    ASSERT_TRUE(danphe::base::file::writeAtomically(path, kRules));
    const std::vector<KeyboardLayout> layouts = readKeyboardLayouts(path);
    unlink(path);

    // The custom placeholder is left out; case does not order the names, and
    // a comma sorts before a closing parenthesis, as with QCollator.
    ASSERT_EQ(layouts.size(), 5u);
    EXPECT_EQ(layouts[0].id, "ad");
    EXPECT_EQ(layouts[0].name, "catalan & andorra");
    EXPECT_EQ(layouts[1].id, "us-intl");
    EXPECT_EQ(layouts[1].name, "English (US, intl., with dead keys)");
    EXPECT_EQ(layouts[2].id, "us");
    EXPECT_EQ(layouts[3].id, "de");
    EXPECT_EQ(layouts[4].id, "de-nodeadkeys");
}

TEST(InputSources, KeyboardLayoutSourcesAndTheirLayouts)
{
    EXPECT_EQ(layoutOfSource("keyboard-us"), "us");
    EXPECT_EQ(layoutOfSource("keyboard-us-intl"), "us-intl");
    EXPECT_EQ(layoutOfSource("pinyin"), "");
    EXPECT_EQ(layoutOfSource("keyboard-"), "");
    EXPECT_EQ(sourceForLayout("np"), "keyboard-np");
}

TEST(InputSources, AKeyboardLayoutComesFirst)
{
    using Ids = std::vector<std::string>;
    EXPECT_EQ(orderedSources({"keyboard-us", "keyboard-np"}, "us"), (Ids{"keyboard-us", "keyboard-np"}));
    // The first keyboard layout in the list moves to the front.
    EXPECT_EQ(orderedSources({"pinyin", "keyboard-np", "keyboard-us"}, "us"),
              (Ids{"keyboard-np", "pinyin", "keyboard-us"}));
    // Without one, the given layout goes there.
    EXPECT_EQ(orderedSources({"pinyin"}, "de"), (Ids{"keyboard-de", "pinyin"}));
    EXPECT_EQ(orderedSources({"pinyin"}, ""), (Ids{"keyboard-us", "pinyin"}));
    // Repeats and empty ids are dropped.
    EXPECT_EQ(orderedSources({"keyboard-us", "", "keyboard-us", "pinyin"}, "us"), (Ids{"keyboard-us", "pinyin"}));
}

TEST(InputSources, ReadsAnInputMethodFromItsCatalogEntry)
{
    const std::optional<InputSource> source = readInputMethodEntry("pinyin",
                                                                   "[InputMethod]\r\n"
                                                                   "# A comment=not a key\n"
                                                                   "Name=Pinyin\n"
                                                                   "Name[zh_CN]=拼音\n"
                                                                   "Icon=input-pinyin\n"
                                                                   "LangCode=zh_CN\n"
                                                                   "\n"
                                                                   "[Addon]\n"
                                                                   "Name=Other\n");
    ASSERT_TRUE(source.has_value());
    EXPECT_EQ(source->id, "pinyin");
    EXPECT_EQ(source->name, "Pinyin");
    EXPECT_EQ(source->icon, "input-pinyin");

    // Without an icon it is drawn as a keyboard; without a name it is none.
    EXPECT_EQ(readInputMethodEntry("x", "[InputMethod]\nName=X\n")->icon, "input-keyboard");
    EXPECT_FALSE(readInputMethodEntry("x", "[InputMethod]\nIcon=x\n").has_value());
    EXPECT_FALSE(readInputMethodEntry("x", "[Addon]\nName=X\n").has_value());
}
