# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

find_package(GTest REQUIRED)
include(GoogleTest)

# The model alone: no toolkit ui and no PackageKit; a fake backend stands
# in for the system.
add_executable(store-logic-tests
    logic/main.cpp
    logic/catalog_test.cpp
    logic/debversion_test.cpp
    logic/dpkgstatus_test.cpp
    logic/screenshots_test.cpp
    logic/store_test.cpp
    logic/text_test.cpp
)
target_include_directories(store-logic-tests PRIVATE support)
target_link_libraries(store-logic-tests PRIVATE store-core GTest::gtest)
gtest_discover_tests(store-logic-tests PROPERTIES LABELS logic)

# What the user does and then sees, through the toolkit's test driver.
add_executable(store-scenario-tests
    scenarios/main.cpp
    scenarios/screenshots_test.cpp
    scenarios/store_test.cpp
)
target_include_directories(store-scenario-tests PRIVATE support)
target_link_libraries(store-scenario-tests PRIVATE store-ui GTest::gtest)
gtest_discover_tests(store-scenario-tests PROPERTIES LABELS scenario RESOURCE_LOCK store-ui)

add_executable(store-capture layout/capture.cpp)
target_include_directories(store-capture PRIVATE support)
target_link_libraries(store-capture PRIVATE store-ui)
