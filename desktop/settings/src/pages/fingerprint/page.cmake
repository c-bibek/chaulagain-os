find_package(DanpheClients REQUIRED COMPONENTS fprint)
target_link_libraries(settings-core PUBLIC Danphe::FprintClient)
