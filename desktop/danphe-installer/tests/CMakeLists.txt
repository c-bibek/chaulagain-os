find_package(GTest REQUIRED)
include(GoogleTest)

# The window's tests and those of the C++ common it takes. The service is
# Rust; its tests are cargo's. contract_test.cpp keeps the two sides of the
# D-Bus contract the same (dbus-contract.txt).
add_executable(installer-tests
    contract_test.cpp
    installer_test.cpp
    languages_test.cpp
    partitioning_test.cpp
    timezones_test.cpp
    window_test.cpp
)
target_compile_definitions(installer-tests PRIVATE CONTRACT_FILE="${CMAKE_CURRENT_SOURCE_DIR}/dbus-contract.txt")
target_link_libraries(installer-tests PRIVATE installer-ui GTest::gtest_main)
gtest_discover_tests(installer-tests)

add_executable(installer-capture capture.cpp)
target_link_libraries(installer-capture PRIVATE installer-ui)
