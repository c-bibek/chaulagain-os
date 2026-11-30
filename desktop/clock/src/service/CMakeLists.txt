add_library(clock-service STATIC alarmservice.cpp)
target_link_libraries(clock-service PUBLIC clock-alarm-logic)

add_executable(danphe-clock-alarms main.cpp)
target_link_libraries(danphe-clock-alarms PRIVATE clock-service)
install(TARGETS danphe-clock-alarms RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})

# The translated copy, which the top level's danphe_add_translations makes.
install(FILES ${CMAKE_BINARY_DIR}/danphe-clock-alarms.desktop DESTINATION ${CMAKE_INSTALL_FULL_SYSCONFDIR}/xdg/autostart)
configure_file(org.danphe.ClockAlarms.service.in ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.ClockAlarms.service @ONLY)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/org.danphe.ClockAlarms.service
        DESTINATION ${CMAKE_INSTALL_DATADIR}/dbus-1/services)
