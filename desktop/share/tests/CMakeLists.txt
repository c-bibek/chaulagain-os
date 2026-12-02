# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

find_package(GTest REQUIRED)
include(GoogleTest)

# The service's state alone: no window.
add_executable(share-logic-tests logic/sharestate_test.cpp)
target_link_libraries(share-logic-tests PRIVATE share-core GTest::gtest_main)
gtest_discover_tests(share-logic-tests PROPERTIES LABELS logic)

# The window, headless, with a stand-in service.
add_executable(share-scenario-tests scenarios/main.cpp scenarios/window_test.cpp)
target_include_directories(share-scenario-tests PRIVATE common)
target_link_libraries(share-scenario-tests PRIVATE share-ui GTest::gtest)
gtest_discover_tests(share-scenario-tests PROPERTIES LABELS scenario RESOURCE_LOCK share-ui)

# Renders each page headless, for a look at its layout:
#   share-capture DIR [SCALE]
add_executable(share-capture layout/capture.cpp)
target_include_directories(share-capture PRIVATE common)
target_link_libraries(share-capture PRIVATE share-ui)

# The service's own tests.
if(DANPHE_SHARE_BUILD_SERVICE)
    add_test(NAME service-tests
        COMMAND ${CMAKE_COMMAND} -E env CARGO_TARGET_DIR=${CMAKE_BINARY_DIR}/cargo
                ${CARGO} test --release --locked --manifest-path ${PROJECT_SOURCE_DIR}/service/Cargo.toml)
    set_tests_properties(service-tests PROPERTIES LABELS logic)
endif()
