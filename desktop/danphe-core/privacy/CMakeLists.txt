# The privacy service is Rust (Cargo.toml here), built by cargo beside
# CMake; CMake installs its bus, systemd, polkit and udev files.
# org.danphe.Privacy.xml describes its interface for the programs that call
# it.
project(danphe-privacy)

configure_file(org.danphe.Privacy.service.in org.danphe.Privacy.service @ONLY)
configure_file(danphe-privacy.service.in danphe-privacy.service @ONLY)

install(FILES org.danphe.Privacy.conf DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system.d)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.Privacy.service
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system-services)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-privacy.service DESTINATION lib/systemd/system)
install(FILES org.danphe.privacy.policy DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/polkit-1/actions)
install(FILES 60-danphe-privacy.rules DESTINATION lib/udev/rules.d)
