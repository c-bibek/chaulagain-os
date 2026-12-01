# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

cmake_minimum_required(VERSION 3.16)

project(danphe-store VERSION 1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(GNUInstallDirs)
include(CTest)

find_package(DanpheToolkit REQUIRED)
find_package(DanpheClients REQUIRED COMPONENTS packagekit)
find_package(PkgConfig REQUIRED)
pkg_check_modules(StoreIcu REQUIRED IMPORTED_TARGET icu-uc)
# The https client the calendar already fetches its subscriptions with.
pkg_check_modules(StoreCurl REQUIRED IMPORTED_TARGET libcurl)

# The model: the catalog and its screenshots, dpkg's status, Debian versions
# and the store's state. No toolkit ui and no PackageKit, so the logic tests
# need neither.
add_library(store-core STATIC
    src/core/app.cpp
    src/core/catalog.cpp
    src/core/debversion.cpp
    src/core/dpkgstatus.cpp
    src/core/screenshots.cpp
    src/core/store.cpp
    src/core/text.cpp
)
target_include_directories(store-core PUBLIC src/core)
target_link_libraries(store-core PUBLIC Danphe::ToolkitBase PRIVATE PkgConfig::StoreIcu PkgConfig::StoreCurl)

# This system: PackageKit, the session's app runtime and APT.
add_library(store-system STATIC src/system/systembackend.cpp)
target_include_directories(store-system PUBLIC src/system)
target_link_libraries(store-system PUBLIC store-core Danphe::PackageKitClient)

# The glyphs, built in.
file(GLOB STORE_GLYPHS CONFIGURE_DEPENDS ${PROJECT_SOURCE_DIR}/glyphs/*.svg)
list(SORT STORE_GLYPHS)
set(STORE_GLYPHS_SOURCE ${CMAKE_CURRENT_BINARY_DIR}/glyphs.cpp)
# A list would be split into separate arguments on the way to the script.
string(REPLACE ";" "|" STORE_GLYPH_LIST "${STORE_GLYPHS}")
add_custom_command(OUTPUT ${STORE_GLYPHS_SOURCE}
    COMMAND ${CMAKE_COMMAND} -DOUTPUT=${STORE_GLYPHS_SOURCE} -DFILES=${STORE_GLYPH_LIST}
            -P ${PROJECT_SOURCE_DIR}/cmake/EmbedGlyphs.cmake
    DEPENDS ${STORE_GLYPHS} ${PROJECT_SOURCE_DIR}/cmake/EmbedGlyphs.cmake
    VERBATIM)

add_library(store-ui STATIC
    src/ui/appicon.cpp
    src/ui/colors.cpp
    src/ui/pages.cpp
    src/ui/pillbutton.cpp
    src/ui/registerglyphs.cpp
    src/ui/screenshotviews.cpp
    src/ui/sidebar.cpp
    src/ui/storewindow.cpp
    src/ui/tiles.cpp
    ${STORE_GLYPHS_SOURCE}
)
target_include_directories(store-ui PUBLIC src/ui)
target_link_libraries(store-ui PUBLIC store-core Danphe::Toolkit)

add_executable(${PROJECT_NAME} src/main.cpp)
target_compile_definitions(${PROJECT_NAME} PRIVATE STORE_VERSION="${PROJECT_VERSION}")
target_link_libraries(${PROJECT_NAME} PRIVATE store-ui store-system)

install(TARGETS ${PROJECT_NAME} RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})

danphe_add_translations(danphe-store SOURCES src DESKTOP_FILES danphe-store.desktop)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-store.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)
install(FILES danphe-store.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps)

# APT downloads the catalog of every package source whose signed Release
# file lists it, beside the package lists.
install(FILES apt/50danphe-store DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/apt/apt.conf.d)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
