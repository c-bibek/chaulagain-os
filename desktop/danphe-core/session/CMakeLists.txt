# The session is Rust (Cargo.toml here), built by cargo beside CMake; CMake
# installs its data files. The session's desktop file is installed with the
# translations, in the top folder.
project(danphe-session)

install(PROGRAMS danphe-wayland-session DESTINATION ${CMAKE_INSTALL_BINDIR})
install(FILES document-portal-stop.conf
        DESTINATION /usr/lib/systemd/user/xdg-document-portal.service.d
        RENAME danphe-session.conf)
install(FILES danphe-mimeapps.list DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/applications)
