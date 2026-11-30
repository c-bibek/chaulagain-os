find_package(DanpheClients REQUIRED COMPONENTS display)
target_link_libraries(settings-core PUBLIC Danphe::DisplayClient)
