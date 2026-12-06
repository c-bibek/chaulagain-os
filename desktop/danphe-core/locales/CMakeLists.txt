# The locales service is Rust (Cargo.toml here), built by cargo beside
# CMake; CMake installs its bus, systemd and polkit files.
project(danphe-locales)

configure_file(org.danphe.Locales.service.in org.danphe.Locales.service @ONLY)
configure_file(danphe-locales.service.in danphe-locales.service @ONLY)

install(FILES org.danphe.Locales.conf DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system.d)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.Locales.service
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system-services)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-locales.service DESTINATION lib/systemd/system)
install(FILES org.danphe.locales.policy DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/polkit-1/actions)
