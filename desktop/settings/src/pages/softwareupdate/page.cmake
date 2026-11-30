find_package(DanpheClients REQUIRED COMPONENTS packagekit)
target_link_libraries(settings-core PUBLIC Danphe::PackageKitClient)
