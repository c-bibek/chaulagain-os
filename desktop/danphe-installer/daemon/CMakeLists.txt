add_library(installer-service STATIC
    disks.cpp
    disks.h
    installerservice.cpp
    installerservice.h
    installjob.cpp
    installjob.h
    keepawake.cpp
    keepawake.h
    layout.cpp
    layout.h
    plan.cpp
    plan.h
)
target_include_directories(installer-service PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(installer-service PUBLIC installer-common)

add_executable(danphe-installer-service main.cpp)
target_link_libraries(danphe-installer-service PRIVATE installer-service)

configure_file(org.danphe.Installer.service.in org.danphe.Installer.service @ONLY)
configure_file(danphe-installer.service.in danphe-installer.service @ONLY)

install(TARGETS danphe-installer-service DESTINATION ${CMAKE_INSTALL_LIBEXECDIR})
install(FILES org.danphe.Installer.conf DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system.d)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.Installer.service
        DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/dbus-1/system-services)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/danphe-installer.service DESTINATION lib/systemd/system)
install(FILES org.danphe.installer.policy DESTINATION ${CMAKE_INSTALL_DATAROOTDIR}/polkit-1/actions)
