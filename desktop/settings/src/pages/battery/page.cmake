find_package(DanpheClients REQUIRED COMPONENTS upower)
target_link_libraries(settings-core PUBLIC Danphe::UPowerClient)
