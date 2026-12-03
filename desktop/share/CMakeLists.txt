# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

cmake_minimum_required(VERSION 3.16)

project(danphe-share VERSION 1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(GNUInstallDirs)
include(CTest)

find_package(DanpheToolkit REQUIRED)

# The service's state and the D-Bus client, with no window.
add_library(share-core STATIC
    src/core/sharestate.cpp
    src/core/shareservice.cpp
)
target_include_directories(share-core PUBLIC src/core)
target_link_libraries(share-core PUBLIC Danphe::Toolkit)

# The glyphs, built in.
file(GLOB SHARE_ICONS CONFIGURE_DEPENDS ${PROJECT_SOURCE_DIR}/icons/*.svg)
set(SHARE_EMBEDDED ${CMAKE_CURRENT_BINARY_DIR}/icons.cpp)
# A list would be split into separate arguments on the way to the script.
string(REPLACE ";" "|" SHARE_ICON_LIST "${SHARE_ICONS}")
add_custom_command(OUTPUT ${SHARE_EMBEDDED}
    COMMAND ${CMAKE_COMMAND} -DOUTPUT=${SHARE_EMBEDDED}
            -DFILES=${SHARE_ICON_LIST} -P ${PROJECT_SOURCE_DIR}/cmake/EmbedGlyphs.cmake
    DEPENDS ${SHARE_ICONS} ${PROJECT_SOURCE_DIR}/cmake/EmbedGlyphs.cmake
    VERBATIM)

add_library(share-ui STATIC
    src/ui/pages.cpp
    src/ui/qrpage.cpp
    src/ui/sharewindow.cpp
    src/ui/sidebar.cpp
    src/ui/widgets.cpp
    ${SHARE_EMBEDDED}
)
target_include_directories(share-ui PUBLIC src src/ui)
target_link_libraries(share-ui PUBLIC share-core Danphe::Toolkit)

add_executable(${PROJECT_NAME} src/main.cpp)
target_compile_definitions(${PROJECT_NAME} PRIVATE SHARE_VERSION="${PROJECT_VERSION}")
target_link_libraries(${PROJECT_NAME} PRIVATE share-ui)

install(TARGETS ${PROJECT_NAME} RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})

# The background service that talks to the phones, in Rust (service/, GPL-3.0).
option(DANPHE_SHARE_BUILD_SERVICE "Build the background service with cargo" ON)
set(SERVICE_PATH ${CMAKE_INSTALL_FULL_LIBEXECDIR}/danphe-share-service)
if(DANPHE_SHARE_BUILD_SERVICE)
    find_program(CARGO cargo REQUIRED)
    file(GLOB_RECURSE SERVICE_SOURCES CONFIGURE_DEPENDS
        ${PROJECT_SOURCE_DIR}/service/src/*.rs ${PROJECT_SOURCE_DIR}/service/vendor/*.rs
        ${PROJECT_SOURCE_DIR}/service/vendor/*.proto ${PROJECT_SOURCE_DIR}/service/vendor/*.toml)
    set(SERVICE_TARGET_DIR ${CMAKE_CURRENT_BINARY_DIR}/cargo)
    set(SERVICE_BINARY ${SERVICE_TARGET_DIR}/release/danphe-share-service)
    add_custom_command(OUTPUT ${SERVICE_BINARY}
        COMMAND ${CMAKE_COMMAND} -E env CARGO_TARGET_DIR=${SERVICE_TARGET_DIR}
                ${CARGO} build --release --locked --manifest-path ${PROJECT_SOURCE_DIR}/service/Cargo.toml
        DEPENDS ${PROJECT_SOURCE_DIR}/service/Cargo.toml ${PROJECT_SOURCE_DIR}/service/Cargo.lock ${SERVICE_SOURCES}
        USES_TERMINAL
        VERBATIM)
    add_custom_target(danphe-share-service ALL DEPENDS ${SERVICE_BINARY})
    install(PROGRAMS ${SERVICE_BINARY} DESTINATION ${CMAKE_INSTALL_LIBEXECDIR})
endif()

configure_file(data/org.danphe.Share.service ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.Share.service @ONLY)
configure_file(data/danphe-share-service.desktop ${CMAKE_CURRENT_BINARY_DIR}/danphe-share-service.desktop @ONLY)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.Share.service DESTINATION ${CMAKE_INSTALL_DATADIR}/dbus-1/services)
# Phones can find this computer from login, without the app open.
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-share-service.desktop DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/xdg/autostart)
install(FILES data/danphe-share.svg DESTINATION ${CMAKE_INSTALL_DATADIR}/icons/hicolor/scalable/apps)
# Opens the service's port to the local network, through the firewall's folder of app rules. Under
# /usr, not /etc, so removing the package removes the rule.
install(FILES data/danphe-share.nft DESTINATION lib/danphe/firewall.d)

danphe_add_translations(danphe-share SOURCES src DESKTOP_FILES data/danphe-share.desktop)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-share.desktop DESTINATION ${CMAKE_INSTALL_DATADIR}/applications)

if(BUILD_TESTING)
    add_subdirectory(tests)
endif()
