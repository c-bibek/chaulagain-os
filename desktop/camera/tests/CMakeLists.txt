# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

find_package(GTest REQUIRED)
include(GoogleTest)

# Cameras, pictures and recordings alone: no window comes in.
add_executable(camera-logic-tests
    logic/main.cpp
    logic/capturesession_test.cpp
    logic/mediafiles_test.cpp
    logic/picture_test.cpp
    logic/recorder_test.cpp
    logic/streamformat_test.cpp
)
target_link_libraries(camera-logic-tests PRIVATE camera-core PkgConfig::FFmpeg GTest::gtest)
gtest_discover_tests(camera-logic-tests PROPERTIES LABELS logic)

# The window, headless, with a still picture for a camera.
add_executable(camera-scenario-tests
    scenarios/main.cpp
    scenarios/camera_test.cpp
    scenarios/microphone_test.cpp
    scenarios/states_test.cpp
)
target_link_libraries(camera-scenario-tests PRIVATE camera-ui PkgConfig::FFmpeg GTest::gtest)
gtest_discover_tests(camera-scenario-tests PROPERTIES LABELS scenario RESOURCE_LOCK camera-ui)

# Renders the window headless, for a look at its layout:
#   camera-capture DIR [SCALE]
add_executable(camera-capture layout/capture.cpp)
target_link_libraries(camera-capture PRIVATE camera-ui)
