// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <gtest/gtest.h>

#include "glyphs.h"
#include "ui/application.h"

int main(int argc, char** argv)
{
    testing::InitGoogleTest(&argc, argv);
    danphe::ui::Application application(argc, argv, danphe::ui::Application::Platform::Headless);
    store::registerGlyphs();
    return RUN_ALL_TESTS();
}
