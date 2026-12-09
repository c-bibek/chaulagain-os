# SPDX-FileCopyrightText: 2026 Chaulagain OS
# SPDX-License-Identifier: BSD-3-Clause

# The display manager's programs are Rust (Cargo.toml here), built by
# cargo; CMake installs its data files and translations.
cmake_minimum_required(VERSION 3.22)

project(danphe-dm
    VERSION 1.0
    DESCRIPTION "Danphe display manager"
    LANGUAGES NONE
)

include(GNUInstallDirs)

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

# po/<language>.po becomes <locale dir>/<language>/LC_MESSAGES/danphe-dm.mo.
find_program(DANPHE_DM_MSGFMT msgfmt)
if(DANPHE_DM_MSGFMT)
    file(GLOB po_files CONFIGURE_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/po/*.po)
    list(SORT po_files)
    set(catalogs "")
    foreach(po_file ${po_files})
        get_filename_component(language ${po_file} NAME_WE)
        set(catalog ${CMAKE_CURRENT_BINARY_DIR}/locale/${language}/danphe-dm.mo)
        add_custom_command(OUTPUT ${catalog}
            COMMAND ${CMAKE_COMMAND} -E make_directory ${CMAKE_CURRENT_BINARY_DIR}/locale/${language}
            COMMAND ${DANPHE_DM_MSGFMT} --check -o ${catalog} ${po_file}
            DEPENDS ${po_file}
            VERBATIM)
        list(APPEND catalogs ${catalog})
        install(FILES ${catalog} DESTINATION ${CMAKE_INSTALL_LOCALEDIR}/${language}/LC_MESSAGES)
    endforeach()
    add_custom_target(danphe-dm-translations ALL DEPENDS ${catalogs})
else()
    message(STATUS "msgfmt not found: danphe-dm is built without translations")
endif()
