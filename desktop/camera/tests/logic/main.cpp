// SPDX-FileCopyrightText: 2026 Chaulagain OS
// SPDX-License-Identifier: BSD-3-Clause

#include <gtest/gtest.h>

extern "C" {
#include <libavutil/log.h>
}

int main(int argc, char** argv)
{
    testing::InitGoogleTest(&argc, argv);
    // The damaged frames the tests feed the decoder on purpose need no complaints.
    av_log_set_level(AV_LOG_QUIET);
    return RUN_ALL_TESTS();
}
