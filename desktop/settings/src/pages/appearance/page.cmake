find_package(DanpheClients REQUIRED COMPONENTS appearance)
target_link_libraries(settings-core PUBLIC Danphe::AppearanceClient)
