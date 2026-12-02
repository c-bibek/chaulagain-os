// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include "controls.h"
#include "picture.h"

#include "ui/application.h"

#include <gtest/gtest.h>

using namespace danphe::ui;

int main(int argc, char** argv)
{
    testing::InitGoogleTest(&argc, argv);
    camera::quietMediaLibraries();
    Application application(argc, argv, Application::Platform::Headless);
    look::registerGlyphs();
    return RUN_ALL_TESTS();
}
