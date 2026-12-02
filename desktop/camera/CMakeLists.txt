# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

cmake_minimum_required(VERSION 3.16)

project(danphe-camera VERSION 1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(GNUInstallDirs)
include(CTest)

find_package(DanpheToolkit REQUIRED)
find_package(Threads REQUIRED)
find_package(PkgConfig REQUIRED)
pkg_check_modules(FFmpeg REQUIRED IMPORTED_TARGET libavcodec libavformat libavutil libswscale)
pkg_check_modules(PipeWire REQUIRED IMPORTED_TARGET libpipewire-0.3)

# Cameras, pictures, photos and recordings, with no window.
add_library(camera-core STATIC
    src/core/audiocapture.cpp
    src/core/cameras.cpp
    src/core/capturesession.cpp
    src/core/mediafiles.cpp
    src/core/picture.cpp
    src/core/privacy.cpp
    src/core/recorder.cpp
    src/core/stillsource.cpp
    src/core/streamformat.cpp
)
target_include_directories(camera-core PUBLIC src/core)
target_link_libraries(camera-core PUBLIC Danphe::Toolkit Threads::Threads PRIVATE PkgConfig::FFmpeg PkgConfig::PipeWire)

# The glyphs, built in.
file(GLOB CAMERA_ICONS CONFIGURE_DEPENDS ${PROJECT_SOURCE_DIR}/icons/*.svg)
set(CAMERA_EMBEDDED ${CMAKE_CURRENT_BINARY_DIR}/icons.cpp)
# A list would be split into separate arguments on the way to the script.
string(REPLACE ";" "|" CAMERA_ICON_LIST "${CAMERA_ICONS}")
add_custom_command(OUTPUT ${CAMERA_EMBEDDED}
    COMMAND ${CMAKE_COMMAND} -DOUTPUT=${CAMERA_EMBEDDED}
            -DFILES=${CAMERA_ICON_LIST} -P ${PROJECT_SOURCE_DIR}/cmake/EmbedGlyphs.cmake
    DEPENDS ${CAMERA_ICONS} ${PROJECT_SOURCE_DIR}/cmake/EmbedGlyphs.cmake
    VERBATIM)

add_library(camera-ui STATIC
    src/ui/camerawindow.cpp
    src/ui/controls.cpp
    src/ui/darkappearance.cpp
    src/ui/services.cpp
    src/ui/viewfinder.cpp
    ${CAMERA_EMBEDDED}
)
target_include_directories(camera-ui PUBLIC src src/ui)
target_link_libraries(camera-ui PUBLIC camera-core Danphe::Toolkit)

add_executable(${PROJECT_NAME} src/main.cpp)
target_compile_definitions(${PROJECT_NAME} PRIVATE CAMERA_VERSION="${PROJECT_VERSION}")
target_link_libraries(${PROJECT_NAME} PRIVATE camera-ui)

install(TARGETS ${PROJECT_NAME} RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})

danphe_add_translations(danphe-camera SOURCES src DESKTOP_FILES danphe-camera.desktop)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-camera.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
