find_package(DanpheClients REQUIRED COMPONENTS networkmanager)
target_link_libraries(settings-core PUBLIC Danphe::NetworkManagerClient)
