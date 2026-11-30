# Clients of system services, one library per directory, linking only
# the toolkit's base library. They form the DanpheClients package; a
# consumer asks for them by directory name:
#   find_package(DanpheClients REQUIRED COMPONENTS appearance)
#   target_link_libraries(app PRIVATE Danphe::AppearanceClient)

find_package(DanpheToolkit REQUIRED)

set(DANPHE_FRAMEWORK_CLIENTS "all" CACHE STRING
    "The clients/ directories to build: all, or a list of their names")

# danphe_add_client(<name> TARGET <Target> SOURCES ... HEADERS ... [LIBRARIES ...])
# builds libdanphe-<name>-client as Danphe::<Target>, its headers included
# as <danphe/<name>/...>.
function(danphe_add_client name)
    cmake_parse_arguments(arg "" "TARGET" "SOURCES;HEADERS;LIBRARIES" ${ARGN})
    danphe_framework_add_library(danphe-${name}-client
        TARGET ${arg_TARGET}
        MODULE ${name}
        EXPORT DanpheClient${name}Targets
        SOURCES ${arg_SOURCES}
        HEADERS ${arg_HEADERS}
        PUBLIC_LIBRARIES Danphe::ToolkitBase ${arg_LIBRARIES}
    )
    danphe_framework_export(DanpheClients DanpheClient${name}Targets)
endfunction()

file(GLOB client_directories LIST_DIRECTORIES true ${CMAKE_CURRENT_SOURCE_DIR}/*)
foreach(directory ${client_directories})
    get_filename_component(name ${directory} NAME)
    if(NOT EXISTS ${directory}/CMakeLists.txt)
        continue()
    endif()
    if(DANPHE_FRAMEWORK_CLIENTS STREQUAL "all" OR name IN_LIST DANPHE_FRAMEWORK_CLIENTS)
        add_subdirectory(${name})
    endif()
endforeach()

danphe_framework_add_package(DanpheClients)
