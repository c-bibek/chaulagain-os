cmake_minimum_required(VERSION 3.22)

project(danphe-dm
    VERSION 1.0
    DESCRIPTION "Danphe display manager"
    LANGUAGES CXX
)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(GNUInstallDirs)
option(BUILD_TESTING "Build the test suite" OFF)
include(CTest)

find_package(DanpheToolkit REQUIRED)
find_library(PAM_LIBRARY pam)
if(NOT PAM_LIBRARY)
    message(FATAL_ERROR "danphe-dm needs libpam")
endif()

set(DM_HELPER_PATH ${CMAKE_INSTALL_FULL_LIBEXECDIR}/danphe-dm-helper)
set(DM_SESSION_WRAPPER ${CMAKE_INSTALL_FULL_LIBEXECDIR}/danphe-dm-session)

add_library(danphe-dm-common STATIC common/wire.cpp)
target_link_libraries(danphe-dm-common PUBLIC Danphe::ToolkitBase)

add_executable(danphe-dm
    daemon/backgrounds.cpp
    daemon/config.cpp
    daemon/daemon.cpp
    daemon/greeterserver.cpp
    daemon/helperprocess.cpp
    daemon/main.cpp
    daemon/sessions.cpp
    daemon/state.cpp
    daemon/terminal.cpp
)
target_compile_definitions(danphe-dm PRIVATE
    DM_HELPER_PATH="${DM_HELPER_PATH}"
    DM_SESSION_WRAPPER="${DM_SESSION_WRAPPER}"
)
target_link_libraries(danphe-dm PRIVATE danphe-dm-common)

# No event loop and no threads: PAM modules and the session's fork run here.
add_executable(danphe-dm-helper helper/main.cpp)
target_link_libraries(danphe-dm-helper PRIVATE danphe-dm-common ${PAM_LIBRARY})

install(TARGETS danphe-dm DESTINATION ${CMAKE_INSTALL_BINDIR})
install(TARGETS danphe-dm-helper DESTINATION ${CMAKE_INSTALL_LIBEXECDIR})
install(PROGRAMS data/danphe-dm-session DESTINATION ${CMAKE_INSTALL_LIBEXECDIR})
install(FILES data/danphe-dm.service DESTINATION /usr/lib/systemd/system)
install(FILES data/danphe-dm.pam DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/pam.d
        RENAME danphe-dm)
install(FILES data/danphe-dm-greeter.pam DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/pam.d
        RENAME danphe-dm-greeter)
install(FILES data/org.danphe.DisplayManager.conf
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system.d)
foreach(unit pipewire.socket pipewire.service pipewire-pulse.socket pipewire-pulse.service
        wireplumber.service filter-chain.service)
    install(FILES data/no-greeter-audio.conf
            DESTINATION /usr/lib/systemd/user/${unit}.d
            RENAME danphe-dm.conf)
endforeach()

danphe_add_translations(danphe-dm SOURCES daemon helper)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
