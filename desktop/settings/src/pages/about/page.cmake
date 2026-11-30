find_package(DanpheClients REQUIRED COMPONENTS bluez)
target_link_libraries(settings-core PUBLIC Danphe::BluezClient)
