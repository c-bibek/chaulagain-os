# The Applications folder service is Rust (Cargo.toml here), built by cargo
# beside CMake; CMake installs its bus, systemd and polkit files.
project(danphe-applications-folder)

configure_file(org.danphe.ApplicationsFolder.service.in org.danphe.ApplicationsFolder.service @ONLY)
configure_file(danphe-applications-folder.service.in danphe-applications-folder.service @ONLY)

install(FILES org.danphe.ApplicationsFolder.conf DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system.d)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.ApplicationsFolder.service
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system-services)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-applications-folder.service DESTINATION lib/systemd/system)
install(FILES org.danphe.applications-folder.policy DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/polkit-1/actions)
