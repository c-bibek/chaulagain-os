find_package(DanpheClients REQUIRED COMPONENTS accounts)
find_library(SETTINGS_CRYPT_LIBRARY crypt REQUIRED)
target_link_libraries(settings-core PUBLIC Danphe::AccountsClient ${SETTINGS_CRYPT_LIBRARY})
