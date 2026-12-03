# danphe-applications-sync: the Applications folder's links to the installed
# applications, run by the package scripts.
project(danphe-applications-sync)
set(TARGET danphe-applications-sync)

add_executable(${TARGET}
    applicationssync.cpp
    applicationssync.h
    main.cpp
)
target_link_libraries(${TARGET}
    Danphe::ToolkitBase
)

install(TARGETS ${TARGET} DESTINATION ${CMAKE_INSTALL_LIBEXECDIR})
