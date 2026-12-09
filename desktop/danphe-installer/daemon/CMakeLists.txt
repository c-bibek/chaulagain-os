# The installer's service is Rust (Cargo.toml here), built by cargo beside
# CMake; CMake installs its bus, systemd and polkit files.
configure_file(org.danphe.Installer.service.in org.danphe.Installer.service @ONLY)
configure_file(danphe-installer.service.in danphe-installer.service @ONLY)

install(FILES org.danphe.Installer.conf DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system.d)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.Installer.service
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system-services)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-installer.service DESTINATION lib/systemd/system)
install(FILES org.danphe.installer.policy DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/polkit-1/actions)
