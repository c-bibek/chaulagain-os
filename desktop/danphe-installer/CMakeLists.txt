cmake_minimum_required(VERSION 3.16)

project(danphe-installer VERSION 1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(GNUInstallDirs)
include(CTest)

find_package(DanpheToolkit REQUIRED)

add_subdirectory(common)
add_subdirectory(daemon)
add_subdirectory(src)

install(FILES data/logo.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/danphe-installer)

danphe_add_translations(danphe-installer SOURCES src common
                          DESKTOP_FILES data/danphe-installer.desktop data/danphe-installer-autostart.desktop)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-installer.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-installer-autostart.desktop
        DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/xdg/autostart
        RENAME danphe-installer.desktop)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
