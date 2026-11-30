# SPDX-FileCopyrightText: 2026 Reion Wong <reionwong@gmail.com>
# SPDX-License-Identifier: BSD-3-Clause

cmake_minimum_required(VERSION 3.16)

project(danphe-system-monitor VERSION 1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(GNUInstallDirs)
include(CTest)

find_package(DanpheToolkit REQUIRED)
find_package(PkgConfig REQUIRED)
pkg_check_modules(ICU REQUIRED IMPORTED_TARGET icu-uc icu-i18n)

add_library(monitor-backend STATIC
    src/diskreader.cpp
    src/fileutil.cpp
    src/gpureader.cpp
    src/monitor.cpp
    src/networkreader.cpp
    src/nvmlreader.cpp
    src/preferences.cpp
    src/processlist.cpp
    src/procreader.cpp
    src/textutil.cpp
)
target_include_directories(monitor-backend PUBLIC src)
target_link_libraries(monitor-backend PUBLIC Danphe::ToolkitBase PRIVATE PkgConfig::ICU ${CMAKE_DL_LIBS})

# The glyphs, built in.
file(GLOB SYSTEM_MONITOR_ICONS CONFIGURE_DEPENDS ${PROJECT_SOURCE_DIR}/icons/*.svg)
set(SYSTEM_MONITOR_EMBEDDED ${CMAKE_CURRENT_BINARY_DIR}/icons.cpp)
# A list would be split into separate arguments on the way to the script.
string(REPLACE ";" "|" SYSTEM_MONITOR_ICON_LIST "${SYSTEM_MONITOR_ICONS}")
add_custom_command(OUTPUT ${SYSTEM_MONITOR_EMBEDDED}
    COMMAND ${CMAKE_COMMAND} -DOUTPUT=${SYSTEM_MONITOR_EMBEDDED}
            -DFILES=${SYSTEM_MONITOR_ICON_LIST} -P ${PROJECT_SOURCE_DIR}/cmake/EmbedIcons.cmake
    DEPENDS ${SYSTEM_MONITOR_ICONS} ${PROJECT_SOURCE_DIR}/cmake/EmbedIcons.cmake
    VERBATIM)

add_library(monitor-ui STATIC
    src/views/chartcard.cpp
    src/views/colors.cpp
    src/views/components.cpp
    src/views/historygraph.cpp
    src/views/mainwindow.cpp
    src/views/processdetails.cpp
    src/views/processespage.cpp
    src/views/resourcepage.cpp
    src/views/summarycard.cpp
    src/views/textmetrics.cpp
    ${SYSTEM_MONITOR_EMBEDDED}
)
target_include_directories(monitor-ui PUBLIC src src/views)
target_link_libraries(monitor-ui PUBLIC monitor-backend Danphe::Toolkit)

add_executable(${PROJECT_NAME} src/main.cpp)
target_compile_definitions(${PROJECT_NAME} PRIVATE SYSTEM_MONITOR_VERSION="${PROJECT_VERSION}")
target_link_libraries(${PROJECT_NAME} PRIVATE monitor-ui)

install(TARGETS ${PROJECT_NAME} RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})

danphe_add_translations(danphe-system-monitor SOURCES src DESKTOP_FILES danphe-system-monitor.desktop)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-system-monitor.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
