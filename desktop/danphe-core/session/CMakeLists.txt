project(danphe-session)
set(TARGET danphe-session)

pkg_check_modules(Systemd REQUIRED IMPORTED_TARGET libsystemd)

set(SOURCES
    application.cpp
    autostartentries.cpp
    journalstream.cpp
    main.cpp
    processmanager.cpp
    restartpolicy.cpp
    compositorprocess.cpp
    xwaylandenvironment.cpp
    shellprocess.cpp
    shellconnection.cpp
    power.cpp
    userdirectories.cpp
)

add_executable(${TARGET} ${SOURCES})
target_link_libraries(${TARGET}
        danphe-core-common
        Danphe::ToolkitBase
        PkgConfig::Systemd
)

install(TARGETS ${TARGET} DESTINATION ${CMAKE_INSTALL_BINDIR})
install(PROGRAMS danphe-wayland-session DESTINATION ${CMAKE_INSTALL_BINDIR})
install(FILES document-portal-stop.conf
        DESTINATION /usr/lib/systemd/user/xdg-document-portal.service.d
        RENAME danphe-session.conf)
install(FILES danphe-mimeapps.list DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/applications)
