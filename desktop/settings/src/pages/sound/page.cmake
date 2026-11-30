find_package(DanpheClients REQUIRED COMPONENTS audio)
target_link_libraries(settings-core PUBLIC Danphe::AudioClient)
