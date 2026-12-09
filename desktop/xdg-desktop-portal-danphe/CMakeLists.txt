# The portal backend is Rust (Cargo.toml here), built by cargo beside
# CMake; CMake installs its portal file, its frontend configuration, and its
# bus and systemd files. The program goes to ${CMAKE_INSTALL_LIBEXECDIR}.
cmake_minimum_required(VERSION 3.18)
# C only so GNUInstallDirs knows the architecture; nothing is compiled.
project(xdg-desktop-portal-danphe VERSION 1.0 LANGUAGES C)

include(GNUInstallDirs)

configure_file(data/org.freedesktop.impl.portal.desktop.danphe.service.in
    org.freedesktop.impl.portal.desktop.danphe.service @ONLY)
configure_file(data/xdg-desktop-portal-danphe.service.in
    xdg-desktop-portal-danphe.service @ONLY)

install(FILES data/danphe.portal DESTINATION ${CMAKE_INSTALL_DATADIR}/xdg-desktop-portal/portals)
install(FILES data/danphe-portals.conf DESTINATION ${CMAKE_INSTALL_DATADIR}/xdg-desktop-portal)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.freedesktop.impl.portal.desktop.danphe.service
    DESTINATION ${CMAKE_INSTALL_DATADIR}/dbus-1/services)
set(SYSTEMD_USER_UNIT_DIR "lib/systemd/user" CACHE STRING
    "Installation directory for systemd user units")
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/xdg-desktop-portal-danphe.service
    DESTINATION ${SYSTEMD_USER_UNIT_DIR})
