find_package(DanpheClients REQUIRED COMPONENTS upower powerprofiles)
target_link_libraries(settings-core PUBLIC Danphe::UPowerClient Danphe::PowerProfilesClient)
