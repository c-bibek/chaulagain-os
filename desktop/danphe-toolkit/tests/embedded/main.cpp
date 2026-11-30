// SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
// SPDX-License-Identifier: BSD-3-Clause

#include <gtest/gtest.h>

#include "base/event_loop.h"
#include "ui/application.h"
#include "ui/text_configuration.h"

danphe::base::EventLoop* g_hostLoop = nullptr;

int main(int argc, char** argv)
{
    testing::InitGoogleTest(&argc, argv);
    danphe::ui::setTextConfigurationFile(DANPHE_TOOLKIT_TEST_FONTS_CONF);
    // As the compositor does: the host's loop exists first and is shared.
    danphe::base::EventLoop hostLoop;
    g_hostLoop = &hostLoop;
    danphe::ui::Application application(argc, argv,
                                          danphe::ui::Application::Platform::Embedded);
    return RUN_ALL_TESTS();
}
