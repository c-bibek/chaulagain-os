find_package(PkgConfig REQUIRED)
pkg_check_modules(InstallerIcu REQUIRED IMPORTED_TARGET icu-uc icu-i18n)

add_library(installer-ui STATIC
    backend.cpp
    backend.h
    components.cpp
    components.h
    installerwindow.cpp
    installerwindow.h
    languages.cpp
    languages.h
    pages.cpp
    pages.h
    partitionpage.cpp
    partitionpage.h
    timezones.cpp
    timezones.h
)
target_include_directories(installer-ui PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_compile_definitions(installer-ui PRIVATE
    INSTALLER_DATA_DIR="${CMAKE_INSTALL_FULL_DATADIR}/danphe-installer")
target_link_libraries(installer-ui PUBLIC installer-common Danphe::Toolkit PRIVATE PkgConfig::InstallerIcu)

add_executable(danphe-installer main.cpp)
target_compile_definitions(danphe-installer PRIVATE INSTALLER_VERSION="${PROJECT_VERSION}")
target_link_libraries(danphe-installer PRIVATE installer-ui)

install(TARGETS danphe-installer RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR})
